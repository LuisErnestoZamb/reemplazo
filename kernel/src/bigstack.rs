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
//! - **Overflow guard**: the base of the stack carries a canary, written on
//!   entry and checked after the switch back; a smash is a loud `FATAL` +
//!   halt (the same fail-closed idea as the boot stack's guard gap).
//! - Interrupt safety: a syscall caller enters with IF=0, but its worker may
//!   enable interrupts (ABI 80 does), and the boot-side SSH caller may have
//!   IF=1. Only IRQ0 is unmasked, it does not reschedule a ring-0 frame, and
//!   BUSY still excludes every other bigstack consumer.
//! - **Panic path**: a panic in the worker reaches `main.rs:997–1003` (print
//!   + `halt()`); `BUSY` is never released, but this is benign as the
//!   kernel is dead. The latch remains set until the next boot.
#![allow(clippy::doc_lazy_continuation)]

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

/// Size of the deep-work stack. The inline asm below hardcodes `65536`; the
/// const assert right after the array ties the two together.
const STACK_LEN: usize = 64 * 1024;

/// Reserved deep-work stack: 64 KiB in .bss. Only one consumer at a time,
/// enforced by the BUSY latch below (whoever has the network is alone already,
/// but the latch makes the invariant local and fail-closed).
/// SAFETY: Accessed only under the BUSY latch (set before entry, cleared on
/// all non-panic paths). The stack is writable (hence `.bss`, not `.rodata`)
/// and zero-initialized.
///
/// NOTE: The `#[unsafe(no_mangle)]` is required because we reference BIG_STACK
/// by name in inline asm (RIP-relative addressing). Without it, the linker
/// would not export the symbol and asm couldn't reference it.
#[unsafe(no_mangle)]
static mut BIG_STACK: [u8; STACK_LEN] = [0; STACK_LEN];
const _: () = assert!(STACK_LEN == 65536, "the asm below adds 65536");

/// Guard canary at the very base (lowest address) of BIG_STACK: written on
/// entry, checked after the switch back. A stack overflow grows downwards
/// past the base into the neighbouring `.bss`; in some links that neighbour
/// is `install::payloads::KERNEL_COPY` (the installer's captured kernel
/// image), so a silent overflow would corrupt the payload. A mismatch is a
/// loud `FATAL: bigstack overflow` + halt (fail-closed), mirroring the boot
/// stack's guard gap (`entry.S` / `main.rs::guard`).
const CANARY: [u8; 8] = *b"BSTKCNRY";

/// Fill byte for the depth probe: everything above the canary is painted
/// before the switch and scanned after it, so the deepest touched byte (and
/// hence the peak stack use of this call) is visible as a diagnostic.
const PAINT: u8 = 0xCD;

/// High-water mark of the depth probe across calls (bytes used). The canary
/// is the safety gate; this is only telemetry for sizing the 64 KiB stack.
static DEEPEST_USED: AtomicU64 = AtomicU64::new(0);

// --- guarded `.bss` neighbours -------------------------------------------
//
// BIG_STACK shares `.bss` with other kernel statics. In the production link
// the installer's captured kernel image (`install::payloads::KERNEL_COPY`,
// 4 MiB) ends exactly where BIG_STACK starts, so an overflow past the canary
// would silently corrupt the bytes the installer writes. A consumer
// registers such a range once it is immutable; every switch-back re-reads it
// and compares against the registration-time hash (fail-closed).

/// The one registered range (start, length, FNV-1a hash) and its state:
/// 0 = unregistered, 1 = armed.
static GUARDED_START: AtomicU64 = AtomicU64::new(0);
static GUARDED_LEN: AtomicU64 = AtomicU64::new(0);
static GUARDED_HASH: AtomicU64 = AtomicU64::new(0);
static GUARDED_STATE: AtomicU8 = AtomicU8::new(0);

