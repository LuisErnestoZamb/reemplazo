//! Keeps the programs' files on the disk (issue #40, #97 I3a0).
//!
//! `vfs` holds them in memory, one slot each; here every changed one goes to
//! the partition the installer made for them, an RZFILE3 volume
//! (`filestore::volume`), which keeps files by path. `mirror` remembers, per
//! slot, the path and kind the volume has for it, so a save knows what to
//! replace or remove. Without such a partition the files are temporary, and
//! `stat` says so.

use alloc::{boxed::Box, string::String, vec, vec::Vec};
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use filestore::volume::{self, SESSION, Volume, VolumeError};
use filestore::{Kind, MIN_SECTORS, PARTITION_TYPE, Waiting};

use mmpolicy::priority::Wake;

use super::syscall::{EAGAIN, EIO, ENOSPC};
use super::turn::{self, Lock, Operation};
use super::{file_memory, fs, sched, vfs};
use crate::{ata, heap};

struct Part<'a> {
    disk: &'a ata::Disk,
    first: u32,
}

impl filestore::Disk for Part<'_> {
    fn read(&self, sector: u32, out: &mut [u8]) -> bool {
        self.disk.read_sectors(self.first + sector, out)
    }

    // Always, so that the stack gate sees the driver behind it.
    #[inline(always)]
    fn write(&self, sector: u32, data: &[u8]) -> bool {
        self.disk.write_sectors(self.first + sector, data)
    }

    fn flush(&self) -> bool {
        self.disk.flush()
    }
}

/// What the volume has under one slot's name.
#[derive(Clone)]
struct Mirror {
    path: Vec<u8>,
    dir: bool,
}

/// What a slot should be on the volume, as it was when the save began.
struct Want {
    path: Vec<u8>,
    dir: bool,
    data: Vec<u8>,
}

struct State {
    disk: &'static ata::Disk,
    volume: Volume<'static, Part<'static>>,
    /// Per slot, what the volume has under that slot's name.
    mirror: Vec<Option<Mirror>>,
    /// Slots whose file the volume keeps but memory does not hold: never
    /// saved over, and never removed.
    held: Vec<bool>,
    /// Loads in progress, one per file: a load takes a chunk at a time, and
    /// other programs run between chunks (issue #88).
    loading: Vec<Loading>,
}

/// One file's load in progress. Kept per file, so two programs that wait for
/// different files do not start each other over.
struct Loading {
    slot: usize,
    path: Vec<u8>,
    bytes: Vec<u8>,
    done: usize,
}

/// Bytes read per chunk of a load: one disk wait each.
const LOAD_CHUNK: usize = 4096;

/// One save or load at a time, with everything it does on the disk: other
/// programs run while it waits, and may change files meanwhile.
static FILES: Lock = Lock::new();
static MOUNTED: AtomicBool = AtomicBool::new(false);
/// The slot on its way to the disk.
static SAVING: AtomicUsize = AtomicUsize::new(usize::MAX);

static mut STATE: Option<State> = None;
/// See [`disks`].
static mut DISKS: &[(String, ata::Disk)] = &[];

/// `f` on the store, once nobody else uses it. `None` without a store.
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    if !MOUNTED.load(Relaxed) {
        return None;
    }
    let _operation = Operation::begin();
    let _files = FILES.take()?;
    // SAFETY: `mount` wrote it before it set `MOUNTED`, and nobody writes the
    // option again. `FILES` keeps every other call out until the reference
    // ends, also while the disk makes this one wait, and no interrupt handler
    // comes here.
    unsafe { (*addr_of_mut!(STATE)).as_mut() }.map(f)
}

/// How long a restart waits for files. A disk that needs longer for one command
/// is given up by its driver.
const SETTLE_MS: u64 = 15_000;

