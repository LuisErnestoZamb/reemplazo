extern crate std;

use core::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::vec::Vec;
use std::{vec, vec::IntoIter};

use super::*;

const COMMAND: u16 = 0x20C0;
const ALTERNATE: u16 = 0x20EA;
const MASTER: u16 = 0x20A8;
const TABLE: u32 = 0x1000;

/// What goes wrong with one data command.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// Status and error registers.
    Refuse(u8, u8),
    /// Busy until a reset.
    Hang,
    /// The controller reports an error.
    Bus,
    /// The disk ends before the controller has all of it.
    Short,
    /// The disk wants to go on afterwards.
    Extra,
}

/// A controller with one disk, unit 1 of its channel.
#[derive(Default)]
struct Machine {
    image: RefCell<Vec<u8>>,
    regs: RefCell<[u8; 8]>,
    status: Cell<u8>,
    error: Cell<u8>,
    /// Bytes on their way through the data port, and where they go.
    port_in: RefCell<IntoIter<u8>>,
    port_out: Cell<Option<usize>>,
    bm_command: Cell<u8>,
    bm_status: Cell<u8>,
    bm_table: Cell<u32>,
    /// A DMA command the disk accepted.
    pending: Cell<Option<(u8, Fault)>>,
    buffer: RefCell<Vec<u8>>,
    faults: RefCell<VecDeque<Fault>>,
    /// Reads of the status until it is no longer busy.
    lingers: Cell<u32>,
    /// Never comes back from a reset.
    dead: Cell<bool>,
    /// The unit selected until now does not exist.
    other_is_absent: Cell<bool>,
    /// The controller does not let go.
    clings: Cell<bool>,
    commands: RefCell<Vec<(u8, u32, u32)>>,
    resets: Cell<u32>,
    now: Cell<u64>,
}

struct Turns<'a>(&'a Cell<u64>, u32);

impl Patience for Turns<'_> {
    fn again(&mut self) -> bool {
        self.1 += 1;
        if self.1 > 20 {
            self.0.set(self.0.get() + 10_000_000);
            return false;
        }
        true
    }
}

impl Machine {
    fn new(sectors: usize) -> Self {
        let machine = Self::default();
        *machine.image.borrow_mut() = (0..sectors * SECTOR).map(|i| (i / 7) as u8).collect();
        machine.status.set(ST_DRDY);
        machine
    }

    fn fail(&self, faults: impl IntoIterator<Item = Fault>) {
        self.faults.borrow_mut().extend(faults);
    }

    fn start(&self, command: u8) {
        let regs = *self.regs.borrow();
        assert_eq!(regs[6] & 0xF0, 0xF0, "unit 1, by LBA");
        assert_eq!(self.status.get() & (ST_BSY | ST_DRQ), 0, "a busy disk");
        let lba = u32::from_le_bytes([regs[3], regs[4], regs[5], regs[6] & 0x0F]);
        let count = u32::from(regs[2]);
        self.commands.borrow_mut().push((command, lba, count));
        self.error.set(0);
        self.status.set(ST_DRDY);
        let fault = self.faults.borrow_mut().pop_front().unwrap_or(Fault::None);
        match fault {
            Fault::Refuse(status, error) => {
                self.status.set(ST_DRDY | status);
                self.error.set(error);
                return;
            }
            Fault::Hang => {
                self.status.set(ST_DRDY | ST_BSY);
                return;
            }
            _ => {}
        }
        let at = lba as usize * SECTOR;
        match command {
            CMD_READ => {
                let sector = self.image.borrow()[at..at + SECTOR].to_vec();
                *self.port_in.borrow_mut() = sector.into_iter();
                self.status.set(ST_DRDY | ST_DRQ);
            }
            CMD_WRITE => {
                self.port_out.set(Some(at));
                self.status.set(ST_DRDY | ST_DRQ);
            }
            CMD_READ_DMA | CMD_WRITE_DMA => {
                self.pending.set(Some((command, fault)));
                self.status.set(ST_DRDY | ST_DRQ);
            }
            CMD_FLUSH => {}
            other => panic!("command {other:#x}"),
        }
        if fault == Fault::Extra {
            self.status.set(ST_DRDY | ST_DRQ);
        }
    }

