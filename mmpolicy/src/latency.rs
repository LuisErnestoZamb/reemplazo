//! How long the machine may leave somebody waiting, in microseconds of an
//! emulated processor. The kernel measures (`kernel/src/latency.rs`) and the
//! lanes fail when it reports more.

/// Interrupts off without a break: nothing at all runs meanwhile.
pub const IRQ_BOUND_US: u64 = 20_000;
/// A process is ready, and the scheduler is not asked for one.
pub const SCHED_BOUND_US: u64 = 120_000;
/// Nobody reads the pointer and the keyboard.
pub const INPUT_BOUND_US: u64 = 60_000;

/// The emulator's own computer stops it now and then, up to 150 ms seen. With
/// interrupts off the machine cannot tell that from a wait of its own, so this
/// many waits over a bound pass in one boot ...
pub const STALLS: u64 = 3;
/// ... if none was longer than this.
pub const STALL_US: u64 = 250_000;

/// May one kind of wait have been over its bound `times` times, the longest
/// `worst_us`? What a program or a person can cause again and again is more
/// than [`STALLS`], and a device that does not answer more than [`STALL_US`].
#[must_use]
pub fn may_be_the_host(times: u64, worst_us: u64) -> bool {
    times <= STALLS && worst_us <= STALL_US
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_few_short_stalls_are_the_hosts() {
        assert!(may_be_the_host(1, INPUT_BOUND_US + 1));
        assert!(may_be_the_host(STALLS, STALL_US));
        assert!(!may_be_the_host(STALLS + 1, IRQ_BOUND_US + 1));
        assert!(!may_be_the_host(1, STALL_US + 1));
        // The waits of issue #65: a sleeping program, a network without a lease.
        assert!(!may_be_the_host(1, 10_000_000));
    }
}
