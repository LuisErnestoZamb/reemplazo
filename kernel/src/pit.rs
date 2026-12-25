//! PIT (8253/8254) channel 0: periodic timer interrupt on IRQ0.
//!
//! Base frequency 1_193_182 Hz; we program a square wave (mode 3) at
//! [`HZ`] so QEMU delivers IRQ0 at a fixed rate.

use crate::port::outb;
use core::sync::atomic::{AtomicU64, Ordering};

const PIT_INPUT_HZ: u32 = 1_193_182;
const PIT_CMD: u16 = 0x43; // command port (channel/Access/mode/bcd)
const PIT_CH0_DATA: u16 = 0x40; // channel 0 data port

/// Timer frequency in Hz.
pub const HZ: u64 = 100;

/// Ticks since [`init`]. IRQ0 handler increments; boot code polls it.
static TICKS: AtomicU64 = AtomicU64::new(0);

/// Program channel 0 for [`HZ`] square waves. Call after [`crate::pic::init`]
/// and before `sti`.
pub fn init() {
    // divisor must fit u16: 1_193_182 / 100 = 11_931 ✓ (assert below).
    let divisor = (PIT_INPUT_HZ / HZ as u32) as u16;
    debug_assert!(
        u32::from(divisor) == PIT_INPUT_HZ / HZ as u32,
        "divisor overflow"
    );

    // SAFETY: PIT command/data ports; channel 0, lo/hi access, mode 3
    // (square wave), binary counter. Single-core, IF=0.
    unsafe {
        outb(PIT_CMD, 0x36);
        outb(PIT_CH0_DATA, divisor as u8); // low byte
        outb(PIT_CH0_DATA, (divisor >> 8) as u8); // high byte
    }
}

/// Called from the IRQ0 handler in `idt.rs`.
pub fn tick() {
    let tick = TICKS.fetch_add(1, Ordering::Relaxed);
    crate::thermal::on_tick(tick);
    crate::entropy::note_event();
    // D-54: consume the park latch for **this** tick before anything else can
    // run. The idle meter's unit is the tick, so the accounting has to happen
    // in the tick itself — a park site cannot know later whether its wakeup
    // tick was shared.
    crate::idle::on_pit_tick();
    // D6: wake timed-out futex contexts even when this tick interrupted ring
    // 0. This scans bounded TCB state only; CPL3 switching stays gated below.
    crate::userland::thread::on_timer_tick();
}

/// Current tick count (monotonic since [`init`]).
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Scheduler seam for IRQ0: returns the frame the CPU must resume with.
///
/// `HZ`, [`init`] and [`tick`] are unchanged. PREEMPT_USER_ONLY: PID0 runs
/// in ring 0 and is never switched out by a tick; only a frame saved from
/// CPL3 is offered to the scheduler.
///
/// Hito 2 calls `sched::on_tick` directly instead of going through
/// `idt::call_tick_hook`: the switch is expressed as the *returned frame*,
/// and `mod.rs::tick_hook` still discards that value. `isr_common` installs
/// the returned frame in its asm epilogue, after this IRQ handler returned —
/// that is the safe point, so no switch is performed recursively in the IRQ.
pub fn on_tick(frame: *mut crate::idt::Frame) -> *mut crate::idt::Frame {
    if !crate::idt::SCHED_ACTIVE.load(Ordering::Acquire) {
        return frame;
    }
    // SAFETY: `frame` is the frame our asm stub built on the interrupt
    // stack; reading the saved CS is a plain aligned load, single-core.
    let from_user = unsafe { (*frame).cs & 3 } == 3;
    if !from_user {
        crate::userland::sched::charge_tick();
        return frame;
    }
    crate::userland::sched::on_tick(frame)
}