/// Before the machine goes off or starts again, in a system call or a fault of
/// a program: the programs that were ended save their files, and what is left
/// goes to the disk. A file that a running program has open stays as it was
/// last saved.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn settle() {
    let _operation = Operation::begin();
    let deadline = crate::clock::now_ms().saturating_add(SETTLE_MS);
    while sched::is_ending(fs::has_unsaved) || FILES.is_taken() || ata::is_busy() {
        if !turn::may_share() || crate::clock::now_ms() > deadline {
            serial_println!("files: restarting although a save has not ended");
            return;
        }
        turn::pause(crate::pit::ticks() + 1, Wake::Event);
    }
    commit(None);
}

/// Every disk that [`mount`] was given, and its name. Looking for them again
/// would reset one in use.
pub(crate) fn disks() -> &'static [(String, ata::Disk)] {
    // SAFETY: see `mount`, the only writer.
    unsafe { DISKS }
}

/// The disk that keeps the files, once [`mount`] found it.
pub(super) fn disk() -> Option<&'static ata::Disk> {
    with_state(|state| state.disk)
}

/// Make the partition of `sectors` that starts at `first` an empty volume.
/// `false` too when it is too small for one.
pub(crate) fn format(disk: &ata::Disk, first: u32, sectors: u32) -> bool {
    volume::format(&Part { disk, first }, sectors).is_ok()
}

/// First sector of the files' partition on `disk`, and how many it has.
fn find(disk: &ata::Disk) -> Option<(u32, u32)> {
    #[cfg(feature = "temporary-install")]
    if let Some(parts) = crate::install::beside::own_parts(disk) {
        let (first, last) = parts.files;
        return Some((first, last - first + 1));
    }
    let part = crate::install::read_table(disk, |gpt| {
        let mut parts = gpt.partitions().iter();
        parts.find(|part| part.type_guid == PARTITION_TYPE).copied()
    })
    .ok()??;
    // The driver takes 32-bit sector numbers, so the end has to fit too.
    let last = u32::try_from(part.last_lba).ok()?;
    let first = part.first_lba as u32;
    Some((first, last - first + 1))
}

/// The files' partition on `disk`. One that is too small is not used, and the
/// boot says so.
fn usable(id: &str, disk: &'static ata::Disk) -> Option<(Part<'static>, u32)> {
    let (first, sectors) = find(disk)?;
    if sectors < MIN_SECTORS {
        serial_println!(
            "files: the partition on {id} has {sectors} sectors and needs {MIN_SECTORS}, not used"
        );
        return None;
    }
    Some((Part { disk, first }, sectors))
}

/// The slot table and the mirror, both with `slots` slots. `None` without memory
/// for them: a part of the files would look like all of them.
/// Bytes read at a time when a file is checked at boot.
const CHECK_BYTES: usize = 4096;

/// Whether the whole file can be read from the volume. Nothing is kept.
fn readable<D: filestore::Disk>(
    volume: &Volume<'_, D>,
    path: &[u8],
    size: u64,
    buf: &mut [u8],
) -> bool {
    let mut at = 0u64;
    while at < size {
        match volume.read(path, at, buf) {
            Ok(n) if n > 0 => at += n as u64,
            _ => return false,
        }
    }
    true
}

fn make_tables(slots: usize) -> Option<(Vec<Option<Mirror>>, Vec<bool>)> {
    let bytes = slots.saturating_mul(size_of::<Option<Mirror>>() + 1);
    let mut mirror = Vec::new();
    if !heap::admits_for_program(bytes)
        || mirror.try_reserve_exact(slots).is_err()
        || !vfs::make_volume(slots)
    {
        return None;
    }
    mirror.resize(slots, None);
    Some((mirror, vec![false; slots]))
}

