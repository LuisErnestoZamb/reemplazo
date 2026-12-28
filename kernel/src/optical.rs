//! The eject key (issue #33, phase C): `START STOP UNIT` to the optical drive.
//!
//! The commands are in `ide_wire::optical`. The key arrives in the keyboard's
//! poll, often the timer tick, which must not wait; the drive may take seconds.
//! So [`eject`] only notes the wish, and each [`poll`] looks at the drive once.
//!
//! Meanwhile the drive has its channel. A disk command on the same one ends the
//! eject first ([`finish_on`]); the MacBook2,1's disk is on another. And [`poll`]
//! leaves the channels alone during a disk command.
//!
//! Only IDE channels: a drive behind AHCI is not found.

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU16, Ordering::Relaxed};

use ide_wire::Io;
use ide_wire::optical::{Eject, Place, Step};
use pci::IdeChannel;

use crate::ata_pci::Ports;
use crate::pci::Scan;
use crate::wait::Wait;

const CHANNELS: usize = 8;

struct State {
    /// The IDE channels of the machine, from [`init`].
    channels: [Option<IdeChannel>; CHANNELS],
    /// The eject under way, and the index of its channel.
    work: Option<(usize, Eject)>,
}

static mut STATE: State = State {
    channels: [None; CHANNELS],
    work: None,
};
/// Is somebody using [`STATE`]?
static IN_USE: AtomicBool = AtomicBool::new(false);
/// First port of the channel that the eject is using, or 0.
static CHANNEL: AtomicU16 = AtomicU16::new(0);

/// `f` on the state, unless this interrupted another use of it.
fn with_state(f: impl FnOnce(&mut State)) {
    if IN_USE.swap(true, Relaxed) {
        return;
    }
    // SAFETY: one processor runs this, and `IN_USE` was clear, so there is no
    // other reference: an interrupt that comes in the middle of `f` finds it
    // set and leaves. No `f` waits or lets another thread run.
    let state = unsafe { &mut *addr_of_mut!(STATE) };
    f(state);
    let port = match &state.work {
        Some((_, eject)) => eject.place().command,
        None => 0,
    };
    CHANNEL.store(port, Relaxed);
    IN_USE.store(false, Relaxed);
}

/// Note where a drive may be. Asks no drive anything.
pub(crate) fn init(scan: &Scan) {
    with_state(|state| {
        let mut slots = state.channels.iter_mut();
        let controllers = scan
            .devices
            .iter()
            .flatten()
            .filter(|dev| (dev.class, dev.subclass) == (0x01, 0x01));
        for dev in controllers {
            let bars = [0x10, 0x14, 0x18, 0x1C].map(|at| crate::pci::read32(dev.location, at));
            let command = crate::pci::read32(dev.location, 0x04) & 0xFFFF;
            if command & 1 == 0 {
                // The I/O decode, which firmware normally leaves on. The upper
                // half is the status register, cleared by writing ones.
                crate::pci::write32(dev.location, 0x04, command | 1);
            }
            for channel in 0..2 {
                if let Some(ports) = pci::ide_channel(dev.prog_if, bars, channel)
                    && let Some(slot) = slots.next()
                {
                    *slot = Some(ports);
                }
            }
        }
    });
}

/// The eject at unit 0 of the first channel from `index` on.
fn search(channels: &[Option<IdeChannel>; CHANNELS], index: usize) -> Option<(usize, Eject)> {
    let (index, ports) = channels
        .iter()
        .enumerate()
        .skip(index)
        .find_map(|(at, ports)| Some((at, (*ports)?)))?;
    Some((index, at_unit(ports.command, ports.control, 0)))
}

fn at_unit(command: u16, control: u16, unit: u8) -> Eject {
    let place = Place {
        command,
        control,
        unit,
    };
    Eject::new(place, Ports.now_us())
}

fn none_found() {
    serial_println!("usb: eject: no optical drive");
}

/// The key was pressed. During an eject it says nothing new.
pub(crate) fn eject() {
    with_state(|state| {
        if state.work.is_none() {
            state.work = search(&state.channels, 0);
            if state.work.is_none() {
                none_found();
            }
        }
    });
}

/// Go on with the eject, if there is one. Never waits.
pub(crate) fn poll() {
    if CHANNEL.load(Relaxed) != 0 && !crate::ata::is_busy() {
        step();
    }
}

/// End what the eject does on the channel at `command`, before a disk command
/// there. Each thing asked of the drive has a limit, so this has an end.
#[inline(always)]
pub(crate) fn finish_on(command: u16) {
    if CHANNEL.load(Relaxed) == command {
        finish(command);
    }
}

#[cold]
#[inline(never)]
fn finish(command: u16) {
    let mut wait = Wait::for_disk();
    while CHANNEL.load(Relaxed) == command {
        step();
        if !wait.again() {
            wait = Wait::for_disk();
        }
    }
}

/// `#[inline(never)]`: the drive's answer, 512 bytes, stays out of the frames
/// of the callers.
#[inline(never)]
fn step() {
    with_state(|state| {
        let Some((index, eject)) = &mut state.work else {
            return;
        };
        let (index, place) = (*index, eject.place());
        let result = eject.step(&Ports);
        let found = eject.found();
        state.work = match result {
            Step::Working => return,
            Step::Ejected => {
                serial_println!("usb: eject: done");
                None
            }
            Step::Absent if place.unit == 0 => {
                Some((index, at_unit(place.command, place.control, 1)))
            }
            Step::Absent => next(state, index),
            Step::Failed(failure) => {
                serial_println!(
                    "usb: eject: {:?} at port {:#x} unit {}, status {:#04x} error {:#04x}",
                    failure.cause,
                    place.command,
                    place.unit,
                    failure.status,
                    failure.error
                );
                // Without a drive it is the channel that does not work, for
                // the other unit too.
                if found { None } else { next(state, index) }
            }
        };
    });
}

fn next(state: &State, index: usize) -> Option<(usize, Eject)> {
    let work = search(&state.channels, index + 1);
    if work.is_none() {
        none_found();
    }
    work
}
