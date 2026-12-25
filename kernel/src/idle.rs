//! Idle accounting and the periodic boot-ring report (D-53, made honest by
//! D-54).
//!
//! The D-53 fan finding is a **measured** CPU-duty problem: with a live
//! trackpad the tab shell never leaves the poll path long enough to park. The
//! operator's photograph is the acceptance gate and the machine has no serial
//! port, so the fix must be visible **on screen**: one line in the mirrored
//! text console (the "boot ring", rows `0..fb::console_band_rows()`) carries
//! the rolling idle percentage and the driver-boundary frame counters.
//!
//! # Why a per-tick parked latch, not a park count
//!
//! The D-53 meter counted **park calls**. A busy-spinning loop that never
//! parks still reports a number (and a loop that calls `yield` but never
//! `hlt` reports 100 %), so the operator's `idle: 100%` with the fan at full
//! could not distinguish "the CPU sleeps" from "the CPU spins" (D-54's
//! honesty gap).
//!
//! The honest unit is the **tick**: the only preemptible wakeup is IRQ0 at
//! 100 Hz. A park site sets a one-bit latch immediately before `hlt`; the
//! IRQ0 handler consumes that latch and counts the tick as parked. So
//! `parked_ticks / ticks` is the fraction of ticks whose wakeup found the CPU
//! asleep — the same quantity a duty-cycle meter reports. A busy-spin window
//! sets no latch and reads 0 %.
//!
//! # Why no new syscall
//!
//! The slice's ABI ceiling is `0..=41`; the metric therefore lives in the
//! kernel and is drawn into the ring-3 console the shell already owns (the
//! framebuffer mirror), exactly where `TABSHELL_*` markers already appear.
//! The ring-3 shell needs no read path: the operator reads the screen and the
//! lane reads the serial mirror of the same line.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// One-bit per-tick latch: set by a park site immediately before `hlt`,
/// consumed by the IRQ0 handler on the tick that wakes the CPU.
static PARKED_LATCH: AtomicBool = AtomicBool::new(false);
/// Ticks whose wakeup found the latch set (the CPU slept through the tick).
static PARKED_TICKS: AtomicU64 = AtomicU64::new(0);
/// PIT tick at the previous report (the window's left edge).
static LAST_TICKS: AtomicU64 = AtomicU64::new(0);
/// `PARKED_TICKS` at the previous report.
static LAST_PARKED_TICKS: AtomicU64 = AtomicU64::new(0);
/// `clock::now_ms()` of the previous report (the cadence gate).
static LAST_REPORT_MS: AtomicU64 = AtomicU64::new(0);
/// Second counter-free report guard: the line is printed at most once per
/// window even if two callers race inside one tick (single core, so this can
/// only happen through a nested syscall path; the guard keeps the ring calm).
static REPORTING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Arm the latch: the caller is about to `hlt`. Called from the (only) two
/// sleep sites in `power`: the syscall park and the kernel-mode idle step.
///
/// The latch is a **bit**, not a counter: two parks inside one tick are one
/// parked tick, which is exactly the 100 Hz resolution the meter claims.
pub(crate) fn note_park() {
    PARKED_LATCH.store(true, Ordering::Relaxed);
}

/// Consume the latch for the tick that is firing (IRQ0, `pit::tick`).
///
/// Runs in the interrupt handler with interrupts masked on the single core, so
/// the `swap` cannot race a park site. A tick whose wakeup did not come from a
/// park leaves the latch clear and counts nothing.
///
/// This is also the mini-governor's sampling point: a parked tick (the CPU
/// slept) advances the decay counter toward the low P-state, a busy tick
/// (real work — e.g. user input or a network packet burst kept the CPU
/// awake) raises to max and resets the decay budget (D-54 governor).
pub(crate) fn on_pit_tick() {
    let parked = PARKED_LATCH.swap(false, Ordering::Relaxed);
    if parked {
        PARKED_TICKS.fetch_add(1, Ordering::Relaxed);
    }
    // Drive the P-state governor from the same honest parked/busy signal.
    // `busy` = the CPU was not parked during this tick.
    crate::pstate::on_tick(!parked);
}

/// Sample the idle window now: `(percent, tx, rx, err)`.
///
/// Consumes the since-last-report counters, so exactly ONE reporter may call
/// it per window: the fixed status bar when it is enabled, the scrolling
/// line otherwise (D-54).
pub(crate) fn window() -> (u8, u64, u64, u64) {
    let ticks = crate::pit::ticks();
    let parked_ticks = PARKED_TICKS.load(Ordering::Relaxed);
    let previous_ticks = LAST_TICKS.swap(ticks, Ordering::Relaxed);
    let previous_parked = LAST_PARKED_TICKS.swap(parked_ticks, Ordering::Relaxed);
    let percent = mmpolicy::idle_window(previous_parked, parked_ticks, previous_ticks, ticks);
    let (tx, rx, err) = crate::netstack::frame_counters();
    (percent, tx, rx, err)
}

/// Print the periodic `idle: NN% net: tx=.. rx=.. err=..` line when the window
/// elapsed. Safe to call on every poll pass: the fast path is one atomic load
/// and one clock read.
///
/// D-54: when the fixed status bar is live it owns the report (the timer
/// path draws it), so this scrolling line stands down instead of consuming
/// the same window.
pub(crate) fn report_due_now() {
    if crate::status_bar::enabled() {
        return;
    }
    let now = crate::clock::now_ms();
    let last = LAST_REPORT_MS.load(Ordering::Relaxed);
    let due = mmpolicy::report_due(last, now, mmpolicy::IDLE_REPORT_PERIOD_MS);
    crate::latency::report(due);
    if !due {
        return;
    }
    if REPORTING.swap(true, Ordering::Relaxed) {
        return;
    }
    LAST_REPORT_MS.store(now, Ordering::Relaxed);
    let (percent, tx, rx, err) = window();
    // ONE line: the ring's 50-row band must keep the boot markers visible on a
    // photograph. 12 lines/minute leaves ~4 minutes of history on the panel.
    if crate::fb::mirroring() {
        serial_println!("idle: {percent}% net: tx={tx} rx={rx} err={err}");
    } else {
        // Nobody sees the text screen, and a line there would scroll away the
        // cells the desktop drew: it only redraws when something changes.
        let mut port = crate::serial::SerialPort::COM1;
        let _ = core::fmt::Write::write_fmt(
            &mut port,
            format_args!("idle: {percent}% net: tx={tx} rx={rx} err={err}\n"),
        );
    }
    REPORTING.store(false, Ordering::Relaxed);
}