/// Load the files from the disk that has a place for them. The others are only
/// read.
pub(crate) fn mount(disks: Vec<(String, ata::Disk)>) {
    // The disk is in use until the machine goes off.
    let disks: &'static [(String, ata::Disk)] = disks.leak();
    // SAFETY: the boot path, single core: `mount` runs once, before the first
    // program and the services, and `disks` copies the reference out.
    unsafe { DISKS = disks };
    crate::logdisk::replace_handle(disks.iter().map(|(_, disk)| disk));
    let mut found = disks
        .iter()
        .filter_map(|(id, disk)| usable(id, disk).map(|(part, sectors)| (id, part, sectors)));
    let first = found.next();
    if found.next().is_some() {
        // Nothing says which one this system started from.
        serial_println!("files: more than one disk has files, using none");
        return;
    }
    let Some((id, part, sectors)) = first else {
        serial_println!("files: no disk to keep them on, they are temporary");
        return;
    };
    let disk = part.disk;
    // The part lives as long as the machine: the volume borrows it.
    let part: &'static Part<'static> = Box::leak(Box::new(part));
    let mounted = match Volume::mount(part, sectors) {
        Err(VolumeError::Unformatted) => {
            // A partition that holds nothing of ours becomes an empty volume.
            if volume::format(part, sectors).is_err() {
                serial_println!("files: {id} did not take an empty volume, they are temporary");
                return;
            }
            serial_println!("files: the partition on {id} was new, now it is empty");
            Volume::mount(part, sectors)
        }
        other => other,
    };
    let volume = match mounted {
        Ok(volume) => volume,
        Err(VolumeError::OtherVersion) => {
            serial_println!(
                "files: those on {id} were saved by another version of reemplazo: they stay there, unread, and new ones are temporary"
            );
            return;
        }
        Err(_) => {
            serial_println!(
                "files: those on {id} are damaged: they stay there, unread, and new ones are temporary"
            );
            return;
        }
    };
    let fresh = volume.entries().is_empty();
    let slots = file_memory::slots_without_disk();
    let Some((mut mirror, mut held)) = make_tables(slots) else {
        serial_println!("files: no memory for the files of {id}, they are temporary");
        return;
    };
    let mut count = 0;
    let mut slot = 0;
    let mut not_in_memory = 0;
    let mut damaged = 0;
    let mut check = vec![0u8; CHECK_BYTES];
    for entry in volume.entries() {
        if entry.path == SESSION {
            continue;
        }
        if slot == slots {
            // More than the slots: the volume keeps them, and nothing is
            // removed or saved over them, because they are not mirrored.
            not_in_memory += 1;
            continue;
        }
        let dir = entry.kind == Kind::Dir;
        mirror[slot] = Some(Mirror {
            path: entry.path.clone(),
            dir,
        });
        // The whole file is read once here and kept nowhere: RZFILE3 has no
        // checksum per file, so an unreadable one is what "damaged" means.
        let restored = if !dir && !readable(&volume, &entry.path, entry.size, &mut check) {
            damaged += 1;
            Err(EIO)
        } else {
            // Only the name and the size come now; the bytes load when a program
            // first needs them (`vfs::ensure`).
            match (dir, usize::try_from(entry.size)) {
                (true, _) => vfs::restore_lazy(slot, vfs::Kind::Dir, &entry.path, 0),
                (false, Ok(size)) => vfs::restore_lazy(slot, vfs::Kind::File, &entry.path, size),
                (false, Err(_)) => Err(ENOSPC),
            }
        };
        match restored {
            Ok(()) => count += 1,
            Err(_) => {
                // Too large for a file of this system: nothing may take its place,
                // and the volume keeps it.
                vfs::reserve(slot);
                held[slot] = true;
                not_in_memory += 1;
            }
        }
        slot += 1;
    }
    if not_in_memory > 0 {
        serial_println!("files: {not_in_memory} of {id} are not in memory, they stay on the disk");
    }
    vfs::finish_restore(fresh);
    // Only here, on the disk that keeps this system's files: without one there is
    // no such folder, and an SSH session has no files at all.
    if !vfs::make_remote_root() {
        serial_println!("files: no place for /remote, SSH sessions have no files");
    }
    serial_println!("files: {count} loaded from {id}, {damaged} damaged copies");
    // SAFETY: the boot path, single core: no program runs yet, and
    // `with_state` gives no reference while `MOUNTED` is not set.
    unsafe {
        *addr_of_mut!(STATE) = Some(State {
            disk,
            volume,
            mirror,
            held,
            loading: Vec::new(),
        })
    };
    MOUNTED.store(true, Relaxed);
    commit(None);
}

