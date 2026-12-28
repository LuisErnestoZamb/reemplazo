//! What a driver has, and that all of it comes back.

use std::cell::RefCell;

use driver_load::abi;
use driver_load::config::{self, Bar};
use driver_load::lifecycle::{self, Host};
use driver_load::resources::{DMA_CAP, Ledger, MAX_HELD, MEMORY_CAP, PAGE, Refused, Resource};

const fn memory(at: usize, size: usize) -> Resource {
    Resource::Memory { at, size, align: 8 }
}

const fn dma(at: usize, pages: usize) -> Resource {
    Resource::Dma { at, pages }
}

#[derive(Debug, PartialEq)]
enum Step {
    Start,
    Stop,
    Silence,
    Back(Resource),
}

/// A kernel whose driver takes `wants` in `start`, and answers `answer`.
struct Fake {
    ledger: RefCell<Ledger>,
    steps: RefCell<Vec<Step>>,
    wants: Vec<Resource>,
    answer: i32,
}

impl Fake {
    fn new(wants: &[Resource], answer: i32) -> Self {
        Self {
            ledger: RefCell::new(Ledger::new()),
            steps: RefCell::default(),
            wants: wants.to_vec(),
            answer,
        }
    }

    fn step(&self, step: Step) {
        self.steps.borrow_mut().push(step);
    }
}

impl Host for Fake {
    fn call_start(&self) -> i32 {
        self.step(Step::Start);
        for &resource in &self.wants {
            self.ledger.borrow_mut().add(resource).unwrap();
        }
        self.answer
    }

    fn call_stop(&self) {
        self.step(Step::Stop);
    }

    fn silence(&self) {
        self.step(Step::Silence);
    }

    fn take(&self) -> Option<Resource> {
        self.ledger.borrow_mut().take()
    }

    fn give_back(&self, resource: Resource) {
        self.step(Step::Back(resource));
    }
}

const WANTS: [Resource; 5] = [
    Resource::Registers(0),
    memory(0x1000, 100),
    dma(0x20_0000, 3),
    Resource::Interrupt(11),
    memory(0x2000, 50),
];

/// The device is silent first, then the interrupt goes, then the memory.
fn all_back() -> Vec<Step> {
    let [registers, first, pages, interrupt, second] = WANTS.map(Step::Back);
    vec![Step::Silence, interrupt, registers, first, pages, second]
}

#[test]
fn a_failed_start_gives_everything_back() {
    let fake = Fake::new(&WANTS, -5);
    assert_eq!(lifecycle::start(&fake), Err(-5));
    let mut steps = vec![Step::Start];
    steps.extend(all_back());
    assert_eq!(*fake.steps.borrow(), steps);
    assert!(fake.ledger.borrow().is_empty());
    // Anything but 0 is a failure.
    assert_eq!(lifecycle::start(&Fake::new(&[], 1)), Err(1));
}

#[test]
fn a_stop_gives_everything_back() {
    let fake = Fake::new(&WANTS, 0);
    assert_eq!(lifecycle::start(&fake), Ok(()));
    assert_eq!(*fake.steps.borrow(), [Step::Start]);
    assert_eq!(fake.ledger.borrow().len(), WANTS.len());
    lifecycle::stop(&fake);
    let mut steps = vec![Step::Start, Step::Stop];
    steps.extend(all_back());
    assert_eq!(*fake.steps.borrow(), steps);
    assert!(fake.ledger.borrow().is_empty());
}

#[test]
fn a_driver_gives_back_only_what_is_its_own() {
    let mut ledger = Ledger::new();
    ledger.add(memory(0x1000, 100)).unwrap();
    ledger.add(dma(0x3000, 1)).unwrap();
    assert_eq!(ledger.take_memory(0x1001), None);
    assert_eq!(ledger.take_memory(0x3000), None);
    assert_eq!(ledger.take_dma(0x1000), None);
    assert_eq!(ledger.take_memory(0x1000), Some(memory(0x1000, 100)));
    // Not twice.
    assert_eq!(ledger.take_memory(0x1000), None);
    assert_eq!(ledger.take_dma(0x3000), Some(dma(0x3000, 1)));
    assert!(ledger.is_empty());
}

#[test]
fn a_driver_has_limits() {
    let mut ledger = Ledger::new();
    ledger.add(memory(1, MEMORY_CAP)).unwrap();
    assert_eq!(ledger.add(memory(2, 1)), Err(Refused::TooMuchMemory));
    ledger.add(dma(3, DMA_CAP / PAGE)).unwrap();
    assert_eq!(ledger.add(dma(4, 1)), Err(Refused::TooMuchMemory));
    assert_eq!(ledger.add(dma(4, usize::MAX)), Err(Refused::TooMuchMemory));
    assert_eq!(ledger.len(), 2);
    // What came back can be had again.
    ledger.take_memory(1).unwrap();
    ledger.add(memory(2, MEMORY_CAP)).unwrap();

    let mut ledger = Ledger::new();
    for at in 0..MAX_HELD {
        ledger.add(memory(at, 1)).unwrap();
    }
    assert_eq!(ledger.add(Resource::Interrupt(5)), Err(Refused::TooMany));
    // One that was refused does not count.
    ledger.take_memory(0).unwrap();
    ledger.add(memory(0, MEMORY_CAP - MAX_HELD + 1)).unwrap();
}

