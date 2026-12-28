//! Eject an optical drive: ATAPI `START STOP UNIT`.
//!
//! [`Eject`] never waits. Each [`step`](Eject::step) looks at the drive once
//! and does the next thing if the drive is ready for it, so the keyboard's
//! poll, which may be the timer tick, can carry it out while a disc takes
//! seconds to stop.
//!
//! Sources: ATA/ATAPI-7 for `IDENTIFY PACKET DEVICE`, `PACKET` and `DEVICE
//! RESET`; MMC-5 and SPC-3 for the two packets.

use super::{
    COUNT, Cause, DRIVE, ERROR, Failure, Io, LBA_HIGH, LBA_LOW, LBA_MID, SECTOR, ST_BSY, ST_DF,
    ST_DRQ, ST_ERR, STATUS,
};

const CMD_DEVICE_RESET: u8 = 0x08;
const CMD_PACKET: u8 = 0xA0;
const CMD_IDENTIFY_PACKET: u8 = 0xA1;

const START_STOP_UNIT: u8 = 0x1B;
/// Byte 4: load or eject (`LoEj`). With `Start`, bit 0, zero it is eject.
const LOAD_EJECT: u8 = 0x02;
const REQUEST_SENSE: u8 = 0x03;
/// Bytes of the answer to `REQUEST SENSE`.
const SENSE_BYTES: u8 = 18;
/// Sense key: something changed since the last command, such as the disc. The
/// drive refuses until it was asked what.
const UNIT_ATTENTION: u8 = 6;

/// How long the drive may take for each thing it is asked.
const LIMIT_US: u64 = 10_000_000;
/// Ejects sent for one press, when the drive has news to tell first.
const TRIES: u8 = 3;

pub type Packet = [u8; 12];

/// `START STOP UNIT` that stops the disc and ejects it.
pub const fn eject_packet() -> Packet {
    let mut packet = [0; 12];
    packet[0] = START_STOP_UNIT;
    packet[4] = LOAD_EJECT;
    packet
}

const fn sense_packet() -> Packet {
    let mut packet = [0; 12];
    packet[0] = REQUEST_SENSE;
    packet[4] = SENSE_BYTES;
    packet
}

/// Is this answer to `IDENTIFY PACKET DEVICE` an ATAPI CD-ROM's? Word 0: a
/// packet device has bit 15, and bits 12..8 are its type, 5 for CD and DVD.
pub fn is_optical(block: &[u8; SECTOR]) -> bool {
    let config = u16::from_le_bytes([block[0], block[1]]);
    config & 0x8000 != 0 && config >> 8 & 0x1F == 5
}

/// Where a drive may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// First port of the command block.
    pub command: u16,
    /// Alternate status and device control.
    pub control: u16,
    /// 0 or 1 on its channel.
    pub unit: u8,
}

/// What a step came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Not finished: call again.
    Working,
    /// No optical drive here.
    Absent,
    Ejected,
    Failed(Failure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Eject,
    Sense,
}

/// What the drive is expected to do next.
#[derive(Debug, Clone, Copy)]
enum Stage {
    /// Finish whatever the channel is at, so that the drive can be selected.
    Release,
    /// Take the first command.
    Selected,
    /// Say who it is.
    Identify,
    /// Take a `PACKET` command.
    Ready(Asked),
    /// Ask for the packet.
    WantPacket(Asked),
    /// Carry it out.
    Run(Asked),
}

/// One eject, at one place.
#[derive(Debug, Clone, Copy)]
pub struct Eject {
    place: Place,
    stage: Stage,
    /// When the stage began.
    since: u64,
    tries: u8,
}

impl Eject {
    pub fn new(place: Place, now_us: u64) -> Self {
        Self {
            place,
            stage: Stage::Release,
            since: now_us,
            tries: 0,
        }
    }

    pub fn place(&self) -> Place {
        self.place
    }

    /// Did an optical drive answer? Before that, a failure is the channel's.
    pub fn found(&self) -> bool {
        matches!(
            self.stage,
            Stage::Ready(_) | Stage::WantPacket(_) | Stage::Run(_)
        )
    }

