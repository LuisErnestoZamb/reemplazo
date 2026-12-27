//! How long the machine may leave somebody waiting, in microseconds of an
//! emulated processor. The kernel measures (`kernel/src/latency.rs`) and the
//! lanes fail when it reports more, even once: their clocks count instructions,
//! so the emulator's own computer cannot cause it.

/// Interrupts off without a break: nothing at all runs meanwhile.
pub const IRQ_BOUND_US: u64 = 20_000;
/// A process is ready, and the scheduler is not asked for one.
pub const SCHED_BOUND_US: u64 = 120_000;
/// Nobody reads the pointer and the keyboard.
pub const INPUT_BOUND_US: u64 = 60_000;

/// A wait over its bound: how long, and what ran meanwhile.
#[derive(Clone, Copy, Debug)]
pub struct Breach<C> {
    pub us: u64,
    pub cause: C,
}
