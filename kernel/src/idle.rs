//! Idle accounting and the periodic boot-ring report (D-53).
//!
//! The D-53 fan finding is a **measured** CPU-duty problem: with a live
//! trackpad the tab shell never leaves the poll path long enough to park. The
//! operator's photograph is the acceptance gate and the machine has no serial
//! port, so the fix must be visible **on screen**: one line in the mirrored
//! text console (the "boot ring", rows `0..fb::console_band_rows()`) carries
//! the rolling idle percentage and the driver-boundary frame counters.
//!
//! # Why parks, not a timer
//!
//! The only preemptible wakeup is IRQ0 at 100 Hz, so one park (`sti; hlt;
//! cli`) spends at most one PIT tick. `parked / ticks` over a window is the
//! fraction of ticks the CPU slept through — the same quantity a duty-cycle
//! meter would report, derived from the real park sites instead of an
//! estimate. Kernel-mode sleeps count too: they park the same core.
//!
//! # Why no new syscall
//!
//! The slice's ABI ceiling is `0..=41`; the metric therefore lives in the
//! kernel and is drawn into the ring-3 console the shell already owns (the
//! framebuffer mirror), exactly where `TABSHELL_*` markers already appear.
//! The ring-3 shell needs no read path: the operator reads the screen and the
//! lane reads the serial mirror of the same line.

use core::sync::atomic::{AtomicU64, Ordering};

/// Parks entered since boot (one per `hlt` sleep).
static PARKS: AtomicU64 = AtomicU64::new(0);
/// PIT tick at the previous report (the window's left edge).
static LAST_TICKS: AtomicU64 = AtomicU64::new(0);
/// `PARKS` at the previous report.
static LAST_PARKS: AtomicU64 = AtomicU64::new(0);
/// `clock::now_ms()` of the previous report (the cadence gate).
static LAST_REPORT_MS: AtomicU64 = AtomicU64::new(0);
/// Second counter-free report guard: the line is printed at most once per
/// window even if two callers race inside one tick (single core, so this can
/// only happen through a nested syscall path; the guard keeps the ring calm).
static REPORTING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Count one park. Called from the (only) two sleep sites in `power`: the
/// syscall park and the kernel-mode idle step.
pub(crate) fn note_park() {
    PARKS.fetch_add(1, Ordering::Relaxed);
}

/// Print the periodic `idle: NN% net: tx=.. rx=.. err=..` line when the window
/// elapsed. Safe to call on every poll pass: the fast path is one atomic load
/// and one clock read.
pub(crate) fn report_due_now() {
    let now = crate::clock::now_ms();
    let last = LAST_REPORT_MS.load(Ordering::Relaxed);
    if !mmpolicy::report_due(last, now, mmpolicy::IDLE_REPORT_PERIOD_MS) {
        return;
    }
    if REPORTING.swap(true, Ordering::Relaxed) {
        return;
    }
    LAST_REPORT_MS.store(now, Ordering::Relaxed);
    let ticks = crate::pit::ticks();
    let parks = PARKS.load(Ordering::Relaxed);
    let previous_ticks = LAST_TICKS.swap(ticks, Ordering::Relaxed);
    let previous_parks = LAST_PARKS.swap(parks, Ordering::Relaxed);
    let percent = mmpolicy::idle_percent(
        parks.saturating_sub(previous_parks),
        ticks.saturating_sub(previous_ticks),
    );
    let (tx, rx, err) = crate::netstack::frame_counters();
    // ONE line: the ring's 50-row band must keep the boot markers visible on a
    // photograph. 12 lines/minute leaves ~4 minutes of history on the panel.
    serial_println!("idle: {percent}% net: tx={tx} rx={rx} err={err}");
    REPORTING.store(false, Ordering::Relaxed);
}
