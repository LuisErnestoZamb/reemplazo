//! RZFILE3: files of any size, copy on write (issue #97, step I1).
//!
//! The partition is made of 4 KiB blocks. Sector 0 and sector 1 hold two copies
//! of the superblock, which names the root of the metadata: a chain of blocks
//! with the table of files (paths, kinds, sizes and the blocks each file uses).
//! A save writes its data blocks, then the new metadata chain, into blocks that
//! the committed state does not use. Only then does it write the superblock copy
//! that the committed one is not in, with the next sequence number. A cut before
//! that write leaves the old state. A torn superblock fails its checksum, and
//! the other copy is the old state.
//!
//! No bitmap is stored: the blocks in use are the ones the table reaches, so the
//! blocks of a cut save are free again at the next mount.
//!
//! The older layouts ([`crate::MAGIC`] RZFILE1 and RZFILE2) are refused with
//! [`VolumeError::OtherVersion`] and nothing is written.

extern crate alloc;

use alloc::vec::Vec;
use gptwire::crc32;

use crate::{Disk, Kind, PATH_CAP, SECTOR};

/// The sign-in session is an entry with this name. No path starts without a
/// slash, so no file of a program can have it.
pub const SESSION: &[u8] = b"session";

/// One block of the partition, in sectors.
pub const BLOCK_SECTORS: u32 = 8;
/// One block, in bytes.
pub const BLOCK: usize = BLOCK_SECTORS as usize * SECTOR;
/// A metadata block: its next block, then the table's bytes.
const CHAIN_HEAD: usize = 4;
const CHAIN_PAYLOAD: usize = BLOCK - CHAIN_HEAD;
const MAGIC3: [u8; 8] = *b"RZFILE3\0";
/// How a superblock of any layout starts.
const ANY_LAYOUT: &[u8] = b"RZFILE";
// Superblock fields, little endian.
const SEQ: usize = 8;
const ROOT: usize = 16;
const BLOB_LEN: usize = 20;
const TOTAL: usize = 28;
const BLOB_CRC: usize = 32;
const CRC: usize = 508;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeError {
    /// No superblock of this layout: the partition was never formatted, or
    /// its superblocks are damaged beyond either copy.
    Unformatted,
    /// The partition was written by an older layout. Formatting it is the
    /// way to use it again; nothing is converted.
    OtherVersion,
    /// A checksum or a range in the metadata does not hold.
    Corrupt,
    /// The partition has no free block for the save.
    NoSpace,
    /// The path is empty, has no leading slash, or is longer than [`PATH_CAP`].
    BadPath,
    /// No file or directory has this path.
    NotFound,
    /// A directory where a file was asked for.
    IsDir,
    /// A file where a directory was asked for, or a file as the parent.
    NotADir,
    /// The name is taken.
    Exists,
    /// The directory still has entries.
    NotEmpty,
    /// The disk refused a read or a write.
    Io,
}

/// A run of consecutive blocks of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub start: u32,
    pub blocks: u32,
}

/// One file or directory of the volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: Vec<u8>,
    pub kind: Kind,
    pub size: u64,
    pub extents: Vec<Extent>,
}

/// A mounted volume. Every save goes through [`Volume::write`] or
/// [`Volume::remove`] and ends in one superblock write.
pub struct Volume<'a, D: Disk> {
    disk: &'a D,
    total: u32,
    seq: u64,
    /// The committed metadata: its blocks, in chain order.
    chain: Vec<u32>,
    entries: Vec<Entry>,
}

/// One superblock copy, decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Super {
    seq: u64,
    root: u32,
    blob_len: u64,
    total: u32,
    blob_crc: u32,
}

fn encode_super(s: Super) -> [u8; SECTOR] {
    let mut sector = [0u8; SECTOR];
    sector[..8].copy_from_slice(&MAGIC3);
    sector[SEQ..SEQ + 8].copy_from_slice(&s.seq.to_le_bytes());
    sector[ROOT..ROOT + 4].copy_from_slice(&s.root.to_le_bytes());
    sector[BLOB_LEN..BLOB_LEN + 8].copy_from_slice(&s.blob_len.to_le_bytes());
    sector[TOTAL..TOTAL + 4].copy_from_slice(&s.total.to_le_bytes());
    sector[BLOB_CRC..BLOB_CRC + 4].copy_from_slice(&s.blob_crc.to_le_bytes());
    let crc = crc32(&sector[..CRC]);
    sector[CRC..CRC + 4].copy_from_slice(&crc.to_le_bytes());
    sector
}