/// Every driver has these numbers compiled in.
#[test]
fn the_interface_is_what_was_approved() {
    use core::mem::offset_of;
    assert_eq!(size_of::<abi::Driver>(), 32);
    assert_eq!(size_of::<abi::Kernel>(), 8 + 13 * 8);
    assert_eq!(size_of::<abi::Device>(), 28);
    let functions = [
        offset_of!(abi::Kernel, log),
        offset_of!(abi::Kernel, now_us),
        offset_of!(abi::Kernel, timer_set),
        offset_of!(abi::Kernel, alloc),
        offset_of!(abi::Kernel, free),
        offset_of!(abi::Kernel, dma_alloc),
        offset_of!(abi::Kernel, dma_free),
        offset_of!(abi::Kernel, pci_read),
        offset_of!(abi::Kernel, pci_write),
        offset_of!(abi::Kernel, bar_map),
        offset_of!(abi::Kernel, irq_enable),
        offset_of!(abi::Kernel, usb_submit),
        offset_of!(abi::Kernel, usb_cancel),
    ];
    assert!(functions.iter().enumerate().all(|(n, &at)| at == 8 + 8 * n));
    let driver = [
        offset_of!(abi::Driver, start),
        offset_of!(abi::Driver, stop),
        offset_of!(abi::Driver, event),
    ];
    assert_eq!(driver, [8, 16, 24]);
    assert_eq!((abi::VERSION, abi::SYMBOL), (1, "reemplazo_driver_v1"));
}

#[test]
fn a_driver_does_not_move_its_device() {
    assert_eq!(config::readable(0x10), Some(0x10));
    for wrong in [1, 6, 256, 0x100_0004, u32::MAX] {
        assert_eq!(config::readable(wrong), None);
    }
    for fine in [0x04, 0x0C, 0x28, 0x3C, 0x40, 0xFC] {
        assert_eq!(config::writable(fine), Some(fine as u8));
    }
    for bar in [0x10, 0x14, 0x18, 0x1C, 0x20, 0x24, 0x30] {
        assert_eq!(config::writable(bar), None);
    }
}

#[test]
fn a_silent_device_neither_writes_nor_interrupts() {
    // The status half reads as set bits, and writing them would clear them.
    assert_eq!(config::silent(0xFFFF_0007), 0x0403);
    assert_eq!(config::with(0xFFFF_0001, config::BUS_MASTER), 0x0005);
    assert_eq!(config::without(0xFFFF_0407, config::INTERRUPT_OFF), 0x0007);
}

#[test]
fn only_lines_of_devices_are_given_out() {
    for line in [0, 1, 2, 8, 13, 16, 0xFF] {
        assert_eq!(config::interrupt_line(0x100 | line), None, "line {line}");
    }
    assert_eq!(config::interrupt_line(0x010B), Some(11));
}

#[test]
fn registers_are_where_the_kernel_reaches() {
    let bar = |low, high, low_mask, high_mask| config::bar(low, high, low_mask, high_mask);
    let megabyte = Bar {
        address: 0xFEA0_0000,
        len: 1 << 20,
    };
    assert_eq!(bar(0xFEA0_0000, 7, 0xFFF0_0000, 7), Some(megabyte));
    // 64 bits, prefetchable, below 4 GiB.
    assert_eq!(bar(0xFEA0_000C, 0, 0xFFF0_000C, u32::MAX), Some(megabyte));
    // Ports, an empty one, above 4 GiB, over its end, and in low memory.
    assert_eq!(bar(0xC001, 0, 0xFFFF_FFE1, 0), None);
    assert_eq!(bar(0, 0, 0, 0), None);
    assert_eq!(bar(0xFEA0_000C, 1, 0xFFF0_000C, u32::MAX), None);
    assert_eq!(bar(4, 0, 4, u32::MAX), None);
    assert_eq!(bar(0, 0, 0xFFFF_F000, 0), None);
    assert_eq!(bar(0xA_0000, 0, 0xFFFF_0000, 0), None);
    // A device that answers nonsense.
    assert_eq!(bar(0xFEA0_0000, 0, 0xF0F0_0000, 0), None);
    assert_eq!(bar(0xFEA0_8000, 0, 0xFFF0_0000, 0), None);
}
