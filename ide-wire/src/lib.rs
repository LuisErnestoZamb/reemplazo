//! A disk on an IDE channel: the commands, what is done when one fails, and
//! bus-master DMA. The ports and the memory are the caller's ([`Io`]), so the
//! tests run all of it against a simulated disk.
//!
//! Everything is polled, one command at a time. A transfer goes by DMA, up to
//! [`CHUNK_SECTORS`] per command; what DMA does not bring is asked for again
//! sector by sector over the data port, which needs nothing but the disk.
//!
//! [`optical`] ejects a CD or DVD drive, which takes other commands.
//!
//! Sources: ATA/ATAPI-7 for the commands, "Programming Interface for Bus
//! Master IDE Controller" 1.0 for the DMA registers. LBA28: 128 GiB.

#![no_std]
#![forbid(unsafe_code)]

pub mod optical;

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

pub const SECTOR: usize = 512;
/// What one DMA command moves at most: 64 KiB, a millisecond of this disk.
pub const CHUNK_SECTORS: usize = 128;
/// What LBA28 can address.
pub const MAX_SECTORS: u32 = 1 << 28;

// Task file, from the first port of the command block.
const ERROR: u16 = 1;
const COUNT: u16 = 2;
const LBA_LOW: u16 = 3;
const LBA_MID: u16 = 4;
const LBA_HIGH: u16 = 5;
const DRIVE: u16 = 6;
/// The status when read, the command when written.
const STATUS: u16 = 7;

const ST_ERR: u8 = 0x01;
const ST_DRQ: u8 = 0x08;
const ST_DF: u8 = 0x20;
const ST_DRDY: u8 = 0x40;
const ST_BSY: u8 = 0x80;

/// Error register: the medium does not give the data, or there is no such
/// sector. It says nothing against DMA.
const ERR_MEDIUM: u8 = 0x40 | 0x10;

const CMD_READ: u8 = 0x20;
const CMD_WRITE: u8 = 0x30;
const CMD_READ_DMA: u8 = 0xC8;
const CMD_WRITE_DMA: u8 = 0xCA;
const CMD_FLUSH: u8 = 0xE7;
const CMD_IDENTIFY: u8 = 0xEC;

/// Device control: bit 3 was always one in old disks, bit 2 is the reset.
const CONTROL: u8 = 0x08;
const CONTROL_RESET: u8 = 0x0C;

// Bus master, from the first port of the channel's block.
const BM_COMMAND: u16 = 0;
const BM_STATUS: u16 = 2;
const BM_TABLE: u16 = 4;
const BM_START: u8 = 0x01;
/// The controller writes to memory: a read from the disk.
const BM_TO_MEMORY: u8 = 0x08;
const BM_ACTIVE: u8 = 0x01;
const BM_ERROR: u8 = 0x02;
const BM_INTERRUPT: u8 = 0x04;

/// Tries of one sector over the data port.
const TRIES: u32 = 3;
/// No new try after this long. One command may take ten seconds.
const RETRY_US: u64 = 15_000_000;
/// DMA transfers that may fail before the disk goes on without DMA.
const DMA_FAILURES: u32 = 3;

/// Bytes of one entry of the DMA table.
pub const ENTRY_BYTES: usize = 8;

/// Entry of the DMA table for one piece of memory: address, length, and the
/// mark of the last one. `None` if the controller cannot take the piece: it
/// must be even and stay inside 64 KiB.
pub fn table_entry(address: u64, len: usize, last: bool) -> Option<[u8; ENTRY_BYTES]> {
    let start = u32::try_from(address).ok()?;
    let end = (start & 0xFFFF) as usize + len;
    if len == 0 || !len.is_multiple_of(2) || !start.is_multiple_of(2) || end > 0x1_0000 {
        return None;
    }
    // A length of 64 KiB is written as zero.
    let count = len as u16;
    let mut entry = [0; ENTRY_BYTES];
    entry[..4].copy_from_slice(&start.to_le_bytes());
    entry[4..6].copy_from_slice(&count.to_le_bytes());
    entry[7] = if last { 0x80 } else { 0 };
    Some(entry)
}

/// A wait with an end.
pub trait Patience {
    /// May the caller look once more?
    fn again(&mut self) -> bool;
}

/// What the kernel lends to a disk. One command at a time uses it.
pub trait Io {
    type Wait: Patience;