    /// The controller and the disk move the data at once.
    fn run_dma(&self) {
        let Some((command, fault)) = self.pending.take() else {
            return;
        };
        assert_eq!(self.bm_table.get(), TABLE);
        let to_memory = self.bm_command.get() & BM_TO_MEMORY != 0;
        assert_eq!(to_memory, command == CMD_READ_DMA, "the wrong direction");
        if fault == Fault::Bus {
            self.bm_status.set(self.bm_status.get() | BM_ERROR);
            return;
        }
        let (_, lba, count) = *self.commands.borrow().last().unwrap();
        let range = lba as usize * SECTOR..(lba + count) as usize * SECTOR;
        let mut image = self.image.borrow_mut();
        let mut buffer = self.buffer.borrow_mut();
        assert_eq!(buffer.len(), range.len(), "the table is of another size");
        if fault != Fault::Short {
            if to_memory {
                buffer.copy_from_slice(&image[range]);
            } else {
                image[range].copy_from_slice(&buffer);
            }
            self.bm_status.set(self.bm_status.get() & !BM_ACTIVE);
        }
        self.bm_status.set(self.bm_status.get() | BM_INTERRUPT);
        let more = if fault == Fault::Extra { ST_DRQ } else { 0 };
        self.status.set(ST_DRDY | more);
    }

    fn count(&self, command: u8) -> usize {
        let commands = self.commands.borrow();
        commands.iter().filter(|c| c.0 == command).count()
    }
}

impl<'a> Io for &'a Machine {
    type Wait = Turns<'a>;

    fn in8(&self, port: u16) -> u8 {
        match port {
            ALTERNATE => {
                let status = self.status.get();
                if self.lingers.get() > 0 {
                    self.lingers.set(self.lingers.get() - 1);
                    if self.lingers.get() == 0 {
                        self.status.set(ST_DRDY);
                    }
                }
                status
            }
            p if p == COMMAND + STATUS => self.status.get(),
            p if p == COMMAND + ERROR => self.error.get(),
            p if p == MASTER + BM_COMMAND => self.bm_command.get(),
            p if p == MASTER + BM_STATUS => self.bm_status.get(),
            other => panic!("read of port {other:#x}"),
        }
    }

    fn out8(&self, port: u16, value: u8) {
        match port {
            ALTERNATE if value & 0x04 != 0 => {
                assert_eq!(self.bm_command.get() & BM_START, 0, "reset during DMA");
                self.resets.set(self.resets.get() + 1);
                self.status.set(ST_BSY);
            }
            ALTERNATE => {
                if !self.dead.get() {
                    self.pending.set(None);
                    self.error.set(1);
                    self.status.set(ST_DRDY);
                }
            }
            p if p == COMMAND + STATUS => self.start(value),
            p if (COMMAND + 1..COMMAND + STATUS).contains(&p) => {
                // Only after a reset nobody knows who is selected.
                let status = self.status.get();
                assert!(
                    matches!(status, 0x7F | 0xFF) || status & ST_BSY == 0 || self.resets.get() > 0,
                    "a register written while busy"
                );
                if p == COMMAND + DRIVE && self.other_is_absent.take() {
                    self.status.set(ST_DRDY);
                }
                self.regs.borrow_mut()[usize::from(p - COMMAND)] = value;
            }
            p if p == MASTER + BM_COMMAND => {
                let starts = value & !self.bm_command.get() & BM_START != 0;
                self.bm_command.set(value);
                if starts {
                    self.bm_status.set(self.bm_status.get() | BM_ACTIVE);
                    self.run_dma();
                } else if value & BM_START == 0 && !self.clings.get() {
                    self.bm_status.set(self.bm_status.get() & !BM_ACTIVE);
                }
            }
            p if p == MASTER + BM_STATUS => {
                let cleared = self.bm_status.get() & !(value & (BM_ERROR | BM_INTERRUPT));
                self.bm_status.set(cleared & 0x07 | value & 0x60);
            }
            other => panic!("write to port {other:#x}"),
        }
    }

    fn in16(&self, port: u16) -> u16 {
        panic!("a disk moves whole sectors, not a word of port {port:#x}")
    }

    fn out16(&self, port: u16, _: u16) {
        panic!("a disk moves whole sectors, not a word of port {port:#x}")
    }

    fn out32(&self, port: u16, value: u32) {
        assert_eq!(port, MASTER + BM_TABLE);
        assert_eq!(
            self.bm_status.get() & BM_ACTIVE,
            0,
            "a new table during DMA"
        );
        self.bm_table.set(value);
    }

    fn sector_in(&self, port: u16, out: &mut [u8; SECTOR]) {
        assert_eq!((port, self.status.get()), (COMMAND, ST_DRDY | ST_DRQ));
        for byte in out {
            *byte = self.port_in.borrow_mut().next().unwrap();
        }
        self.status.set(ST_DRDY);
    }

