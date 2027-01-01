//! The user's files on disk, safe against a power cut (issue #40).
//!
//! Programs work on the kernel's in-memory volume; this crate keeps each of
//! its slots on a partition of its own. A slot has two copies on disk and a
//! save always overwrites the older one, so the last good version is never
//! touched. A checksum covers the whole record: a half-written copy does not
//! count, in whatever order the drive wrote its sectors.
//!
//! The number of files is not fixed: a partition has as many slots as fit in it
//! ([`slots_in`]), and the installer makes it larger on a larger disk
//! ([`partition_sectors`]), as `newfs` does with inodes. Nothing on the disk
//! says the number, so nothing can disagree with the partition's size. What has
//! to be remembered of each slot is in a table that the caller makes, because
//! only it knows how much memory there is.
//!
//! The sign-in session has a place of its own before the files, so that it does
//! not depend on how many there are. It is never handed over with them, so no
//! program can read it (issue #35).
//!
//! Version 1 had 32 slots and the session after them. Its records say so, and
//! [`Store::mount`] refuses them without writing anything.
//!
//! No crate fits: FAT, which the system partition uses, updates its tables in
//! place and a cut can lose the old file with the new one.

#![no_std]
#![forbid(unsafe_code)]

use gptwire::{Guid, crc32};

/// GPT type of the partition, so that no other partition is ever written.
pub const PARTITION_TYPE: Guid = Guid::from_bytes([
    0x7a, 0x1c, 0x52, 0xe4, 0x0b, 0x96, 0x4d, 0x4f, 0xa3, 0x58, 0x1e, 0xc7, 0x60, 0x2d, 0xb9, 0x34,
]);

pub const SECTOR: usize = 512;
/// Largest file.
pub const DATA_CAP: usize = 32 * 1024;
pub const PATH_CAP: usize = 256;
/// One copy of one slot: a header sector and the data.
pub const RECORD_BYTES: usize = SECTOR + DATA_CAP;
const RECORD_SECTORS: u32 = (RECORD_BYTES / SECTOR) as u32;
/// Both copies of a slot.
const SLOT_SECTORS: u32 = RECORD_SECTORS * 2;
/// No file has this path: theirs start with a slash.
const SESSION_PATH: &[u8] = b"session";
const SECTORS_PER_MIB: u32 = 2048;

/// The smallest partition that is taken. `tools/files-partition.sh` makes one
/// of this size, and so does the installer on a small disk.
pub const MIN_SECTORS: u32 = 3 * SECTORS_PER_MIB;
/// The part of a disk that is for the files, one in this many. Every file is
/// read when the machine starts, and a slow disk takes its time for each slot.
const DISK_SHARE: u64 = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The partition has fewer sectors than [`MIN_SECTORS`].
    TooSmall,
    /// The store was made by a version with another layout.
    OtherVersion,
}

/// What the installer sets aside for the files on a disk, or a piece of one, of
/// `room` sectors: a round number of MiB.
pub const fn partition_sectors(room: u64) -> u32 {
    let share = room / DISK_SHARE;
    // The drivers take 32-bit sector numbers.
    let share = if share > u32::MAX as u64 {
        u32::MAX
    } else {
        share as u32
    };
    let whole = share / SECTORS_PER_MIB * SECTORS_PER_MIB;
    if whole < MIN_SECTORS {
        MIN_SECTORS
    } else {
        whole
    }
}

/// Files and directories together that fit in a partition of `sectors`.
pub const fn slots_in(sectors: u32) -> Result<usize, Error> {
    if sectors < MIN_SECTORS {
        return Err(Error::TooSmall);
    }
    // One is the session's.
    Ok((sectors / SLOT_SECTORS - 1) as usize)
}