/// FNV-1a 64-bit constants (cheap, dependency-free range hash).
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline(never)] // a row of the stack budget gate
fn hash_range(start: *const u8, len: usize) -> u64 {
    let mut hash = FNV_OFFSET;
    for offset in 0..len {
        if offset % (64 * 1024) == 0 {
            // Megabytes, in a system call: the timer and the other programs
            // get their turn.
            crate::power::window();
            crate::userland::turn::share();
        }
        // SAFETY: the range registered by `guard_range` is readable and
        // immutable for the rest of the boot (single core). Volatile so the
        // compiler cannot cache it across two checks.
        let byte = unsafe { start.add(offset).read_volatile() };
        hash = (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Register an immutable range that must survive every bigstack use.
/// Called once, after the range is final and before its consumer runs.
pub(crate) fn guard_range(start: *const u8, len: usize) {
    GUARDED_START.store(start as u64, Ordering::Relaxed);
    GUARDED_LEN.store(len as u64, Ordering::Relaxed);
    GUARDED_HASH.store(hash_range(start, len), Ordering::Relaxed);
    GUARDED_STATE.store(1, Ordering::Release);
}

/// Re-read the registered range and compare it with the registration-time
/// hash. A mismatch is `FATAL` + halt. Returns `false` when nothing was
/// registered (the common boot) and `true` when the range is intact.
pub(crate) fn guarded_range_intact() -> bool {
    if GUARDED_STATE.load(Ordering::Acquire) == 0 {
        return false;
    }
    let start = GUARDED_START.load(Ordering::Relaxed) as *const u8;
    let len = GUARDED_LEN.load(Ordering::Relaxed) as usize;
    let expected = GUARDED_HASH.load(Ordering::Relaxed);
    let got = hash_range(start, len);
    if got != expected {
        // Direct UART, like the canary: the corrupted range may be what a
        // normal print path depends on.
        let mut port = crate::serial::SerialPort::COM1;
        use core::fmt::Write as _;
        let _ = writeln!(
            port,
            "FATAL: bigstack neighbour corrupted: {:#018x} != {:#018x}",
            got, expected
        );
        crate::halt();
    }
    true
}

/// Latch ensuring exclusive access to BIG_STACK.
/// True when a switch is in progress or has completed (the stack is "busy").
/// Its users have the network already, one at a time, so this is a fail-closed
/// invariant that catches any unexpected reuse.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Result indicator: 0 = not ready, 1 = success, 2 = failure.
static RESULT_STATUS: AtomicU8 = AtomicU8::new(0);

/// Worker function pointer set by caller before invoking `run_work`.
/// The worker reads this and calls it on the big stack.
static WORKER_PTR: AtomicU64 = AtomicU64::new(0);

/// Lowest byte of BIG_STACK (the end a stack overflow reaches first).
fn stack_base() -> *mut u8 {
    // &raw avoids creating a reference to the mutable static.
    core::ptr::addr_of_mut!(BIG_STACK).cast::<u8>()
}

/// Arm the guard and the depth paint: canary at the base, paint above it.
/// Runs on the small stack, under the BUSY latch, before the switch.
fn arm() {
    // SAFETY: the BUSY latch is held (one bigstack user at a time) and the
    // machine is single-core. IRQ0 never calls this module and cannot reschedule
    // a ring-0 frame. Every write stays inside BIG_STACK.
    unsafe {
        let base = stack_base();
        for (offset, byte) in CANARY.iter().enumerate() {
            base.add(offset).write_volatile(*byte);
        }
        core::ptr::write_bytes(base.add(CANARY.len()), PAINT, STACK_LEN - CANARY.len());
    }
}

/// Check the canary and report the depth probe. Runs after the switch back,
/// while the BUSY latch is still held (RSP is on the small stack again).
fn check() {
    let base = stack_base();
    let mut intact = true;
    // SAFETY: the worker returned, so no one else is using BIG_STACK, and
    // the BUSY latch is still held. Read-only over the static.
    unsafe {
        for (offset, expected) in CANARY.iter().enumerate() {
            intact &= base.add(offset).read_volatile() == *expected;
        }
    }
    if !intact {
        // Direct UART, mirroring `guard::check`: a normal print path could
        // depend on the very memory the overflow corrupted.
        let mut port = crate::serial::SerialPort::COM1;
        use core::fmt::Write as _;
        let _ = writeln!(port, "FATAL: bigstack overflow (canary smashed)");
        crate::halt();
    }
    // Depth probe: the lowest byte above the canary the worker did not
    // leave painted. Diagnostic only (a worker that writes the paint value
    // at its deepest address can under-report); the canary is the gate.
    let mut deepest = STACK_LEN;
    // SAFETY: as above, read-only over BIG_STACK.
    unsafe {
        for offset in CANARY.len()..STACK_LEN {
            if base.add(offset).read_volatile() != PAINT {
                deepest = offset;
                break;
            }
        }
    }
    let used = STACK_LEN - deepest;
    let peak = DEEPEST_USED
        .fetch_max(used as u64, Ordering::Relaxed)
        .max(used as u64);
    // Re-read any registered neighbour (the installer's kernel image in
    // `install::payloads`): a bigstack overflow is the known way it could
    // have been corrupted. `KERNEL_COPY_OK` is printed by that consumer.
    let neighbour = guarded_range_intact();
    serial_println!(
        "bigstack: used {} B of {} (peak {}){}",
        used,
        STACK_LEN,
        peak,
        if neighbour { ", neighbour ok" } else { "" }
    );
}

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
/// A syscall caller enters through the DPL3 interrupt gate with IF=0. A boot
/// caller, or a worker that enables interrupts (ABI 80), may have IF=1: IRQ0 can then nest on the big stack, but only
/// IRQ0 is unmasked and `pit::on_tick` refuses to reschedule a ring-0 frame.
/// No interrupt handler calls `on_big_stack`, and BUSY refuses nested consumers.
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

    // Others may run during the work and the check after it. Whoever wants this
    // stack wants the network's first, and waits for that.
    crate::netstack::hold(true);
    let status = switch();
    crate::netstack::hold(false);
    status
}

/// [`on_big_stack`], with the network stack held.
fn switch() -> Option<u8> {
    // Reset result status.
    RESULT_STATUS.store(0, Ordering::Relaxed);

    // Get the worker function pointer.
    let worker_ptr = WORKER_PTR.load(Ordering::Relaxed);
    if worker_ptr == 0 {
        // No worker set - this is an error. Release the latch.
        BUSY.store(false, Ordering::Release);
        return None;
    }
    let worker: fn() = unsafe { core::mem::transmute::<u64, fn()>(worker_ptr) };

    // SAFETY:
    // - Caller is non-preemptible in ring 0: IF=0, or IF=1 (boot, or the ABI-80
    //   worker) with only IRQ0 unmasked and its ring-0 rescheduling gate refusing a switch.
    // - Caller has taken BUSY latch, preventing concurrent use.
    // - BIG_STACK is 64 KiB, properly aligned via `and rax, -16`.
    // - The inline asm saves RSP, switches to BIG_STACK's top, calls worker,
    //   restores RSP using Intel syntax (as in most Rust inline asm).
    // - All caller-saved registers clobbered by the call are declared as outputs.
    //   Per SysV ABI, `call` clobbers: rax, rcx, rdx, rsi, rdi, r8–r11, and flags.
    // - r12 is callee-saved; we save it ourselves and restore it after the call.
    // Arm the overflow guard and paint the stack for the depth probe before
    // the first deep use; both are verified by `check()` after the switch back.
    arm();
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

    // Read the result status, verify the guard while the latch is still
    // held, then release it.
    let status = RESULT_STATUS.load(Ordering::Relaxed);
    check();
    BUSY.store(false, Ordering::Release);
    Some(status)
}

/// Verify we're running on the big stack. This is a runtime safety check
/// that should be called early in any worker function.
#[inline]
pub(crate) fn verify_bigstack_sp() {
    // SAFETY: BIG_STACK is accessed only under the BUSY latch, which the
    // caller acquired before on_big_stack invoked this worker.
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
/// Returns true if acquired, false if already busy. Successful acquisition
/// pairs with the previous owner's Release store and publishes subsequent arg
/// writes to the next owner through our own Release store on the release path.
/// This allows taking the latch BEFORE writing args and worker pointer.
#[inline]
pub(crate) fn try_acquire_busy() -> bool {
    !BUSY.swap(true, Ordering::Acquire)
}

/// Give up a latch from [`try_acquire_busy`] without [`on_big_stack`].
#[inline]
pub(crate) fn release_busy() {
    BUSY.store(false, Ordering::Release);
}
