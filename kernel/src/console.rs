//! Console capture — an in-memory sink for everything the VGA console
//! prints, so the SSH exec channel can run shell builtins remotely and
//! return exactly what the screen would have shown (the MacBook has no
//! serial port; this is the one way to read builtin output remotely).
//!
//! Contract: `begin()` clears and arms, [`mirror`](crate::vga::mirror)
//! forwards every formatted write here, `end()` disarms and hands back
//! the bytes. One capture at a time, single core, no allocation — the
//! buffer is a fixed 8 KiB static and a full capture simply stops
//! appending (the SSH layer reports the truncation).

use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::userland::turn;

const CAP: usize = 8 * 1024;

/// The capture buffer. Written only by [`Sink`] while `CAPTURING` on
/// the single boot core (IRQ handlers never print — see serial.rs);
/// read only after `end()` clears the flag.
static mut BUF: [u8; CAP] = [0; CAP];
static LEN: AtomicUsize = AtomicUsize::new(0);
static CAPTURING: AtomicBool = AtomicBool::new(false);
/// The thread whose prints are captured: the others run while a command waits, also
/// those of the same program.
static OWNER: AtomicU64 = AtomicU64::new(0);

/// Start a capture: clears the buffer, arms the sink.
pub(crate) fn begin() {
    LEN.store(0, Ordering::Relaxed);
    OWNER.store(turn::this_thread(), Ordering::Relaxed);
    CAPTURING.store(true, Ordering::Relaxed);
}

/// Stop capturing and return the bytes captured so far.
pub(crate) fn end() -> &'static [u8] {
    CAPTURING.store(false, Ordering::Relaxed);
    let len = LEN.load(Ordering::Relaxed).min(CAP);
    // SAFETY: `BUF` was written only by `Sink::write_str` while
    // `CAPTURING` (single core, no concurrent printer), and `end` runs
    // after the flag is cleared; the static outlives every reader.
    unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(BUF) as *const u8, len) }
}

/// Forward one formatted write into the sink. No-op (and lock-free)
/// when no capture is armed.
pub(crate) fn push(args: fmt::Arguments<'_>) {
    if !CAPTURING.load(Ordering::Relaxed)
        || crate::tick_stack::active()
        || OWNER.load(Ordering::Relaxed) != turn::this_thread()
    {
        return;
    }
    let _ = fmt::write(&mut Sink, args);
}

/// The write sink: appends into `BUF` until capacity, then drops further
/// bytes (never grows, never allocates).
struct Sink;

impl fmt::Write for Sink {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut len = LEN.load(Ordering::Relaxed);
        for &b in s.as_bytes() {
            if len >= CAP {
                LEN.store(CAP, Ordering::Relaxed);
                return Ok(());
            }
            // SAFETY: `len < CAP` (checked above); single writer on the
            // boot core while `CAPTURING` is set.
            unsafe {
                (core::ptr::addr_of_mut!(BUF) as *mut u8).add(len).write(b);
            }
            len += 1;
        }
        LEN.store(len, Ordering::Relaxed);
        Ok(())
    }
}