const MAGIC: [u8; 8] = *b"RZFILE2\0";
/// How a header of any version starts.
const ANY_VERSION: &[u8] = b"RZFILE";
/// Where version 1 had the session, as a [`Place`].
const OLD_SESSION: Place = Place(32);
// Header fields, little endian.
const SEQ: usize = 8;
const KIND: usize = 16;
const PATH_LEN: usize = 18;
const DATA_LEN: usize = 20;
/// Over the record's used sectors, with this field as zeros.
const CRC: usize = 24;
const PATH: usize = 32;

/// The partition, in sectors counted from its start. `false` is a failure.
pub trait Disk {
    fn read(&self, sector: u32, out: &mut [u8]) -> bool;
    fn write(&self, sector: u32, data: &[u8]) -> bool;
    /// Return once everything written is safe from a power cut.
    fn flush(&self) -> bool;
}

/// Room for one record; the data goes from [`SECTOR`] on.
pub type Buffer = [u8; RECORD_BYTES];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The slot is free. It is written too: the older copy still names the
    /// deleted file.
    Free,
    File,
    Dir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    pub kind: Kind,
    pub path: &'a [u8],
    pub data: &'a [u8],
}

/// The good copy of a slot.
#[derive(Debug, Clone, Copy)]
struct Current {
    copy: u32,
    seq: u64,
    kind: Kind,
    path_crc: u32,
}

/// What is remembered of one slot, for the table that the caller makes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Slot {
    current: Option<Current>,
    /// Found good, but not readable again.
    unreadable: bool,
}

#[derive(Debug)]
pub struct Store<'a> {
    slots: &'a mut [Slot],
    next_seq: u64,
    damaged: usize,
}

/// Where the two copies of something are, counted from the partition's start.
#[derive(Debug, Clone, Copy)]
struct Place(u32);

const SESSION: Place = Place(0);

impl Place {
    /// The slots come after the session.
    fn of_slot(slot: usize) -> Self {
        Self(slot as u32 + 1)
    }

    fn sector(self, copy: u32) -> u32 {
        (self.0 * 2 + copy) * RECORD_SECTORS
    }
}

/// The session and `slots` slots.
fn places(slots: usize) -> impl Iterator<Item = Place> {
    core::iter::once(SESSION).chain((0..slots).map(Place::of_slot))
}

/// A header that a version with another layout wrote. One with a damaged magic
/// is not.
fn is_other_version(header: &[u8]) -> bool {
    header.starts_with(ANY_VERSION)
        && header[6].is_ascii_digit()
        && header[7] == 0
        && header[..8] != MAGIC
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn seq_of(header: &[u8]) -> u64 {
    u64::from(word(header, SEQ)) | u64::from(word(header, SEQ + 4)) << 32
}

/// Bytes a record takes on disk, in whole sectors.
fn used(data_len: usize) -> usize {
    SECTOR + data_len.next_multiple_of(SECTOR)
}

/// Read one copy into `buf` and check all of it.
fn load(disk: &impl Disk, place: Place, copy: u32, buf: &mut Buffer) -> Option<Current> {
    let at = place.sector(copy);
    if !disk.read(at, &mut buf[..SECTOR]) {
        // Not zeros, which would mean that nothing was ever saved here.
        buf[..SECTOR].fill(0xFF);
        return None;
    }
    if buf[..8] != MAGIC {
        return None;
    }
    let data_len = word(buf, DATA_LEN) as usize;
    let path_len = usize::from(u16::from_le_bytes([buf[PATH_LEN], buf[PATH_LEN + 1]]));
    let kind = match buf[KIND] {
        0 => Kind::Free,
        1 => Kind::File,
        2 => Kind::Dir,
        _ => return None,
    };
    if data_len > DATA_CAP || path_len > PATH_CAP || (kind != Kind::Free && path_len == 0) {
        return None;
    }
    let end = used(data_len);
    if end > SECTOR && !disk.read(at + 1, &mut buf[SECTOR..end]) {
        return None;
    }
    let want = word(buf, CRC);
    buf[CRC..CRC + 4].fill(0);
    if crc32(&buf[..end]) != want {
        return None;
    }
    Some(Current {
        copy,
        seq: seq_of(buf),
        kind,
        path_crc: crc32(&buf[PATH..PATH + path_len]),
    })
}

/// Is the partition full of something that was there before it, as when it is
/// made out of a piece of another one? Then no copy of any file or of the
/// session starts like ours, and some are not blank. A single one that is
/// ours, of whatever version, or that cannot be read, is a store somebody uses.
/// `slots` is what [`slots_in`] says.
pub fn is_foreign(disk: &impl Disk, slots: usize) -> bool {
    let mut header = [0; SECTOR];
    let mut blank = true;
    for place in places(slots) {
        for copy in 0..2 {
            if !disk.read(place.sector(copy), &mut header) || header.starts_with(ANY_VERSION) {
                return false;
            }
            blank &= header.iter().all(|&byte| byte == 0);
        }
    }
    !blank
}

/// Read again a copy that was good a moment ago.
fn reload(disk: &impl Disk, place: Place, copy: u32, buf: &mut Buffer) -> bool {
    (0..2).any(|_| load(disk, place, copy, buf).is_some())
}

/// The record [`load`] just read.
fn record(kind: Kind, buf: &Buffer) -> Record<'_> {
    let path_len = usize::from(u16::from_le_bytes([buf[PATH_LEN], buf[PATH_LEN + 1]]));
    let data_len = word(buf, DATA_LEN) as usize;
    Record {
        kind,
        path: &buf[PATH..PATH + path_len],
        data: &buf[SECTOR..SECTOR + data_len],
    }
}

