//! Keeps the programs' files on the disk (issue #40).
//!
//! `vfs` holds them in memory; here every changed one goes to the partition
//! the installer made for them. `filestore` owns the format and what a power
//! cut may do to it. Without such a partition the files are temporary, and
//! `stat` says so.

use alloc::{boxed::Box, string::String, vec::Vec};
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use filestore::{
    Buffer, Error, Kind, PARTITION_TYPE, RECORD_BYTES, SECTOR, Slot, Store, Waiting, slots_in,
};

use mmpolicy::priority::Wake;

use super::syscall::ENOSPC;
use super::turn::{self, Lock, Operation};
use super::{fs, sched, vfs};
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

struct State {
    part: Part<'static>,
    store: Store<'static>,
    buf: Box<Buffer>,
}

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
    with_state(|state| state.part.disk)
}

/// Make the partition of `sectors` that starts at `first` an empty store.
/// `false` too when it is too small for one.
pub(crate) fn format(disk: &ata::Disk, first: u32, sectors: u32) -> bool {
    slots_in(sectors).is_ok_and(|slots| Store::format(&Part { disk, first }, slots))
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

/// The files' partition on `disk` and its slots. One that is too small is not
/// used, and the boot says so.
fn usable(id: &str, disk: &'static ata::Disk) -> Option<(Part<'static>, usize)> {
    let (first, sectors) = find(disk)?;
    match slots_in(sectors) {
        Ok(slots) => Some((Part { disk, first }, slots)),
        Err(_) => {
            serial_println!(
                "files: the partition on {id} has {sectors} sectors and needs {}, not used",
                filestore::MIN_SECTORS
            );
            None
        }
    }
}

/// The volume in memory and the store's table, both with `slots` slots. `None`
/// without memory for them: a part of the files would look like all of them.
fn make_tables(slots: usize) -> Option<&'static mut [Slot]> {
    let bytes = slots
        .saturating_mul(size_of::<Slot>())
        .saturating_add(vfs::volume_bytes(slots));
    let mut table = Vec::new();
    if !heap::admits_for_program(bytes)
        || table.try_reserve_exact(slots).is_err()
        || !vfs::make_volume(slots)
    {
        return None;
    }
    table.resize(slots, Slot::default());
    // As long as the machine runs, like the volume.
    Some(table.leak())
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
        .filter_map(|(id, disk)| usable(id, disk).map(|(part, slots)| (id, part, slots)));
    let first = found.next();
    if found.next().is_some() {
        // Nothing says which one this system started from.
        serial_println!("files: more than one disk has files, using none");
        return;
    }
    let Some((id, part, slots)) = first else {
        serial_println!("files: no disk to keep them on, they are temporary");
        return;
    };
    // Made out of a piece of another partition, and never used: its type says
    // that it is for this, and `is_foreign` that it holds nothing of ours.
    if filestore::is_foreign(&part, slots) {
        if !Store::format(&part, slots) {
            serial_println!("files: {id} did not take an empty store, they are temporary");
            return;
        }
        serial_println!("files: the partition on {id} was new, now it is empty");
    }
    let Ok(mut buf) = Box::<Buffer>::try_from(alloc::vec![0u8; RECORD_BYTES].into_boxed_slice())
    else {
        return;
    };
    let Some(table) = make_tables(slots) else {
        serial_println!("files: no memory for the {slots} files of {id}, they are temporary");
        return;
    };
    let mut count = 0;
    let mut without_memory = 0;
    let store = Store::mount(&part, table, &mut buf, |slot, record| {
        let kind = match record.kind {
            Kind::Dir => vfs::Kind::Dir,
            _ => vfs::Kind::File,
        };
        match vfs::restore(slot, kind, record.path, record.data) {
            Ok(()) => count += 1,
            Err(ENOSPC) => {
                // It stays on the disk: nothing may take its place.
                vfs::reserve(slot);
                without_memory += 1;
            }
            Err(_) => {}
        }
    });
    let store = match store {
        Ok(store) => store,
        Err(error) => {
            let why = match error {
                Error::OtherVersion => "were saved by another version of reemplazo",
                Error::TooSmall => "have no place",
            };
            serial_println!(
                "files: those on {id} {why}: they stay there, unread, and new ones are temporary"
            );
            return;
        }
    };
    if without_memory > 0 {
        serial_println!("files: no memory for {without_memory} files of {id}, they stay there");
    }
    for slot in (0..slots).filter(|&slot| store.is_unreadable(slot)) {
        // Perhaps it can be read the next time: nothing may take its place.
        vfs::reserve(slot);
    }
    vfs::finish_restore(store.is_new());
    // Only here, on the disk that keeps this system's files: without one there is
    // no such folder, and an SSH session has no files at all.
    if !vfs::make_remote_root() {
        serial_println!("files: no place for /remote, SSH sessions have no files");
    }
    serial_println!(
        "files: {count} loaded from {id}, {} damaged copies",
        store.damaged()
    );
    // SAFETY: the boot path, single core: no program runs yet, and
    // `with_state` gives no reference while `MOUNTED` is not set.
    unsafe { *addr_of_mut!(STATE) = Some(State { part, store, buf }) };
    MOUNTED.store(true, Relaxed);
    commit(None);
}

/// The sign-in session a previous boot saved. Programs have no way to it.
pub(crate) fn load_session() -> Option<Vec<u8>> {
    with_state(|state| {
        let session = filestore::load_session(&state.part, &mut state.buf).map(<[u8]>::to_vec);
        crate::tls::wipe(&mut state.buf[..]);
        session
    })
    .flatten()
}

/// `false` when there is no disk for it or the disk did not take it.
pub(crate) fn save_session(session: &[u8]) -> bool {
    with_state(|state| {
        let saved = filestore::save_session(&state.part, &mut state.buf, session);
        crate::tls::wipe(&mut state.buf[..]);
        saved
    })
    .unwrap_or(false)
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

impl State {
    #[inline(never)]
    fn save(&mut self, slot: usize) -> bool {
        let mut path = [0u8; vfs::MAX_PATH];
        let (kind, path_len, data_len) = match vfs::kind(slot).filter(|_| vfs::is_used(slot)) {
            None => (Kind::Free, 0, 0),
            Some(kind) => (
                match kind {
                    vfs::Kind::File => Kind::File,
                    vfs::Kind::Dir => Kind::Dir,
                },
                vfs::path(slot, &mut path),
                vfs::read(slot, 0, &mut self.buf[SECTOR..]),
            ),
        };
        // `buf` has all of it. What a program changes from here on, while the
        // disk works, marks the slot again.
        vfs::set_dirty(slot, false);
        let renamed = vfs::is_renamed(slot);
        vfs::set_renamed(slot, false);
        SAVING.store(slot, Relaxed);
        let saved = self.store.save(
            &self.part,
            &mut self.buf,
            slot,
            kind,
            &path[..path_len],
            data_len,
        );
        SAVING.store(usize::MAX, Relaxed);
        if !saved {
            vfs::set_dirty(slot, true);
            // A name that it got meanwhile counts too.
            vfs::set_renamed(slot, renamed || vfs::is_renamed(slot));
            serial_println!("files: the disk did not take a file");
        }
        saved
    }
}
