//! Each program uses its own files, and the folders that the person allowed.
//!
//! The policy is `mmpolicy::access`; the roots of a process are a part of its
//! block (`slots.rs`). A program begins without any, and only the desktop gives
//! or takes them. The desktop itself, which nobody started, may use every file.
//! A program that another program starts gets none.

use mmpolicy::access::{ROOT_CAP, Refused, is_app_dir};
use mmpolicy::priority::Wake;

use super::driver_work::is_desktop;
use super::syscall::{EINVAL, ENOMEM, EPERM};
use super::{sched, slots, turn, userptr, vfs};
use crate::{clock, pit};

/// `fs_grant(pid: u64, root: *const u8, root_len: u64) -> 0` (89).
pub const NR_FS_GRANT: u64 = 89;
/// `fs_revoke(pid: u64, root: *const u8, root_len: u64) -> 0` (90).
pub const NR_FS_REVOKE: u64 = 90;

/// How long a program that the desktop starts waits for its first root. It then
/// goes on without any file.
const GRANT_MS: u64 = 2_000;

/// `EPERM` when the current process may not use `path`.
#[inline(never)]
pub(super) fn check(path: &[u8]) -> Result<(), i64> {
    vfs::validate_path(path)?;
    let pid = sched::current_pid();
    let allowed = is_desktop(pid) || slots::with_roots(pid, |r| r.allows(path)).unwrap_or(false);
    if allowed { Ok(()) } else { Err(EPERM) }
}

/// [`check`] for a file that is about to get this name. None takes the place of
/// a program's directory.
#[inline(never)]
pub(super) fn check_new(path: &[u8]) -> Result<(), i64> {
    check(path)?;
    if is_app_dir(path) { Err(EPERM) } else { Ok(()) }
}

/// The process `pid`, about to run the program that `parent` asked for, waits
/// until the desktop has given it its own files: `spawn_path` answers first, and
/// the program could otherwise be faster. In an [`turn::Operation`].
#[inline(never)]
pub(super) fn wait_for_roots(pid: u32, parent: u32) {
    if !is_desktop(parent) {
        return;
    }
    let deadline = clock::now_ms().saturating_add(GRANT_MS);
    while slots::with_roots(pid, |r| r.is_empty()).unwrap_or(false)
        && !turn::dying()
        && clock::now_ms() < deadline
    {
        turn::pause(pit::ticks() + 1, Wake::Event);
    }
}

/// `pid` has ended.
pub(super) fn release_pid(pid: u32) {
    let _ = slots::with_roots(pid, |roots| roots.clear());
}

/// `fs_grant` and `fs_revoke`. The caller is the desktop
/// (`syscall::dispatch_machine`).
#[inline(never)]
pub(super) fn sys_change(nr: u64, pid: u64, root: u64, len: u64) -> i64 {
    let Ok(pid) = u32::try_from(pid) else {
        return EINVAL;
    };
    if len == 0 || len > ROOT_CAP as u64 || !sched::is_alive(pid) {
        return EINVAL;
    }
    let root = match userptr::validated_slice(root, len as usize) {
        Ok(root) => root,
        Err(errno) => return errno,
    };
    if nr == NR_FS_REVOKE {
        let revoked = slots::with_roots(pid, |roots| roots.revoke(root));
        return if revoked == Some(true) { 0 } else { EINVAL };
    }
    match slots::with_roots(pid, |roots| roots.grant(root)) {
        Some(Ok(())) => {
            sched::wake(pid);
            0
        }
        Some(Err(Refused::Full)) => ENOMEM,
        Some(Err(Refused::Invalid)) | None => EINVAL,
    }
}
