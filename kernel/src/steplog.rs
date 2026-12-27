//! What the system is doing, for the person at the screen: the sign-in, the
//! list of devices and the drivers, step by step.
//!
//! Whoever does a step says so with [`push`]. The last steps stay in a ring of
//! fixed size (`mmpolicy::steps`), and each new one also goes to the serial port
//! as `step: [<mark>] <text>`. Pushing neither waits nor allocates.
//!
//! The account console draws the ring. The drivers come while the desktop has
//! the screen, which reads the same lines with [`sys_steplog_read`].

use core::cell::UnsafeCell;

use mmpolicy::steps::{LINE_BYTES, LOG_BYTES, Mark, Step, Steps};

use crate::userland::syscall::{EINVAL, EPERM};
use crate::userland::{driver_work, sched, userptr};

struct Cell(UnsafeCell<Steps>);

// SAFETY: single core. Only `with` makes a reference, whose closures neither
// wait nor let anybody else run. No interrupt handler comes here, and the two
// that push never run at once: the account console returns before the process
// that gets the drivers exists. A system call reads it with interrupts off.
unsafe impl Sync for Cell {}

static STEPS: Cell = Cell(UnsafeCell::new(Steps::new()));

/// `f` must not wait, nor call this again.
fn with<R>(f: impl FnOnce(&mut Steps) -> R) -> R {
    // SAFETY: see `Cell`; `f` does not nest and does not give the processor away.
    f(unsafe { &mut *STEPS.0.get() })
}

/// A step begins, or ended. One that says nothing new is left out.
pub(crate) fn push(step: Step) {
    if with(|steps| steps.push(step)) {
        serial_println!("step: [{}] {step}", step.mark().word());
    }
}

/// Call `f` with the newest `count` steps, oldest first.
pub(crate) fn last(count: usize, mut f: impl FnMut(Mark, Step)) {
    with(|steps| steps.last(count).for_each(|(mark, step)| f(mark, step)));
}

/// The newest lines that fit whole in `out`, for the desktop only: they are
/// about the person's account and devices.
pub(crate) fn sys_steplog_read(out: u64, len: u64) -> i64 {
    if !driver_work::is_desktop(sched::current_pid()) {
        return EPERM;
    }
    let len = len.min(LOG_BYTES as u64) as usize;
    if len < LINE_BYTES {
        return EINVAL;
    }
    match userptr::validated_slice_mut(out, len) {
        Ok(out) => with(|steps| steps.write_lines(out)) as i64,
        Err(errno) => errno,
    }
}
