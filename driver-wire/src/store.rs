//! The packages on the disk: what is stored, where, and what the person
//! said about it.
//!
//! They have a partition of their own. It starts with a table in two copies;
//! a change always overwrites the older one, and a checksum covers it all, so
//! that a table is either the old one or the new one. That is the single small
//! write by which a driver becomes the stored one. The packages come after the
//! tables, each in one piece, and a new one only goes where the table has
//! nothing.
//!
//! The table also says which driver is being tried, in the module [`trial`], so
//! that setting a build aside and going back to the one before is one write.
//!
//! The table is no authority: the checksum only finds accidents. Every package
//! is checked again before it is used.

use alloc::string::String;
use alloc::vec::Vec;

use filestore::{Disk, SECTOR};
use mmpolicy::drivers::Reason;
use sha2::{Digest, Sha256};

use crate::is_name;
use crate::package::{self, Build, Channel, Context, HEAD_CAP, ModuleHash, PackageId};
use crate::request::PciId;

mod trial;
use trial::Marks;
pub use trial::{FIRST_MINUTE_MS, Failed, Fit, LastBoot, Start, Trial, queue_new};

/// GPT type of the partition, so that no other one is ever written.
pub const PARTITION_TYPE: [u8; 16] = [
    0x2e, 0x91, 0x0c, 0x5d, 0xb7, 0x43, 0x1a, 0x46, 0x8c, 0x0f, 0xd2, 0x67, 0x39, 0xe5, 0x14, 0xa8,
];

/// The installer's partition on a small disk: a package of the largest size
/// and a little more. Several small ones fit too.
pub const SMALL_SECTORS: u32 = 8 << 11;
/// The same on a disk of [`LARGE_DISK_SECTORS`] or more.
pub const LARGE_SECTORS: u32 = 64 << 11;
pub const LARGE_DISK_SECTORS: u64 = 4 << 21;

const TABLE_BYTES: usize = 4096;
const TABLE_SECTORS: u32 = (TABLE_BYTES / SECTOR) as u32;
/// Where the packages start.
const FIRST: u32 = 2 * TABLE_SECTORS;
const MAGIC: &[u8; 8] = b"RZDRVT01";
/// The checksum, at the end.
const SUM_AT: usize = TABLE_BYTES - 32;
const HEADER: usize = 24;
const ENTRY: usize = 64;
/// What fits in the table.
const MAX_ENTRIES: usize = (MARKS_AT - HEADER) / ENTRY;
/// What is known about the boot as a whole: [`Marks`]. A table from before the
/// trial has zeros here and in the entries' bytes for it, which is right.
const MARKS_AT: usize = SUM_AT - 8;

/// The newest list of revoked drivers this system has: none.
pub const REVOCATIONS: u64 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// The build to use.
    Stored = 1,
    /// The one used before it, in case the new one does not work (see `trial`).
    Previous = 2,
    /// Checked, and not stored yet.
    Waiting = 3,
    /// The person said no. There is no file.
    Declined = 4,
    /// It failed twice in a row on this machine (see `trial`). There is no file.
    SetAside = 5,
}

impl State {
    fn has_file(self) -> bool {
        !matches!(self, State::Declined | State::SetAside)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub state: State,
    pub name: String,
    pub build: u64,
    /// First sector and length in bytes of the file.
    start: u32,
    len: u32,
    /// The device it was asked for, as [`PciId::to_bytes`] has it.
    pub device: [u8; PciId::BYTES],
    pub trial: Trial,
    /// In a row, since it was last proven.
    pub failures: u8,
    /// What the checks of this boot said. Not on the disk.
    pub bad: bool,
    pub experimental: bool,
    /// Of the file that was checked.
    pub package: Option<PackageId>,
}

impl Entry {
    pub fn is(&self, name: &str, build: u64) -> bool {
        self.name == name && self.build == build
    }

    /// The build to use, and it passed the checks of this boot.
    pub fn is_usable(&self) -> bool {
        self.state == State::Stored && !self.bad && self.package.is_some()
    }

    /// Where its file is, for [`check`].
    pub fn file(&self) -> File {
        File {
            start: self.start,
            len: self.len as usize,
        }
    }

    fn end(&self) -> u32 {
        self.start + sectors(self.len as usize)
    }
}

/// A file in the partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct File {
    pub start: u32,
    pub len: usize,
}

fn sectors(len: usize) -> u32 {
    len.div_ceil(SECTOR) as u32
}

/// What to do about a package that the service offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// It is here already.
    Here(State),
    Download,
    Refuse(Reason),
}

