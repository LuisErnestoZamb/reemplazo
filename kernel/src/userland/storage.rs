//! Keeps the programs' files on the disk (issue #40).
//!
//! `vfs` holds them in memory; here every changed one goes to the partition
//! the installer made for them. `filestore` owns the format and what a power
//! cut may do to it. Without such a partition the files are temporary, and
//! `stat` says so.

use alloc::{boxed::Box, string::String, vec::Vec};
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use filestore::{
    Buffer, Kind, PARTITION_SECTORS, PARTITION_TYPE, Pending, RECORD_BYTES, SECTOR, Store,
};

use mmpolicy::priority::Wake;

use super::turn::{self, Lock, Operation};
use super::{fs, sched, vfs};
use crate::ata;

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
    store: Store,
    buf: Box<Buffer>,
}

/// One save or load at a time, with everything it does on the disk: other
/// programs run while it waits, and may change files meanwhile.
static FILES: Lock = Lock::new();
static MOUNTED: AtomicBool = AtomicBool::new(false);
/// Renamed files not saved yet, one bit per slot; see [`Pending`].
static RENAMED: AtomicU32 = AtomicU32::new(0);
/// The slot on its way to the disk.
static SAVING: AtomicUsize = AtomicUsize::new(usize::MAX);

const _: () = assert!(vfs::MAX_FILES <= u32::BITS as usize);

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

/// Make the partition that starts at `first` an empty store.
pub(crate) fn format(disk: &ata::Disk, first: u32) -> bool {
    Store::format(&Part { disk, first })
}

/// First sector of the files' partition on `disk`.
fn find(disk: &ata::Disk) -> Option<u32> {
    #[cfg(feature = "temporary-install")]
    if let Some(parts) = crate::install::beside::own_parts(disk) {
        return Some(parts.files.0);
    }
    let part = crate::install::read_table(disk, |gpt| {
        let mut parts = gpt.partitions().iter();
        parts.find(|part| part.type_guid == PARTITION_TYPE).copied()
    })
    .ok()??;
    // The driver takes 32-bit sector numbers, so the end has to fit too.
    u32::try_from(part.last_lba).ok()?;
    (part.last_lba - part.first_lba + 1 >= u64::from(PARTITION_SECTORS))
        .then_some(part.first_lba as u32)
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
        .filter_map(|(id, disk)| find(disk).map(|first| (id, Part { disk, first })));
    let first = found.next();
    if found.next().is_some() {
        // Nothing says which one this system started from.
        serial_println!("files: more than one disk has files, using none");
        return;
    }
    let Some((id, part)) = first else {
        serial_println!("files: no disk to keep them on, they are temporary");
        return;
    };
    // Made out of a piece of another partition, and never used: its type says
    // that it is for this, and `is_foreign` that it holds nothing of ours.
    if filestore::is_foreign(&part) {
        if !Store::format(&part) {
            serial_println!("files: {id} did not take an empty store, they are temporary");
            return;
        }
        serial_println!("files: the partition on {id} was new, now it is empty");
    }
    let Ok(mut buf) = Box::<Buffer>::try_from(alloc::vec![0u8; RECORD_BYTES].into_boxed_slice())
    else {
        return;
    };
    let mut count = 0;
    let store = Store::mount(&part, &mut buf, |slot, record| {
        let kind = match record.kind {
            Kind::Dir => vfs::Kind::Dir,
            _ => vfs::Kind::File,
        };
        count += usize::from(vfs::restore(slot, kind, record.path, record.data));
    });
    for slot in (0..vfs::MAX_FILES).filter(|&slot| store.is_unreadable(slot)) {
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
        while let Some(next) = pending().next(first.take()) {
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
pub(super) fn commit_renamed(slot: usize) -> bool {
    RENAMED.fetch_or(1 << slot, Relaxed);
    commit(Some(slot))
}

/// A new file takes `slot`: it does not inherit the mark of the one before.
pub(super) fn forget_name(slot: usize) {
    RENAMED.fetch_and(!(1 << slot), Relaxed);
}

fn pending() -> Pending {
    let slots = |is: fn(usize) -> bool| {
        (0..vfs::MAX_FILES).fold(0, |bits, slot| bits | u32::from(is(slot)) << slot)
    };
    let used = slots(vfs::is_used);
    Pending {
        changed: slots(vfs::is_dirty),
        used,
        written: slots(fs::is_being_written),
        renamed: RENAMED.load(Relaxed) & used,
    }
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
        let renamed = RENAMED.fetch_and(!(1 << slot), Relaxed) & (1 << slot);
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
            RENAMED.fetch_or(renamed, Relaxed);
            serial_println!("files: the disk did not take a file");
        }
        saved
    }
}