    fn in8(&self, port: u16) -> u8;
    fn out8(&self, port: u16, value: u8);
    fn in16(&self, port: u16) -> u16;
    fn out16(&self, port: u16, value: u16);
    fn out32(&self, port: u16, value: u32);
    fn sector_in(&self, port: u16, out: &mut [u8; SECTOR]);
    fn sector_out(&self, port: u16, data: &[u8; SECTOR]);

    /// For one command, however slow the disk is.
    fn patience(&self) -> Self::Wait;
    fn delay_us(&self, us: u64);
    fn now_us(&self) -> u64;
    /// Between two commands of a transfer others may run.
    fn between_commands(&self);

    /// Prepare the memory for a DMA transfer of `data`, with its bytes there
    /// if they go to the disk, and return the address of the table.
    fn dma_begin(&self, data: &Data<'_>) -> Option<u32>;
    /// Copy what a DMA read brought.
    fn dma_take(&self, out: &mut [u8]);
}

/// Whole sectors and where they go.
pub enum Data<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

impl Data<'_> {
    pub fn len(&self) -> usize {
        match self {
            Data::Read(out) => out.len(),
            Data::Write(data) => data.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn piece(&mut self, from: usize, len: usize) -> Option<Data<'_>> {
        let range = from..from.checked_add(len)?;
        Some(match self {
            Data::Read(out) => Data::Read(out.get_mut(range)?),
            Data::Write(data) => Data::Write(data.get(range)?),
        })
    }
}

/// Why a command failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Cause {
    /// The disk said so, in its status and error registers.
    Refused = 1,
    /// It never finished.
    Timeout,
    /// Nothing answers at its ports.
    Gone,
    /// The disk wanted to go on with data nobody asked for.
    Confused,
    /// The controller could not use the memory.
    Bus,
    /// The controller does not let go of the memory.
    Stuck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub cause: Cause,
    pub status: u8,
    pub error: u8,
}

/// Whether transfers go by DMA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dma,
    /// The controller or the disk has no DMA ready.
    Pio,
    /// DMA failed too often in this boot.
    PioAfterFailures,
}

/// What happened to a disk since the machine started.
#[derive(Debug)]
pub struct Health {
    pub errors: AtomicU32,
    pub retries: AtomicU32,
    pub resets: AtomicU32,
    dma_failures: AtomicU32,
    /// It did not come back from a reset: every command fails at once.
    down: AtomicBool,
    last: AtomicU32,
    last_lba: AtomicU32,
}

impl Health {
    #[expect(clippy::new_without_default)] // for statics
    pub const fn new() -> Self {
        Self {
            errors: AtomicU32::new(0),
            retries: AtomicU32::new(0),
            resets: AtomicU32::new(0),
            dma_failures: AtomicU32::new(0),
            down: AtomicBool::new(false),
            last: AtomicU32::new(0),
            last_lba: AtomicU32::new(0),
        }
    }

    pub fn is_down(&self) -> bool {
        self.down.load(Relaxed)
    }

    /// The disk answered again, so it gets another chance.
    pub fn found(&self) {
        self.down.store(false, Relaxed);
    }

    /// The last failure and the first sector of its command.
    pub fn last(&self) -> Option<(Failure, u32)> {
        let [cause, status, error, _] = self.last.load(Relaxed).to_le_bytes();
        let cause = [
            Cause::Refused,
            Cause::Timeout,
            Cause::Gone,
            Cause::Confused,
            Cause::Bus,
            Cause::Stuck,
        ]
        .into_iter()
        .find(|&known| known as u8 == cause)?;
        let failure = Failure {
            cause,
            status,
            error,
        };
        Some((failure, self.last_lba.load(Relaxed)))
    }

    fn failed(&self, failure: Failure, lba: u32) {
        self.errors.fetch_add(1, Relaxed);
        let bytes = [failure.cause as u8, failure.status, failure.error, 0];
        self.last.store(u32::from_le_bytes(bytes), Relaxed);
        self.last_lba.store(lba, Relaxed);
    }

    fn dma_failed(&self, failure: Failure) {
        let more = match failure.cause {
            Cause::Refused if failure.error & ERR_MEDIUM != 0 => 0,
            // The controller may still write there: never use that memory again.
            Cause::Stuck => DMA_FAILURES,
            _ => 1,
        };
        self.dma_failures.fetch_add(more, Relaxed);
    }
}

/// What `IDENTIFY DEVICE` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub sectors: u32,
    /// Raw, padded with spaces.
    pub model: [u8; 40],
    /// The firmware chose a DMA mode for it. Without one the timings of the
    /// controller are not known to be right either.
    pub dma: bool,
}

