//! Opt-in kernel WM boot proof and bounded interactive event loop.

use crate::fb;
use crate::keyboard::{self, Key};
use crate::mouse;
use crate::power;

use mmpolicy::window_id_decode;

use super::compositor::{Compositor, CompositorError, UserSurface};
use super::input::{Event, EventQueue};
use super::surface::{Color, Rect, Surface};
use super::{BACK_BUFFER_BYTES, install_compositor, with_compositor};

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
    UserProofRefusal,
}

impl From<CompositorError> for WmError {
    fn from(error: CompositorError) -> Self {
        match error {
            CompositorError::NoFramebuffer => Self::NoFramebuffer,
            CompositorError::UnsupportedGeometry => Self::UnsupportedGeometry,
            CompositorError::BackBufferUnavailable => Self::BackBufferUnavailable,
            other => Self::Compositor(other),
        }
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

const USER_PROOF_HANDLE: i64 = 0x1234_5678;
const USER_PROOF_OWNER: u32 = 0xA5;
const USER_PROOF_X: i32 = 20;
const USER_PROOF_Y: i32 = 20;
const USER_PROOF_WIDTH: usize = 96;
const USER_PROOF_HEIGHT: usize = 64;

/// Kernel-owned test pixels. No surface registry or user address is involved
/// in B1: the function-pointer seam itself is what this proof exercises.
static USER_PROOF_PATTERN: [[Color; 4]; 4] = [
    [0x102030, 0x203040, 0x304050, 0x405060],
    [0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00],
    [0xFF00FF, 0x00FFFF, 0x123456, 0x654321],
    [0xABCDEF, 0x0F1E2D, 0xC0FFEE, 0xD0E0F0],
];

/// B1's test resolver: paint known static pixels through the production
/// `UserBlit` signature. The initial fill uses `Surface`'s checked rectangle
/// intersection; every subsequent row and range is checked before indexing.
fn user_proof_blit(
    handle: i64,
    owner: u32,
    dst: &mut Surface<'_>,
    x: i32,
    y: i32,
    width: usize,
    height: usize,
) -> bool {
    if handle != USER_PROOF_HANDLE
        || owner != USER_PROOF_OWNER
        || x != USER_PROOF_X + 2
        || y != USER_PROOF_Y + 24
        || width != USER_PROOF_WIDTH
        || height != USER_PROOF_HEIGHT
    {
        return false;
    }

    // Exercise the same checked rectangle clipping used by every other blit.
    // A later bounds failure still returns false, so none of this scratch RAM
    // can reach the hardware framebuffer.
    dst.fill_rect(
        Rect::new(x, y, width as u32, height as u32),
        USER_PROOF_PATTERN[0][0],
    );
    let (Ok(origin_x), Ok(origin_y)) = (usize::try_from(x), usize::try_from(y)) else {
        return false;
    };
    let Some(end_x) = origin_x.checked_add(width) else {
        return false;
    };
    for source_y in 0..height {
        let Some(destination_y) = origin_y.checked_add(source_y) else {
            return false;
        };
        let Some(row) = dst.row_mut(destination_y) else {
            return false;
        };
        let Some(destination) = row.get_mut(origin_x..end_x) else {
            return false;
        };
        for (source_x, pixel) in destination.iter_mut().enumerate() {
            *pixel = USER_PROOF_PATTERN[source_y % 4][source_x % 4];
        }
    }
    true
}

/// The failure half of the resolver proof. It deliberately has the same
/// signature but never produces pixels.
fn refuse_user_blit(
    _handle: i64,
    _owner: u32,
    _dst: &mut Surface<'_>,
    _x: i32,
    _y: i32,
    _width: usize,
    _height: usize,
) -> bool {
    false
}

/// Removes the temporary proof window on every early-return path. The success
/// path removes it explicitly so a removal error remains fail-closed; `Drop`
/// is only the fallback while another error (or a panic) is already escaping.
struct UserProofWindow<'a> {
    compositor: &'a mut Compositor,
    id: Option<u64>,
}

impl Drop for UserProofWindow<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let _ = self.compositor.remove_user_window(id);
        }
    }
}

