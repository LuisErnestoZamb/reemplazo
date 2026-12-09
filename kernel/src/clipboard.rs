//! Kernel-side clipboard/selection substrate (UAL-9).
//!
//! The global ring-3 ABI lives in `userland/clip.rs` (syscalls 74–76).
//! This module owns only the bounded selection bytes and their serialization;
//! the syscall layer owns user-pointer validation and errno mapping.
//!
//! # Contract
//!
//! * One bounded byte buffer, [`CLIPBOARD_CAP`] bytes (4 KiB).
//! * `set` replaces the whole selection; input larger than the cap is
//!   rejected (fail-closed, no truncation).
//! * `get` copies the selection into a caller-provided buffer and returns the
//!   byte count; a buffer smaller than the selection is rejected.
//! * `clear` empties the selection.
//! * No heap, no `unwrap`, no panicking arithmetic.
//!
//! # Ownership / concurrency discipline
//!
//! The buffer is a single kernel-owned selection slot shared **system-wide**:
//! syscalls 74–76 expose it to every ring-3 program (operator decision, issue
//! #14) and nothing enforces a per-process owner. Access is serialized by a
//! spinlock (`AtomicBool`) so no consumer can observe a torn copy; the kernel
//! currently runs single-core with interrupts masked on the syscall path, but
//! the lock keeps the invariant explicit rather than incidental. Like the pipe
//! substrate, the rules are bounded and fail-closed.

use core::sync::atomic::{AtomicBool, Ordering};

/// Maximum clipboard payload in bytes.
pub(crate) const CLIPBOARD_CAP: usize = 4096;

static LOCKED: AtomicBool = AtomicBool::new(false);
static mut BUF: [u8; CLIPBOARD_CAP] = [0; CLIPBOARD_CAP];
static mut LEN: usize = 0;

struct ClipGuard;

impl ClipGuard {
    fn acquire() -> Self {
        while LOCKED
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        Self
    }
}

impl Drop for ClipGuard {
    fn drop(&mut self) {
        LOCKED.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipError {
    /// The payload exceeds [`CLIPBOARD_CAP`].
    TooLarge,
    /// The destination buffer is smaller than the current selection.
    BufferTooSmall,
}

fn guarded<R>(f: impl FnOnce(&mut [u8; CLIPBOARD_CAP], &mut usize) -> R) -> R {
    let _guard = ClipGuard::acquire();
    // SAFETY: the `ClipGuard` spinlock serializes all access to `BUF`/`LEN`.
    // We hold the guard for the duration of this closure, so no other
    // caller can observe or mutate the buffer concurrently. The pointers are
    // derived from static storage that lives for the whole program.
    unsafe {
        f(
            &mut *core::ptr::addr_of_mut!(BUF),
            &mut *core::ptr::addr_of_mut!(LEN),
        )
    }
}

/// Replace the current selection with `src`.
///
/// Returns [`ClipError::TooLarge`] when `src` is larger than
/// [`CLIPBOARD_CAP`]. The previous selection is left unchanged on error.
pub(crate) fn set(src: &[u8]) -> Result<(), ClipError> {
    if src.len() > CLIPBOARD_CAP {
        return Err(ClipError::TooLarge);
    }
    guarded(|buf, len| {
        buf[..src.len()].copy_from_slice(src);
        // Clear the tail so stale bytes never leak through any future API
        // that might expose the backing storage.
        let mut i = src.len();
        while i < *len {
            buf[i] = 0;
            i += 1;
        }
        *len = src.len();
    });
    Ok(())
}

/// Copy the current selection into `dst`.
///
/// Returns the number of bytes copied. Returns
/// [`ClipError::BufferTooSmall`] when `dst` is smaller than the selection;
/// the destination is not modified on error.
pub(crate) fn get(dst: &mut [u8]) -> Result<usize, ClipError> {
    guarded(|buf, len| {
        let n = *len;
        if dst.len() < n {
            return Err(ClipError::BufferTooSmall);
        }
        dst[..n].copy_from_slice(&buf[..n]);
        Ok(n)
    })
}

/// Current selection length in bytes.
pub(crate) fn len() -> usize {
    guarded(|_, len| *len)
}

/// True when no selection is stored.
pub(crate) fn is_empty() -> bool {
    len() == 0
}

/// Empty the selection and scrub the stored bytes.
pub(crate) fn clear() {
    guarded(|buf, len| {
        let mut i = 0usize;
        while i < *len {
            buf[i] = 0;
            i += 1;
        }
        *len = 0;
    });
}