fn decode_super(sector: &[u8]) -> Option<Super> {
    if sector[..8] != MAGIC3 {
        return None;
    }
    let stored = u32::from_le_bytes(sector[CRC..CRC + 4].try_into().ok()?);
    if crc32(&sector[..CRC]) != stored {
        return None;
    }
    Some(Super {
        seq: u64::from_le_bytes(sector[SEQ..SEQ + 8].try_into().ok()?),
        root: u32::from_le_bytes(sector[ROOT..ROOT + 4].try_into().ok()?),
        blob_len: u64::from_le_bytes(sector[BLOB_LEN..BLOB_LEN + 8].try_into().ok()?),
        total: u32::from_le_bytes(sector[TOTAL..TOTAL + 4].try_into().ok()?),
        blob_crc: u32::from_le_bytes(sector[BLOB_CRC..BLOB_CRC + 4].try_into().ok()?),
    })
}

/// Make an empty volume on the partition of `sectors` sectors. Both superblock
/// copies are written, so a mount finds the empty state whichever it reads.
pub fn format(disk: &impl Disk, sectors: u32) -> Result<(), VolumeError> {
    let total = sectors / BLOCK_SECTORS;
    if total < 2 {
        return Err(VolumeError::NoSpace);
    }
    let empty = encode_super(Super {
        seq: 1,
        root: 0,
        blob_len: 0,
        total,
        blob_crc: 0,
    });
    for copy in 0..2 {
        if !disk.write(copy, &empty) {
            return Err(VolumeError::Io);
        }
    }
    if !disk.flush() {
        return Err(VolumeError::Io);
    }
    Ok(())
}

/// The path is `/` and names, with no empty part and no `.` or `..`, no longer
/// than [`PATH_CAP`] (kept simple: paths are what the kernel's volume accepts).
fn valid_path(path: &[u8]) -> bool {
    if path.len() < 2 || path.len() > PATH_CAP || path[0] != b'/' || path.ends_with(b"/") {
        return false;
    }
    path[1..]
        .split(|b| *b == b'/')
        .all(|part| !part.is_empty() && part != b"." && part != b"..")
}

fn parent_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(0) | None => b"/",
        Some(at) => &path[..at],
    }
}

fn serialize(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for entry in entries {
        out.push(match entry.kind {
            Kind::Dir => 1,
            _ => 0,
        });
        out.extend_from_slice(&(entry.path.len() as u16).to_le_bytes());
        out.extend_from_slice(&entry.path);
        out.extend_from_slice(&entry.size.to_le_bytes());
        out.extend_from_slice(&(entry.extents.len() as u32).to_le_bytes());
        for extent in &entry.extents {
            out.extend_from_slice(&extent.start.to_le_bytes());
            out.extend_from_slice(&extent.blocks.to_le_bytes());
        }
    }
    out
}

