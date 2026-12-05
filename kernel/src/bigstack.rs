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
    // If busied, refuse (fail-closed). No need for atomic; IF=0 in the syscall gate.
    if BUSY.swap(true, Ordering::Relaxed) {
        return None;
    }

    // Reset result status.
    RESULT_STATUS.store(0, Ordering::Relaxed);

    // Get the worker function pointer.
    let worker_ptr = WORKER_PTR.load(Ordering::Relaxed);
    if worker_ptr == 0 {
        // No worker set - this is an error.
        BUSY.store(false, Ordering::Relaxed);
        return None;
    }
    let worker: fn() = unsafe { core::mem::transmute::<u64, fn()>(worker_ptr) };

    // SAFETY:
    // - Caller holds IF=0 (syscall from interrupt gate).
    // - BUSY is set (atomically), preventing concurrent use.
    // - BIG_STACK is 64 KiB, properly aligned (64 * 1024 = 65536 = 16 * 4096).
    // - The inline asm saves RSP, switches to BIG_STACK's top, calls worker,
    //   restores RSP using Intel syntax (as in most Rust inline asm).
    let mut _discard: u64 = 0;
    unsafe {
        core::arch::asm!(
            "mov r12, rsp",
            "lea rax, [rip + BIG_STACK]",
            "add rax, 65536",
            "and rax, -16",
            "call {worker}",
            "mov rsp, r12",
            worker = in(reg) worker,
            options(nostack, preserves_flags),
            out("rax") _discard,
        );
    }

    // Read the result status.
    let status = RESULT_STATUS.load(Ordering::Relaxed);
    BUSY.store(false, Ordering::Relaxed);
    Some(status)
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
