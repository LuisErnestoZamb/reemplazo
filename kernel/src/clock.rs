//! Monotonic time for the network stack: milliseconds derived from
//! the PIT tick counter.
//!
//! smoltcp reads this on every `Interface::poll` for its timers (TCP
//! retransmission ≥1 s, DHCP/DNS seconds, neighbor lifetimes seconds,
//! delayed-ACK 10 ms — which may fire one tick late at 100 Hz,
//! harmless). The clock therefore only needs to be *monotonic and
//! advancing*, which the 100 Hz PIT provides — and only while IRQ0 is
//! armed, i.e. [`crate::main`]'s `arm_interrupts` must run before the
//! network chain (it does; `INT_OK` proof stays late).

use core::sync::atomic::{AtomicU64, Ordering};

use crate::pit;
use crate::port::{inb, outb};
use smoltcp::time::Instant;

/// The stack's idea of "now". `Instant` is an i64 of microseconds;
/// we have10 ms ticks, so whole milliseconds is all we can claim.
pub fn now() -> Instant {
    Instant::from_millis(now_ms() as i64)
}

/// Whole milliseconds since boot — operation deadlines (DHCP/DNS/TCP
/// waits) use this instead of the old spin-count budgets.
pub fn now_ms() -> u64 {
    pit::ticks() * 1000 / pit::HZ
}

/// Nanoseconds since boot in nanosecond units, with the PIT's 10 ms
/// resolution. `clock_monotonic` (42) and `clock_sleep` (44) share this base,
/// so a sleep deadline and a monotonic reading use the same units and epoch.
///
/// Saturating conversion keeps the signed ABI value non-negative and prevents
/// it from wrapping into the past at either integer boundary.
pub fn now_ns() -> i64 {
    (pit::ticks().saturating_mul(10_000_000)).min(i64::MAX as u64) as i64
}

/// Counts of the TSC in a microsecond. Until [`calibrate`], and if it cannot
/// measure, more than any processor has: a deadline is then late, never early.
static COUNTS_PER_US: AtomicU64 = AtomicU64::new(FASTEST);
const FASTEST: u64 = 6_000;

/// The processor's time-stamp counter. It goes on with interrupts off. It may
/// stand still in a deep sleep, so it measures work and polling, not naps.
pub fn counter() -> u64 {
    // SAFETY: `rdtsc` exists on every x86-64 and only reads a counter; CR4.TSD
    // does not matter in ring 0.
    unsafe { core::arch::x86_64::_rdtsc() }
}

pub fn counts_to_us(counts: u64) -> u64 {
    counts / COUNTS_PER_US.load(Ordering::Relaxed)
}

pub fn us_to_counts(us: u64) -> u64 {
    us.saturating_mul(COUNTS_PER_US.load(Ordering::Relaxed))
}

/// Measure the counter against the PIT's channel 2, which needs no interrupt.
/// The best of three: whatever disturbs a measurement makes it longer.
pub fn calibrate() {
    const PERIOD: u16 = 11_932; // 10 ms at 1.193182 MHz
    const PERIOD_US: u64 = 10_000;
    /// Ten periods of the fastest counter: enough for any, and an end if the
    /// timer never answers.
    const LIMIT: u64 = 10 * PERIOD_US * FASTEST;
    /// The end if the counter does not move either.
    const POLLS: u32 = 50_000_000;
    let mut best = u64::MAX;
    for _ in 0..3 {
        // SAFETY: the PC's fixed ports of the timer (0x42, 0x43) and of its
        // gate (0x61). Channel 2 only drives the speaker, which bit 1 keeps
        // off; the tick is channel 0 and is not touched.
        let done = unsafe {
            let gate = inb(0x61) & !0x03;
            outb(0x61, gate);
            outb(0x43, 0xB0); // channel 2, both bytes, mode 0: one shot
            outb(0x42, PERIOD as u8);
            outb(0x42, (PERIOD >> 8) as u8);
            outb(0x61, gate | 0x01);
            let start = counter();
            let mut counts = 0;
            let done = (0..POLLS)
                .map_while(|_| {
                    let done = inb(0x61) & 0x20 != 0;
                    counts = counter().wrapping_sub(start);
                    (counts < LIMIT).then_some(done)
                })
                .any(|done| done);
            outb(0x61, gate);
            done.then_some(counts)
        };
        if let Some(counts) = done {
            best = best.min(counts);
        }
    }
    let rate = best / PERIOD_US;
    if best != u64::MAX && (100..=FASTEST).contains(&rate) {
        COUNTS_PER_US.store(rate, Ordering::Relaxed);
        serial_println!("clock: the TSC counts {rate} MHz");
    } else {
        serial_println!("clock: the TSC could not be measured, deadlines will be late");
    }
}