/// Read the table back. Every block it names must be a data block of the
/// volume, and every path must be valid.
fn parse(blob: &[u8], total: u32) -> Result<Vec<Entry>, VolumeError> {
    // A format writes no table at all: that is the empty volume.
    if blob.is_empty() {
        return Ok(Vec::new());
    }
    let mut at = 0usize;
    let take = |at: &mut usize, n: usize| -> Result<&[u8], VolumeError> {
        let end = at.checked_add(n).ok_or(VolumeError::Corrupt)?;
        let part = blob.get(*at..end).ok_or(VolumeError::Corrupt)?;
        *at = end;
        Ok(part)
    };
    let u32_at = |part: &[u8]| u32::from_le_bytes([part[0], part[1], part[2], part[3]]);
    let count = u32_at(take(&mut at, 4)?);
    let mut entries = Vec::new();
    for _ in 0..count {
        let kind = match take(&mut at, 1)?[0] {
            0 => Kind::File,
            1 => Kind::Dir,
            _ => return Err(VolumeError::Corrupt),
        };
        let len = u16::from_le_bytes(
            take(&mut at, 2)?
                .try_into()
                .map_err(|_| VolumeError::Corrupt)?,
        );
        let path = take(&mut at, len as usize)?.to_vec();
        if !valid_path(&path) && path != SESSION {
            return Err(VolumeError::Corrupt);
        }
        let size = u64::from_le_bytes(
            take(&mut at, 8)?
                .try_into()
                .map_err(|_| VolumeError::Corrupt)?,
        );
        let runs = u32_at(take(&mut at, 4)?);
        let mut extents = Vec::new();
        for _ in 0..runs {
            let start = u32_at(take(&mut at, 4)?);
            let blocks = u32_at(take(&mut at, 4)?);
            let end = start.checked_add(blocks).ok_or(VolumeError::Corrupt)?;
            if start == 0 || blocks == 0 || end > total {
                return Err(VolumeError::Corrupt);
            }
            extents.push(Extent { start, blocks });
        }
        entries.push(Entry {
            path,
            kind,
            size,
            extents,
        });
    }
    if at != blob.len() {
        return Err(VolumeError::Corrupt);
    }
    Ok(entries)
}

/// Blocks that hold `len` bytes.
fn blocks_for(len: usize) -> u32 {
    len.div_ceil(BLOCK) as u32
}

/// Group blocks into runs of consecutive blocks.
fn runs(blocks: &[u32]) -> Vec<Extent> {
    let mut out: Vec<Extent> = Vec::new();
    for &block in blocks {
        match out.last_mut() {
            Some(run) if run.start + run.blocks == block => run.blocks += 1,
            _ => out.push(Extent {
                start: block,
                blocks: 1,
            }),
        }
    }
    out
}

impl<'a, D: Disk> Volume<'a, D> {
    /// Mount the committed state: the superblock copy with the higher sequence
    /// number that checks out, and the table it names.
    pub fn mount(disk: &'a D, sectors: u32) -> Result<Self, VolumeError> {
        let mut best: Option<Super> = None;
        let mut other_layout = false;
        for copy in 0..2 {
            let mut sector = [0u8; SECTOR];
            if !disk.read(copy, &mut sector) {
                return Err(VolumeError::Io);
            }
            match decode_super(&sector) {
                Some(s) => {
                    if best.is_none_or(|b| s.seq > b.seq) {
                        best = Some(s);
                    }
                }
                None if sector.starts_with(ANY_LAYOUT) => other_layout = true,
                None => {}
            }
        }
        let Some(sb) = best else {
            return Err(if other_layout {
                VolumeError::OtherVersion
            } else {
                VolumeError::Unformatted
            });
        };
        if sb.total != sectors / BLOCK_SECTORS {
            return Err(VolumeError::Corrupt);
        }
        let (chain, blob) = read_chain(disk, sb)?;
        if sb.blob_len != 0 && crc32(&blob) != sb.blob_crc {
            return Err(VolumeError::Corrupt);
        }
        let entries = parse(&blob, sb.total)?;
        Ok(Self {
            disk,
            total: sb.total,
            seq: sb.seq,
            chain,
            entries,
        })
    }

