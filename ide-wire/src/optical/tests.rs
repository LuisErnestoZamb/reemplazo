extern crate std;

use core::cell::{Cell, RefCell};
use std::vec::Vec;

use super::*;
use crate::{Data, Patience, ST_DRDY};

const COMMAND: u16 = 0x1F0;
const CONTROL: u16 = 0x3F6;
const READY: u8 = ST_DRDY;

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Nobody,
    HardDisk,
    /// Its word 0.
    Packet(u16),
}

const DVD: Unit = Unit::Packet(0x85C0);

/// A channel with two units.
struct Channel {
    units: [Unit; 2],
    regs: RefCell<[u8; 8]>,
    status: Cell<u8>,
    error: Cell<u8>,
    /// Reads of the status, after a command, while the drive is busy.
    slow: Cell<u32>,
    busy: Cell<u32>,
    /// News that the drive wants to tell before it obeys.
    news: Cell<u32>,
    /// Status and error for every eject.
    refuses: Cell<Option<(u8, u8)>>,
    hangs: Cell<bool>,
    packet: RefCell<Vec<u8>>,
    packets: RefCell<Vec<Packet>>,
    sense_words: Cell<u32>,
    commands: RefCell<Vec<u8>>,
    now: Cell<u64>,
}

impl Channel {
    fn new(units: [Unit; 2]) -> Self {
        Self {
            units,
            regs: RefCell::default(),
            status: Cell::new(READY),
            error: Cell::new(0),
            slow: Cell::new(0),
            busy: Cell::new(0),
            news: Cell::new(0),
            refuses: Cell::new(None),
            hangs: Cell::new(false),
            packet: RefCell::default(),
            packets: RefCell::default(),
            sense_words: Cell::new(0),
            commands: RefCell::default(),
            now: Cell::new(0),
        }
    }

    fn selected(&self) -> Unit {
        self.units[usize::from(self.regs.borrow()[6] >> 4 & 1)]
    }

    fn answer(&self, status: u8, error: u8) {
        self.status.set(status);
        self.error.set(error);
        self.busy.set(self.slow.get());
    }

    fn start(&self, command: u8) {
        self.commands.borrow_mut().push(command);
        match (self.selected(), command) {
            (Unit::Nobody, _) => {}
            (Unit::Packet(_), CMD_DEVICE_RESET) => {
                self.hangs.set(false);
                self.answer(0, 1);
            }
            (_, _) if self.status.get() & (ST_BSY | ST_DRQ) != 0 => panic!("a busy drive"),
            (Unit::Packet(_), CMD_IDENTIFY_PACKET) => self.answer(READY | ST_DRQ, 0),
            (Unit::Packet(_), CMD_PACKET) => {
                self.packet.borrow_mut().clear();
                self.answer(READY | ST_DRQ, 0);
            }
            (Unit::HardDisk, CMD_IDENTIFY_PACKET) => self.answer(READY | ST_ERR, 4),
            (_, other) => panic!("command {other:#x}"),
        }
    }

    fn run(&self, packet: Packet) {
        self.packets.borrow_mut().push(packet);
        if packet == eject_packet() {
            if self.hangs.get() {
                self.status.set(READY | ST_BSY);
            } else if self.news.get() > 0 {
                self.answer(READY | ST_ERR, UNIT_ATTENTION << 4);
            } else if let Some((status, error)) = self.refuses.get() {
                self.answer(status, error);
            } else {
                self.answer(READY, 0);
            }
        } else {
            assert_eq!(packet, sense_packet());
            self.news.set(self.news.get() - 1);
            self.sense_words.set(u32::from(SENSE_BYTES) / 2);
            self.answer(READY | ST_DRQ, 0);
        }
    }

    fn read_status(&self) -> u8 {
        if self.selected() == Unit::Nobody {
            return 0;
        }
        if self.busy.get() > 0 {
            self.busy.set(self.busy.get() - 1);
            return ST_BSY;
        }
        self.status.get()
    }

