//! Ring-3 windows over the kernel compositor and shared-surface registry.
//!
//! The compositor owns the fixed window slots and their generations. This
//! service owns syscall validation, caller ownership, dead-owner collection,
//! and the registry-backed pixel resolver. Creation only registers a window;
//! present is the sole call that pushes new client pixels, and destroy removes
//! the window before re-presenting the remaining scene.

use mmpolicy::{
    MAX_WINDOWS, SurfaceInfo, WINDOW_TITLE_CAP, checked_surface_info,
    client_frame_avoids_console_band, client_frame_fits, client_frame_for_title, decode_i32,
    title_fits, title_is_printable_ascii, window_id_decode,
};

use mmpolicy::priority::{Level, shows};

use crate::gfx::compositor::{Client, Compositor, CompositorError, UserSurface};
use crate::memory::Frame;

use super::driver_work;
use super::gfx_surface::{self, Surface};
use super::sched;
use super::syscall::{EINVAL, ENOMEM, ENOSYS, EPERM};
use super::userptr;

// --- Stable syscall numbers (mirrored in `userlib`) -------------------------
/// `gfx_window_create(surface: i64, x: i32, y: i32, title: *const u8, title_len: u64) -> window_id` (37).
pub const NR_GFX_WINDOW_CREATE: u64 = 37;
/// `gfx_window_present(window: i64) -> 0` (38).
pub const NR_GFX_WINDOW_PRESENT: u64 = 38;
/// `gfx_window_destroy(window: i64) -> 0` (39).
pub const NR_GFX_WINDOW_DESTROY: u64 = 39;

/// Check the registry-owned layout without trusting the surface's user VA.
///
/// The page-prefix proof is repeated by the blit resolver while the same IF=0
/// registry guard is held. Checking it during preflight is what keeps a known
/// refusal out of the compositor entirely.
fn inspect_surface(surface: &Surface) -> Result<SurfaceInfo, i64> {
    let info = checked_surface_info(
        surface.width,
        surface.height,
        surface.pixel_len,
        surface.pages,
        surface.mapped,
    )
    .map_err(|error| error.code())?;
    let frames = surface.frames.get(..surface.pages).ok_or(EINVAL)?;
    if frames
        .iter()
        .any(|&phys| phys == 0 || Frame::from_phys(phys).is_none())
    {
        return Err(EINVAL);
    }
    Ok(info)
}

/// Resolve a live, mapped surface through the registry's sole ownership check.
fn surface_info(handle: i64, pid: u32) -> Result<SurfaceInfo, i64> {
    gfx_surface::with_surface(handle, pid, inspect_surface)?
}

/// Remove windows whose owner is dead or released their surface, before
/// validating the caller's request. Every present draws all the windows, so
/// one without pixels would block the other programs too. `keep` is the window
/// a destroy is about to remove itself.
///
/// Collection is deliberately not a present: create never pushes pixels and a
/// refused syscall never touches the hardware framebuffer. A later successful
/// present/destroy redraws the scene. Generation advances here are the GC of
/// unreachable state specified by UAL-5, not allocation for the new request.
fn prune_dead_windows(compositor: &mut Compositor, keep: Option<u64>) -> Result<(), i64> {
    let mut dead = [0u64; MAX_WINDOWS];
    let mut dead_len = 0usize;
    for slot in 0..MAX_WINDOWS {
        let Some(window) = compositor.window(slot) else {
            continue;
        };
        if keep != Some(window.id)
            && let Client::User(user) = window.client
            && (!sched::process_is_live(user.owner) || validate_window_surface(user).is_err())
        {
            let destination = dead.get_mut(dead_len).ok_or(EINVAL)?;
            *destination = window.id;
            dead_len += 1;
        }
    }
    for id in dead.into_iter().take(dead_len) {
        compositor.remove_user_window(id).map_err(|_| EINVAL)?;
    }
    Ok(())
}

/// Decode and authorize a user window id. Generation is checked before owner,
/// so a stale id cannot become an `EPERM` for the slot's replacement window.
fn find_user_window(compositor: &Compositor, id: u64, pid: u32) -> Result<UserSurface, i64> {
    let (slot, _) = window_id_decode(id).ok_or(EINVAL)?;
    let window = compositor.window(slot).ok_or(EINVAL)?;
    if window.id != id {
        return Err(EINVAL);
    }
    let Client::User(user) = window.client else {
        // Kernel clients 1 and 2 already fail the id codec; retain this guard
        // so no future small-id change makes a kernel client ring-3 addressable.
        return Err(EINVAL);
    };
    if user.owner != pid {
        return Err(EPERM);
    }
    Ok(user)
}

