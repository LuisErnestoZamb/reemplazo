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
//! - **Panic path**: a panic in the worker reaches `main.rs:997–1003` (print
//!   + `halt()`); `BUSY` is never released, but this is benign as the
//!   kernel is dead. The latch remains set until the next boot.
#![allow(clippy::doc_lazy_continuation)]

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

/// Reserved deep-work stack: 64 KiB in .bss. Only one consumer at a time,
/// enforced by the BUSY latch below (TLS upgrades are already serialized by
/// `tls_busy()`, but the latch makes the invariant local and fail-closed).
/// SAFETY: Accessed only under the BUSY latch (set before entry, cleared on
/// all non-panic paths). The stack is writable (hence `.bss`, not `.rodata`)
/// and zero-initialized.
///
/// NOTE: The `#[unsafe(no_mangle)]` is required because we reference BIG_STACK
/// by name in inline asm (RIP-relative addressing). Without it, the linker
/// would not export the symbol and asm couldn't reference it.
#[unsafe(no_mangle)]
static mut BIG_STACK: [u8; 64 * 1024] = [0; 64 * 1024];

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
/// Returns `Some(1)` on success, `Some(2)` if the worker reported failure,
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
/// - 16-byte alignment of new RSP is guaranteed by `and rax, -16` instruction,
///   which clears the low 4 bits of the computed stack top.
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
    // - BIG_STACK is 64 KiB, properly aligned via `and rax, -16`.
    // - The inline asm saves RSP, switches to BIG_STACK's top, calls worker,
    //   restores RSP using Intel syntax (as in most Rust inline asm).
    // - All caller-saved registers clobbered by the call are declared as outputs.
    //   Per SysV ABI, `call` clobbers: rax, rcx, rdx, rsi, rdi, r8–r11, and flags.
    // - r12 is callee-saved; we save it ourselves and restore it after the call.
    let mut _discard: u64 = 0;
    unsafe {
        core::arch::asm!(
            "mov r12, rsp",           // Save current stack pointer (callee-saved)
            "lea rax, [rip + BIG_STACK]",
            "add rax, 65536",         // rax = BIG_STACK + 64KiB = top of stack
            "and rax, -16",           // Align to 16 bytes
            "mov rsp, rax",           // SWITCH TO BIG STACK!
            "call {worker}",          // Call worker on big stack
            "mov rsp, r12",           // Restore original stack pointer
            worker = in(reg) worker,
            // No `nostack` - the block does push the return address and pop it.
            // No `preserves_flags` - SysV ABI makes flags volatile across a call.
            out("rax")  _discard,
            out("rcx")  _discard,
            out("rdx")  _discard,
            out("rsi")  _discard,  // Call-clobbered: was in(reg), needed for Option tag
            out("rdi")  _discard,
            out("r8")   _discard,
            out("r9")   _discard,
            out("r10")  _discard,
            out("r11")  _discard,
            out("r12")  _discard,   // Saved by us, restored from call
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
    // SAFETY: BIG_STACK is accessed only under the BUSY latch, which is held
    // by the caller (on_big_stack takes the latch before calling the worker).
    // Use &raw const to create a raw pointer to the mutable static.
    // &raw const is safe (doesn't require unsafe due to Rust 2024 edition rules).
    let stack_base = &raw const BIG_STACK as *const u8 as u64; // Bottom of stack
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
/// Returns true if acquired, false if already busy. Must be paired with
/// `BUSY.store(false, Ordering::Relaxed)` on the release path.
/// This allows taking the latch BEFORE writing args and worker pointer.
#[inline]
pub(crate) fn try_acquire_busy() -> bool {
    !BUSY.swap(true, Ordering::Relaxed)
}