/// The sign-in session a previous boot saved. Programs have no way to it.
pub(crate) fn load_session() -> Option<Vec<u8>> {
    with_state(|state| state.volume.read_session().ok().flatten()).flatten()
}

/// `false` when there is no disk for it or the disk did not take it.
pub(crate) fn save_session(session: &[u8]) -> bool {
    with_state(|state| state.volume.write_session(session).is_ok()).unwrap_or(false)
}

/// Whether `slot` would be lost if the machine went off. A file still being
/// written counts as kept: closing it saves it.
pub(super) fn is_temporary(slot: usize) -> bool {
    !MOUNTED.load(Relaxed) || (!is_saved(slot) && !fs::is_being_written(slot))
}

/// Has the disk everything in `slot`? Not yet while it is on its way there.
pub(super) fn is_saved(slot: usize) -> bool {
    !vfs::is_dirty(slot) && SAVING.load(Relaxed) != slot
}

/// Write what changed in `slot`, then whatever else is waiting. It stops at
/// the first failure, because a dying disk takes seconds to say no; what is
/// left is tried again with the next change.
///
/// `false` when `slot` should have reached the disk and did not.
#[inline(never)] // a row of the stack budget gate
pub(super) fn commit(slot: Option<usize>) -> bool {
    with_state(|state| {
        let mut first = slot;
        let mut wanted = slot;
        let mut failed = false;
        while let Some(next) = next_to_save(first.take()) {
            if !state.save(next) {
                failed = true;
                break;
            }
            // Somebody may change it again before the rest is written.
            wanted = wanted.filter(|&wanted| wanted != next);
        }
        // Whoever writes it now saves it on closing it.
        wanted.is_none_or(|slot| !vfs::is_dirty(slot) || (!failed && fs::is_being_written(slot)))
    })
    // Without a place for the files nothing is expected of the disk.
    .unwrap_or(!MOUNTED.load(Relaxed))
}

/// [`commit`] for a file with a new name, even if a program is writing it.
#[inline(always)] // the row of the stack budget gate goes from its caller to `commit`
pub(super) fn commit_renamed(slot: usize) -> bool {
    vfs::set_renamed(slot, true);
    commit(Some(slot))
}

/// A new file takes `slot`: it does not inherit the mark of the one before.
pub(super) fn forget_name(slot: usize) {
    vfs::set_renamed(slot, false);
}

/// The slot to save now, if there is one.
fn next_to_save(first: Option<usize>) -> Option<usize> {
    filestore::next_to_save(vfs::count(), first, |slot| {
        if !vfs::is_dirty(slot) {
            return Waiting::default();
        }
        Waiting {
            changed: true,
            used: vfs::is_used(slot),
            written: fs::is_being_written(slot),
            renamed: vfs::is_renamed(slot),
        }
    })
}

/// What `slot` is now, read before the disk works on it. `None` when it is free.
fn capture(slot: usize) -> Option<Want> {
    let kind = vfs::kind(slot).filter(|_| vfs::is_used(slot))?;
    let mut path = [0u8; vfs::MAX_PATH];
    let len = vfs::path(slot, &mut path);
    let dir = matches!(kind, vfs::Kind::Dir);
    let mut data = Vec::new();
    if !dir {
        data = vec![0u8; vfs::size(slot)];
        let read = vfs::read(slot, 0, &mut data);
        data.truncate(read);
        debug_assert!(read == data.len(), "a resident file reads whole");
    }
    Some(Want {
        path: path[..len].to_vec(),
        dir,
        data,
    })
}

/// Bring the bytes of `slot` back from the disk, for [`vfs::ensure`]. `EAGAIN`
/// when the disk cannot be used at this moment.
pub(super) fn load(slot: usize) -> Result<(), i64> {
    loop {
        if load_chunk(slot)? {
            return Ok(());
        }
    }
}