/// Prove that one compositor user window still has all of its source pixels.
/// Any resolver failure means unavailable pixels here; caller/window ownership
/// was already distinguished by `find_user_window`.
fn validate_window_surface(user: UserSurface) -> Result<(), i64> {
    let info = surface_info(user.handle, user.owner).map_err(|_| EINVAL)?;
    if info.width != user.width || info.height != user.height {
        return Err(EINVAL);
    }
    Ok(())
}

/// Preflight every user client that the next full-scene render will visit.
/// `skip` is used by destroy: the removed window's stale surface must not block
/// its own destruction, while every remaining window must be renderable before
/// the slot and generation are committed.
fn validate_scene(compositor: &Compositor, skip: Option<u64>) -> Result<(), i64> {
    for slot in 0..MAX_WINDOWS {
        let Some(window) = compositor.window(slot) else {
            continue;
        };
        if skip == Some(window.id) {
            continue;
        }
        if let Client::User(user) = window.client {
            validate_window_surface(user)?;
        }
    }
    Ok(())
}

/// Tell the scheduler whose window the person sees: the topmost one of a
/// program, if it is large enough to be what they look at. The desktop is as
/// urgent as that anyway.
fn note_shown(compositor: &Compositor) {
    let panel =
        crate::fb::framebuffer().map(|fb| (fb.info().width as u64, fb.info().height as u64));
    let shown = panel.and_then(|panel| {
        compositor.topmost_first().find_map(|window| {
            let Client::User(user) = window.client else {
                return None;
            };
            let seen = shows((user.width, user.height), panel);
            (seen && sched::level(user.owner) == Some(Level::Normal)).then_some(user.owner)
        })
    });
    sched::set_shown(shown.unwrap_or(0));
}

fn create_errno(error: CompositorError) -> i64 {
    match error {
        CompositorError::TooManyWindows | CompositorError::WindowGenerationExhausted => ENOMEM,
        CompositorError::NoFramebuffer
        | CompositorError::BackBufferUnavailable
        | CompositorError::UnsupportedFormat
        | CompositorError::UnsupportedGeometry
        | CompositorError::SurfaceMismatch => ENOSYS,
        CompositorError::DuplicateWindowId
        | CompositorError::InvalidWindowGeometry
        | CompositorError::InvalidWindowTitle
        | CompositorError::InvalidWindowId
        | CompositorError::UserBlitFailed
        | CompositorError::FlushShortWrite => EINVAL,
    }
}

/// The constructor and row-flush invariants make errors after this preflight
/// unreachable in a valid compositor. Keep a defensive errno mapping rather
/// than a panic if those invariants are ever broken.
fn present_errno(_error: CompositorError) -> i64 {
    EINVAL
}

