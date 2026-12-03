//! Ring-3 windows over the kernel compositor and shared-surface registry.
//!
//! The compositor owns the fixed window slots and their generations. This
//! service owns syscall validation, caller ownership, dead-owner collection,
//! and the registry-backed pixel resolver. Creation only registers a window;
//! present is the sole call that pushes new client pixels, and destroy removes
//! the window before re-presenting the remaining scene.

use mmpolicy::{
    MAX_SURFACE_PAGES_PER_MAPPING, MAX_WINDOWS, PAGE_SIZE, WINDOW_TITLE_CAP, client_frame,
    client_frame_fits, title_fits, title_is_printable_ascii, window_id_decode,
};

use crate::gfx::compositor::{Client, Compositor, CompositorError, UserSurface};
use crate::memory::Frame;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SurfaceInfo {
    width: u64,
    height: u64,
}

/// Validate the arithmetic independently of the registry's physical-frame
/// proof. Keeping this pure makes each fail-closed layout rule unit-testable.
fn checked_surface_info(
    width: u64,
    height: u64,
    stored_pixel_len: u64,
    pages: usize,
    mapped: bool,
) -> Result<SurfaceInfo, i64> {
    if !mapped || pages == 0 || pages > MAX_SURFACE_PAGES_PER_MAPPING {
        return Err(EINVAL);
    }
    let pixel_len = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(EINVAL)?;
    if pixel_len == 0 || pixel_len != stored_pixel_len {
        return Err(EINVAL);
    }
    let required_pages = pixel_len
        .checked_add(PAGE_SIZE - 1)
        .map(|len| len / PAGE_SIZE)
        .and_then(|pages| usize::try_from(pages).ok())
        .ok_or(EINVAL)?;
    if required_pages == 0 || pages != required_pages {
        return Err(EINVAL);
    }
    Ok(SurfaceInfo { width, height })
}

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
    )?;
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

/// Remove unreachable windows before validating the caller's request.
///
/// Collection is deliberately not a present: create never pushes pixels and a
/// refused syscall never touches the hardware framebuffer. A later successful
/// present/destroy redraws the scene. Generation advances here are the GC of
/// unreachable state specified by UAL-5, not allocation for the new request.
fn prune_dead_windows(compositor: &mut Compositor) -> Result<(), i64> {
    let mut dead = [0u64; MAX_WINDOWS];
    let mut dead_len = 0usize;
    for slot in 0..MAX_WINDOWS {
        let Some(window) = compositor.window(slot) else {
            continue;
        };
        if let Client::User(user) = window.client
            && !sched::process_is_live(user.owner)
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

fn decode_i32(argument: u64) -> Result<i32, i64> {
    // Userlib sign-extends an i32 into the u64 register. Reject non-canonical
    // upper bits instead of truncating a hostile positive value into range.
    i32::try_from(argument as i64).map_err(|_| EINVAL)
}

fn sys_create(surface: i64, x: u64, y: u64, title: u64, title_len: u64) -> Result<u64, i64> {
    let pid = sched::current_pid();
    if pid == 0 {
        return Err(EPERM);
    }
    // The int 0x80 gate has IF=0. This single scoped borrow covers validation
    // and the commit; no user process or IRQ can mutate either registry.
    crate::gfx::with_compositor(|compositor| -> Result<u64, i64> {
        prune_dead_windows(compositor)?;

        let info = surface_info(surface, pid)?;
        let x = decode_i32(x)?;
        let y = decode_i32(y)?;
        let title_len = usize::try_from(title_len).map_err(|_| EINVAL)?;
        if !title_fits(title_len, info.width) {
            return Err(EINVAL);
        }
        let geometry = client_frame(x, y, info.width, info.height).ok_or(EINVAL)?;
        let framebuffer = crate::fb::framebuffer().ok_or(ENOSYS)?;
        if !client_frame_fits(
            &geometry,
            framebuffer.info().width,
            framebuffer.info().height,
        ) {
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
        prune_dead_windows(compositor)?;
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
        prune_dead_windows(compositor)?;
        find_user_window(compositor, id, pid)?;
        // Destroy may collect a stale target, but every remaining user client must
        // be drawable before removal bumps the slot generation.
        validate_scene(compositor, Some(id))?;
        compositor.remove_user_window(id).map_err(|_| EINVAL)?;
        compositor.present().map_err(present_errno)
    })
    .ok_or(ENOSYS)?
}

/// Dispatch one window syscall. `None` means "not mine", preserving the final
/// ENOSYS fallthrough for every unknown number.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i32_arguments_require_canonical_sign_extension() {
        assert_eq!(decode_i32(8), Ok(8));
        assert_eq!(decode_i32((-1i32) as u64), Ok(-1));
        assert_eq!(decode_i32(1u64 << 32), Err(EINVAL));
        assert_eq!(decode_i32(i32::MAX as u64 + 1), Err(EINVAL));
    }

    #[test]
    fn surface_layout_refuses_unmapped_and_inconsistent_state() {
        let valid = checked_surface_info(76, 34, 76 * 34 * 4, 3, true);
        assert_eq!(
            valid,
            Ok(SurfaceInfo {
                width: 76,
                height: 34
            })
        );
        assert_eq!(
            checked_surface_info(76, 34, 76 * 34 * 4, 3, false),
            Err(EINVAL)
        );
        assert_eq!(
            checked_surface_info(76, 34, 76 * 34 * 4, 0, true),
            Err(EINVAL)
        );
        assert_eq!(
            checked_surface_info(76, 34, 76 * 34 * 4, 2, true),
            Err(EINVAL)
        );
        assert_eq!(checked_surface_info(76, 34, 0, 3, true), Err(EINVAL));
        assert_eq!(checked_surface_info(u64::MAX, 2, 0, 1, true), Err(EINVAL));
    }

    #[test]
    fn unknown_window_number_is_not_claimed() {
        assert_eq!(dispatch_gfx_window(u64::MAX, [0; 6]), None);
    }
}