    fn sector_out(&self, port: u16, data: &[u8; SECTOR]) {
        assert_eq!((port, self.status.get()), (COMMAND, ST_DRDY | ST_DRQ));
        let at = self.port_out.take().unwrap();
        self.image.borrow_mut()[at..at + SECTOR].copy_from_slice(data);
        self.status.set(ST_DRDY);
    }

    fn patience(&self) -> Turns<'a> {
        let machine: &'a Machine = self;
        Turns(&machine.now, 0)
    }

    fn delay_us(&self, us: u64) {
        self.now.set(self.now.get() + us);
    }

    fn now_us(&self) -> u64 {
        self.now.get()
    }

    fn between_commands(&self) {}

    fn dma_begin(&self, data: &Data<'_>) -> Option<u32> {
        assert_eq!(self.bm_status.get() & BM_ACTIVE, 0, "memory in use");
        *self.buffer.borrow_mut() = match data {
            Data::Read(out) => vec![0xEE; out.len()],
            Data::Write(data) => data.to_vec(),
        };
        Some(TABLE)
    }

    fn dma_take(&self, out: &mut [u8]) {
        out.copy_from_slice(&self.buffer.borrow());
    }
}

const SECTORS: u32 = 600;

struct Bench {
    machine: Machine,
    health: Health,
}

impl Bench {
    fn new() -> Self {
        Self {
            machine: Machine::new(SECTORS as usize),
            health: Health::new(),
        }
    }