impl Identity {
    /// `None` for what is not a disk with LBA28 sectors.
    pub fn parse(block: &[u8; SECTOR]) -> Option<Self> {
        let word = |at: usize| u16::from_le_bytes([block[2 * at], block[2 * at + 1]]);
        let sectors = u32::from(word(60)) | u32::from(word(61)) << 16;
        if word(0) & 0x8000 != 0 || sectors == 0 {
            return None;
        }
        let mut model = [0; 40];
        for (at, pair) in model.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *pair = word(27 + at).to_be_bytes();
        }
        let multiword = word(63) >> 8 & 0x07 != 0;
        let ultra = word(53) & 0x04 != 0 && word(88) >> 8 & 0x7F != 0;
        Some(Self {
            sectors: sectors.min(MAX_SECTORS),
            model,
            dma: word(49) & 0x100 != 0 && (multiword || ultra),
        })
    }
}

/// One disk, or the place of one.
pub struct Disk<'a, I: Io> {
    pub io: &'a I,
    /// First port of the command block.
    pub command: u16,
    /// Alternate status and device control.
    pub control: u16,
    /// The channel's bus-master ports, if disk and controller have DMA.
    pub master: Option<u16>,
    /// 0 or 1 on its channel.
    pub unit: u8,
    pub sectors: u32,
    pub health: &'a Health,
}

