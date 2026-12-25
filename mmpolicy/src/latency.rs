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
/// many waits of one kind over its bound may pass in one boot ...
pub const STALLS: usize = 3;
/// ... if none was longer than this.
pub const STALL_US: u64 = 250_000;

/// A wait over its bound: how long, and what ran meanwhile.
#[derive(Clone, Copy, Debug)]
pub struct Breach<C> {
    pub us: u64,
    pub cause: C,
}

/// May all the `breaches` of one kind in one boot be the emulator's computer?
///
/// `host_us` is the longest it stopped the machine in that boot while
/// interrupts were on, where the machine can tell: a computer that never did
/// that for so long does not explain a breach. Neither does one that would
/// have to stop twice in the same work: that work is what takes long.
#[must_use]
pub fn may_be_the_host<C: PartialEq>(breaches: &[Breach<C>], host_us: u64) -> bool {
    breaches.len() <= STALLS
        && breaches.iter().enumerate().all(|(i, breach)| {
            breach.us <= STALL_US
                && breach.us <= host_us
                && breaches[..i]
                    .iter()
                    .all(|other| other.cause != breach.cause)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn breach(us: u64, cause: &str) -> Breach<&str> {
        Breach { us, cause }
    }

    #[test]
    fn a_few_waits_pass_when_the_host_stopped_for_as_long() {
        assert!(may_be_the_host::<&str>(&[], 0));
        let three = [breach(STALL_US, "38"), breach(1, "39"), breach(2, "user")];
        assert!(may_be_the_host(&three, STALL_US));
    }

    #[test]
    fn a_wait_longer_than_the_hosts_own_is_ours() {
        assert!(may_be_the_host(&[breach(49_486, "39")], 49_486));
        assert!(!may_be_the_host(&[breach(49_486, "39")], 49_485));
        assert!(!may_be_the_host(
            &[breach(10, "38"), breach(49_486, "39")],
            22_083
        ));
    }

    #[test]
    fn the_same_cause_twice_is_ours() {
        assert!(!may_be_the_host(
            &[breach(21_066, "39"), breach(1, "38"), breach(49_486, "39")],
            107_068
        ));
    }

    #[test]
    fn more_than_a_few_are_ours() {
        let four = [1, 2, 3, 4].map(|cause| Breach { us: 1, cause });
        assert!(may_be_the_host(&four[..STALLS], STALL_US));
        assert!(!may_be_the_host(&four, STALL_US));
    }

    #[test]
    fn a_long_one_is_ours_however_slow_the_host_is() {
        assert!(!may_be_the_host(&[breach(STALL_US + 1, "38")], u64::MAX));
        // The waits of issue #65: a sleeping program, a network without a lease.
        assert!(!may_be_the_host(&[breach(10_000_000, "44")], u64::MAX));
    }
}