    /// The committed sequence number: it grows by one with every save.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The file or directory at `path`.
    pub fn entry(&self, path: &[u8]) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.path == path)
    }

    /// Copy the bytes of the file at `path` from `offset` into `out`. The number
    /// of bytes copied.
    pub fn read(&self, path: &[u8], offset: u64, out: &mut [u8]) -> Result<usize, VolumeError> {
        let entry = self.entry(path).ok_or(VolumeError::NotFound)?;
        if entry.kind != Kind::File {
            return Err(VolumeError::IsDir);
        }
        if offset >= entry.size {
            return Ok(0);
        }
        let want = out.len().min((entry.size - offset) as usize);
        let mut done = 0usize;
        let mut block_no = 0u64;
        let mut block = [0u8; BLOCK];
        for extent in &entry.extents {
            for i in 0..extent.blocks {
                let at = block_no * BLOCK as u64;
                block_no += 1;
                if at + BLOCK as u64 <= offset || done == want {
                    continue;
                }
                self.read_block(extent.start + i, &mut block)?;
                let from = (offset + done as u64).saturating_sub(at) as usize;
                let take = (BLOCK - from).min(want - done);
                out[done..done + take].copy_from_slice(&block[from..from + take]);
                done += take;
            }
        }
        Ok(done)
    }

    /// Create or replace the file at `path` with `data`. Its parent directory
    /// must exist. A cut at any point leaves the old file or the new one.
    pub fn write(&mut self, path: &[u8], data: &[u8]) -> Result<(), VolumeError> {
        self.check_new_file(path)?;
        self.put(path, data)
    }

    /// The sign-in session a previous boot saved, if there is one.
    pub fn read_session(&self) -> Result<Option<Vec<u8>>, VolumeError> {
        let Some(entry) = self.entry(SESSION) else {
            return Ok(None);
        };
        let mut out = alloc::vec![0u8; entry.size as usize];
        let len = self.read(SESSION, 0, &mut out)?;
        out.truncate(len);
        Ok(Some(out))
    }

    /// Save the sign-in session, replacing the one there is.
    pub fn write_session(&mut self, data: &[u8]) -> Result<(), VolumeError> {
        self.put(SESSION, data)
    }

    /// Write `data` as the entry at `path`, whose parent is already checked.
    fn put(&mut self, path: &[u8], data: &[u8]) -> Result<(), VolumeError> {
        let mut used = self.used();
        let need = blocks_for(data.len());
        let blocks = alloc(&mut used, need).ok_or(VolumeError::NoSpace)?;
        let extents = runs(&blocks);
        for (i, &at) in blocks.iter().enumerate() {
            let from = i * BLOCK;
            let to = (from + BLOCK).min(data.len());
            if to - from == BLOCK {
                self.write_block(at, &data[from..to])?;
            } else {
                // The last block is padded; a whole block is written from `data`
                // itself, so the stack holds no block-sized buffer.
                let mut last = alloc::vec![0u8; BLOCK];
                last[..to - from].copy_from_slice(&data[from..to]);
                self.write_block(at, &last)?;
            }
        }
        if !self.disk.flush() {
            return Err(VolumeError::Io);
        }
        let mut entries = self.entries.clone();
        let entry = Entry {
            path: path.to_vec(),
            kind: Kind::File,
            size: data.len() as u64,
            extents,
        };
        match entries.iter().position(|e| e.path == path) {
            Some(at) => entries[at] = entry,
            None => entries.push(entry),
        }
        self.commit(entries, used)
    }

    /// Make a directory at `path`. Its parent must exist.
    pub fn mkdir(&mut self, path: &[u8]) -> Result<(), VolumeError> {
        self.check_new_file(path)?;
        if self.entry(path).is_some() {
            return Err(VolumeError::Exists);
        }
        let mut entries = self.entries.clone();
        entries.push(Entry {
            path: path.to_vec(),
            kind: Kind::Dir,
            size: 0,
            extents: Vec::new(),
        });
        let used = self.used();
        self.commit(entries, used)
    }

    /// Remove the file or the empty directory at `path`.
    pub fn remove(&mut self, path: &[u8]) -> Result<(), VolumeError> {
        if !valid_path(path) {
            return Err(VolumeError::BadPath);
        }
        let at = self
            .entries
            .iter()
            .position(|e| e.path == path)
            .ok_or(VolumeError::NotFound)?;
        if self.entries[at].kind == Kind::Dir
            && self.entries.iter().any(|e| parent_of(&e.path) == path)
        {
            return Err(VolumeError::NotEmpty);
        }
        let mut entries = self.entries.clone();
        entries.remove(at);
        let used = self.used();
        self.commit(entries, used)
    }

    fn check_new_file(&self, path: &[u8]) -> Result<(), VolumeError> {
        if !valid_path(path) {
            return Err(VolumeError::BadPath);
        }
        let parent = parent_of(path);
        if parent != b"/" {
            match self.entry(parent) {
                Some(e) if e.kind == Kind::Dir => {}
                Some(_) => return Err(VolumeError::NotADir),
                None => return Err(VolumeError::NotFound),
            }
        }
        match self.entry(path) {
            Some(e) if e.kind == Kind::Dir => Err(VolumeError::IsDir),
            _ => Ok(()),
        }
    }

    /// Blocks the committed state uses: its metadata chain and the file data.
    fn used(&self) -> Vec<bool> {
        let mut used = alloc::vec![false; self.total as usize];
        used[0] = true;
        for &block in &self.chain {
            used[block as usize] = true;
        }
        for entry in &self.entries {
            for extent in &entry.extents {
                for i in 0..extent.blocks {
                    used[(extent.start + i) as usize] = true;
                }
            }
        }
        used
    }

    /// Write the new table into free blocks, then the superblock that names it.
    /// `used` already holds the new data, and the old table.
    fn commit(&mut self, entries: Vec<Entry>, mut used: Vec<bool>) -> Result<(), VolumeError> {
        let blob = serialize(&entries);
        let want = if blob.is_empty() {
            0
        } else {
            blob.len().div_ceil(CHAIN_PAYLOAD)
        };
        let chain = alloc(&mut used, want as u32).ok_or(VolumeError::NoSpace)?;
        let mut block = [0u8; BLOCK];
        for (i, &at) in chain.iter().enumerate() {
            let next = chain.get(i + 1).copied().unwrap_or(0);
            let from = i * CHAIN_PAYLOAD;
            let to = (from + CHAIN_PAYLOAD).min(blob.len());
            block.fill(0);
            block[..CHAIN_HEAD].copy_from_slice(&next.to_le_bytes());
            block[CHAIN_HEAD..CHAIN_HEAD + to - from].copy_from_slice(&blob[from..to]);
            self.write_block(at, &block)?;
        }
        if !self.disk.flush() {
            return Err(VolumeError::Io);
        }
        let seq = self.seq + 1;
        let blob_crc = if blob.is_empty() { 0 } else { crc32(&blob) };
        let sector = encode_super(Super {
            seq,
            root: chain.first().copied().unwrap_or(0),
            blob_len: blob.len() as u64,
            total: self.total,
            blob_crc,
        });
        if !self.disk.write((seq & 1) as u32, &sector) || !self.disk.flush() {
            return Err(VolumeError::Io);
        }
        self.seq = seq;
        self.chain = chain;
        self.entries = entries;
        Ok(())
    }

    fn read_block(&self, block: u32, out: &mut [u8]) -> Result<(), VolumeError> {
        if self.disk.read(block * BLOCK_SECTORS, out) {
            Ok(())
        } else {
            Err(VolumeError::Io)
        }
    }

    fn write_block(&self, block: u32, data: &[u8]) -> Result<(), VolumeError> {
        if self.disk.write(block * BLOCK_SECTORS, data) {
            Ok(())
        } else {
            Err(VolumeError::Io)
        }
    }
}