#[derive(Debug)]
pub struct Table {
    entries: Vec<Entry>,
    marks: Marks,
    seq: u64,
    /// The copy on the disk that `entries` came from or went to.
    copy: u32,
    /// Of the partition.
    sectors: u32,
}

impl Table {
    /// Forget everything that was in the partition.
    pub fn format(disk: &impl Disk) -> bool {
        // Not on the stack: the installer has others above it.
        static EMPTY: [u8; TABLE_BYTES] = [0; TABLE_BYTES];
        disk.write(0, &EMPTY) && disk.write(TABLE_SECTORS, &EMPTY) && disk.flush()
    }

    /// Read the table of a partition of `sectors`. `None` when the disk does
    /// not read, because then nothing may be written either. Two copies that
    /// are not tables are a partition nobody used yet.
    pub fn mount(disk: &impl Disk, sectors: u32) -> Option<Table> {
        let mut newest = Table {
            entries: Vec::new(),
            marks: Marks::default(),
            seq: 0,
            copy: 1,
            sectors,
        };
        if sectors < FIRST {
            return None;
        }
        let mut bytes = alloc::vec![0; TABLE_BYTES];
        for copy in 0..2 {
            if !disk.read(copy * TABLE_SECTORS, &mut bytes) {
                return None;
            }
            if let Some((seq, entries, marks)) = decode(&bytes, sectors)
                && seq > newest.seq
            {
                newest = Table {
                    entries,
                    marks,
                    seq,
                    copy,
                    sectors,
                };
            }
        }
        Some(newest)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Of the partition.
    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    /// A damaged one only if there is no other.
    pub fn find(&self, name: &str, build: u64) -> Option<&Entry> {
        let mut all = self.entries.iter().filter(|entry| entry.is(name, build));
        let first = all.next()?;
        Some(if first.bad {
            all.next().unwrap_or(first)
        } else {
            first
        })
    }

    /// What the checks of the entry at `at` said, or `None` if it is no good.
    pub fn mark(&mut self, at: usize, checked: Option<&Checked>) {
        if let Some(entry) = self.entries.get_mut(at) {
            entry.bad = checked.is_none();
            entry.experimental =
                checked.is_some_and(|checked| checked.channel == Channel::Experimental);
            entry.package = checked.map(|checked| checked.id);
        }
    }

    /// The builds in use, for a [`Context`]. One that is damaged may be
    /// downloaded again, but nothing older may take its place.
    pub fn installed(&self) -> Vec<Build<'_>> {
        self.entries
            .iter()
            .filter(|entry| entry.state == State::Stored)
            .filter_map(|entry| {
                let build = entry.build.checked_sub(u64::from(entry.bad))?;
                Some((entry.name.as_str(), build))
            })
            .collect()
    }

    /// `revocations` is the number in the answer that had the offer.
    pub fn decide(&self, name: &str, build: u64, revocations: Option<u64>) -> Next {
        let known = self.find(name, build).filter(|entry| !entry.bad);
        if let Some(entry) = known
            && entry.state != State::Previous
        {
            return match entry.state {
                State::SetAside => Next::Refuse(Reason::SetAside),
                state => Next::Here(state),
            };
        }
        if revocations.is_some_and(|number| number > REVOCATIONS) {
            return Next::Refuse(Reason::Revocations);
        }
        let not_newer = |&(other, installed): &Build<'_>| other == name && installed >= build;
        if self.installed().iter().any(not_newer) || self.newer_waits(name, build) {
            return Next::Refuse(Reason::Old);
        }
        Next::Download
    }

    /// A newer build waits to be stored. A damaged one never will be, so it
    /// holds nothing back.
    fn newer_waits(&self, name: &str, build: u64) -> bool {
        self.entries.iter().any(|entry| {
            entry.state == State::Waiting && !entry.bad && entry.name == name && entry.build > build
        })
    }

    /// First sector of a free place for a file of `len` bytes.
    fn gap(&self, len: usize) -> Option<u32> {
        let mut used: Vec<(u32, u32)> = self
            .entries
            .iter()
            .filter(|entry| entry.len > 0)
            .map(|entry| (entry.start, entry.end()))
            .collect();
        used.sort_unstable();
        let mut start = FIRST;
        for (from, to) in used {
            if from.saturating_sub(start) >= sectors(len) {
                return Some(start);
            }
            start = start.max(to);
        }
        (self.sectors.saturating_sub(start) >= sectors(len)).then_some(start)
    }