    /// Look once. After anything but [`Step::Working`] it is over.
    pub fn step(&mut self, io: &impl Io) -> Step {
        let status = io.in8(self.place.control);
        let nobody = match self.stage {
            // Who is selected now may be nobody.
            Stage::Release => false,
            // A packet device says 00h between its reset and its first command.
            Stage::Selected => matches!(status, 0x7F | 0xFF),
            _ => matches!(status, 0x00 | 0x7F | 0xFF),
        };
        if nobody {
            return if self.found() {
                self.fail(io, Cause::Gone, status)
            } else {
                Step::Absent
            };
        }
        if status & ST_BSY != 0 && status != 0xFF {
            return self.wait(io, status);
        }
        // Reading the main status withdraws the interrupt.
        let _ = io.in8(self.place.command + STATUS);
        let refused = status & (ST_ERR | ST_DF) != 0;
        let wants_data = status & ST_DRQ != 0;
        match self.stage {
            Stage::Release => {
                io.out8(self.place.command + DRIVE, 0xA0 | self.place.unit << 4);
                self.settle(io);
                self.enter(io, Stage::Selected)
            }
            Stage::Selected if wants_data => self.fail(io, Cause::Confused, status),
            Stage::Selected => {
                io.out8(self.place.command + STATUS, CMD_IDENTIFY_PACKET);
                self.settle(io);
                self.enter(io, Stage::Identify)
            }
            // A hard disk refuses the command.
            Stage::Identify if refused => Step::Absent,
            Stage::Identify if wants_data => {
                let mut block = [0; SECTOR];
                io.sector_in(self.place.command, &mut block);
                self.settle(io);
                if !is_optical(&block) {
                    return Step::Absent;
                }
                self.enter(io, Stage::Ready(Asked::Eject))
            }
            Stage::Ready(_) if wants_data => self.wait(io, status),
            Stage::Ready(asked) => {
                self.command(io);
                self.enter(io, Stage::WantPacket(asked))
            }
            Stage::WantPacket(_) | Stage::Run(Asked::Sense) if refused => {
                self.fail(io, Cause::Refused, status)
            }
            Stage::WantPacket(asked) if wants_data => {
                let packet = match asked {
                    Asked::Eject => eject_packet(),
                    Asked::Sense => sense_packet(),
                };
                for pair in packet.as_chunks::<2>().0 {
                    io.out16(self.place.command, u16::from_le_bytes(*pair));
                }
                self.settle(io);
                self.enter(io, Stage::Run(asked))
            }
            Stage::Run(Asked::Eject) if refused => {
                self.tries += 1;
                let key = io.in8(self.place.command + ERROR) >> 4;
                if key != UNIT_ATTENTION || self.tries >= TRIES || wants_data {
                    return self.fail(io, Cause::Refused, status);
                }
                self.enter(io, Stage::Ready(Asked::Sense))
            }
            // It has no data to give.
            Stage::Run(Asked::Eject) if wants_data => self.fail(io, Cause::Confused, status),
            Stage::Run(Asked::Eject) => Step::Ejected,
            Stage::Run(Asked::Sense) if wants_data => {
                let low = io.in8(self.place.command + LBA_MID);
                let high = io.in8(self.place.command + LBA_HIGH);
                let bytes = u16::from_le_bytes([low, high]);
                if bytes == 0 || bytes > u16::from(SENSE_BYTES) {
                    return self.fail(io, Cause::Confused, status);
                }
                // Asking is what counts; the key was in the error register.
                for _ in 0..bytes.div_ceil(2) {
                    let _ = io.in16(self.place.command);
                }
                self.settle(io);
                // Not a new stage: the time goes on.
                Step::Working
            }
            Stage::Run(Asked::Sense) => self.enter(io, Stage::Ready(Asked::Eject)),
            Stage::Identify | Stage::WantPacket(_) => self.wait(io, status),
        }
    }

    fn enter(&mut self, io: &impl Io, stage: Stage) -> Step {
        self.stage = stage;
        self.since = io.now_us();
        Step::Working
    }

    /// The caller has just looked, so a drive that finished while nobody
    /// called is not late.
    fn wait(&self, io: &impl Io, status: u8) -> Step {
        if io.now_us().saturating_sub(self.since) > LIMIT_US {
            return self.fail(io, Cause::Timeout, status);
        }
        Step::Working
    }

    fn command(&self, io: &impl Io) {
        for (register, value) in [
            // Features: no DMA, no overlap.
            (ERROR, 0),
            (COUNT, 0),
            (LBA_LOW, 0),
            // At most this many bytes at once.
            (LBA_MID, SENSE_BYTES),
            (LBA_HIGH, 0),
            (STATUS, CMD_PACKET),
        ] {
            io.out8(self.place.command + register, value);
        }
        self.settle(io);
    }

    /// The error, and the channel is free again for the other unit: a packet
    /// device in the middle of something takes a reset of its own, also while
    /// it is busy. A disk has no such command, so only a drive that was found
    /// gets it.
    fn fail(&self, io: &impl Io, cause: Cause, status: u8) -> Step {
        let error = match cause {
            Cause::Refused => io.in8(self.place.command + ERROR),
            _ => 0,
        };
        if self.found() && cause != Cause::Gone && status & (ST_BSY | ST_DRQ) != 0 {
            io.out8(self.place.command + STATUS, CMD_DEVICE_RESET);
            self.settle(io);
        }
        Step::Failed(Failure {
            cause,
            status,
            error,
        })
    }

    /// See `Disk::settle`.
    fn settle(&self, io: &impl Io) {
        for _ in 0..4 {
            let _ = io.in8(self.place.control);
        }
    }
}

#[cfg(test)]
mod tests;