/// Write one copy of what goes in `place`. The data is already in
/// `buf[SECTOR..SECTOR + data_len]`.
#[inline(never)] // a row of the kernel's stack budget gate
fn write(
    disk: &impl Disk,
    buf: &mut Buffer,
    (place, copy): (Place, u32),
    seq: u64,
    kind: Kind,
    path: &[u8],
    data_len: usize,
) -> bool {
    let end = used(data_len);
    buf[SECTOR + data_len..end].fill(0);
    let header = &mut buf[..SECTOR];
    header.fill(0);
    header[..8].copy_from_slice(&MAGIC);
    header[SEQ..SEQ + 8].copy_from_slice(&seq.to_le_bytes());
    header[KIND] = match kind {
        Kind::Free => 0,
        Kind::File => 1,
        Kind::Dir => 2,
    };
    header[PATH_LEN..PATH_LEN + 2].copy_from_slice(&(path.len() as u16).to_le_bytes());
    header[DATA_LEN..DATA_LEN + 4].copy_from_slice(&(data_len as u32).to_le_bytes());
    header[PATH..PATH + path.len()].copy_from_slice(path);
    let crc = crc32(&buf[..end]);
    buf[CRC..CRC + 4].copy_from_slice(&crc.to_le_bytes());
    disk.write(place.sector(copy), &buf[..end]) && disk.flush()
}

/// The good copies of the session, the one saved last first.
fn find_session(disk: &impl Disk, buf: &mut Buffer) -> [Option<Current>; 2] {
    let mut copies = [0, 1].map(|copy| load(disk, SESSION, copy, buf));
    copies.sort_unstable_by_key(|found| core::cmp::Reverse(found.map(|found| found.seq)));
    copies
}

/// The session saved last, if there is one.
pub fn load_session<'a>(disk: &impl Disk, buf: &'a mut Buffer) -> Option<&'a [u8]> {
    let found = find_session(disk, buf)
        .into_iter()
        .flatten()
        .find(|found| reload(disk, SESSION, found.copy, buf))?;
    Some(record(found.kind, buf).data).filter(|data| !data.is_empty())
}

fn session_is_of_other_version(disk: &impl Disk) -> bool {
    let mut header = [0; SECTOR];
    (0..2).any(|copy| disk.read(SESSION.sector(copy), &mut header) && is_other_version(&header))
}