    fn with<R>(&self, master: Option<u16>, f: impl FnOnce(&Disk<'_, &Machine>) -> R) -> R {
        f(&Disk {
            io: &&self.machine,
            command: COMMAND,
            control: ALTERNATE,
            master,
            unit: 1,
            sectors: SECTORS,
            health: &self.health,
        })
    }

    /// Read `count` sectors, and compare them if it worked.
    fn read(&self, master: Option<u16>, lba: u32, count: usize) -> bool {
        let mut out = vec![0; count * SECTOR];
        let read = self.with(master, |disk| disk.transfer(lba, Data::Read(&mut out)));
        let at = lba as usize * SECTOR;
        if read {
            assert!(out == self.machine.image.borrow()[at..at + out.len()]);
        }
        read
    }

    /// Write `count` sectors; the disk has them, and the rest is as before.
    fn write(&self, master: Option<u16>, lba: u32, count: usize) -> bool {
        let data: Vec<u8> = (0..count * SECTOR).map(|i| (i / 3) as u8 ^ 0x5A).collect();
        let mut want = self.machine.image.borrow().clone();
        let written = self.with(master, |disk| disk.transfer(lba, Data::Write(&data)));
        if written {
            let at = lba as usize * SECTOR;
            want[at..at + data.len()].copy_from_slice(&data);
            assert!(want == *self.machine.image.borrow());
        }
        written
    }

    fn counts(&self) -> (u32, u32, u32) {
        let Health {
            errors,
            retries,
            resets,
            ..
        } = &self.health;
        (
            errors.load(Relaxed),
            retries.load(Relaxed),
            resets.load(Relaxed),
        )
    }
}

const DMA: Option<u16> = Some(MASTER);
const MEDIUM: Fault = Fault::Refuse(ST_ERR, 0x40);

#[test]
fn a_long_transfer_is_few_dma_commands() {
    let bench = Bench::new();
    assert!(bench.read(DMA, 3, 300));
    assert!(bench.write(DMA, 5, 129));
    let want = [
        (CMD_READ_DMA, 3, 128),
        (CMD_READ_DMA, 131, 128),
        (CMD_READ_DMA, 259, 44),
        (CMD_WRITE_DMA, 5, 128),
        (CMD_WRITE_DMA, 133, 1),
    ];
    assert_eq!(*bench.machine.commands.borrow(), want);
    assert_eq!(bench.counts(), (0, 0, 0));
    assert_eq!(bench.machine.bm_command.get() & BM_START, 0);
}

#[test]
fn without_dma_it_is_one_command_per_sector() {
    let bench = Bench::new();
    assert!(bench.read(None, 7, 5));
    assert!(bench.write(None, 7, 5));
    assert!(bench.with(None, |disk| disk.flush()));
    assert_eq!(bench.machine.count(CMD_READ), 5);
    assert_eq!(bench.machine.count(CMD_WRITE), 5);
    assert_eq!(bench.machine.commands.borrow().len(), 11);
    assert_eq!(bench.with(None, |disk| disk.mode()), Mode::Pio);
}

#[test]
fn the_disk_is_selected_once_the_channel_is_free() {
    for master in [DMA, None] {
        let bench = Bench::new();
        bench.machine.status.set(ST_DRDY | ST_BSY);
        bench.machine.lingers.set(9);
        assert!(bench.read(master, 7, 2));
        assert_eq!(bench.counts(), (0, 0, 0));
        // An empty place at the channel is not waited for.
        for nobody in [0x7F, 0xFF] {
            bench.machine.status.set(nobody);
            bench.machine.other_is_absent.set(true);
            assert!(bench.write(master, 7, 2));
            assert!(bench.with(master, |disk| disk.flush()));
            assert_eq!(bench.counts(), (0, 0, 0));
        }
    }
}

#[test]
fn nothing_outside_the_disk_is_asked_for() {
    let bench = Bench::new();
    for (lba, len) in [
        (SECTORS, SECTOR),
        (SECTORS - 1, 2 * SECTOR),
        (u32::MAX, SECTOR),
        (0, 0),
        (0, 100),
    ] {
        let data = vec![0; len];
        assert!(!bench.with(DMA, |disk| disk.transfer(lba, Data::Write(&data))));
    }
    assert!(bench.machine.commands.borrow().is_empty());
}

/// Whatever goes wrong with a DMA command, the data arrive the other way.
#[test]
fn what_dma_does_not_move_goes_by_the_data_port() {
    for fault in [
        Fault::Refuse(ST_ERR, 0x04),
        Fault::Refuse(ST_DF, 0),
        Fault::Refuse(ST_ERR | ST_DRQ, 0x80),
        Fault::Hang,
        Fault::Bus,
        Fault::Short,
        Fault::Extra,
    ] {
        for write in [false, true] {
            let bench = Bench::new();
            bench.machine.fail([fault]);
            let moved = if write {
                bench.write(DMA, 10, 140)
            } else {
                bench.read(DMA, 10, 140)
            };
            assert!(moved, "{fault:?}");
            let by_port = bench.machine.count(CMD_READ) + bench.machine.count(CMD_WRITE);
            assert_eq!(by_port, 128, "{fault:?}");
            // Only a disk that is ready for the next command is not reset.
            let ready = matches!(fault, Fault::Refuse(status, _) if status & ST_DRQ == 0);
            assert_eq!(bench.counts(), (1, 1, u32::from(!ready)), "{fault:?}");
            assert_eq!(bench.machine.bm_command.get() & BM_START, 0);
            assert_eq!(bench.with(DMA, |disk| disk.mode()), Mode::Dma);
        }
    }
}

#[test]
fn dma_that_keeps_failing_is_given_up() {
    let bench = Bench::new();
    for _ in 0..DMA_FAILURES {
        bench.machine.fail([Fault::Bus]);
        assert!(bench.read(DMA, 0, 1));
    }
    assert_eq!(bench.with(DMA, |disk| disk.mode()), Mode::PioAfterFailures);
    let before = bench.machine.count(CMD_READ_DMA);
    assert!(bench.read(DMA, 0, 9));
    assert_eq!(bench.machine.count(CMD_READ_DMA), before);
}

/// A sector that cannot be read is the medium's fault, not DMA's.
#[test]
fn a_bad_sector_fails_after_its_tries_and_dma_goes_on() {
    let bench = Bench::new();
    for _ in 0..DMA_FAILURES + 1 {
        bench.machine.fail([MEDIUM; 4]);
        assert!(!bench.read(DMA, 20, 1));
    }
    assert_eq!(bench.with(DMA, |disk| disk.mode()), Mode::Dma);
    assert_eq!(bench.machine.resets.get(), 0);
    let (failure, lba) = bench.health.last().unwrap();
    assert_eq!(
        (failure.cause, failure.error, lba),
        (Cause::Refused, 0x40, 20)
    );
    assert!(bench.read(DMA, 20, 1));
}

#[test]
fn a_sector_that_comes_at_the_second_try_is_good() {
    let bench = Bench::new();
    bench.machine.fail([MEDIUM, Fault::None, Fault::Hang]);
    assert!(bench.write(None, 0, 1) && bench.write(None, 1, 2));
    assert_eq!(bench.counts(), (2, 2, 1));
}

#[test]
fn a_controller_that_clings_to_the_memory_never_gets_it_again() {
    let bench = Bench::new();
    bench.machine.fail([Fault::Short]);
    bench.machine.clings.set(true);
    // The machine's `dma_begin` checks that the memory is not touched again.
    assert!(bench.read(DMA, 0, 300));
    assert_eq!(bench.machine.count(CMD_READ_DMA), 1);
    assert_eq!(bench.with(DMA, |disk| disk.mode()), Mode::PioAfterFailures);
}

/// A disk that hangs costs two commands and their resets, not one per sector.
#[test]
fn a_disk_that_hangs_ends_in_bounded_time() {
    let bench = Bench::new();
    bench.machine.fail([Fault::Hang; 10]);
    assert!(!bench.read(DMA, 0, 256));
    assert_eq!(bench.machine.commands.borrow().len(), 2);
    assert!(bench.machine.now.get() < 25_000_000);
    assert!(!bench.health.is_down());
}

#[test]
fn a_disk_that_does_not_come_back_fails_at_once_until_it_is_found() {
    let bench = Bench::new();
    bench.machine.fail([Fault::Hang]);
    bench.machine.dead.set(true);
    assert!(!bench.write(DMA, 0, 2));
    assert!(bench.health.is_down());
    let (commands, now) = (
        bench.machine.commands.borrow().len(),
        bench.machine.now.get(),
    );
    assert!(!bench.read(DMA, 0, 1) && !bench.with(DMA, |disk| disk.flush()));
    assert_eq!(bench.machine.commands.borrow().len(), commands);
    assert_eq!(bench.machine.now.get(), now);

    bench.machine.dead.set(false);
    bench.machine.status.set(ST_DRDY);
    bench.health.found();
    assert!(bench.read(DMA, 0, 1));
}

#[test]
fn a_flush_that_fails_is_not_tried_again() {
    for fault in [MEDIUM, Fault::Hang] {
        let bench = Bench::new();
        bench.machine.fail([fault]);
        assert!(!bench.with(DMA, |disk| disk.flush()));
        assert_eq!(bench.machine.count(CMD_FLUSH), 1);
        assert!(bench.with(DMA, |disk| disk.flush()));
    }
}

#[test]
fn nobody_at_the_ports_is_known_at_once() {
    for floating in [0x00, 0x7F, 0xFF] {
        let bench = Bench::new();
        bench.machine.status.set(floating);
        let failure = bench
            .with(None, |disk| disk.identify(&mut [0; SECTOR]))
            .unwrap_err();
        assert_eq!(failure.cause, Cause::Gone);
        assert_eq!(bench.machine.now.get(), 0);
    }
}

fn identity(words: &[(usize, u16)]) -> [u8; SECTOR] {
    let mut block = [0; SECTOR];
    for &(at, word) in words {
        block[2 * at..2 * at + 2].copy_from_slice(&word.to_le_bytes());
    }
    block
}

#[test]
fn identify_gives_the_size_and_whether_dma_is_ready() {
    // The MacBook2,1's disk: 234441648 sectors.
    let size = [(60, 0x4BB0), (61, 0x0DF9), (27, 0x4655), (28, 0x4A49)];
    let with = |more: &[(usize, u16)]| {
        let words: Vec<_> = size.iter().chain(more).copied().collect();
        Identity::parse(&identity(&words)).unwrap()
    };
    let plain = with(&[]);
    assert_eq!(plain.sectors, 234_441_648);
    assert_eq!(plain.model[..4], *b"FUJI");
    assert!(!plain.dma);
    // Ultra DMA 5 chosen; then only offered; then a word nobody vouches for.
    assert!(with(&[(49, 0x0F00), (53, 7), (88, 0x203F)]).dma);
    assert!(!with(&[(49, 0x0F00), (53, 7), (88, 0x003F)]).dma);
    assert!(!with(&[(49, 0x0F00), (53, 3), (88, 0x203F)]).dma);
    assert!(with(&[(49, 0x0F00), (63, 0x0407)]).dma);
    assert!(!with(&[(63, 0x0407)]).dma, "a disk without DMA");

    assert_eq!(Identity::parse(&identity(&[(0, 0x8000), (60, 9)])), None);
    assert_eq!(Identity::parse(&identity(&[])), None);
}

#[test]
fn a_table_entry_stays_inside_64_kib() {
    assert_eq!(
        table_entry(0x0012_3000, 4096, true),
        Some([0x00, 0x30, 0x12, 0x00, 0x00, 0x10, 0, 0x80])
    );
    assert_eq!(
        table_entry(0x0001_0000, 0x1_0000, false),
        Some([0, 0, 1, 0, 0, 0, 0, 0])
    );
    for (address, len) in [
        (0x0001_F000, 0x2000),
        (0x1000, 0),
        (0x1000, 511),
        (0x1001, 512),
        (0x1_0000_0000, 512),
    ] {
        assert_eq!(table_entry(address, len, false), None);
    }
}
