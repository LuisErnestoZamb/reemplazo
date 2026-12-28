//! The functions that a driver may call: `driver_load::abi::Kernel`.
//!
//! None says for which driver it is called, because the kernel knows whom it
//! called: a driver reaches its own device only. Outside such a call all of
//! them refuse. They run with interrupts off, on the timer's stack.

use core::alloc::Layout;
use core::fmt;
use core::ptr::{null_mut, slice_from_raw_parts};
use core::sync::atomic::Ordering::Relaxed;

use driver_load::abi::{self, error};
use driver_load::config;
use driver_load::module::PAGE;
use driver_load::resources::{DMA_CAP, MEMORY_CAP, Resource};

use super::{Loaded, MAY_ALLOCATE, RUNNING, give_back, with, with_driver};
use crate::pci::{self, Location};
use crate::{clock, heap, memory, pic};

pub(super) static KERNEL: abi::Kernel = abi::Kernel {
    size: size_of::<abi::Kernel>() as u32,
    version: abi::VERSION,
    log,
    now_us: now,
    timer_set,
    alloc,
    free,
    dma_alloc,
    dma_free,
    pci_read,
    pci_write,
    bar_map,
    irq_enable,
    usb_submit,
    usb_cancel,
};

/// With the driver that is being called. `None` when none is.
fn own<R>(f: impl FnOnce(&mut Loaded) -> R) -> Option<R> {
    with_driver(RUNNING.load(Relaxed).checked_sub(1)?, f)
}

fn location() -> Option<Location> {
    own(|loaded| loaded.device.location)
}

/// Taking memory from the heap or the frames may take long, and `heap` allows
/// it in no interrupt.
fn may_allocate() -> bool {
    RUNNING.load(Relaxed) != 0 && MAY_ALLOCATE.load(Relaxed)
}

/// The driver has `resource` now, or it goes back.
fn keep(resource: Resource) -> bool {
    let kept = own(|loaded| loaded.held.add(resource).is_ok()) == Some(true);
    if !kept {
        give_back(resource);
    }
    kept
}

const LINE: usize = 100;
const LINES: usize = 16;

/// A line of a driver's, with its name.
#[derive(Clone, Copy)]
pub(super) struct Line {
    text: [u8; LINE],
    len: usize,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let printable = |&byte: &u8| match byte {
            b' '..=b'~' => char::from(byte),
            _ => '?',
        };
        let mut text = self.text[..self.len].iter().map(printable);
        text.try_for_each(|c| fmt::Write::write_char(f, c))
    }
}

/// What drivers said and is not printed yet: an event may come in the middle of
/// another line.
pub(super) struct Said {
    lines: [Line; LINES],
    first: usize,
    len: usize,
    lost: usize,
}

impl Said {
    pub(super) const fn new() -> Self {
        Self {
            lines: [Line {
                text: [0; LINE],
                len: 0,
            }; LINES],
            first: 0,
            len: 0,
            lost: 0,
        }
    }

    pub(super) fn push(&mut self, name: &str, text: &[u8]) {
        if self.len == LINES {
            self.lost += 1;
            return;
        }
        let line = &mut self.lines[(self.first + self.len) % LINES];
        self.len += 1;
        let all = [b"driver ", name.as_bytes(), b": ", text];
        line.len = 0;
        for (to, &from) in line.text.iter_mut().zip(all.into_iter().flatten()) {
            *to = from;
            line.len += 1;
        }
    }

    pub(super) fn pop(&mut self) -> Option<Line> {
        if self.len == 0 {
            if core::mem::take(&mut self.lost) == 0 {
                return None;
            }
            self.push("host", b"lines were lost");
        }
        let line = self.lines[self.first];
        self.first = (self.first + 1) % LINES;
        self.len -= 1;
        Some(line)
    }
}

extern "C" fn log(text: *const u8, len: usize) {
    let place = RUNNING.load(Relaxed).checked_sub(1);
    let (Some(place), false) = (place, text.is_null()) else {
        return;
    };
    // SAFETY: a driver passes `len` readable bytes, which it does not change
    // while it waits for this call; no more than a line of them is read.
    let text = unsafe { &*slice_from_raw_parts(text, len.min(LINE)) };
    with(|shared| {
        if let Some(loaded) = &shared.places[place] {
            shared.said.push(&loaded.name, text);
        }
    });
}

pub(super) fn now_us() -> u64 {
    clock::counts_to_us(clock::counter())
}

extern "C" fn now() -> u64 {
    now_us()
}

extern "C" fn timer_set(us: u64) -> i32 {
    let due = (us != 0).then(|| now_us().saturating_add(us));
    own(|loaded| loaded.timer = due).map_or(error::NOT_NOW, |()| 0)
}

extern "C" fn alloc(size: usize, align: usize) -> *mut u8 {
    if !may_allocate() || size == 0 || size > MEMORY_CAP || align > PAGE {
        return null_mut();
    }
    let Ok(layout) = Layout::from_size_align(size, align) else {
        return null_mut();
    };
    let Some(memory) = heap::alloc_for_program(layout) else {
        return null_mut();
    };
    let memory = memory.as_ptr();
    // SAFETY: the heap gave these `size` bytes to nobody else.
    unsafe { memory.write_bytes(0, size) };
    let at = memory as usize;
    match keep(Resource::Memory { at, size, align }) {
        true => memory,
        false => null_mut(),
    }
}