/// Replace the session. A power cut leaves the old one or the new one; when it
/// returns `true`, no copy of the old one is left. A store of another version has
/// something else there, which stays.
pub fn save_session(disk: &impl Disk, buf: &mut Buffer, data: &[u8]) -> bool {
    if data.is_empty() || data.len() > DATA_CAP || session_is_of_other_version(disk) {
        return false;
    }
    let (first, seq) = find_session(disk, buf)[0].map_or((0, 0), |old| (1 - old.copy, old.seq));
    [first, 1 - first].into_iter().zip(1..).all(|(copy, more)| {
        // What the old one leaves past the end of a shorter new one.
        buf[SECTOR..].fill(0);
        if !disk.write(SESSION.sector(copy) + 1, &buf[SECTOR..]) {
            return false;
        }
        buf[SECTOR..SECTOR + data.len()].copy_from_slice(data);
        let seq = seq.saturating_add(more);
        write(
            disk,
            buf,
            (SESSION, copy),
            seq,
            Kind::File,
            SESSION_PATH,
            data.len(),
        )
    })
}

impl<'a> Store<'a> {
    /// Make the partition an empty store of `slots` slots, as [`slots_in`] says.
    /// Whatever it held is gone, and the session is overwritten, not only
    /// forgotten, also that of a store of version 1.
    pub fn format(disk: &impl Disk, slots: usize) -> bool {
        let blank = [0u8; SECTOR];
        let erase = |place: Place| {
            let first = place.sector(0);
            (first..first + SLOT_SECTORS).all(|sector| disk.write(sector, &blank))
        };
        places(slots).all(|place| (0..2).all(|copy| disk.write(place.sector(copy), &blank)))
            && erase(SESSION)
            && erase(OLD_SESSION)
            && disk.flush()
    }

