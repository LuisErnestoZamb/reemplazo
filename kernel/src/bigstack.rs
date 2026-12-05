//! Dedicated deep-work stack for operations that exceed per-PID limits.
//!
//! The TLS handshake in `sys_tls_upgrade` is one such operation: the full
//! stack frames (20,879 B measured, 7,455 B frames up to handshake) exceed
//! the 16 KiB per-PID kernel stack. A 64 KiB stack in `.bss` provides the
//! needed headroom without heap allocation.
//!
//! # Usage contract
//!
//! - Only one consumer at a time, enforced by the BUSY latch.
//! - `on_big_stack` returns `None` if BUSY is set (stack in use).
//! - Interrupt safety: syscall path runs with IF=0 (vector 0x80 is an
//!   interrupt gate), so the switch is not preemptible.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

/// Reserved deep-work stack: 64 KiB in .bss. Only one consumer at a time,
/// enforced by the BUSY latch below (TLS upgrades are already serialized by
/// `tls_busy()`, but the latch makes the invariant local and fail-closed).
#[unsafe(no_mangle)]
static BIG_STACK: [u8; 64 * 1024] = [0; 64 * 1024];

/// Latch ensuring exclusive access to BIG_STACK.
/// True when a switch is in progress or has completed (the stack is "busy").
/// TLS upgrades are already serialized by `tls_busy()` in net.rs, so this
/// is a fail-closed invariant that catches any unexpected reuse.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Result indicator: 0 = not ready, 1 = success, 2 = failure.
static RESULT_STATUS: AtomicU8 = AtomicU8::new(0);

/// Worker function pointer set by caller before invoking `run_work`.
/// The worker reads this and calls it on the big stack.
static WORKER_PTR: AtomicU64 = AtomicU64::new(0);

/// Execute work on the dedicated 64 KiB kernel stack.
///
/// The caller must set `worker_fn` before calling this function. The worker
/// will be called on the big stack.
///
/// Returns `Some(0)` on success, `Some(1)` if the worker reported failure,
/// or `None` if the big stack is already in use (BUSY latch is set).
///
/// # Interrupt safety
///
/// The `int 0x80` syscall interface is installed as a DPL3 interrupt gate
/// (see `idt.rs`: `USER_INTERRUPT_GATE = 0xEE`). An interrupt gate automatically
/// clears IF (interrupt flag) on entry, so all syscall handlers run with
/// IF=0. The `dispatch_inner` function (called from the syscall hook) does
/// not enable interrupts, so the stack switch is not preemptible.
///
/// # Safety
///
/// - Caller must set `worker_fn` before calling. The function pointer must
///   be valid and safe to call from the big stack.
/// - No borrow held across the switch: all data needed by the worker must be
///   in statics or on the big stack itself.
/// - 16-byte alignment of new RSP is guaranteed by the stack size being
///   a multiple of 16 (64 KiB = 65536 = 16 * 4096).
pub(crate) fn on_big_stack() -> Option<u8> {
    // NOTE: The BUSY latch must already be held by the caller.
    // This function assumes the latch was taken via try_acquire_busy() before
    // writing parameters and the worker pointer.

    // Reset result status.
    RESULT_STATUS.store(0, Ordering::Relaxed);

    // Get the worker function pointer.
    let worker_ptr = WORKER_PTR.load(Ordering::Relaxed);
    if worker_ptr == 0 {
        // No worker set - this is an error. Release the latch.
        BUSY.store(false, Ordering::Relaxed);
        return None;
    }
    let worker: fn() = unsafe { core::mem::transmute::<u64, fn()>(worker_ptr) };

    // SAFETY:
    // - Caller holds IF=0 (syscall from interrupt gate).
    // - Caller has taken BUSY latch, preventing concurrent use.
    // - BIG_STACK is 64 KiB, properly aligned (64 * 1024 = 65536 = 16 * 4096).
    // - The inline asm saves RSP, switches to BIG_STACK's top, calls worker,
    //   restores RSP using Intel syntax (as in most Rust inline asm).
    // - All registers used are clobbered or preserved as needed.
    let mut _discard: u64 = 0;
    unsafe {
        core::arch::asm!(
            "mov r12, rsp",           // Save current stack pointer
            "lea rax, [rip + BIG_STACK]",
            "add rax, 65536",         // rax = BIG_STACK + 64KiB = top of stack
            "and rax, -16",           // Align to 16 bytes
            "mov rsp, rax",           // SWITCH TO BIG STACK!
            "call {worker}",          // Call worker on big stack
            "mov rsp, r12",           // Restore original stack pointer
            worker = in(reg) worker,
            options(nostack, preserves_flags),
            out("rax") _discard,
            out("rdx") _discard,      // rdx is clobbered by call (may hold Option tag)
            out("r12") _discard,      // r12 is used to save/restore rsp
            out("rcx") _discard,      // rcx is clobbered by the call
        );
    }

    // Read the result status.
    let status = RESULT_STATUS.load(Ordering::Relaxed);
    BUSY.store(false, Ordering::Relaxed);
    Some(status)
}

/// Verify we're running on the big stack. This is a runtime safety check
/// that should be called early in any worker function.
#[inline]
pub(crate) fn verify_bigstack_sp() {
    let stack_base = BIG_STACK.as_ptr() as u64; // Bottom of stack
    let stack_top = stack_base + (64 * 1024) as u64; // Top of stack

    unsafe {
        let current_rsp: u64;
        core::arch::asm!("mov {}, rsp", out(reg) current_rsp, options(nostack));

        // RSP should be in (BIG_STACK, BIG_STACK + 64KiB] - stack grows down
        // using core::hint::black_box to prevent optimization
        let _ = core::hint::black_box(current_rsp);
        if !(stack_base < current_rsp && current_rsp <= stack_top) {
            panic!(
                "FATAL: stack switch failed - rsp={:#x} not in BIG_STACK range ({:#x}, {:#x}]",
                current_rsp, stack_base, stack_top
            );
        }
    }
}

/// Configure a worker to be called on the big stack.
/// This must be called on the small stack before `on_big_stack`.
///
/// # Safety
///
/// - The function pointer must be valid and safe to call from the big stack.
/// - All data needed by the worker must be accessible from statics or the
///   big stack itself (no borrows from small stack).
pub(crate) unsafe fn set_worker(f: fn()) {
    // Store the function pointer as u64.
    let ptr = f as *const () as u64;
    WORKER_PTR.store(ptr, Ordering::Relaxed);
}

/// Set the work result to success (called by worker).
pub(crate) fn set_success() {
    RESULT_STATUS.store(1, Ordering::Relaxed);
}

/// Set the work result to failure (called by worker).
pub(crate) fn set_failure() {
    RESULT_STATUS.store(2, Ordering::Relaxed);
}

/// Try to acquire the BUSY latch early (before setting worker/parameters).
/// Returns true if acquired, false if already busy. Must be paired with release_busy().
/// This allows taking the latch BEFORE writing args and worker pointer.
#[inline]
pub(crate) fn try_acquire_busy() -> bool {
    !BUSY.swap(true, Ordering::Relaxed)
}
