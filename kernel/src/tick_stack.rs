//! A stack of its own for the work of the timer tick.
//!
//! The tick arrives on whatever stack was in use, often a system call's that
//! is already deep. Reading the devices and stepping the network from there
//! would add to every chain that the stack budget measures.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

const LEN: usize = 32 * 1024;
const CANARY: u64 = 0x4B54_4943_4B43_4E52;

#[repr(C, align(16))]
struct Stack(UnsafeCell<[u64; LEN / 8]>);

// SAFETY: used only by `run`, on the one processor with interrupts off, and
// `ACTIVE` refuses a second user.
unsafe impl Sync for Stack {}

static STACK: Stack = Stack(UnsafeCell::new([0; LEN / 8]));
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Is this code running for the timer tick? It must not wait, and must not
/// touch what a system call may be in the middle of using: the disk.
pub(crate) fn active() -> bool {
    ACTIVE.load(Relaxed)
}

/// Run `work` there. In an interrupt handler or a system call: interrupts are off
/// and stay off.
pub(crate) fn run(work: extern "C" fn()) {
    if crate::power::interrupts_enabled() || ACTIVE.swap(true, Relaxed) {
        serial_println!("FATAL: the timer's stack is already in use");
        crate::halt();
    }
    let base = STACK.0.get().cast::<u64>();
    // SAFETY: the stack's lowest word, and nobody else uses the stack.
    unsafe { base.write_volatile(CANARY) };
    // SAFETY: the new stack pointer is the end of a static that `ACTIVE` keeps
    // to this call, aligned to 16 as the ABI wants before a `call`. Interrupts
    // are off, so nothing else runs until `rsp` is back; `r12` survives the
    // call because the ABI makes `work` preserve it.
    unsafe {
        core::arch::asm!(
            "mov r12, rsp",
            "mov rsp, {top}",
            "call {work}",
            "mov rsp, r12",
            top = in(reg) base.add(LEN / 8),
            work = in(reg) work,
            out("r12") _,
            clobber_abi("C"),
        );
    }
    // SAFETY: as above.
    if unsafe { base.read_volatile() } != CANARY {
        serial_println!("FATAL: the timer's stack overflowed");
        crate::halt();
    }
    ACTIVE.store(false, Relaxed);
}