/// One chunk of the load of `slot`: `Ok(true)` once the file is in memory,
/// `Ok(false)` when more chunks are needed. A caller that waits lets the others
/// run between two chunks (issue #88).
pub(super) fn load_chunk(slot: usize) -> Result<bool, i64> {
    with_state(|state| state.load_chunk(slot)).unwrap_or(Err(EAGAIN))
}

/// Whoever loaded `slot` was ended in the middle: give back what it had read. If
/// somebody else waits for the same file, that load starts again.
pub(super) fn abandon_load(slot: usize) {
    let _ = with_state(|state| state.forget_load(slot));
}

impl State {
    fn forget_load(&mut self, slot: usize) {
        self.loading.retain(|loading| loading.slot != slot);
    }

    /// The whole of `slot` in memory, with no pause between chunks: for `save`,
    /// which runs inside the store's own lock.
    fn make_resident(&mut self, slot: usize) -> Result<(), i64> {
        while !self.load_chunk(slot)? {}
        Ok(())
    }

    /// Read one chunk of the bytes of `slot` from the volume. `Ok(true)` once
    /// the whole file is in memory. The path is checked at every chunk, so a
    /// file that changed while the load waited is not filled in.
    fn load_chunk(&mut self, slot: usize) -> Result<bool, i64> {
        if vfs::is_resident(slot) {
            // Somebody else brought it, or wrote it anew while this load waited.
            // What was read of the old one must not be a part of a later load.
            // Every change of a file comes through here before its bytes may
            // leave memory again, because `save` does.
            self.forget_load(slot);
            return Ok(true);
        }
        let path = self
            .mirror
            .get(slot)
            .and_then(Option::as_ref)
            .map(|m| m.path.clone())
            .ok_or(EIO)?;
        let index = match self.loading.iter().position(|l| l.slot == slot) {
            Some(index) if self.loading[index].path == path => index,
            Some(index) => {
                self.loading.swap_remove(index);
                return Err(EIO);
            }
            None => {
                self.loading.push(Loading {
                    slot,
                    path,
                    bytes: vec![0u8; vfs::size(slot)],
                    done: 0,
                });
                self.loading.len() - 1
            }
        };
        let volume = &self.volume;
        let loading = &mut self.loading[index];
        let total = loading.bytes.len();
        let end = (loading.done + LOAD_CHUNK).min(total);
        if loading.done < end {
            let read = volume.read(
                &loading.path,
                loading.done as u64,
                &mut loading.bytes[loading.done..end],
            );
            if !matches!(read, Ok(n) if n == end - loading.done) {
                self.loading.swap_remove(index);
                return Err(EIO);
            }
            loading.done = end;
        }
        if loading.done < total {
            return Ok(false);
        }
        let whole = self.loading.swap_remove(index);
        vfs::fill(slot, &whole.bytes).map(|()| true)
    }

    #[inline(never)]
    fn save(&mut self, slot: usize) -> bool {
        if self.held.get(slot).copied().unwrap_or(true) {
            vfs::set_dirty(slot, false);
            return true;
        }
        // What a load that never ended has read is of the file before this change.
        // The next load must not go on from it, or the file would be part old.
        self.forget_load(slot);
        // A renamed file may have left memory: its bytes come back first.
        if self.make_resident(slot).is_err() {
            serial_println!("files: a file to save is not in memory, it stays unsaved");
            return false;
        }
        let want = capture(slot);
        // What is in `want` is all there is to save. A change made from here on,
        // while the disk works, marks the slot again.
        vfs::set_dirty(slot, false);
        let renamed = vfs::is_renamed(slot);
        vfs::set_renamed(slot, false);
        SAVING.store(slot, Relaxed);
        let old = self.mirror[slot].clone();
        let saved = self.apply(want.as_ref(), old.as_ref());
        SAVING.store(usize::MAX, Relaxed);
        if saved {
            let file = want.as_ref().is_some_and(|w| !w.dir);
            vfs::set_backed(slot, file);
            self.mirror[slot] = want.map(|w| Mirror {
                path: w.path,
                dir: w.dir,
            });
        } else {
            vfs::set_dirty(slot, true);
            // A name that it got meanwhile counts too.
            vfs::set_renamed(slot, renamed || vfs::is_renamed(slot));
            serial_println!("files: the disk did not take a file");
        }
        saved
    }