/// The same for both kinds: only what this driver got that way.
fn put_back(taken: impl FnOnce(&mut Loaded) -> Option<Resource>) -> i32 {
    if !may_allocate() {
        return error::NOT_NOW;
    }
    match own(taken).flatten() {
        Some(resource) => {
            give_back(resource);
            0
        }
        None => error::INVALID,
    }
}

extern "C" fn free(memory: *mut u8) -> i32 {
    put_back(|loaded| loaded.held.take_memory(memory as usize))
}

extern "C" fn dma_alloc(size: usize, physical: *mut u64) -> *mut u8 {
    if !may_allocate() || size == 0 || size > DMA_CAP || physical.is_null() {
        return null_mut();
    }
    let pages = size.div_ceil(PAGE);
    let Some(start) = memory::alloc_contiguous(pages as u64) else {
        return null_mut();
    };
    let memory = start as usize as *mut u8;
    // SAFETY: these frames were free, so they are RAM that nobody else has, and
    // all RAM below 4 GiB is mapped where it is.
    unsafe { memory.write_bytes(0, pages * PAGE) };
    if !keep(Resource::Dma {
        at: start as usize,
        pages,
    }) {
        return null_mut();
    }
    // SAFETY: a driver passes the address of a `u64` of its own.
    unsafe { physical.write(start) };
    memory
}

extern "C" fn dma_free(memory: *mut u8) -> i32 {
    put_back(|loaded| loaded.held.take_dma(memory as usize))
}

extern "C" fn pci_read(offset: u32) -> u32 {
    match (location(), config::readable(offset)) {
        (Some(at), Some(offset)) => pci::read32(at, offset),
        _ => u32::MAX,
    }
}

extern "C" fn pci_write(offset: u32, value: u32) -> i32 {
    let Some(at) = location() else {
        return error::NOT_NOW;
    };
    let Some(offset) = config::writable(offset) else {
        return error::INVALID;
    };
    pci::write32(at, offset, value);
    0
}

extern "C" fn bar_map(index: u32, len: *mut u64) -> *mut u8 {
    const FIRST: u8 = 0x10;
    const BARS: u8 = 6;
    let Some(at) = location() else {
        return null_mut();
    };
    let Some(index) = u8::try_from(index).ok().filter(|&index| index < BARS) else {
        return null_mut();
    };
    let register = FIRST + index * 4;
    let low = pci::read32(at, register);
    let wide = config::is_wide(low);
    if wide && index + 1 == BARS {
        return null_mut();
    }

    // It says how long it is after ones were written. Meanwhile it must not
    // answer: it would do so somewhere else.
    let command = pci::read32(at, config::COMMAND);
    let deaf = config::without(command, config::MEMORY_SPACE | config::BUS_MASTER);
    pci::write32(at, config::COMMAND, deaf);
    let measure = |register| {
        let was = pci::read32(at, register);
        pci::write32(at, register, u32::MAX);
        let mask = pci::read32(at, register);
        pci::write32(at, register, was);
        (was, mask)
    };
    let (low, low_mask) = measure(register);
    let (high, high_mask) = if wide { measure(register + 4) } else { (0, 0) };
    let bar = config::bar(low, high, low_mask, high_mask);
    let on = if bar.is_some() {
        config::MEMORY_SPACE
    } else {
        0
    };
    pci::write32(at, config::COMMAND, config::with(command, on));

    let (Some(bar), false) = (bar, len.is_null()) else {
        return null_mut();
    };
    let registers = Resource::Registers(index);
    let kept = own(|loaded| loaded.held.has(registers) || loaded.held.add(registers).is_ok());
    if kept != Some(true) {
        return null_mut();
    }
    // SAFETY: a driver passes the address of a `u64` of its own.
    unsafe { len.write(bar.len) };
    // Everything below 4 GiB is mapped where it is, and the firmware makes the
    // devices' part of it uncached, as the kernel's own drivers rely on too.
    bar.address as usize as *mut u8
}

extern "C" fn irq_enable() -> i32 {
    const LINE_REGISTER: u8 = 0x3C;
    let Some(at) = location() else {
        return error::NOT_NOW;
    };
    let Some(line) = config::interrupt_line(pci::read32(at, LINE_REGISTER)) else {
        return error::UNSUPPORTED;
    };
    let interrupt = Resource::Interrupt(line);
    let kept = own(|loaded| loaded.held.has(interrupt) || loaded.held.add(interrupt).is_ok());
    if kept != Some(true) {
        return error::NO_MEMORY;
    }
    let command = pci::read32(at, config::COMMAND);
    let on = config::without(command, config::INTERRUPT_OFF);
    pci::write32(at, config::COMMAND, on);
    pic::set_masked(line, false);
    0
}

extern "C" fn usb_submit(_endpoint: u32, _data: *mut u8, _len: usize) -> i32 {
    error::UNSUPPORTED
}

extern "C" fn usb_cancel(_transfer: i32) -> i32 {
    error::UNSUPPORTED
}