/// Add, present and read back one temporary user window, then prove that a
/// resolver refusal cannot flush. The window is removed before the two seeded
/// clients, leaving the scene that existing WM PPM assertions see unchanged.
fn prove_user_window(compositor: &mut Compositor) -> Result<(), WmError> {
    let mut guard = UserProofWindow {
        compositor,
        id: None,
    };
    guard.compositor.set_user_blit(user_proof_blit);
    let result = (|| -> Result<(), WmError> {
        let id = guard.compositor.add_user_window(
            UserSurface {
                handle: USER_PROOF_HANDLE,
                owner: USER_PROOF_OWNER,
                width: USER_PROOF_WIDTH as u64,
                height: USER_PROOF_HEIGHT as u64,
            },
            USER_PROOF_X,
            USER_PROOF_Y,
            "ual5-b1",
        )?;
        guard.id = Some(id);
        if window_id_decode(id) != Some((0, 1)) {
            return Err(WmError::UserProofRefusal);
        }

        guard.compositor.present()?;
        let client_x = (USER_PROOF_X + 2) as usize;
        let client_y = (USER_PROOF_Y + 24) as usize;
        let top_left = USER_PROOF_PATTERN[0][0];
        guard
            .compositor
            .verify_pixels(&[
                (client_x, client_y, top_left),
                (client_x + 1, client_y, USER_PROOF_PATTERN[0][1]),
                (
                    client_x + USER_PROOF_WIDTH - 1,
                    client_y + USER_PROOF_HEIGHT - 1,
                    USER_PROOF_PATTERN[3][3],
                ),
                (client_x + 5, client_y + 6, USER_PROOF_PATTERN[2][1]),
            ])
            .map_err(|(x, y)| WmError::SceneMismatch { x, y })?;
        guard
            .compositor
            .verify_full_frame()
            .map_err(|(x, y)| WmError::ReadbackMismatch { x, y })?;

        // The failed render clears and redraws the scratch back buffer, including
        // this client pixel. If even one hardware write leaked, this readback would
        // stop matching the successfully presented pattern.
        guard.compositor.set_user_blit(refuse_user_blit);
        if guard.compositor.present() != Err(CompositorError::UserBlitFailed) {
            return Err(WmError::UserProofRefusal);
        }
        let screen = fb::framebuffer().ok_or(WmError::NoFramebuffer)?;
        let actual = screen
            .read_pixel(client_x, client_y)
            .ok_or(WmError::ReadbackMismatch {
                x: client_x,
                y: client_y,
            })?;
        if actual != screen.shown(top_left) {
            return Err(WmError::ReadbackMismatch {
                x: client_x,
                y: client_y,
            });
        }

        // Commit to the original proof scene only after every new-machine check.
        // `order`, focus and the visible RAM frame are rebuilt exactly as before;
        // only the invisible per-slot generation has advanced.
        guard.compositor.remove_user_window(id)?;
        guard.id = None;
        Ok(())
    })();
    // No test resolver may remain installed after this proof, including when
    // the closure returned early. `clear_user_blit` also requests a redraw.
    guard.compositor.clear_user_blit();
    result
}

/// Render two overlapping windows, read every visible hardware pixel back,
/// emit `WM_OK` only after that proof, then serve real polled input until a
/// bounded exit. The function returns to `kernel_main`; it never parks here.
pub fn boot_proof() -> Result<RunStats, WmError> {
    // Serial prints keep updating the RAM text console, but no text glyph may
    // overwrite the compositor's frame. The shell re-enables the mirror later.
    fb::disable_mirror();
    let info = fb::framebuffer().ok_or(WmError::NoFramebuffer)?.info();
    install_compositor()?;
    let result = with_compositor(|compositor| {
        prove_user_window(compositor)?;
        compositor.seed_proof_windows()?;
        compositor.render();
        if let Err((x, y)) = compositor.verify_proof_scene() {
            return Err(WmError::SceneMismatch { x, y });
        }
        compositor.flush()?; // Uses damage tracking (D-44)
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
        run_event_loop(compositor)
    });
    // The WM has surrendered the panel: every flushing path reaches here.
    fb::clear_below_console_band(0x000000);
    result.ok_or(WmError::BackBufferUnavailable)?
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
            compositor.flush()?; // Uses damage tracking (D-44)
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