impl<I: Io> Disk<'_, I> {
    pub fn mode(&self) -> Mode {
        match self.master {
            None => Mode::Pio,
            Some(_) if self.health.dma_failures.load(Relaxed) >= DMA_FAILURES => {
                Mode::PioAfterFailures
            }
            Some(_) => Mode::Dma,
        }
    }

    /// Move whole sectors. `false` when the disk did not take or give them
    /// all, after the retries that make sense.
    #[inline(never)] // a row of the kernel's stack budget gate
    pub fn transfer(&self, lba: u32, mut data: Data<'_>) -> bool {
        let len = data.len();
        let end = u64::from(lba) + (len / SECTOR) as u64;
        if len == 0
            || !len.is_multiple_of(SECTOR)
            || end > u64::from(self.sectors.min(MAX_SECTORS))
            || self.health.is_down()
        {
            return false;
        }
        let start = self.io.now_us();
        let mut at = 0;
        while at < len {
            let bytes = (len - at).min(CHUNK_SECTORS * SECTOR);
            let first = lba + (at / SECTOR) as u32;
            let Some(mut piece) = data.piece(at, bytes) else {
                return false;
            };
            self.io.between_commands();
            if !self.by_dma(first, &mut piece) && !self.by_sectors(first, &mut piece, start) {
                return false;
            }
            at += bytes;
        }
        true
    }

    /// Everything written so far is on the platters. It is not tried again: a
    /// second answer would not speak for what the first one lost.
    pub fn flush(&self) -> bool {
        if self.sectors == 0 || self.health.is_down() {
            return false;
        }
        let result = self.ready(0).and_then(|()| {
            self.io.out8(self.command + STATUS, CMD_FLUSH);
            self.settle();
            self.finished()
        });
        result.map_err(|failure| self.recover(failure, 0)).is_ok()
    }

    /// Ask the disk who it is, if there is one. Reset nothing: the other disk
    /// of the channel may be in use.
    pub fn identify(&self, block: &mut [u8; SECTOR]) -> Result<(), Failure> {
        self.select(0);
        self.not_busy()?;
        self.io.out8(self.command + STATUS, CMD_IDENTIFY);
        self.settle();
        self.wants_data()?;
        self.io.sector_in(self.command, block);
        self.settle();
        self.finished()
    }

    /// Take the controller's hands off the memory, whoever started it.
    pub fn stop_dma(&self) -> Result<(), Failure> {
        let Some(master) = self.master else {
            return Ok(());
        };
        let command = self.io.in8(master + BM_COMMAND);
        self.io.out8(master + BM_COMMAND, command & !BM_START);
        self.settle();
        // Ones clear these two bits; the others keep what the firmware set.
        let flags = self.io.in8(master + BM_STATUS);
        self.io
            .out8(master + BM_STATUS, flags | BM_ERROR | BM_INTERRUPT);
        if flags & BM_ACTIVE == 0 {
            return Ok(());
        }
        self.io.delay_us(1_000);
        if self.io.in8(master + BM_STATUS) & BM_ACTIVE != 0 {
            return Err(self.failure(Cause::Stuck, 0));
        }
        Ok(())
    }

    /// `false`: not moved, and the disk is ready for another way or down.
    fn by_dma(&self, lba: u32, data: &mut Data<'_>) -> bool {
        let Some(master) = self.master.filter(|_| self.mode() == Mode::Dma) else {
            return false;
        };
        let Some(table) = self.io.dma_begin(data) else {
            return false;
        };
        let result = self.dma(master, table, lba, data);
        let result = self.stop_dma().and(result);
        match result {
            Ok(()) => {
                if let Data::Read(out) = data {
                    self.io.dma_take(out);
                }
                true
            }
            Err(failure) => {
                self.health.dma_failed(failure);
                self.health.retries.fetch_add(1, Relaxed);
                self.recover(failure, lba);
                false
            }
        }
    }

    #[inline(never)] // a row of the kernel's stack budget gate
    fn dma(&self, master: u16, table: u32, lba: u32, data: &Data<'_>) -> Result<(), Failure> {
        let (command, direction) = match data {
            Data::Read(_) => (CMD_READ_DMA, BM_TO_MEMORY),
            Data::Write(_) => (CMD_WRITE_DMA, 0),
        };
        self.stop_dma()?;
        self.ready(lba)?;
        self.io.out32(master + BM_TABLE, table);
        self.io.out8(master + BM_COMMAND, direction);
        self.ask(lba, (data.len() / SECTOR) as u8, command);
        self.io.out8(master + BM_COMMAND, direction | BM_START);
        self.settle();
        let mut wait = self.io.patience();
        loop {
            // The controller first: once it is done, the disk's word is the
            // last one. The table holds as much as was asked for, so a
            // controller that still waits did not get everything.
            let flags = self.io.in8(master + BM_STATUS);
            let status = self.status()?;
            if flags & BM_ERROR != 0 {
                return Err(self.failure(Cause::Bus, status));
            }
            if status & ST_BSY == 0 {
                self.accepted(status)?;
                if status & ST_DRQ == 0 && flags & BM_ACTIVE == 0 {
                    // Reading the main status withdraws the interrupt.
                    let _ = self.io.in8(self.command + STATUS);
                    return Ok(());
                }
            }
            if !wait.again() {
                return Err(self.failure(Cause::Timeout, status));
            }
        }
    }

    fn by_sectors(&self, lba: u32, data: &mut Data<'_>, start: u64) -> bool {
        (0..data.len() / SECTOR).all(|i| {
            self.io.between_commands();
            data.piece(i * SECTOR, SECTOR)
                .is_some_and(|mut sector| self.by_port(lba + i as u32, &mut sector, start))
        })
    }

    /// One sector over the data port, with retries.
    fn by_port(&self, lba: u32, data: &mut Data<'_>, start: u64) -> bool {
        for left in (0..TRIES).rev() {
            if self.health.is_down() {
                return false;
            }
            let Err(failure) = self.port(lba, data) else {
                return true;
            };
            self.recover(failure, lba);
            if left == 0 || self.io.now_us().saturating_sub(start) > RETRY_US {
                return false;
            }
            self.health.retries.fetch_add(1, Relaxed);
        }
        false
    }

    #[inline(never)] // a row of the kernel's stack budget gate
    fn port(&self, lba: u32, data: &mut Data<'_>) -> Result<(), Failure> {
        self.ready(lba)?;
        let command = match data {
            Data::Read(_) => CMD_READ,
            Data::Write(_) => CMD_WRITE,
        };
        self.ask(lba, 1, command);
        self.settle();
        self.wants_data()?;
        match data {
            Data::Read(out) => {
                if let Some(out) = out.first_chunk_mut() {
                    self.io.sector_in(self.command, out);
                }
            }
            Data::Write(data) => {
                if let Some(data) = data.first_chunk() {
                    self.io.sector_out(self.command, data);
                }
            }
        }
        self.settle();
        self.finished()
    }

    /// Note a failure and leave the disk ready for the next command. A disk
    /// that only refused is; any other is reset, and one that does not come
    /// back is down until it is looked for again.
    #[inline(never)] // a row of the kernel's stack budget gate
    fn recover(&self, failure: Failure, lba: u32) {
        self.health.failed(failure, lba);
        if failure.cause == Cause::Refused && failure.status & (ST_BSY | ST_DRQ) == 0 {
            return;
        }
        if !self.reset() {
            self.health.down.store(true, Relaxed);
        }
    }

    /// Software reset of the channel. It does not empty the write cache.
    fn reset(&self) -> bool {
        self.health.resets.fetch_add(1, Relaxed);
        // The disk's half first is no use while the controller still waits.
        if let Err(stuck) = self.stop_dma() {
            self.health.dma_failed(stuck);
        }
        self.io.out8(self.control, CONTROL_RESET);
        self.io.delay_us(10);
        self.io.out8(self.control, CONTROL);
        // Nothing it says before this counts.
        self.io.delay_us(2_000);
        let mut wait = self.io.patience();
        loop {
            // Selected each time: a disk in reset may not take it.
            self.select(0);
            let status = self.io.in8(self.control);
            if status != 0xFF && status & (ST_BSY | ST_DRQ | ST_DF | ST_DRDY) == ST_DRDY {
                return true;
            }
            if !wait.again() {
                return false;
            }
        }
    }

    /// Choose the disk and wait until it takes a command.
    fn ready(&self, lba: u32) -> Result<(), Failure> {
        // Nobody may write the drive register while the disk that is selected
        // now works. That can be the other one of the channel, or nobody.
        match self.not_busy() {
            Err(failure) if failure.cause != Cause::Gone => return Err(failure),
            _ => {}
        }
        self.select(lba);
        let status = self.not_busy()?;
        if status & ST_DRQ != 0 {
            return Err(self.failure(Cause::Confused, status));
        }
        Ok(())
    }

    fn select(&self, lba: u32) {
        let high = (lba >> 24) as u8 & 0x0F;
        self.io
            .out8(self.command + DRIVE, 0xE0 | self.unit << 4 | high);
        self.settle();
    }

    /// `count` sectors from `lba`. The top bits of `lba` went with [`ready`].
    ///
    /// [`ready`]: Self::ready
    fn ask(&self, lba: u32, count: u8, command: u8) {
        let [low, mid, high, _] = lba.to_le_bytes();
        for (register, value) in [
            (COUNT, count),
            (LBA_LOW, low),
            (LBA_MID, mid),
            (LBA_HIGH, high),
            (STATUS, command),
        ] {
            self.io.out8(self.command + register, value);
        }
    }

    /// The disk needs 400 ns to react; until then the status still describes
    /// the moment before. Each read of a port takes at least 100.
    fn settle(&self) {
        for _ in 0..4 {
            let _ = self.io.in8(self.control);
        }
    }

    /// The status, without withdrawing the interrupt.
    fn status(&self) -> Result<u8, Failure> {
        let status = self.io.in8(self.control);
        if matches!(status, 0x00 | 0x7F | 0xFF) {
            return Err(self.failure(Cause::Gone, status));
        }
        Ok(status)
    }

    fn not_busy(&self) -> Result<u8, Failure> {
        let mut wait = self.io.patience();
        loop {
            let status = self.status()?;
            if status & ST_BSY == 0 {
                return Ok(status);
            }
            if !wait.again() {
                return Err(self.failure(Cause::Timeout, status));
            }
        }
    }

    fn accepted(&self, status: u8) -> Result<(), Failure> {
        if status & (ST_ERR | ST_DF) != 0 {
            return Err(self.failure(Cause::Refused, status));
        }
        Ok(())
    }

    /// Wait for the disk to give or take a sector.
    fn wants_data(&self) -> Result<(), Failure> {
        self.after_command(ST_DRQ)
    }

    /// Wait for the end of the command.
    fn finished(&self) -> Result<(), Failure> {
        self.after_command(0)?;
        // Reading the main status withdraws the interrupt.
        let _ = self.io.in8(self.command + STATUS);
        Ok(())
    }

    #[inline(always)] // the stack budget gate's chain waits in `port`
    fn after_command(&self, drq: u8) -> Result<(), Failure> {
        let mut wait = self.io.patience();
        loop {
            let status = self.status()?;
            if status & ST_BSY == 0 {
                self.accepted(status)?;
                if status & ST_DRQ == drq {
                    return Ok(());
                }
            }
            if !wait.again() {
                return Err(self.failure(Cause::Timeout, status));
            }
        }
    }

    fn failure(&self, cause: Cause, status: u8) -> Failure {
        Failure {
            cause,
            status,
            error: match cause {
                Cause::Refused => self.io.in8(self.command + ERROR),
                _ => 0,
            },
        }
    }
}

#[cfg(test)]
mod tests;