fn sys_create(surface: i64, x: u64, y: u64, title: u64, title_len: u64) -> Result<u64, i64> {
    let pid = sched::current_pid();
    if pid == 0 {
        return Err(EPERM);
    }
    // The int 0x80 gate has IF=0. This single scoped borrow covers validation
    // and the commit; no user process or IRQ can mutate either registry.
    crate::gfx::with_compositor(|compositor| -> Result<u64, i64> {
        prune_dead_windows(compositor, None)?;
        // A new window goes above all the others.
        let covers = (0..MAX_WINDOWS)
            .filter_map(|slot| compositor.window(slot))
            .any(|window| match window.client {
                Client::User(user) => !driver_work::may_cover(pid, user.owner),
                _ => false,
            });
        if covers {
            return Err(EPERM);
        }

        let info = surface_info(surface, pid)?;
        let x = decode_i32(x).map_err(|error| error.code())?;
        let y = decode_i32(y).map_err(|error| error.code())?;
        let title_len = usize::try_from(title_len).map_err(|_| EINVAL)?;
        if !title_fits(title_len, info.width) {
            return Err(EINVAL);
        }
        let geometry =
            client_frame_for_title(x, y, info.width, info.height, title_len).ok_or(EINVAL)?;
        let framebuffer = crate::fb::framebuffer().ok_or(ENOSYS)?;
        if !client_frame_fits(
            &geometry,
            framebuffer.info().width,
            framebuffer.info().height,
        ) {
            return Err(EINVAL);
        }
        // The band gate is two-mode (packet 52 B1: the whole-panel split).
        // With the text mirror ON the console owns the pixel rows
        // `0..console_band_rows()`, so every ring-3 frame must sit below it —
        // and an *unproven* band (`None`: overflowing console geometry, no
        // bound console) still refuses here, exactly as before. With the
        // mirror OFF the console owns no rows: the compositor paints the whole
        // panel (whole-panel mode, the WM's own model), there is no band to
        // avoid, and the frame may span it — `client_frame_fits` above already
        // bounds the geometry against the real framebuffer.
        if crate::fb::mirroring()
            && !client_frame_avoids_console_band(&geometry, crate::fb::console_band_rows())
        {
            // One diagnostic per boot: a CPL3 loop must not flood the serial line. The
            // latch is an atomic RMW — one caller wins, the losers see `true`; Relaxed
            // suffices (one-way, only caller runs with IF=0 inside `int 0x80`).
            static BAND_REFUSAL_PRINTED: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(false);
            if !BAND_REFUSAL_PRINTED.swap(true, core::sync::atomic::Ordering::Relaxed) {
                serial_println!("gfx: window intersects the console band");
            }
            return Err(EINVAL);
        }

        // Validate and copy the complete title before any compositor mutation.
        let user_title = userptr::validated_slice(title, title_len)?;
        if !title_is_printable_ascii(user_title) {
            return Err(EINVAL);
        }
        let mut title_storage = [b' '; WINDOW_TITLE_CAP];
        let title_bytes = title_storage.get_mut(..title_len).ok_or(EINVAL)?;
        title_bytes.copy_from_slice(user_title);
        let title = core::str::from_utf8(title_bytes).map_err(|_| EINVAL)?;

        if !(0..MAX_WINDOWS).any(|slot| compositor.window(slot).is_none()) {
            return Err(ENOMEM);
        }
        let id = compositor
            .add_user_window(
                UserSurface {
                    handle: surface,
                    owner: pid,
                    width: info.width,
                    height: info.height,
                },
                x,
                y,
                title,
            )
            .map_err(create_errno)?;
        // Installation cannot fail and happens only after the window commit. The
        // resolver itself remains in the registry module, so gfx never imports it.
        compositor.set_user_blit(gfx_surface::blit_user_surface);
        note_shown(compositor);
        Ok(id)
    })
    .ok_or(ENOSYS)?
}

fn sys_present(id: u64) -> Result<(), i64> {
    let pid = sched::current_pid();
    if pid == 0 {
        return Err(EPERM);
    }
    crate::gfx::with_compositor(|compositor| -> Result<(), i64> {
        prune_dead_windows(compositor, None)?;
        find_user_window(compositor, id, pid)?;
        // The compositor renders every user client, not only the named one. Prove
        // the whole scene before entering it so any refusal leaves hardware alone.
        validate_scene(compositor, None)?;
        compositor.present().map_err(present_errno)
    })
    .ok_or(ENOSYS)?
}

fn sys_destroy(id: u64) -> Result<(), i64> {
    let pid = sched::current_pid();
    if pid == 0 {
        return Err(EPERM);
    }
    crate::gfx::with_compositor(|compositor| -> Result<(), i64> {
        prune_dead_windows(compositor, Some(id))?;
        find_user_window(compositor, id, pid)?;
        // Destroy may collect a stale target, but every remaining user client must
        // be drawable before removal bumps the slot generation.
        validate_scene(compositor, Some(id))?;
        compositor.remove_user_window(id).map_err(|_| EINVAL)?;
        note_shown(compositor);
        compositor.present().map_err(present_errno)
    })
    .ok_or(ENOSYS)?
}

/// Dispatch one window syscall. `None` means "not mine", preserving the final
/// ENOSYS fallthrough for every unknown number.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_gfx_window(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_GFX_WINDOW_CREATE => {
            match sys_create(args[0] as i64, args[1], args[2], args[3], args[4]) {
                Ok(id) => i64::try_from(id).unwrap_or(EINVAL),
                Err(errno) => errno,
            }
        }
        NR_GFX_WINDOW_PRESENT => match sys_present(args[0]) {
            Ok(()) => 0,
            Err(errno) => errno,
        },
        NR_GFX_WINDOW_DESTROY => match sys_destroy(args[0]) {
            Ok(()) => 0,
            Err(errno) => errno,
        },
        _ => return None,
    };
    Some(ret)
}
