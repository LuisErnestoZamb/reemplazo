//! Interface version 1, approved by the operator on 2026-12-27. Any change to
//! what is in memory here means to compile every driver again.
//!
//! Both tables start with their size and version, and hold only `extern "C"`
//! functions, integers and pointers. There is no floating point: the kernel
//! does not save those registers for a driver.
//!
//! # Rules for a driver
//!
//! - The kernel calls it with interrupts off, one call at a time, on a stack of
//!   32 KiB. Each call returns within 1 ms and never waits.
//! - It uses the kernel's functions only while it is being called.
//! - `alloc`, `free`, `dma_alloc` and `dma_free` work in `start` and `stop`, not
//!   in `event`, which runs inside an interrupt.
//! - After `stop`, or a `start` that did not return 0, the kernel takes back
//!   everything the driver still has. `stop` is not called after such a start.

/// Of the interface, in both tables.
pub const VERSION: u32 = 1;
/// The one symbol a module exports: a [`Driver`].
pub const SYMBOL: &str = "reemplazo_driver_v1";

/// What a driver offers.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Driver {
    /// `size_of::<Driver>()`.
    pub size: u32,
    pub version: u32,
    /// 0 when the device works. Both pointers are good until `stop` returns.
    pub start: extern "C" fn(kernel: *const Kernel, device: *const Device) -> i32,
    pub stop: extern "C" fn(),
    /// `kind` is one of [`event`].
    pub event: extern "C" fn(kind: u32, value: u64),
}

/// What an event is about.
pub mod event {
    /// The time of `timer_set` came. The value is 0.
    pub const TIMER: u32 = 1;
    /// The device's interrupt line, which is the value. Other devices may share
    /// it. The device has to stop asking before the call returns.
    pub const INTERRUPT: u32 = 2;
    /// The transfer with this number is over.
    pub const USB: u32 = 3;
}

/// What the kernel offers. A function that returns an `i32` returns 0 or more
/// when it worked, and one of [`error`] when not; one that returns a pointer
/// returns null when not.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Kernel {
    /// `size_of::<Kernel>()`.
    pub size: u32,
    pub version: u32,
    /// A line of text for the kernel's log.
    pub log: extern "C" fn(text: *const u8, len: usize),
    /// Microseconds, of a clock that only goes forward.
    pub now_us: extern "C" fn() -> u64,
    /// One [`event::TIMER`], at the first tick (every 10 ms) after `us`
    /// microseconds. A second call replaces the first, and 0 cancels it.
    pub timer_set: extern "C" fn(us: u64) -> i32,
    /// Zeroed memory. `align` is a power of two up to 4096.
    pub alloc: extern "C" fn(size: usize, align: usize) -> *mut u8,
    pub free: extern "C" fn(memory: *mut u8) -> i32,
    /// Zeroed pages in one piece below 4 GiB. `*physical` is what the device
    /// has to be told.
    pub dma_alloc: extern "C" fn(size: usize, physical: *mut u64) -> *mut u8,
    pub dma_free: extern "C" fn(memory: *mut u8) -> i32,
    /// A dword of the device's configuration space. `u32::MAX` when refused.
    pub pci_read: extern "C" fn(offset: u32) -> u32,
    /// Not the base addresses: those are the kernel's.
    pub pci_write: extern "C" fn(offset: u32, value: u32) -> i32,
    /// The registers behind base address `index`, and how many bytes they are.
    pub bar_map: extern "C" fn(index: u32, len: *mut u64) -> *mut u8,
    /// From now on the device's interrupts are events.
    pub irq_enable: extern "C" fn() -> i32,
    /// Begin a transfer, and get its number.
    pub usb_submit: extern "C" fn(endpoint: u32, data: *mut u8, len: usize) -> i32,
    pub usb_cancel: extern "C" fn(transfer: i32) -> i32,
}

pub mod error {
    /// An argument is wrong, or the device has no such thing.
    pub const INVALID: i32 = -22;
    /// No memory, or more than one driver may have.
    pub const NO_MEMORY: i32 = -12;
    /// Not in this call.
    pub const NOT_NOW: i32 = -1;
    /// Not for this device's bus, or not on this machine.
    pub const UNSUPPORTED: i32 = -95;
}

/// [`Device::bus`].
pub const BUS_PCI: u32 = 1;
pub const BUS_USB: u32 = 2;

/// The device the driver was started for.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    /// `size_of::<Device>()`.
    pub size: u32,
    pub version: u32,
    pub bus: u32,
    /// On PCI, `bus << 16 | device << 8 | function`.
    pub location: u32,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem: u16,
    pub class: u8,
    pub subclass: u8,
    /// On PCI the programming interface, on USB the protocol.
    pub interface: u8,
    pub revision: u8,
}
