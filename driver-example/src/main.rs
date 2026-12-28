//! The example driver of drivers#15, for `edu`, the teaching device of QEMU
//! (`docs/specs/edu.rst` there). It uses all that the kernel offers a PCI
//! driver: registers, an interrupt, DMA, a timer and memory.
//!
//! `start` sees that the device answers. Then the timer asks it for a factorial,
//! its interrupt brings the result, and DMA carries a page there and back. When
//! all of it was right the driver says so, and once more every second.

#![no_std]
#![no_main]

use core::cell::UnsafeCell;
use core::ptr::{null, null_mut};

use driver_load::abi::{self, Device, Driver, Kernel, event};
use driver_load::config;

#[unsafe(no_mangle)]
#[used]
pub static reemplazo_driver_v1: Driver = Driver {
    size: size_of::<Driver>() as u32,
    version: abi::VERSION,
    start,
    stop,
    event: on_event,
};

/// Its registers: what it is, "are you there", the factorial, and the
/// interrupt's and the DMA's.
const IDENTITY: usize = 0x00;
const ECHO: usize = 0x04;
const FACTORIAL: usize = 0x08;
const STATUS: usize = 0x20;
const INTERRUPT_STATUS: usize = 0x24;
const INTERRUPT_DONE: usize = 0x64;
const DMA_FROM: usize = 0x80;
const DMA_TO: usize = 0x88;
const DMA_LEN: usize = 0x90;
const DMA_COMMAND: usize = 0x98;

const TELL_WHEN_DONE: u32 = 0x80;
const FACTORIAL_DONE: u32 = 0x01;
const DMA_DONE: u32 = 0x100;
/// Where the device's own memory is, for its DMA.
const DEVICE_MEMORY: u64 = 0x4_0000;
const DMA_START: u32 = 1;
const DMA_TO_MEMORY: u32 = 2;
const DMA_TELL: u32 = 4;

const N: u32 = 10;
const N_FACTORIAL: u32 = 3_628_800;
const HALF: usize = 2048;
const SECOND_US: u64 = 1_000_000;

#[derive(Clone, Copy, PartialEq)]
enum Doing {
    Factorial,
    DmaOut,
    DmaBack,
    Working,
}

struct State {
    kernel: *const Kernel,
    registers: *mut u8,
    page: *mut u8,
    physical: u64,
    notes: *mut u8,
    doing: Doing,
}

struct StateCell(UnsafeCell<State>);

// SAFETY: the kernel calls the driver from one processor with interrupts off,
// one call at a time, and nothing else runs this module's code.
unsafe impl Sync for StateCell {}

static STATE: StateCell = StateCell(UnsafeCell::new(State {
    kernel: null(),
    registers: null_mut(),
    page: null_mut(),
    physical: 0,
    notes: null_mut(),
    doing: Doing::Factorial,
}));

impl State {
    fn kernel(&self) -> &Kernel {
        // SAFETY: `start` stored it, before anything else here runs, and the
        // table is good until `stop` returns.
        unsafe { &*self.kernel }
    }

    fn say(&self, text: &str) {
        (self.kernel().log)(text.as_ptr(), text.len());
    }

    fn read(&self, at: usize) -> u32 {
        // SAFETY: `start` got the registers from `bar_map`, and found that they
        // are longer than the last one named above.
        unsafe { self.registers.add(at).cast::<u32>().read_volatile() }
    }

    fn write(&self, at: usize, value: u32) {
        // SAFETY: as in `read`.
        unsafe { self.registers.add(at).cast::<u32>().write_volatile(value) }
    }

    fn write_long(&self, at: usize, value: u64) {
        // SAFETY: as in `read`. The device takes 8 bytes at once here.
        unsafe { self.registers.add(at).cast::<u64>().write_volatile(value) }
    }

    fn dma(&self, from: u64, to: u64, direction: u32) {
        self.write_long(DMA_FROM, from);
        self.write_long(DMA_TO, to);
        self.write_long(DMA_LEN, HALF as u64);
        self.write(DMA_COMMAND, DMA_START | direction | DMA_TELL);
    }