    /// A free place for a file of `len` bytes, giving up the builds kept from
    /// before if there is no other way.
    pub fn make_room(&mut self, disk: &impl Disk, len: usize) -> Result<u32, Reason> {
        if let Some(start) = self.gap(len) {
            return Ok(start);
        }
        if self.entries.iter().any(|e| e.state == State::Previous) {
            self.change(disk, |entries| {
                entries.retain(|entry| entry.state != State::Previous);
            })?;
        }
        self.gap(len).ok_or(Reason::NoRoom)
    }

    /// A checked package, whose file is already safe on the disk, waits for
    /// [`Table::store_checked`]. It replaces an older one of the same name that waited, or that
    /// was declined, and never a newer one that waits.
    pub fn add(
        &mut self,
        disk: &impl Disk,
        package: &Checked,
        device: PciId,
        file: File,
    ) -> Result<(), Reason> {
        let name = &package.name;
        if self.newer_waits(name, package.build) {
            return Err(Reason::Old);
        }
        let entry = Entry {
            state: State::Waiting,
            name: name.clone(),
            build: package.build,
            start: file.start,
            len: file.len as u32,
            device: device.to_bytes(),
            trial: Trial::Untried,
            failures: 0,
            bad: false,
            experimental: package.channel == Channel::Experimental,
            package: Some(package.id),
        };
        self.change(disk, |entries| {
            entries.retain(|old| {
                old.name != *name || !matches!(old.state, State::Waiting | State::Declined)
            });
            entries.push(entry);
        })
    }

    /// Store every package that waits and passed the checks of this boot. No
    /// one is asked. What was declined or is damaged stays as it is, and one
    /// that the disk does not take goes on waiting.
    pub fn store_checked(&mut self, disk: &impl Disk) -> Result<(), Reason> {
        let good = |entry: &Entry| {
            let package = entry.package.filter(|_| !entry.bad)?;
            (entry.state == State::Waiting).then(|| (entry.name.clone(), entry.build, package))
        };
        let waiting: Vec<_> = self.entries.iter().filter_map(good).collect();
        for (name, build, package) in waiting {
            self.approve(disk, &name, build, &package)?;
        }
        Ok(())
    }

    /// This write makes it the stored one. Only the very package that was
    /// checked, or shown to the person, and only while it waits for that.
    pub fn approve(
        &mut self,
        disk: &impl Disk,
        name: &str,
        build: u64,
        shown: &PackageId,
    ) -> Result<(), Reason> {
        if self
            .find(name, build)
            .is_none_or(|entry| entry.state != State::Waiting || entry.package != Some(*shown))
        {
            return Err(Reason::Other);
        }
        let proven = |state: State| {
            let mut entries = self.entries.iter();
            entries.any(|e| e.name == name && e.state == state && e.trial == Trial::Proven)
        };
        // One that worked is a better way back than one that nobody has tried.
        let keep_previous = proven(State::Previous) && !proven(State::Stored);
        self.change(disk, |entries| {
            // The one in use becomes the previous one, unless it is damaged.
            entries.retain(|old| match old.state {
                State::Previous => old.name != name || keep_previous,
                State::Stored => old.name != name || !(old.bad || keep_previous),
                State::Waiting | State::Declined | State::SetAside => true,
            });
            for entry in entries.iter_mut().filter(|entry| entry.name == name) {
                match entry.state {
                    State::Stored => entry.state = State::Previous,
                    State::Waiting if entry.build == build => entry.state = State::Stored,
                    _ => {}
                }
            }
        })
    }

    /// The person said no: the file is given up, and this build is not offered
    /// again.
    pub fn decline(&mut self, disk: &impl Disk, name: &str, build: u64) -> Result<(), Reason> {
        self.change(disk, |entries| {
            for entry in entries.iter_mut() {
                if entry.is(name, build) && entry.state == State::Waiting {
                    entry.state = State::Declined;
                    (entry.start, entry.len) = (0, 0);
                }
            }
        })
    }

    /// The person wants to be asked again about a build they declined.
    pub fn reconsider(&mut self, disk: &impl Disk, name: &str, build: u64) -> Result<(), Reason> {
        self.change(disk, |entries| {
            entries.retain(|entry| entry.state != State::Declined || !entry.is(name, build));
        })
    }

    /// Change the table on the disk, and only then the one in memory.
    fn change(
        &mut self,
        disk: &impl Disk,
        change: impl FnOnce(&mut Vec<Entry>),
    ) -> Result<(), Reason> {
        self.change_all(disk, |entries, _| change(entries))
    }

