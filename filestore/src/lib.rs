//! The user's files on disk, safe against a power cut (issue #40).
//!
//! Programs work on the kernel's in-memory volume; this crate keeps each of
//! its slots on a partition of its own. A slot has two copies on disk and a
//! save always overwrites the older one, so the last good version is never
//! touched. A checksum covers the whole record: a half-written copy does not
//! count, in whatever order the drive wrote its sectors.
//!
//! The sign-in session has a place of its own after the files. It is never
//! handed over with them, so no program can read it (issue #35).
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
/// Files and directories together.
pub const SLOTS: usize = 32;
/// Largest file.
pub const DATA_CAP: usize = 32 * 1024;
pub const PATH_CAP: usize = 256;
/// One copy of one slot: a header sector and the data.
pub const RECORD_BYTES: usize = SECTOR + DATA_CAP;
const RECORD_SECTORS: u32 = (RECORD_BYTES / SECTOR) as u32;
/// Where the sign-in session goes, in the same format as a file.
const SESSION: usize = SLOTS;
/// No file has this path: theirs start with a slash.
const SESSION_PATH: &[u8] = b"session";
/// What the partition needs at least.
pub const SECTORS: u32 = RECORD_SECTORS * 2 * (SLOTS as u32 + 1);

/// What the installer sets aside, a round number of MiB.
pub const PARTITION_SECTORS: u32 = SECTORS.next_multiple_of(2048);

const MAGIC: [u8; 8] = *b"RZFILE1\0";
/// How a header of any version starts.
const ANY_VERSION: &[u8] = b"RZFILE";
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

#[derive(Debug)]
pub struct Store {
    slots: [Option<Current>; SLOTS],
    next_seq: u64,
    damaged: usize,
    /// Found good, but not readable again. One bit per slot.
    unreadable: u32,
}

const _: () = assert!(SLOTS <= u32::BITS as usize);