    /// Make the volume say what `want` says, then drop what `old` had under its
    /// old name. Each step is one volume save, so a cut at any point leaves every
    /// file either as it was or as it is now, and running the steps again is
    /// harmless: a failed save is tried again.
    fn apply(&mut self, want: Option<&Want>, old: Option<&Mirror>) -> bool {
        if want.is_some_and(|want| !self.put(want)) {
            return false;
        }
        match old {
            Some(old) if want.is_none_or(|w| w.path != old.path) => self.retire(old),
            _ => true,
        }
    }

    /// Write `want` on the volume, making its folders first. An entry of the
    /// other kind under the same name is stale: vfs has this one there now.
    fn put(&mut self, want: &Want) -> bool {
        if !self.ensure_parents(&want.path) {
            return false;
        }
        let same_kind = match self.volume.entry(&want.path) {
            Some(entry) => (entry.kind == Kind::Dir) == want.dir,
            None => true,
        };
        if !same_kind && !self.remove_tree(&want.path) {
            return false;
        }
        if want.dir {
            return self.volume.entry(&want.path).is_some()
                || self.volume.mkdir(&want.path).is_ok();
        }
        self.volume.write(&want.path, &want.data).is_ok()
    }

    /// The folders above `path` are on the volume, made when they are missing.
    /// `false` when one of them is a file.
    fn ensure_parents(&mut self, path: &[u8]) -> bool {
        let slashes = path[1..]
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'/')
            .map(|(at, _)| at + 1);
        for at in slashes {
            let prefix = &path[..at];
            match self.volume.entry(prefix) {
                Some(entry) if entry.kind == Kind::Dir => {}
                Some(_) => return false,
                None => {
                    if self.volume.mkdir(prefix).is_err() {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Take `old` off the volume, unless vfs has an entry under the same name
    /// now: that one is written by its own slot, and removing it here would lose
    /// it.
    fn retire(&mut self, old: &Mirror) -> bool {
        if vfs::lookup(&old.path).is_ok() {
            return true;
        }
        if old.dir {
            self.remove_known_below(&old.path);
        }
        match self.volume.remove(&old.path) {
            Ok(()) | Err(VolumeError::NotFound) => true,
            // A folder that still holds what this boot does not know stays.
            Err(VolumeError::NotEmpty) => true,
            Err(_) => false,
        }
    }

    /// Remove the entries under `path` that this boot knows, that are not held
    /// and that vfs no longer has, deepest first. Entries this boot does not
    /// know are kept.
    fn remove_known_below(&mut self, path: &[u8]) {
        let mut known: Vec<Vec<u8>> = self
            .mirror
            .iter()
            .zip(&self.held)
            .filter(|(_, held)| !**held)
            .filter_map(|(mirror, _)| mirror.as_ref())
            .filter(|m| m.path.len() > path.len() + 1 && m.path.starts_with(path))
            .filter(|m| m.path[path.len()] == b'/')
            .map(|m| m.path.clone())
            .collect();
        known.sort_by_key(|p| core::cmp::Reverse(p.iter().filter(|b| **b == b'/').count()));
        for child in known {
            if vfs::lookup(&child).is_err() {
                // A child that stays makes its folder stay too, which is safe.
                let _ = self.volume.remove(&child);
            }
        }
    }

    /// Remove the entry of the other kind at `path`, with the known entries under
    /// it. `false` when the disk refuses.
    fn remove_tree(&mut self, path: &[u8]) -> bool {
        let dir = self.volume.entry(path).is_some_and(|e| e.kind == Kind::Dir);
        if dir {
            self.remove_known_below(path);
        }
        match self.volume.remove(path) {
            Ok(()) | Err(VolumeError::NotFound) | Err(VolumeError::NotEmpty) => true,
            Err(_) => false,
        }
    }
}
