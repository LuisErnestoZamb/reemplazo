//! The kernel's own log for the person at the screen: the last lines that went
//! to the serial port, which most computers do not have.
//!
//! [`push`] is called for everything that is printed there. The lines stay in a
//! ring of fixed size (`mmpolicy::klog`), and the desktop reads them with
//! [`sys_kernel_log_read`]. Nothing here prints, waits or allocates.

use core::cell::UnsafeCell;

use mmpolicy::klog::{RECORD_MAX, Ring};

use crate::heap;
use crate::userland::syscall::EINVAL;
use crate::userland::userptr;

/// Most bytes one call writes. A reader that is behind calls again.
const READ_MAX: usize = 4096;

struct Cell(UnsafeCell<Ring>);

// SAFETY: single core. Only `with` makes a reference, with interrupts off for
// as long as it lives, and what it runs neither waits nor prints.
unsafe impl Sync for Cell {}

static LOG: Cell = Cell(UnsafeCell::new(Ring::new()));

/// `f` must not print, wait, or call this again.
fn with<R>(f: impl FnOnce(&mut Ring) -> R) -> R {
    let flags = heap::save_and_disable();
    // SAFETY: see `Cell`: no interrupt handler that prints can come in between,
    // and `f` does not nest.
    let result = f(unsafe { &mut *LOG.0.get() });
    heap::restore(flags);
    result
}

/// Text goes to the serial port.
pub(crate) fn push(text: &str) {
    with(|ring| ring.push(text));
}

/// ABI 88: the records of the lines after number `seq`, as many as fit. The
/// caller has checked that this is the desktop: the lines name the person's
/// programs and devices.
pub(crate) fn sys_kernel_log_read(seq: u64, out: u64, len: u64) -> i64 {
    let len = len.min(READ_MAX as u64) as usize;
    if len < RECORD_MAX {
        return EINVAL;
    }
    match userptr::validated_slice_mut(out, len) {
        Ok(out) => with(|ring| ring.read(seq, out)) as i64,
        Err(errno) => errno,
    }
}
