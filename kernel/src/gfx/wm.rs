//! Opt-in kernel WM boot proof and bounded interactive event loop.

use crate::fb;
use crate::keyboard::{self, Key};
use crate::mouse;
use crate::power;

use super::compositor::{BACK_BUFFER_WIDTH, Compositor, CompositorError};
use super::input::{Event, EventQueue};
use super::{BACK_BUFFER_BYTES, BACK_BUFFER_HEIGHT, take_surface};

/// Return after one minute without real input. Escape returns sooner. A second
/// independent poll budget bounds the loop even if the monotonic clock stops.
pub const IDLE_LIMIT_MS: u64 = 60_000;
const MAX_TOTAL_POLLS: usize = 24_000;
const INPUT_POLLS_PER_PASS: usize = 16;
const FRAME_INTERVAL_MS: u64 = 33;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WmError {
    NoFramebuffer,
    UnsupportedGeometry,
    BackBufferUnavailable,
    Compositor(CompositorError),
    SceneMismatch { x: usize, y: usize },
    ReadbackMismatch { x: usize, y: usize },
}

impl From<CompositorError> for WmError {
    fn from(error: CompositorError) -> Self {
        Self::Compositor(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    Escape,
    IdleTimeout,
    PollBudget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunStats {
    pub reason: ExitReason,
    pub queued_drops: u32,
    pub mouse_packet_drops: u32,
}

/// Render two overlapping windows, read every visible hardware pixel back,
/// emit `WM_OK` only after that proof, then serve real polled input until a
/// bounded exit. The function returns to `kernel_main`; it never parks here.
pub fn boot_proof() -> Result<RunStats, WmError> {
    // Serial prints keep updating the RAM text console, but no text glyph may
    // overwrite the compositor's frame. The shell re-enables the mirror later.
    fb::disable_mirror();
    let framebuffer = fb::framebuffer().ok_or(WmError::NoFramebuffer)?;
    let info = framebuffer.info();
    if info.width < 800
        || info.height < 600
        || info.width > BACK_BUFFER_WIDTH
        || info.height > BACK_BUFFER_HEIGHT
    {
        return Err(WmError::UnsupportedGeometry);
    }
    let surface = take_surface(info.width, info.height).ok_or(WmError::BackBufferUnavailable)?;
    let mut compositor = Compositor::new(framebuffer, surface)?;
    compositor.seed_proof_windows()?;
    compositor.render();
    if let Err((x, y)) = compositor.verify_proof_scene() {
        return Err(WmError::SceneMismatch { x, y });
    }
    compositor.flush_full()?;
    if let Err((x, y)) = compositor.verify_full_frame() {
        return Err(WmError::ReadbackMismatch { x, y });
    }
    serial_println!(
        "wm: {}x{} pitch={} back-buffer={}B focus={:?} cursor={:?}",
        info.width,
        info.height,
        info.pitch,
        BACK_BUFFER_BYTES,
        compositor.focused_window(),
        compositor.cursor()
    );
    serial_println!("wm: full-frame readback matched");
    serial_println!("WM_OK");
    run_event_loop(&mut compositor)
}

fn run_event_loop(compositor: &mut Compositor) -> Result<RunStats, WmError> {
    let mut events = EventQueue::new();
    let mut last_activity = crate::clock::now_ms();
    let mut last_frame = last_activity;
    let mut reason = ExitReason::PollBudget;

    for _ in 0..MAX_TOTAL_POLLS {
        mouse::poll();
        // Gather a bounded burst into the unified queue. Each pass can add at
        // most 2*16 events and the 64-entry queue is drained below, so normal
        // operation cannot accumulate an unbounded backlog.
        for _ in 0..INPUT_POLLS_PER_PASS {
            let mut received = false;
            if let Some(mouse) = mouse::next_event() {
                events.push(Event::Mouse(mouse));
                received = true;
            }
            if let Some(key) = keyboard::next_event() {
                events.push(Event::Key(key));
                received = true;
            }
            if !received {
                break;
            }
        }

        let mut activity = false;
        let mut escape = false;
        while let Some(event) = events.pop() {
            activity = true;
            if event == Event::Key(Key::Esc) {
                escape = true;
                continue;
            }
            compositor.handle_event(event);
        }
        let now = crate::clock::now_ms();
        if activity {
            last_activity = now;
        }
        if escape {
            reason = ExitReason::Escape;
            break;
        }
        if now.saturating_sub(last_activity) >= IDLE_LIMIT_MS {
            reason = ExitReason::IdleTimeout;
            break;
        }

        if compositor.needs_redraw() && now.saturating_sub(last_frame) >= FRAME_INTERVAL_MS {
            compositor.render();
            compositor.flush_full()?;
            last_frame = now;
        }
        if !activity {
            // IRQ0 is the only unmasked interrupt and wakes this within one
            // PIT tick. Mouse/keyboard remain polled immediately afterwards.
            power::idle();
        }
    }

    Ok(RunStats {
        reason,
        queued_drops: events.dropped(),
        mouse_packet_drops: mouse::dropped_packets(),
    })
}