    /// The same, with what is known about the boot.
    fn change_all(
        &mut self,
        disk: &impl Disk,
        change: impl FnOnce(&mut Vec<Entry>, &mut Marks),
    ) -> Result<(), Reason> {
        let (mut entries, mut marks) = (self.entries.clone(), self.marks);
        change(&mut entries, &mut marks);
        while entries.len() > MAX_ENTRIES {
            // Only a declined entry makes room. A set-aside one keeps the memory
            // that it failed twice, so a table full of them refuses the next one.
            let oldest = entries.iter().position(|e| e.state == State::Declined);
            entries.remove(oldest.ok_or(Reason::NoRoom)?);
        }
        let (seq, copy) = (self.seq + 1, 1 - self.copy);
        let bytes = encode(seq, &entries, marks);
        // First what the table is about to name.
        if !disk.flush() || !disk.write(copy * TABLE_SECTORS, &bytes) || !disk.flush() {
            return Err(Reason::Disk);
        }
        (self.entries, self.marks) = (entries, marks);
        (self.seq, self.copy) = (seq, copy);
        Ok(())
    }
}

fn encode(seq: u64, entries: &[Entry], marks: Marks) -> Vec<u8> {
    let mut out = Vec::with_capacity(TABLE_BYTES);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    for entry in entries {
        let end = out.len() + ENTRY;
        let name_len = entry.name.len() as u8;
        let trial = entry.trial as u8;
        out.extend_from_slice(&[entry.state as u8, name_len, trial, entry.failures]);
        out.extend_from_slice(&entry.start.to_le_bytes());
        out.extend_from_slice(&entry.len.to_le_bytes());
        out.extend_from_slice(&entry.build.to_le_bytes());
        out.extend_from_slice(entry.name.as_bytes());
        out.resize(end - PciId::BYTES, 0);
        out.extend_from_slice(&entry.device);
    }
    out.resize(MARKS_AT, 0);
    out.extend_from_slice(&marks.to_bytes());
    out.resize(SUM_AT, 0);
    let sum = Sha256::digest(&out);
    out.extend_from_slice(&sum);
    out
}

/// Sequence number, entries and marks of a whole table. `None` for anything else, also
/// for one that names places outside a partition of `sectors`.
fn decode(bytes: &[u8], sectors: u32) -> Option<(u64, Vec<Entry>, Marks)> {
    let (body, sum) = bytes.split_at_checked(SUM_AT)?;
    if body.get(..8)? != MAGIC || Sha256::digest(body)[..] != *sum {
        return None;
    }
    let long = |at: usize| Some(u64::from_le_bytes(*body.get(at..)?.first_chunk()?));
    let word = |at: usize| Some(u32::from_le_bytes(*body.get(at..)?.first_chunk()?));
    let count = usize::try_from(long(16)?)
        .ok()
        .filter(|&n| n <= MAX_ENTRIES)?;
    let mut entries = Vec::with_capacity(count);
    for at in (0..count).map(|n| HEADER + n * ENTRY) {
        let state = match body[at] {
            1 => State::Stored,
            2 => State::Previous,
            3 => State::Waiting,
            4 => State::Declined,
            5 => State::SetAside,
            _ => return None,
        };
        let name = body.get(at + 20..)?.get(..usize::from(body[at + 1]))?;
        let name = core::str::from_utf8(name)
            .ok()
            .filter(|name| is_name(name))?;
        let entry = Entry {
            state,
            name: name.into(),
            build: long(at + 12)?,
            start: word(at + 4)?,
            len: word(at + 8)?,
            device: *body.get(at + ENTRY - PciId::BYTES..)?.first_chunk()?,
            trial: Trial::from_byte(body[at + 2])?,
            failures: body[at + 3],
            bad: false,
            experimental: false,
            package: None,
        };
        let has_file = state.has_file();
        let inside = (1..=crate::PACKAGE_CAP).contains(&(entry.len as usize))
            && entry.start >= FIRST
            && entry
                .start
                .checked_add(self::sectors(entry.len as usize))
                .is_some_and(|end| end <= sectors);
        if has_file != inside || (!has_file && entry.len != 0) {
            return None;
        }
        entries.push(entry);
    }
    let marks = Marks::from_bytes(body.get(MARKS_AT..)?)?;
    Some((long(8)?, entries, marks))
}

/// What a file on the disk turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub name: String,
    pub build: u64,
    pub channel: Channel,
    pub id: PackageId,
    /// It matched the device's own ids, not only its class.
    pub exact: bool,
}

/// How much of a file is in memory at a time.
pub const PIECE: usize = 32 * 1024;
const _: () = assert!(PIECE >= HEAD_CAP && PIECE.is_multiple_of(SECTOR));

