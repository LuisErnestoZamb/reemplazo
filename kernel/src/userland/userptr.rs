//! Untrusted user-pointer validation — the `copy_from_user` boundary.
//!
//! Kernel syscalls **never** dereference a raw user pointer directly. Every
//! `(ptr, len)` pair is checked here, before any read or write happens,
//! against:
//!
//! 1. the global user address-space window (`USER_BASE..USER_END`, the
//!    blueprint's `0x0000_0080_0000_0000` split — *not* the older `0x40…`
//!    value),
//! 2. the current process's real VMA list (every loader `PT_LOAD` extent, the
//!    stack, every live `mmap`, and every mapped shared surface) published by
//!    the allocator on every scheduler context switch and after every commit,
//! 3. a hard 64 KiB per-call cap (bounded work, no unbounded copy loops),
//! 4. **every covered page** in the current CR3 hierarchy: PRESENT+USER for
//!    reads, and PRESENT+USER+R/W at every level for writes.
//!
//! The range must fit **entirely inside one** VMA: a buffer that crosses a
//! hole, straddles two adjacent VMAs, extends past the last mapping, or names
//! kernel space is refused (`-EFAULT`). The VMA list grants no access by
//! itself; the unchanged per-page walk remains the second, load-bearing proof.
//! Fail-closed in every case: an unregistered process, an unmapped hole, a
//! read-only output page, a null pointer, an overflowing end address or a
//! pointer into kernel space all produce an errno and no memory access.
//!
//! Kernel-only state: single-core, one current process. Publication and reads
//! of the current snapshot run with interrupts masked, so a context switch
//! cannot expose a half-updated list. No kernel page fault is recovered or
//! used as a validator.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};

use mmpolicy::{RegionKind, VmaSet};

use super::syscall::{EFAULT, EINVAL};

/// Start of the user half of the address space (blueprint constant).
pub const USER_BASE: u64 = 0x0000_0080_0000_0000;
/// Default end of the user window: 1 GiB of user mappings above `USER_BASE`.
///
/// Until the allocator publishes a process's VMA list **no VMA is
/// registered**, so all user pointers fail closed with [`EFAULT`].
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

/// Legacy console-facing summary. This is no longer a validation input.
///
/// `console.rs` is outside this slice's ownership and still compares `vm()`
/// with `Vm::NONE` before attempting its historical fallback. The summary is
/// derived from the real list solely to keep that call source-compatible.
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
}

struct PublishedVmas(UnsafeCell<VmaSet>);

// SAFETY: every read and write of the inner value is scoped by IrqGuard below.
// The target is single-core, so masking interrupts excludes the only possible
// scheduler/context-switch interleaving. No reference escapes a guard.
unsafe impl Sync for PublishedVmas {}

static PUBLISHED: PublishedVmas = PublishedVmas(UnsafeCell::new(VmaSet::new(0, 0, 0)));

/// Save IF and mask interrupts, restoring the previous state on drop.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn new() -> Self {
        let flags: u64;
        // SAFETY: pushfq/pop reads RFLAGS and cli masks interrupts in ring 0.
        // The stack access is intentional; cli changes IF. All callers are
        // already at CPL0 on the single boot core.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        Self { flags }
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        const RFLAGS_IF: u64 = 1 << 9;
        if self.flags & RFLAGS_IF != 0 {
            // SAFETY: IF was set on entry, so sti restores exactly that state.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
    }
}

/// Publish a snapshot of the allocator-owned list for the current process.
/// The allocator remains the only authority; this copy is validation-only.
pub(in crate::userland) fn set_vmas(vmas: VmaSet) {
    let _guard = IrqGuard::new();
    // SAFETY: IF=0 excludes a concurrent reader/writer on this single core,
    // and the value is plain Copy data with no references into the allocator.
    unsafe { *PUBLISHED.0.get() = vmas };
}

/// Clear the published process. No mappings means every non-empty access
/// fails closed, including a stale pointer left by a previous process.
pub(in crate::userland) fn clear() {
    set_vmas(VmaSet::new(0, 0, 0));
}

fn snapshot() -> VmaSet {
    let _guard = IrqGuard::new();
    // SAFETY: the guard excludes publication for the whole copy, and VmaSet
    // contains only fixed-size values, never borrowed allocator state.
    unsafe { *PUBLISHED.0.get() }
}