fn place(slot: usize, copy: u32) -> u32 {
    (slot as u32 * 2 + copy) * RECORD_SECTORS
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
fn load(disk: &impl Disk, slot: usize, copy: u32, buf: &mut Buffer) -> Option<Current> {
    let at = place(slot, copy);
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
pub fn is_foreign(disk: &impl Disk) -> bool {
    let mut header = [0; SECTOR];
    let mut blank = true;
    for slot in 0..=SESSION {
        for copy in 0..2 {
            if !disk.read(place(slot, copy), &mut header) || header.starts_with(ANY_VERSION) {
                return false;
            }
            blank &= header.iter().all(|&byte| byte == 0);
        }
    }
    !blank
}

/// Read again a copy that was good a moment ago.
fn reload(disk: &impl Disk, slot: usize, copy: u32, buf: &mut Buffer) -> bool {
    (0..2).any(|_| load(disk, slot, copy, buf).is_some())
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

/// Write one copy of one slot. The data is already in
/// `buf[SECTOR..SECTOR + data_len]`.
#[inline(never)] // a row of the kernel's stack budget gate
fn write(
    disk: &impl Disk,
    buf: &mut Buffer,
    (slot, copy): (usize, u32),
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
    disk.write(place(slot, copy), &buf[..end]) && disk.flush()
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

/// Replace the session. A power cut leaves the old one or the new one; when it
/// returns `true`, no copy of the old one is left.
pub fn save_session(disk: &impl Disk, buf: &mut Buffer, data: &[u8]) -> bool {
    if data.is_empty() || data.len() > DATA_CAP {
        return false;
    }
    let (first, seq) = find_session(disk, buf)[0].map_or((0, 0), |old| (1 - old.copy, old.seq));
    [first, 1 - first].into_iter().zip(1..).all(|(copy, more)| {
        // What the old one leaves past the end of a shorter new one.
        buf[SECTOR..].fill(0);
        if !disk.write(place(SESSION, copy) + 1, &buf[SECTOR..]) {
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

impl Store {
    /// Make the partition an empty store. Whatever it held is gone, and the
    /// session is overwritten, not only forgotten.
    pub fn format(disk: &impl Disk) -> bool {
        let blank = [0u8; SECTOR];
        (0..SLOTS).all(|slot| (0..2).all(|copy| disk.write(place(slot, copy), &blank)))
            && (place(SESSION, 0)..SECTORS).all(|sector| disk.write(sector, &blank))
            && disk.flush()
    }

    /// Find the last good version of every slot and hand over the used ones.
    pub fn mount(
        disk: &impl Disk,
        buf: &mut Buffer,
        mut visit: impl FnMut(usize, Record<'_>),
    ) -> Self {
        let mut store = Self {
            slots: [None; SLOTS],
            next_seq: 1,
            damaged: 0,
            unreadable: 0,
        };
        for slot in 0..SLOTS {
            let mut best: Option<Current> = None;
            let mut broken = false;
            for copy in 0..2 {
                match load(disk, slot, copy, buf) {
                    Some(found) => {
                        store.next_seq = store.next_seq.max(found.seq.saturating_add(1));
                        if best.is_none_or(|b| found.seq > b.seq) {
                            best = Some(found);
                        }
                    }
                    // Zeros are a copy nobody has written yet.
                    None => broken |= buf[..SECTOR].iter().any(|&b| b != 0),
                }
            }
            store.damaged += usize::from(broken);
            store.slots[slot] = best;
        }
        store.drop_replaced(disk, buf);
        for slot in 0..SLOTS {
            if let Some(current) = store.slots[slot]
                && current.kind != Kind::Free
            {
                if reload(disk, slot, current.copy, buf) {
                    visit(slot, record(current.kind, buf));
                } else {
                    store.unreadable |= 1 << slot;
                }
            }
        }
        store
    }

    /// A rename over another file is two saves. After a cut between them two
    /// slots have the same path, and the newer one is the renamed file.
    fn drop_replaced(&mut self, disk: &impl Disk, buf: &mut Buffer) {
        for a in 0..SLOTS {
            for b in a + 1..SLOTS {
                let (Some(x), Some(y)) = (self.slots[a], self.slots[b]) else {
                    continue;
                };
                if x.kind == Kind::Free || y.kind == Kind::Free || x.path_crc != y.path_crc {
                    continue;
                }
                let mut path = [0u8; PATH_CAP];
                if !reload(disk, a, x.copy, buf) {
                    continue;
                }
                let len = record(x.kind, buf).path.len();
                path[..len].copy_from_slice(record(x.kind, buf).path);
                if !reload(disk, b, y.copy, buf) || record(y.kind, buf).path != &path[..len] {
                    continue;
                }
                let older = if x.seq < y.seq { a } else { b };
                if !self.save(disk, buf, older, Kind::Free, b"", 0) {
                    // It stays on disk, but this run must not show it.
                    self.slots[older] = self.slots[older].map(|old| Current {
                        kind: Kind::Free,
                        ..old
                    });
                }
            }
        }
    }

    /// Nobody has ever saved anything here.
    pub fn is_new(&self) -> bool {
        self.damaged == 0 && self.slots.iter().all(Option::is_none)
    }

    /// Slots with a copy that could not be read. The other copy, when good,
    /// is in use.
    pub fn damaged(&self) -> usize {
        self.damaged
    }

    /// The slot has a file that the disk did not give back this time. Saving
    /// there would replace it.
    pub fn is_unreadable(&self, slot: usize) -> bool {
        slot < SLOTS && self.unreadable & 1 << slot != 0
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
        if slot >= SLOTS || path.len() > PATH_CAP || data_len > DATA_CAP {
            return false;
        }
        let copy = self.slots[slot].map_or(0, |current| 1 - current.copy);
        // Used up even if the save fails: the copy may have reached the disk.
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        if !write(disk, buf, (slot, copy), seq, kind, path, data_len) {
            return false;
        }
        self.slots[slot] = Some(Current {
            copy,
            seq,
            kind,
            path_crc: crc32(path),
        });
        true
    }
}

/// What waits to be saved, one bit per slot.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pending {
    pub changed: u32,
    /// The slot holds something; a changed one that does not is a deletion.
    pub used: u32,
    /// A program is writing it, so it may be incomplete.
    pub written: u32,
    /// It has a new name, perhaps another file's. It is saved even while a
    /// program writes it, and before any deletion: a power cut in between must
    /// not lose both files.
    pub renamed: u32,
}

impl Pending {
    /// The slot to save now. The one just changed goes `first`, so that
    /// another that keeps failing does not hold it up.
    pub fn next(&self, first: Option<usize>) -> Option<usize> {
        let files = self.changed & self.used;
        let renamed = files & self.renamed;
        let ready = renamed | (files & !self.written);
        if let Some(slot) = first.filter(|&slot| slot < SLOTS && ready & 1 << slot != 0) {
            return Some(slot);
        }
        let deleted = self.changed & !self.used;
        let first = first.map_or(0, |slot| 1u32.checked_shl(slot as u32).unwrap_or(0));
        [renamed, deleted & first, ready, deleted]
            .into_iter()
            .find(|slots| *slots != 0)
            .map(|slots| slots.trailing_zeros() as usize)
    }
}

#[cfg(test)]
mod tests;