/// The checks of a package, up to the module's hash and ELF, on a file of the
/// partition.
#[inline(never)]
pub fn check(disk: &impl Disk, file: File, context: &Context<'_>) -> Result<Checked, Reason> {
    let mut head = alloc::vec![0; PIECE.min(file.len.next_multiple_of(SECTOR))];
    if !disk.read(file.start, &mut head) {
        return Err(Reason::Disk);
    }
    let known = &head[..file.len.min(head.len())];
    let package = package::verify_head(known, file.len, context)?;
    let mut hash = ModuleHash::default();
    hash.update(known.get(package.module_at..).ok_or(Reason::Format)?);
    let mut piece = alloc::vec![0; PIECE];
    let mut at = known.len();
    while at < file.len {
        let len = PIECE.min(file.len - at);
        let sector = file.start + sectors(at);
        if !disk.read(sector, &mut piece[..len.next_multiple_of(SECTOR)]) {
            return Err(Reason::Disk);
        }
        hash.update(&piece[..len]);
        at += len;
    }
    package.check(hash)?;
    Ok(Checked {
        name: package.name.into(),
        build: package.build,
        channel: package.channel,
        id: package.id,
        exact: package.exact,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;

    use super::*;
    use crate::package::Purpose;
    use crate::package::tests::{Bench, MODULE};
    use crate::request::AUDIO;
    use alloc::format;
    use alloc::vec;
    use core::cell::{Cell, RefCell};

    /// A partition in memory whose power goes off after some writes.
    pub(crate) struct Ram {
        pub(crate) bytes: RefCell<Vec<u8>>,
        /// Sectors that can still be written.
        pub(crate) left: Cell<usize>,
        pub(crate) reads: Cell<bool>,
    }

    impl Ram {
        pub(crate) fn new(sectors: u32) -> Self {
            Ram {
                bytes: RefCell::new(vec![0xA5; sectors as usize * SECTOR]),
                left: Cell::new(usize::MAX),
                reads: Cell::new(true),
            }
        }

        fn put(&self, start: u32, data: &[u8]) {
            assert!(self.write(start, &padded(data)));
        }
    }

    fn padded(data: &[u8]) -> Vec<u8> {
        let mut data = data.to_vec();
        data.resize(data.len().next_multiple_of(SECTOR), 0);
        data
    }

    impl Disk for Ram {
        fn read(&self, sector: u32, out: &mut [u8]) -> bool {
            let at = sector as usize * SECTOR;
            assert!(out.len().is_multiple_of(SECTOR));
            match self.bytes.borrow().get(at..at + out.len()) {
                Some(bytes) if self.reads.get() => out.copy_from_slice(bytes),
                _ => return false,
            }
            true
        }

        fn write(&self, sector: u32, data: &[u8]) -> bool {
            assert!(data.len().is_multiple_of(SECTOR));
            for (at, piece) in data.chunks(SECTOR).enumerate() {
                let Some(left) = self.left.get().checked_sub(1) else {
                    return false;
                };
                self.left.set(left);
                let at = (sector as usize + at) * SECTOR;
                self.bytes.borrow_mut()[at..at + SECTOR].copy_from_slice(piece);
            }
            true
        }

        fn flush(&self) -> bool {
            self.left.get() > 0
        }
    }

    pub(crate) const SECTORS: u32 = 256;
    pub(crate) const ID: PackageId = [7; 64];

    pub(crate) fn file(start: u32) -> File {
        File { start, len: 700 }
    }

    pub(crate) fn of(name: &str, build: u64) -> Checked {
        Checked {
            name: name.into(),
            build,
            channel: Channel::Stable,
            id: ID,
            exact: true,
        }
    }

    /// Mounted, and with every file checked, as at the start of a boot.
    pub(crate) fn mounted(disk: &Ram) -> Table {
        let mut table = Table::mount(disk, SECTORS).unwrap();
        for at in 0..table.entries().len() {
            let entry = &table.entries()[at];
            let checked = of(&entry.name, entry.build);
            table.mark(at, Some(&checked));
        }
        table
    }

    pub(crate) fn states(table: &Table) -> Vec<(&str, u64, State)> {
        let entries = table.entries().iter();
        entries
            .map(|e| (e.name.as_str(), e.build, e.state))
            .collect()
    }

    #[test]
    fn a_driver_goes_from_waiting_to_stored_and_stays() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        assert!(table.entries().is_empty());
        assert_eq!(table.decide("hda", 7, None), Next::Download);
        let start = table.make_room(&disk, 700).unwrap();
        assert_eq!(start, FIRST);
        table.add(&disk, &of("hda", 7), AUDIO, file(start)).unwrap();
        assert_eq!(table.decide("hda", 7, None), Next::Here(State::Waiting));
        // Nothing is installed before the yes.
        assert!(table.installed().is_empty());
        table.approve(&disk, "hda", 7, &ID).unwrap();
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        assert_eq!(states(&table), [("hda", 7, State::Stored)]);
        assert_eq!(table.installed(), [("hda", 7)]);
        assert_eq!(table.decide("hda", 6, None), Next::Refuse(Reason::Old));
        assert_eq!(table.decide("hda", 8, None), Next::Download);
        // The new one goes beside it, and it is kept until the next change.
        let start = table.make_room(&disk, 700).unwrap();
        assert_eq!(start, FIRST + 2);
        table.add(&disk, &of("hda", 8), AUDIO, file(start)).unwrap();
        assert_eq!(table.installed(), [("hda", 7)]);
        table.approve(&disk, "hda", 8, &ID).unwrap();
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        let after = [("hda", 7, State::Previous), ("hda", 8, State::Stored)];
        assert_eq!(states(&table), after);
        assert_eq!(table.decide("hda", 7, None), Next::Refuse(Reason::Old));
        table.add(&disk, &of("hda", 9), AUDIO, file(100)).unwrap();
        table.approve(&disk, "hda", 9, &ID).unwrap();
        let after = [("hda", 8, State::Previous), ("hda", 9, State::Stored)];
        assert_eq!(states(&table), after);
    }

    #[test]
    fn a_no_is_remembered_and_can_be_taken_back() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        table.decline(&disk, "hda", 7).unwrap();
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        assert_eq!(table.decide("hda", 7, None), Next::Here(State::Declined));
        assert_eq!(table.decide("hda", 8, None), Next::Download);
        assert_eq!(table.make_room(&disk, 700), Ok(FIRST));
        // It is too late to approve it.
        assert_eq!(table.approve(&disk, "hda", 7, &ID), Err(Reason::Other));
        assert!(table.installed().is_empty());
        table.reconsider(&disk, "hda", 7).unwrap();
        assert_eq!(table.decide("hda", 7, None), Next::Download);
    }

    #[test]
    fn newer_revocations_stop_new_drivers_only() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        let newer = Some(REVOCATIONS + 1);
        let refused = Next::Refuse(Reason::Revocations);
        assert_eq!(table.decide("hda", 7, newer), refused);
        assert_eq!(table.decide("hda", 7, Some(REVOCATIONS)), Next::Download);
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        table.approve(&disk, "hda", 7, &ID).unwrap();
        assert_eq!(table.decide("hda", 7, newer), Next::Here(State::Stored));
        assert_eq!(table.decide("hda", 8, newer), refused);
    }

    /// The power goes off after every possible number of sectors: the table is
    /// the old one or the new one, and what is stored is still there.
    #[test]
    fn a_power_cut_leaves_the_old_table_or_the_new_one() {
        let start = Ram::new(SECTORS);
        let mut table = Table::mount(&start, SECTORS).unwrap();
        table
            .add(&start, &of("hda", 7), AUDIO, file(FIRST))
            .unwrap();
        table.approve(&start, "hda", 7, &ID).unwrap();
        table
            .add(&start, &of("hda", 8), AUDIO, file(FIRST + 2))
            .unwrap();
        let before = states(&table);
        let mut seen = [false; 2];
        for left in 0..=TABLE_SECTORS as usize + 1 {
            let disk = Ram::new(0);
            disk.bytes.replace(start.bytes.borrow().clone());
            disk.left.set(left);
            let mut cut = mounted(&disk);
            let done = cut.approve(&disk, "hda", 8, &ID);
            if done.is_err() {
                // In memory it goes on as it was.
                assert_eq!(states(&cut), before);
            }
            disk.left.set(usize::MAX);
            let mut after = mounted(&disk);
            let new = after.installed() == [("hda", 8)];
            assert!(new || states(&after) == before, "{left}");
            assert!(new || done.is_err());
            seen[usize::from(new)] = true;
            // And it can be tried again, but not done twice.
            assert_eq!(after.approve(&disk, "hda", 8, &ID).is_ok(), !new);
            assert_eq!(after.installed(), [("hda", 8)]);
        }
        assert_eq!(seen, [true; 2]);
    }

    #[test]
    fn a_damaged_table_counts_as_none_and_a_deaf_disk_is_left_alone() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        table.approve(&disk, "hda", 7, &ID).unwrap();
        // The newer copy is damaged: the older one says it still waits.
        let newer = table.copy as usize * TABLE_BYTES;
        disk.bytes.borrow_mut()[newer + 40] ^= 1;
        let table = Table::mount(&disk, SECTORS).unwrap();
        assert_eq!(states(&table), [("hda", 7, State::Waiting)]);
        assert!(Table::format(&disk));
        assert!(Table::mount(&disk, SECTORS).unwrap().entries().is_empty());
        disk.reads.set(false);
        assert!(Table::mount(&disk, SECTORS).is_none());
        // A table for a larger partition names sectors of somebody else.
        let entry = |start, len| Entry {
            state: State::Stored,
            name: "hda".into(),
            build: 1,
            start,
            len,
            device: AUDIO.to_bytes(),
            trial: Trial::Untried,
            failures: 0,
            bad: false,
            experimental: false,
            package: None,
        };
        let read = |entry| decode(&encode(1, &[entry], Marks::default()), SECTORS).is_some();
        assert!(read(entry(SECTORS - 1, 512)));
        for (start, len) in [
            (SECTORS - 1, 513),
            (SECTORS, 1),
            (u32::MAX, 512),
            (0, 512),
            (FIRST, 0),
            (FIRST, u32::MAX),
        ] {
            assert!(!read(entry(start, len)), "{start} {len}");
        }
    }

    #[test]
    fn a_full_partition_gives_up_the_previous_build_first() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        let third = (SECTORS - FIRST) as usize / 3 * SECTOR;
        for build in 1..=2 {
            let start = table.make_room(&disk, third).unwrap();
            let file = File { start, len: third };
            table.add(&disk, &of("hda", build), AUDIO, file).unwrap();
            table.approve(&disk, "hda", build, &ID).unwrap();
        }
        let start = table.make_room(&disk, third).unwrap();
        assert_eq!(table.entries().len(), 2);
        table
            .add(&disk, &of("nic", 1), AUDIO, File { start, len: third })
            .unwrap();
        // The gap in the middle is found, and never what is in use.
        assert_eq!(table.make_room(&disk, third), Ok(FIRST));
        assert_eq!(table.make_room(&disk, third + 1), Err(Reason::NoRoom));
        let left = [("hda", 2, State::Stored), ("nic", 1, State::Waiting)];
        assert_eq!(states(&table), left);
    }

    #[test]
    fn old_answers_do_not_fill_the_table() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table
            .add(&disk, &of("kept", 1), AUDIO, file(FIRST))
            .unwrap();
        table.approve(&disk, "kept", 1, &ID).unwrap();
        for n in 0..MAX_ENTRIES as u64 * 2 {
            let name = format!("driver-{n}");
            table
                .add(&disk, &of(&name, n), AUDIO, file(FIRST + 2))
                .unwrap();
            table.decline(&disk, &name, n).unwrap();
        }
        let table = Table::mount(&disk, SECTORS).unwrap();
        assert_eq!(table.entries().len(), MAX_ENTRIES);
        assert!(table.find("kept", 1).is_some());
    }

    #[test]
    fn a_stored_file_is_checked_in_pieces() {
        let bench = Bench::new();
        let module = MODULE.repeat(PIECE / MODULE.len() * 2);
        let package = bench.pack_module(&module);
        for len in [package.len(), 700.min(package.len())] {
            let disk = Ram::new(SECTORS);
            disk.put(FIRST, &package);
            let file = File { start: FIRST, len };
            let result = check(&disk, file, &bench.context());
            if len < package.len() {
                assert_eq!(result, Err(Reason::Format));
                continue;
            }
            let checked = result.unwrap();
            assert_eq!((checked.name.as_str(), checked.build), ("hda", 7));
            // To start it, it has to be the very build that is installed.
            let start = |installed| Context {
                purpose: Purpose::Start,
                installed,
                ..bench.context()
            };
            assert!(check(&disk, file, &start(&[("hda", 7)])).is_ok());
            assert_eq!(check(&disk, file, &start(&[("hda", 6)])), Err(Reason::Old));
            // One bit, anywhere in the last sector of the module.
            let last = (FIRST as usize) * SECTOR + len - 1;
            disk.bytes.borrow_mut()[last] ^= 0x10;
            assert_eq!(check(&disk, file, &bench.context()), Err(Reason::Damaged));
            disk.reads.set(false);
            assert_eq!(check(&disk, file, &bench.context()), Err(Reason::Disk));
        }
    }

    #[test]
    fn a_checked_package_is_stored_without_a_question() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        table.store_checked(&disk).unwrap();
        table
            .add(&disk, &of("hda", 8), AUDIO, file(FIRST + 2))
            .unwrap();
        table
            .add(&disk, &of("nic", 1), AUDIO, file(FIRST + 4))
            .unwrap();
        table.store_checked(&disk).unwrap();
        let after = [
            ("hda", 7, State::Previous),
            ("hda", 8, State::Stored),
            ("nic", 1, State::Stored),
        ];
        assert_eq!(states(&table), after);
        assert_eq!(states(&Table::mount(&disk, SECTORS).unwrap()), after);
        // With nothing that waits, it does not write.
        disk.left.set(0);
        assert_eq!(table.store_checked(&disk), Ok(()));
    }

    #[test]
    fn only_what_passed_the_checks_of_this_boot_is_stored() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        let waits = [("hda", 7, State::Waiting)];
        // Not checked since the disk was mounted, and then refused.
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.store_checked(&disk).unwrap();
        assert_eq!(states(&table), waits);
        table.mark(0, None);
        table.store_checked(&disk).unwrap();
        assert_eq!(states(&table), waits);
        assert!(table.installed().is_empty());
        // The disk fails: it waits, and the next try stores it.
        table.mark(0, Some(&of("hda", 7)));
        disk.left.set(0);
        assert_eq!(table.store_checked(&disk), Err(Reason::Disk));
        assert_eq!(states(&table), waits);
        disk.left.set(usize::MAX);
        table.store_checked(&disk).unwrap();
        assert_eq!(states(&table), [("hda", 7, State::Stored)]);
    }

    #[test]
    fn a_declined_build_is_not_stored_until_the_person_takes_it_back() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        table.decline(&disk, "hda", 7).unwrap();
        table.store_checked(&disk).unwrap();
        assert_eq!(states(&table), [("hda", 7, State::Declined)]);
        table.reconsider(&disk, "hda", 7).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        table.store_checked(&disk).unwrap();
        assert_eq!(states(&table), [("hda", 7, State::Stored)]);
    }

    /// Build 9 waits, and the service offers 8: 9 stays.
    #[test]
    fn an_older_build_does_not_replace_one_that_waits() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 9), AUDIO, file(FIRST)).unwrap();
        assert_eq!(table.decide("hda", 8, None), Next::Refuse(Reason::Old));
        assert_eq!(table.decide("hda", 9, None), Next::Here(State::Waiting));
        assert_eq!(table.decide("hda", 10, None), Next::Download);
        assert_eq!(table.decide("nic", 8, None), Next::Download);
        // It was on its way already when the newer one arrived.
        let late = table.add(&disk, &of("hda", 8), AUDIO, file(FIRST + 2));
        assert_eq!(late, Err(Reason::Old));
        assert_eq!(states(&table), [("hda", 9, State::Waiting)]);
        // After a no, or when its file is damaged, it holds nothing back.
        table.mark(0, None);
        assert_eq!(table.decide("hda", 8, None), Next::Download);
        table.mark(0, Some(&of("hda", 9)));
        table.decline(&disk, "hda", 9).unwrap();
        assert_eq!(table.decide("hda", 8, None), Next::Download);
    }

    /// The same name and build, and another file.
    #[test]
    fn a_yes_stores_only_the_package_that_was_shown() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        let other = table.approve(&disk, "hda", 7, &[8; 64]);
        assert_eq!(other, Err(Reason::Other));
        assert_eq!(states(&table), [("hda", 7, State::Waiting)]);
        // Nobody can have been shown a file that was not checked in this boot.
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        assert!(table.approve(&disk, "hda", 7, &ID).is_err());
        table.mark(0, Some(&of("hda", 7)));
        table.approve(&disk, "hda", 7, &ID).unwrap();
        assert_eq!(states(&table), [("hda", 7, State::Stored)]);
    }

    /// A stored file that got damaged can be downloaded again, but it does not
    /// open the door to an older one.
    #[test]
    fn a_damaged_build_is_only_replaced_by_itself_or_a_newer_one() {
        let disk = Ram::new(SECTORS);
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        table.add(&disk, &of("hda", 7), AUDIO, file(FIRST)).unwrap();
        table.approve(&disk, "hda", 7, &ID).unwrap();
        table.mark(0, None);
        assert_eq!(table.decide("hda", 6, None), Next::Refuse(Reason::Old));
        assert_eq!(table.decide("hda", 7, None), Next::Download);
        table
            .add(&disk, &of("hda", 7), AUDIO, file(FIRST + 2))
            .unwrap();
        assert_eq!(table.decide("hda", 6, None), Next::Refuse(Reason::Old));
        table.approve(&disk, "hda", 7, &ID).unwrap();
        assert_eq!(states(&table), [("hda", 7, State::Stored)]);
        assert_eq!(table.decide("hda", 7, None), Next::Here(State::Stored));
    }
}