    /// Everything one press does at `unit`.
    fn eject(&self, unit: u8) -> Step {
        let place = Place {
            command: COMMAND,
            control: CONTROL,
            unit,
        };
        let mut eject = Eject::new(place, self.now.get());
        for _ in 0..5_000 {
            match eject.step(&self) {
                Step::Working => self.now.set(self.now.get() + 10_000),
                step => return step,
            }
        }
        panic!("it never ends");
    }

    fn ejects(&self) -> usize {
        let packets = self.packets.borrow();
        packets.iter().filter(|&&p| p == eject_packet()).count()
    }
}

struct Never;

impl Patience for Never {
    fn again(&mut self) -> bool {
        panic!("an eject does not wait")
    }
}

impl Io for &Channel {
    type Wait = Never;

    fn in8(&self, port: u16) -> u8 {
        match port {
            CONTROL => self.read_status(),
            p if p == COMMAND + STATUS => self.read_status(),
            p if p == COMMAND + ERROR => self.error.get(),
            p if p == COMMAND + LBA_MID => SENSE_BYTES,
            p if p == COMMAND + LBA_HIGH => 0,
            other => panic!("read of port {other:#x}"),
        }
    }

    fn out8(&self, port: u16, value: u8) {
        match port {
            p if p == COMMAND + STATUS => self.start(value),
            p if (COMMAND + 1..COMMAND + STATUS).contains(&p) => {
                assert_eq!(self.busy.get(), 0, "a register written while busy");
                self.regs.borrow_mut()[usize::from(p - COMMAND)] = value;
            }
            other => panic!("write to port {other:#x}"),
        }
    }

    fn in16(&self, port: u16) -> u16 {
        assert_eq!(port, COMMAND);
        let left = self.sense_words.get();
        self.sense_words.set(left.checked_sub(1).unwrap());
        if left == 1 {
            self.answer(READY, 0);
        }
        0
    }

    fn out16(&self, port: u16, value: u16) {
        assert_eq!((port, self.status.get()), (COMMAND, READY | ST_DRQ));
        self.packet.borrow_mut().extend(value.to_le_bytes());
        let packet = Packet::try_from(self.packet.borrow().as_slice());
        if let Ok(packet) = packet {
            self.run(packet);
        }
    }

    fn sector_in(&self, port: u16, out: &mut [u8; SECTOR]) {
        assert_eq!((port, self.status.get()), (COMMAND, READY | ST_DRQ));
        let Unit::Packet(config) = self.selected() else {
            panic!("no packet device");
        };
        out[..2].copy_from_slice(&config.to_le_bytes());
        self.answer(READY, 0);
    }

    fn now_us(&self) -> u64 {
        self.now.get()
    }

    fn out32(&self, _: u16, _: u32) {
        unreachable!()
    }
    fn sector_out(&self, _: u16, _: &[u8; SECTOR]) {
        unreachable!()
    }
    fn patience(&self) -> Never {
        Never
    }
    fn delay_us(&self, _: u64) {
        unreachable!()
    }
    fn between_commands(&self) {
        unreachable!()
    }
    fn dma_begin(&self, _: &Data<'_>) -> Option<u32> {
        unreachable!()
    }
    fn dma_take(&self, _: &mut [u8]) {
        unreachable!()
    }
}