/// Replace the global user window. Kept for the existing kernel API; no VMA
/// is created, so widening these bounds can never make an unlisted pointer
/// valid. Refuses an inverted range by keeping the old bounds.
pub fn set_bounds(lo: u64, hi: u64) -> bool {
    if hi <= lo {
        return false;
    }
    BOUNDS_LO.store(lo, Ordering::Relaxed);
    BOUNDS_HI.store(hi, Ordering::Relaxed);
    true
}

/// Current `(lo, hi)` user window.
pub fn bounds() -> (u64, u64) {
    (
        BOUNDS_LO.load(Ordering::Relaxed),
        BOUNDS_HI.load(Ordering::Relaxed),
    )
}

/// Refuse a legacy coarse envelope. The scheduler and allocator now publish
/// the real VMA list through [`set_vmas`]. Accepting a fabricated two-region
/// envelope here would recreate the second source of truth this module had
/// before UAL-4a, so the compatibility entry point deliberately clears it.
pub fn set_vm(_vm: Vm) {
    clear();
}

/// Derive the legacy summary from the real list for the old console probe.
/// Validation never consumes this summary.
pub fn vm() -> Vm {
    let mut summary = Vm::NONE;
    for region in snapshot()
        .regions()
        .iter()
        .filter(|region| region.is_live())
    {
        let Some(end) = region.base().checked_add(region.mapped_len()) else {
            continue;
        };
        match region.kind() {
            RegionKind::Loader | RegionKind::Anonymous => {
                summary.brk_base = if summary.brk_end == 0 {
                    region.base()
                } else {
                    summary.brk_base.min(region.base())
                };
                summary.brk_end = summary.brk_end.max(end);
            }
            RegionKind::Stack => {
                summary.stack_base = if summary.stack_end == 0 {
                    region.base()
                } else {
                    summary.stack_base.min(region.base())
                };
                summary.stack_end = summary.stack_end.max(end);
            }
            // A surface is a separate VA band, not part of the legacy brk or
            // stack summary. Validation still sees it in the real VMA list.
            RegionKind::Surface => {}
        }
    }
    summary
}

fn published_contains(start: u64, end: u64) -> bool {
    let _guard = IrqGuard::new();
    // SAFETY: no reference escapes the guard; containment only reads the
    // bounded value while publication is excluded on this single core.
    unsafe { &*PUBLISHED.0.get() }.contains(start, end)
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
    // The VMA check, page walk, and subsequent dereference are one IF=0 span:
    // syscall vector 128 uses an interrupt gate (`USER_INTERRUPT_GATE = 0xEE`),
    // and userland is launched with interrupts disabled, so no preemption can
    // invalidate the containment result. Revisit this ordering if userland is
    // ever launched with interrupts enabled (RFLAGS.IF=1): the interrupt gate
    // masks IF on entry, but a trap gate would not, and an interrupt landing
    // between the containment check and the dereference could unmap the range.
    if !published_contains(ptr, end) {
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
    // SAFETY: `validate_read` proved `ptr..ptr+len` lies inside one real user
    // VMA and inside the user window, `len <= 64 KiB`, the address arithmetic
    // did not overflow, and every covered page is PRESENT+USER in the current
    // CR3. `&[u8]` needs alignment 1 and a non-null pointer, both satisfied.
    // Single-core IF=0 dispatch keeps the mapping stable. No mutable reference
    // to user memory is ever created.
    Ok(unsafe { core::slice::from_raw_parts(ptr as *const u8, len) })
}

/// Validate `(ptr, len)` and only then materialize a mutable slice.
///
/// # Safety contract for the kernel caller
/// Same as [`validated_slice`], but for writing. The caller must ensure the
/// user process is not concurrently reading/writing this memory (single-core
/// dispatch guarantees this). The slice must not be retained past the syscall.
pub fn validated_slice_mut<'a>(ptr: u64, len: usize) -> Result<&'a mut [u8], i64> {
    validate_write(ptr, len)?;
    if len == 0 {
        return Ok(&mut []);
    }
    // SAFETY: `validate_write` proved `ptr..ptr+len` lies inside one real user
    // VMA and inside the user window, `len <= 64 KiB`, the address arithmetic
    // did not overflow, and every covered page is PRESENT+USER+WRITE in the
    // current CR3. `&mut [u8]` needs alignment 1 and a non-null pointer, both
    // satisfied. Single-core IF=0 dispatch keeps the mapping stable.
    Ok(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len) })
}
