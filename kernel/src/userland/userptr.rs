//! Untrusted user-pointer validation — the `copy_from_user` boundary.
//!
//! Kernel syscalls **never** dereference a raw user pointer directly. Every
//! `(ptr, len)` pair is checked here, before any read or write happens,
//! against:
//!
//! 1. the global user address-space window (`USER_BASE..USER_END`, the
//!    blueprint's `0x0000_0080_0000_0000` split — *not* the older `0x40…`
//!    value),
//! 2. the two VMAs of the current process (heap/`brk` and stack) published
//!    by the scheduler on every context switch via [`set_vm`],
//! 3. a hard 64 KiB per-call cap (bounded work, no unbounded copy loops),
//! 4. **every covered page** in the current CR3 hierarchy: PRESENT+USER for
//!    reads, and PRESENT+USER+R/W at every level for writes.
//!
//! The range must fit **entirely inside one** VMA: a buffer that straddles
//! `brk` and the stack is refused (`-EFAULT`). The VMAs are coarse envelopes
//! for a sparse ELF; only the page walk makes them safe to dereference.
//! Fail-closed in every case: an unregistered process, an unmapped hole, a
//! read-only output page, a null pointer, an overflowing end address or a
//! pointer into kernel space all produce an errno and no memory access.
//!
//! Kernel-only state: single-core, one current process, interrupts disabled
//! around dispatch by the `int 0x80` gate path. The atomics exist so that a
//! future preemptive tick cannot observe a half-updated VMA pair; they are
//! not a lock. No kernel page fault is recovered or used as a validator.

use core::sync::atomic::{AtomicU64, Ordering};

use super::syscall::{EFAULT, EINVAL};

/// Start of the user half of the address space (blueprint constant).
pub const USER_BASE: u64 = 0x0000_0080_0000_0000;
/// Default end of the user window: 1 GiB of user mappings above `USER_BASE`.
///
/// This is a *safe default*, not a claim about the final layout: the ELF
/// loader / scheduler replaces it through [`set_bounds`] with the real
/// process layout. Until that call happens **no VMA is registered**, so all
/// user pointers fail closed with [`EFAULT`].
pub const USER_END_DEFAULT: u64 = USER_BASE + 0x4000_0000;

/// Maximum bytes a single user-buffer syscall may touch.
pub const MAX_IO_LEN: usize = 64 * 1024;

/// Direction of the access that follows validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

static BOUNDS_LO: AtomicU64 = AtomicU64::new(USER_BASE);
static BOUNDS_HI: AtomicU64 = AtomicU64::new(USER_END_DEFAULT);

/// The two VMAs a user buffer may live in. Zero length means "not
/// registered" — the fail-closed default before a process exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vm {
    pub brk_base: u64,
    pub brk_end: u64,
    pub stack_base: u64,
    pub stack_end: u64,
}

impl Vm {
    /// A process with no mappings: every pointer is refused.
    pub const NONE: Self = Self {
        brk_base: 0,
        brk_end: 0,
        stack_base: 0,
        stack_end: 0,
    };

    fn contains(self, start: u64, end: u64) -> bool {
        let in_brk = self.brk_end > self.brk_base && start >= self.brk_base && end <= self.brk_end;
        let in_stack =
            self.stack_end > self.stack_base && start >= self.stack_base && end <= self.stack_end;
        in_brk || in_stack
    }
}

static VM_BRK_BASE: AtomicU64 = AtomicU64::new(0);
static VM_BRK_END: AtomicU64 = AtomicU64::new(0);
static VM_STACK_BASE: AtomicU64 = AtomicU64::new(0);
static VM_STACK_END: AtomicU64 = AtomicU64::new(0);

/// Replace the global user window. Kernel-only: called by the loader when it
/// establishes the process address space (and by the internal self-test).
///
/// Refuses an inverted or overflowing range by keeping the old bounds —
/// fail-closed, never a permissive `0..u64::MAX` by accident.
pub fn set_bounds(lo: u64, hi: u64) -> bool {
    if hi <= lo {
        return false;
    }
    BOUNDS_LO.store(lo, Ordering::Relaxed);
    BOUNDS_HI.store(hi, Ordering::Relaxed);
    true
}

/// Current `(lo, hi)` user window (used by the self-test to save/restore).
pub fn bounds() -> (u64, u64) {
    (
        BOUNDS_LO.load(Ordering::Relaxed),
        BOUNDS_HI.load(Ordering::Relaxed),
    )
}