#[test]
fn the_packet_is_start_stop_unit_with_eject() {
    assert_eq!(eject_packet(), [0x1B, 0, 0, 0, 0x02, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn only_an_atapi_cd_rom_is_an_optical_drive() {
    let optical = |config: u16| {
        let mut block = [0; SECTOR];
        block[..2].copy_from_slice(&config.to_le_bytes());
        is_optical(&block)
    };
    assert!(optical(0x85C0)); // a DVD drive with a tray
    assert!(optical(0x8500));
    for config in [
        0x0040, // a hard disk
        0x0500, // type 5, but no packet device
        0x8000, // a packet device that is a disk
        0x8180, // a tape
        0x848A, // a CompactFlash card
        0x0000, 0xFFFF,
    ] {
        assert!(!optical(config), "{config:#06x}");
    }
}

#[test]
fn the_drive_ejects_on_either_unit() {
    for (units, unit) in [([DVD, Unit::Nobody], 0), ([Unit::HardDisk, DVD], 1)] {
        for slow in [0, 7, 200] {
            let channel = Channel::new(units);
            channel.slow.set(slow);
            assert_eq!(channel.eject(unit), Step::Ejected);
            assert_eq!(*channel.packets.borrow(), [eject_packet()]);
            assert_eq!(
                *channel.commands.borrow(),
                [CMD_IDENTIFY_PACKET, CMD_PACKET]
            );
        }
    }
}

#[test]
fn nothing_else_gets_a_packet() {
    for unit in [Unit::Nobody, Unit::HardDisk, Unit::Packet(0x8000)] {
        let channel = Channel::new([unit, Unit::Nobody]);
        assert_eq!(channel.eject(0), Step::Absent);
        assert_eq!(channel.eject(1), Step::Absent);
        assert!(!channel.commands.borrow().contains(&CMD_PACKET));
    }
    // No channel at all.
    let channel = Channel::new([DVD, DVD]);
    channel.status.set(0xFF);
    assert_eq!(channel.eject(0), Step::Absent);
    assert!(channel.commands.borrow().is_empty());
}

#[test]
fn a_drive_that_never_got_a_command_says_zero() {
    let channel = Channel::new([DVD, Unit::Nobody]);
    channel.status.set(0);
    assert_eq!(channel.eject(0), Step::Ejected);
}

#[test]
fn a_changed_disc_is_acknowledged_first() {
    let channel = Channel::new([DVD, Unit::Nobody]);
    channel.news.set(1);
    assert_eq!(channel.eject(0), Step::Ejected);
    let want = [eject_packet(), sense_packet(), eject_packet()];
    assert_eq!(*channel.packets.borrow(), want);
    assert_eq!(channel.sense_words.get(), 0, "the answer was read");

    // A drive that always has news is given up.
    let channel = Channel::new([DVD, Unit::Nobody]);
    channel.news.set(100);
    assert!(matches!(channel.eject(0), Step::Failed(_)));
    assert_eq!(channel.ejects(), usize::from(TRIES));
}

#[test]
fn a_refusal_is_final() {
    let channel = Channel::new([DVD, Unit::Nobody]);
    channel.refuses.set(Some((READY | ST_ERR, 0x50)));
    let failure = Failure {
        cause: Cause::Refused,
        status: READY | ST_ERR,
        error: 0x50,
    };
    assert_eq!(channel.eject(0), Step::Failed(failure));
    assert_eq!(channel.ejects(), 1);
    assert!(!channel.commands.borrow().contains(&CMD_DEVICE_RESET));
}

#[test]
fn a_drive_that_hangs_is_given_up_and_leaves_the_channel() {
    let channel = Channel::new([DVD, Unit::Nobody]);
    channel.hangs.set(true);
    let Step::Failed(failure) = channel.eject(0) else {
        panic!("it did not fail");
    };
    assert_eq!(failure.cause, Cause::Timeout);
    assert!((LIMIT_US..2 * LIMIT_US).contains(&channel.now.get()));
    assert_eq!(channel.commands.borrow().last(), Some(&CMD_DEVICE_RESET));
    assert_eq!(channel.status.get() & (ST_BSY | ST_DRQ), 0);
    assert_eq!(channel.eject(0), Step::Ejected, "the next press");
}

#[test]
fn a_busy_channel_is_not_touched() {
    let channel = Channel::new([Unit::HardDisk, DVD]);
    channel.status.set(READY | ST_BSY);
    let Step::Failed(failure) = channel.eject(1) else {
        panic!("it did not fail");
    };
    assert_eq!(failure.cause, Cause::Timeout);
    assert!(channel.commands.borrow().is_empty());
}

#[test]
fn a_drive_that_finished_while_nobody_looked_is_not_late() {
    let channel = Channel::new([DVD, Unit::Nobody]);
    let place = Place {
        command: COMMAND,
        control: CONTROL,
        unit: 0,
    };
    let mut eject = Eject::new(place, 0);
    let end = loop {
        channel.now.set(channel.now.get() + 3 * LIMIT_US);
        match eject.step(&&channel) {
            Step::Working => {}
            step => break step,
        }
    };
    assert_eq!(end, Step::Ejected);
}