    fn start(&mut self) -> i32 {
        let mut len = 0;
        self.registers = (self.kernel().bar_map)(0, &mut len);
        if self.registers.is_null() || len < 0x100 {
            return abi::error::INVALID;
        }
        let (identity, echo) = (self.read(IDENTITY), 0x1234_5678);
        self.write(ECHO, echo);
        if identity & 0xFFFF != 0x00ED || self.read(ECHO) != !echo {
            return abi::error::INVALID;
        }
        self.notes = (self.kernel().alloc)(1000, 16);
        self.page = (self.kernel().dma_alloc)(2 * HALF, &mut self.physical);
        if self.notes.is_null() || self.page.is_null() {
            return abi::error::NO_MEMORY;
        }
        let command = (self.kernel().pci_read)(config::COMMAND.into());
        let command = config::with(command, config::BUS_MASTER);
        for done in [
            (self.kernel().pci_write)(config::COMMAND.into(), command),
            (self.kernel().irq_enable)(),
            (self.kernel().timer_set)(1),
        ] {
            if done < 0 {
                return done;
            }
        }
        if cfg!(feature = "fails-to-start") {
            // The device goes on writing to the page and interrupting, as one
            // does that was left alone in the middle.
            self.dma(DEVICE_MEMORY, self.physical, DMA_TO_MEMORY);
            return -5;
        }
        if cfg!(feature = "hangs") {
            loop {
                core::hint::spin_loop();
            }
        }
        self.doing = Doing::Factorial;
        0
    }

    fn timer(&mut self) {
        if self.doing == Doing::Working {
            self.say("still working");
            (self.kernel().timer_set)(SECOND_US);
        } else {
            self.write(STATUS, TELL_WHEN_DONE);
            self.write(FACTORIAL, N);
        }
    }

    fn interrupt(&mut self) {
        let asked = self.read(INTERRUPT_STATUS);
        self.write(INTERRUPT_DONE, asked);
        match self.doing {
            Doing::Factorial if asked & FACTORIAL_DONE != 0 => {
                if self.read(FACTORIAL) != N_FACTORIAL {
                    return self.say("the factorial is wrong");
                }
                for at in 0..HALF {
                    // SAFETY: `page` has twice `HALF` bytes, and no transfer
                    // uses it now.
                    unsafe { self.page.add(at).write_volatile(pattern(at)) };
                }
                self.doing = Doing::DmaOut;
                self.dma(self.physical, DEVICE_MEMORY, 0);
            }
            Doing::DmaOut if asked & DMA_DONE != 0 => {
                self.doing = Doing::DmaBack;
                let half = self.physical + HALF as u64;
                self.dma(DEVICE_MEMORY, half, DMA_TO_MEMORY);
            }
            Doing::DmaBack if asked & DMA_DONE != 0 => {
                // SAFETY: as above; the transfer that wrote it is over.
                let came_back =
                    |at| unsafe { self.page.add(HALF + at).read_volatile() } == pattern(at);
                if !(0..HALF).all(came_back) {
                    return self.say("the page came back different");
                }
                self.doing = Doing::Working;
                self.say("the device works: registers, interrupt, DMA and timer");
                (self.kernel().timer_set)(SECOND_US);
            }
            // Of another device on the same line.
            _ => {}
        }
    }
}

fn pattern(at: usize) -> u8 {
    (at * 7 + at / 256) as u8 ^ 0x5A
}

extern "C" fn start(kernel: *const Kernel, device: *const Device) -> i32 {
    // SAFETY: the kernel passes both tables, good until `stop` returns.
    let (table, device) = unsafe { (&*kernel, &*device) };
    if table.version != abi::VERSION
        || (table.size as usize) < size_of::<Kernel>()
        || device.bus != abi::BUS_PCI
        || (device.vendor, device.device) != (0x1234, 0x11E8)
    {
        return abi::error::UNSUPPORTED;
    }
    // SAFETY: see `StateCell`; no other call of the driver is running.
    let state = unsafe { &mut *STATE.0.get() };
    state.kernel = kernel;
    state.start()
}

extern "C" fn stop() {
    // SAFETY: as in `start`.
    let state = unsafe { &mut *STATE.0.get() };
    state.write(STATUS, 0);
    // One of its two blocks, so that the kernel takes back the other.
    (state.kernel().free)(state.notes);
    state.say("stopped");
}

extern "C" fn on_event(kind: u32, _value: u64) {
    // SAFETY: as in `start`.
    let state = unsafe { &mut *STATE.0.get() };
    match kind {
        event::TIMER => state.timer(),
        event::INTERRUPT => state.interrupt(),
        _ => {}
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    // SAFETY: an instruction that always faults, which the kernel reports with
    // its address. A driver that panics cannot be ended alone yet.
    unsafe { core::arch::asm!("ud2", options(noreturn, nomem, nostack)) }
}
