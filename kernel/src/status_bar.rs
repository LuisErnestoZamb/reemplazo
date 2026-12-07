//! The fixed status bar (D-54): ONE screen row, overwritten in place.
//!
//! The operator's boot-#5 photograph proved the scrolling `idle:`/`net:` line
//! was useless exactly when it mattered: a parked shell starves every
//! yield-side reporter, so the ring froze for 10+ minutes. The bar follows the
//! slice's amendment rule: **the yield path adds state, the timer path prints
//! it**. `services::tick_timer` (IRQ0) draws this bar after its bounded
//! network step, and the row is the mirrored console band's last row, which
//! `vga::reserve_last_row` takes out of the scrolling region: a redraw
//! replaces cells, it never scrolls.
//!
//! The line is
//!
//! `idle: NN%  net: tx=T rx=R err=E  dhcp: pending|OK|TIMEOUT  sshd: up  temp: NC fan: Nrpm`
//!
//! `idle:` is the parked-tick window (`idle::window`), `net:` the driver frame
//! counters, `dhcp:` the lazy attempt's outcome (`netstack`), `sshd:` whether
//! the listener was armed, and `temp:`/`fan:` the thermal telemetry
//! (`thermal::sample`; `--` when the DTS or the Apple SMC did not answer).
//! The same text goes to the UART (the lane's channel): `vga::status_row`
//! writes the screen only, so the serial copy is explicit and never passes
//! through the scrolling console.
//!
//! Cadence: one redraw per `mmpolicy::STATUS_BAR_PERIOD_TICKS` (5 s, the idle
//! window), plus an immediate redraw when the DHCP/sshd state changes so the
//! lease shows up as soon as it lands. Everything here is bounded, lock-free
//! and fail-soft.

use crate::netstack::Stack;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The bar is live (the tab-shell services were armed with a NIC).
static ENABLED: AtomicBool = AtomicBool::new(false);
/// The sshd listener was armed (mirrors `sshd::listen`'s outcome).
static SSHD_UP: AtomicBool = AtomicBool::new(false);
/// PIT tick of the previous redraw.
static LAST_DRAW_TICK: AtomicU64 = AtomicU64::new(0);
/// Packed state of the previous redraw (DHCP state + address + sshd), so a
/// change draws immediately instead of waiting for the cadence. `u64::MAX`
/// is not a value [`pack`] can produce, so the first tick always draws.
static LAST_STATE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Enable the bar: reserve the console's last row and let the timer draw.
/// Called once from `services::arm`, before ring 3 starts.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
    crate::vga::reserve_last_row();
}

/// Is the bar live? `idle::report_due_now` stands down while it is (the bar
/// owns the report).
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Record whether the sshd listener was armed (the `sshd:` field).
pub fn note_sshd(up: bool) {
    SSHD_UP.store(up, Ordering::Relaxed);
}

/// Pack the DHCP outcome, its address and the sshd flag into one word.
fn pack(dhcp_state: u8, dhcp_address: [u8; 4], sshd_up: bool) -> u64 {
    let address = u64::from(u32::from_be_bytes(dhcp_address));
    (u64::from(dhcp_state) << 40) | (address << 8) | u64::from(sshd_up)
}

/// The timer path's bar step (D-54 amendment): called from
/// `services::tick_timer` after the bounded network step, on every IRQ0
/// tick. Draws when the idle window elapsed or when the DHCP/sshd state
/// changed.
pub fn tick(stack: &Stack) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let (dhcp_state, dhcp_address) = stack.lazy_dhcp_status();
    let sshd_up = SSHD_UP.load(Ordering::Relaxed);
    let state = pack(dhcp_state, dhcp_address, sshd_up);
    let now = crate::pit::ticks();
    let last = LAST_DRAW_TICK.load(Ordering::Relaxed);
    let changed = state != LAST_STATE.load(Ordering::Relaxed);
    if !changed && !mmpolicy::status_bar_due(last, now) {
        return;
    }
    LAST_DRAW_TICK.store(now, Ordering::Relaxed);
    LAST_STATE.store(state, Ordering::Relaxed);
    draw(dhcp_state, sshd_up);
}

/// Compose the line, paint the reserved row in place, and mirror the same
/// text to the UART.
fn draw(dhcp_state: u8, sshd_up: bool) {
    let (idle_percent, tx, rx, err) = crate::idle::window();
    // A network packet burst (rx/tx activity in this window) is real work;
    // boost the P-state governor so the response path runs at max.
    if rx > 0 || tx > 0 {
        crate::pstate::boost();
    }
    let thermal = crate::thermal::sample();
    let snapshot = mmpolicy::StatusBar {
        idle_percent,
        tx,
        rx,
        err,
        dhcp: dhcp_state,
        sshd_up,
        temp_c: thermal.temp_c,
        fan_rpm: thermal.fan_rpm,
    };
    let mut out = [0u8; 80];
    let len = snapshot.render(&mut out);
    let Ok(text) = core::str::from_utf8(&out[..len]) else {
        return;
    };
    // The screen row: cells replaced in place, never a scroll.
    crate::vga::status_row(text);
    // The lane's channel: UART only. Deliberately NOT `serial_println!`,
    // whose VGA mirror would write into the scrolling console region.
    let mut port = crate::serial::SerialPort::COM1;
    let _ = core::fmt::Write::write_fmt(&mut port, format_args!("{text}\n"));
}