/// Take `n` free blocks, lowest first. `None` when there are not enough; the
/// blocks taken so far are then marked in `used` and the caller drops it.
fn alloc(used: &mut [bool], n: u32) -> Option<Vec<u32>> {
    let mut taken = Vec::with_capacity(n as usize);
    for (block, in_use) in used.iter_mut().enumerate().skip(1) {
        if taken.len() == n as usize {
            break;
        }
        if !*in_use {
            *in_use = true;
            taken.push(block as u32);
        }
    }
    (taken.len() == n as usize).then_some(taken)
}

/// The metadata chain of the committed superblock, and its bytes.
fn read_chain(disk: &impl Disk, sb: Super) -> Result<(Vec<u32>, Vec<u8>), VolumeError> {
    let mut chain = Vec::new();
    let mut blob = Vec::with_capacity(sb.blob_len as usize);
    let mut block = [0u8; BLOCK];
    let mut at = sb.root;
    while blob.len() < sb.blob_len as usize {
        if at == 0 || at >= sb.total || chain.len() > sb.total as usize {
            return Err(VolumeError::Corrupt);
        }
        if !disk.read(at * BLOCK_SECTORS, &mut block) {
            return Err(VolumeError::Io);
        }
        chain.push(at);
        let want = (sb.blob_len as usize - blob.len()).min(CHAIN_PAYLOAD);
        blob.extend_from_slice(&block[CHAIN_HEAD..CHAIN_HEAD + want]);
        at = u32::from_le_bytes([block[0], block[1], block[2], block[3]]);
    }
    if at != 0 {
        return Err(VolumeError::Corrupt);
    }
    Ok((chain, blob))
}