    /// Find the last good version of every slot and hand over the used ones.
    /// `slots` has one entry for each that [`slots_in`] says; what is in them
    /// does not matter. With an error nothing was written or handed over.
    pub fn mount(
        disk: &impl Disk,
        slots: &'a mut [Slot],
        buf: &mut Buffer,
        mut visit: impl FnMut(usize, Record<'_>),
    ) -> Result<Self, Error> {
        // Version 1 had its first file there.
        if session_is_of_other_version(disk) {
            return Err(Error::OtherVersion);
        }
        slots.fill(Slot::default());
        let mut store = Self {
            slots,
            next_seq: 1,
            damaged: 0,
        };
        for slot in 0..store.slots.len() {
            let mut best: Option<Current> = None;
            let mut broken = false;
            for copy in 0..2 {
                match load(disk, Place::of_slot(slot), copy, buf) {
                    Some(found) => {
                        store.next_seq = store.next_seq.max(found.seq.saturating_add(1));
                        if best.is_none_or(|b| found.seq > b.seq) {
                            best = Some(found);
                        }
                    }
                    None if is_other_version(&buf[..SECTOR]) => {
                        return Err(Error::OtherVersion);
                    }
                    // Zeros are a copy nobody has written yet.
                    None => broken |= buf[..SECTOR].iter().any(|&b| b != 0),
                }
            }
            store.damaged += usize::from(broken);
            store.slots[slot].current = best;
        }
        store.drop_replaced(disk, buf);
        for slot in 0..store.slots.len() {
            if let Some(current) = store.slots[slot].current
                && current.kind != Kind::Free
            {
                if reload(disk, Place::of_slot(slot), current.copy, buf) {
                    visit(slot, record(current.kind, buf));
                } else {
                    store.slots[slot].unreadable = true;
                }
            }
        }
        Ok(store)
    }

    /// A rename over another file is two saves. After a cut between them two
    /// slots have the same path, and the newer one is the renamed file.
    fn drop_replaced(&mut self, disk: &impl Disk, buf: &mut Buffer) {
        for a in 0..self.slots.len() {
            for b in a + 1..self.slots.len() {
                let (Some(x), Some(y)) = (self.slots[a].current, self.slots[b].current) else {
                    continue;
                };
                if x.kind == Kind::Free || y.kind == Kind::Free || x.path_crc != y.path_crc {
                    continue;
                }
                let mut path = [0u8; PATH_CAP];
                if !reload(disk, Place::of_slot(a), x.copy, buf) {
                    continue;
                }
                let len = record(x.kind, buf).path.len();
                path[..len].copy_from_slice(record(x.kind, buf).path);
                if !reload(disk, Place::of_slot(b), y.copy, buf)
                    || record(y.kind, buf).path != &path[..len]
                {
                    continue;
                }
                let older = if x.seq < y.seq { a } else { b };
                if !self.save(disk, buf, older, Kind::Free, b"", 0) {
                    // It stays on disk, but this run must not show it.
                    self.slots[older].current = self.slots[older].current.map(|old| Current {
                        kind: Kind::Free,
                        ..old
                    });
                }
            }
        }
    }

    /// Nobody has ever saved anything here.
    pub fn is_new(&self) -> bool {
        self.damaged == 0 && self.slots.iter().all(|slot| slot.current.is_none())
    }

    /// Slots with a copy that could not be read. The other copy, when good,
    /// is in use.
    pub fn damaged(&self) -> usize {
        self.damaged
    }

    /// The slot has a file that the disk did not give back this time. Saving
    /// there would replace it.
    pub fn is_unreadable(&self, slot: usize) -> bool {
        self.slots.get(slot).is_some_and(|slot| slot.unreadable)
    }

    /// Replace what `slot` holds. The data is already in
    /// `buf[SECTOR..SECTOR + data_len]`. On `false` the version before is
    /// still the good one.
    #[inline(always)] // so that gate sees its caller call `write`
    pub fn save(
        &mut self,
        disk: &impl Disk,
        buf: &mut Buffer,
        slot: usize,
        kind: Kind,
        path: &[u8],
        data_len: usize,
    ) -> bool {
        if slot >= self.slots.len() || path.len() > PATH_CAP || data_len > DATA_CAP {
            return false;
        }
        let copy = self.slots[slot]
            .current
            .map_or(0, |current| 1 - current.copy);
        // Used up even if the save fails: the copy may have reached the disk.
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        if !write(
            disk,
            buf,
            (Place::of_slot(slot), copy),
            seq,
            kind,
            path,
            data_len,
        ) {
            return false;
        }
        self.slots[slot].current = Some(Current {
            copy,
            seq,
            kind,
            path_crc: crc32(path),
        });
        true
    }
}

/// What a slot waits for.
#[derive(Debug, Clone, Copy, Default)]
pub struct Waiting {
    /// The disk does not have it as it is now.
    pub changed: bool,
    /// The slot holds something; a changed one that does not is a deletion.
    pub used: bool,
    /// A program is writing it, so it may be incomplete.
    pub written: bool,
    /// It has a new name, perhaps another file's. It is saved even while a
    /// program writes it, and before any deletion: a power cut in between must
    /// not lose both files.
    pub renamed: bool,
}

impl Waiting {
    /// May it go to the disk now, and after how many other kinds?
    fn turn(self, is_first: bool) -> Option<u8> {
        match self {
            Self { changed: false, .. } => None,
            Self { used: false, .. } => Some(if is_first { 2 } else { 4 }),
            Self {
                renamed, written, ..
            } if renamed || !written => Some(if is_first {
                0
            } else if renamed {
                1
            } else {
                3
            }),
            _ => None,
        }
    }
}

/// Which of the `slots` slots to save now. The one just changed goes `first`, so
/// that another that keeps failing does not hold it up.
pub fn next_to_save(
    slots: usize,
    first: Option<usize>,
    waiting: impl Fn(usize) -> Waiting,
) -> Option<usize> {
    (0..slots)
        .filter_map(|slot| Some((waiting(slot).turn(first == Some(slot))?, slot)))
        .min()
        .map(|(_, slot)| slot)
}

pub mod volume;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod volume_tests;