/// Publish the current process's `brk` and stack VMAs. Called by the
/// scheduler on every context switch; passing [`Vm::NONE`] (or never
/// calling) makes all user pointers fail with [`EFAULT`].
pub fn set_vm(vm: Vm) {
    // Write the ends first: a concurrent reader can then only see a
    // *smaller* valid region, never a window that has not been published.
    VM_BRK_END.store(vm.brk_end, Ordering::Relaxed);
    VM_STACK_END.store(vm.stack_end, Ordering::Relaxed);
    VM_BRK_BASE.store(vm.brk_base, Ordering::Relaxed);
    VM_STACK_BASE.store(vm.stack_base, Ordering::Relaxed);
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// Current process VMAs (used by the self-test to save/restore).
pub fn vm() -> Vm {
    Vm {
        brk_base: VM_BRK_BASE.load(Ordering::Relaxed),
        brk_end: VM_BRK_END.load(Ordering::Relaxed),
        stack_base: VM_STACK_BASE.load(Ordering::Relaxed),
        stack_end: VM_STACK_END.load(Ordering::Relaxed),
    }
}

/// Validate a range for one explicit access direction. This performs no user
/// memory access; the volatile page-table reads go through the supervisor
/// identity map, never through the untrusted virtual address.
fn validate_access(ptr: u64, len: usize, access: Access) -> Result<(), i64> {
    if len == 0 {
        // No byte is dereferenced, so there is nothing to validate. The
        // caller still gets a zero-length slice from `validated_slice`.
        return Ok(());
    }
    if len > MAX_IO_LEN {
        return Err(EINVAL);
    }
    let end = ptr.checked_add(len as u64).ok_or(EFAULT)?;
    let (lo, hi) = bounds();
    if ptr < lo || end > hi {
        return Err(EFAULT);
    }
    if !vm().contains(ptr, end) {
        return Err(EFAULT);
    }

    let mut page = ptr & !(crate::memory::FRAME_SIZE - 1);
    let last = (end - 1) & !(crate::memory::FRAME_SIZE - 1);
    loop {
        let flags = crate::memory::current_user_page_flags(page).ok_or(EFAULT)?;
        if access == Access::Write && flags & crate::memory::USER_PAGE_RW == 0 {
            return Err(EFAULT);
        }
        if page == last {
            break;
        }
        page = page.checked_add(crate::memory::FRAME_SIZE).ok_or(EFAULT)?;
    }
    Ok(())
}

/// Validate every page of a user-readable range.
pub fn validate_read(ptr: u64, len: usize) -> Result<(), i64> {
    validate_access(ptr, len, Access::Read)
}

/// Validate every page of a user-writable range, including R/W permission at
/// every page-table level. Call this before constructing any user `&mut` or
/// copying kernel bytes to a raw user pointer.
pub fn validate_write(ptr: u64, len: usize) -> Result<(), i64> {
    validate_access(ptr, len, Access::Write)
}

/// Compatibility validator for existing raw output-buffer callers. It proves
/// both readability and writability, so it is safe for either direction but
/// deliberately stricter than [`validate_read`]. New code should name its
/// direction explicitly.
pub fn validate(ptr: u64, len: usize) -> Result<(), i64> {
    validate_write(ptr, len)
}

/// Validate `(ptr, len)` and only then materialize a read-only slice.
///
/// # Safety contract for the kernel caller
/// The returned slice borrows memory owned by the user process. The process
/// cannot run concurrently (single-core, interrupt-disabled dispatch), so
/// the bytes and page tables cannot change while the slice is alive. The
/// caller must not retain it past the syscall. Every page was proved present
/// and user-accessible before this pointer was formed; no #PF recovery is
/// involved.
pub fn validated_slice<'a>(ptr: u64, len: usize) -> Result<&'a [u8], i64> {
    validate_read(ptr, len)?;
    if len == 0 {
        // A zero-length slice must not be built from an arbitrary (possibly
        // null) pointer: Rust requires non-null even for empty slices.
        return Ok(&[]);
    }
    // SAFETY: `validate_read` proved `ptr..ptr+len` lies inside one registered
    // user VMA and inside the user window, `len <= 64 KiB`, the address
    // arithmetic did not overflow, and every covered page is PRESENT+USER in
    // the current CR3. `&[u8]` needs alignment 1 and a non-null pointer, both
    // satisfied. Single-core IF=0 dispatch keeps the mapping stable. No
    // mutable reference to user memory is ever created.
    Ok(unsafe { core::slice::from_raw_parts(ptr as *const u8, len) })
}
