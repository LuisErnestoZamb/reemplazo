//! Clipboard syscalls (ABI 74–76) — `clip_set`, `clip_get`, `clip_clear`.
//!
//! The ring-3 face of the kernel-owned selection substrate in
//! `kernel/src/clipboard.rs` (UAL-9): one bounded 4 KiB buffer, replaced as a
//! whole, copied out fail-closed, and cleared with a scrub.
//!
//! **Access is global by operator decision (issue #14):** any ring-3 program
//! may read or replace the selection. There is no owner table, no per-PID
//! state, and therefore no `EPERM` path — the selection is a single
//! machine-wide slot, exactly like the serial console it feeds.
//!
//! # Errnos
//!
//! * `-1` EINVAL — the request itself is malformed: `clip_set` with a payload
//!   larger than [`CLIPBOARD_CAP`], or `clip_get` with a buffer smaller than
//!   the current selection. Both are refused **before** any byte is touched,
//!   so a refused call never truncates the selection and never partially
//!   fills the caller's buffer.
//! * `-2` EFAULT — the `(ptr, len)` pair is not a writable/readable user VMA
//!   (`userptr`). The length cap is `EINVAL` ([`userptr::MAX_IO_LEN`] is the
//!   64 KiB per-call limit, and exceeding it is a malformed request, not a
//!   faulting address); the pointer itself is the only `EFAULT` source here.
//!
//! The `ClipError` set maps one-to-one onto `EINVAL`: the substrate's two
//! failures are both "the request cannot be satisfied as stated", never a
//! permission or memory-exhaustion refusal.

use super::syscall::{EINVAL, NR_CLIP_CLEAR, NR_CLIP_GET, NR_CLIP_SET};
use super::userptr;
use crate::clipboard;

use clipboard::{CLIPBOARD_CAP, ClipError};

/// Kernel-side staging for `clip_get`.
///
/// The selection is copied out of the clipboard into this kernel-owned buffer
/// first, then into the caller's validated buffer. That ordering is what makes
/// a too-small destination a fail-closed refusal: the size check happens
/// before the first user byte is written, so no partial copy can leak.
static mut STAGE: [u8; CLIPBOARD_CAP] = [0; CLIPBOARD_CAP];

fn stage() -> &'static mut [u8; CLIPBOARD_CAP] {
    // SAFETY: the `int 0x80` dispatch runs with interrupts masked on the one
    // boot core, so no other syscall (and no scheduler switch) can be inside
    // this function at the same time. The borrow is confined to one handler
    // call and never escapes it; the target is static storage.
    unsafe { &mut *core::ptr::addr_of_mut!(STAGE) }
}

/// Project the substrate's error set onto the ABI errno.
fn errno(error: ClipError) -> i64 {
    match error {
        // Both failures are malformed requests, not faults: `set`'s payload
        // was too large, `get`'s destination too small. Neither touched user
        // memory or changed the selection.
        ClipError::TooLarge | ClipError::BufferTooSmall => EINVAL,
    }
}

/// `clip_set(buf, len)` (74): replace the whole selection with `buf`.
///
/// A payload larger than [`CLIPBOARD_CAP`] is refused with `EINVAL` before the
/// user buffer is read, so an oversized request never costs a copy.
pub fn sys_clip_set(buf: u64, len: u64) -> i64 {
    let Some(len) = usize::try_from(len).ok().filter(|n| *n <= CLIPBOARD_CAP) else {
        return EINVAL;
    };
    let bytes = match userptr::validated_slice(buf, len) {
        Ok(bytes) => bytes,
        Err(e) => return e,
    };
    match clipboard::set(bytes) {
        Ok(()) => 0,
        Err(e) => errno(e),
    }
}

/// `clip_get(buf, len)` (75): copy the selection into `buf` and return the
/// byte count.
///
/// A destination smaller than the selection is refused with `EINVAL` and is
/// left **untouched** (fail-closed, no partial copy). An empty selection
/// copies nothing and returns `0`.
pub fn sys_clip_get(buf: u64, len: u64) -> i64 {
    let Some(cap) = usize::try_from(len)
        .ok()
        .filter(|n| *n <= userptr::MAX_IO_LEN)
    else {
        return EINVAL;
    };
    if let Err(e) = userptr::validate_write(buf, cap) {
        return e;
    }
    let staged = match clipboard::get(stage()) {
        Ok(n) => n,
        Err(e) => return errno(e),
    };
    // The copy bound is the **exact** intersection of the selection and the
    // validated destination: `min` cannot exceed `cap` by construction, and a
    // selection that does not fit is refused rather than truncated. Writing
    // `copy_len != staged` as the size gate is what makes `cap == staged - 1`
    // a refusal (review finding: a loose `staged > cap` comparison is one edit
    // away from writing a byte past the validated window).
    let copy_len = staged.min(cap);
    if copy_len != staged {
        // The caller's buffer cannot hold the selection. Refuse now: every
        // user byte is still the caller's own, and the selection is intact.
        return EINVAL;
    }
    let bytes = &stage()[..copy_len];
    // SAFETY: `userptr::validate_write` proved `buf..buf+cap` lies inside one
    // registered user VMA, inside the user window, with every covered page
    // PRESENT+USER+R/W in the current CR3. `copy_len` is `staged.min(cap)`, so
    // every store below stays inside that proven window. Single-core IF=0
    // dispatch means neither the mapping nor the staging buffer can change
    // mid-copy, and no reference to user memory is ever formed.
    unsafe {
        for (index, byte) in bytes.iter().enumerate() {
            (buf as *mut u8).add(index).write(*byte);
        }
    }
    staged as i64
}

/// `clip_clear()` (76): empty the selection and scrub the stored bytes.
pub fn sys_clip_clear() -> i64 {
    clipboard::clear();
    0
}

/// Dispatch one clipboard syscall. `None` preserves final ENOSYS.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue for the release-derived stack gate.
#[inline(never)]
pub fn dispatch_clip(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_CLIP_SET => sys_clip_set(args[0], args[1]),
        NR_CLIP_GET => sys_clip_get(args[0], args[1]),
        NR_CLIP_CLEAR => sys_clip_clear(),
        _ => return None,
    };
    Some(ret)
}
