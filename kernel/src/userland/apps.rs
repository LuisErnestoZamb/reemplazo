//! The program store (issue #42): the programs under `/APPS`, read-only and
//! apart from the user's files in `vfs`.
//!
//! They come from the boot module `apps`, a ustar archive of `<NAME>.ELF`
//! files. A boot without that module looks in the directory `/APPS` of the
//! system partition, on the disk that keeps the user's files. No module and no
//! directory is a system without programs, which is not an error. Names,
//! order and archive are `mmpolicy::apps`.
//!
//! No program is loaded before somebody opens it. The kernel only keeps the
//! names; a file on the disk is read into memory that is free again as soon as
//! the process is made.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};

use mmpolicy::apps::{self, APP_FILE_CAP, ARCHIVE_CAP, Catalog, CatalogError, LIST_CAP, Name};

use super::syscall::{E2BIG, EINVAL, EIO, ENOENT, ENOMEM};
use super::userptr;
use crate::bootinfo::{BootInfo, ModuleKind};
use crate::install::Part;
use crate::pit;

/// `app_list(out: *mut u8, len: u64) -> bytes written` (81).
pub const NR_APP_LIST: u64 = 81;

/// Where a program's bytes are.
#[derive(Clone, Copy)]
enum Place {
    Archive(&'static [u8]),
    /// On the system partition, with this size when it was listed.
    Disk(u32),
}

struct Store {
    catalog: Catalog<Place>,
    /// This boot has the `apps` module, so the disk is not looked at.
    from_module: bool,
    partition: Option<Part<'static>>,
}

struct StoreCell(UnsafeCell<Store>);

// SAFETY: `capture` and `mount` write it on the single boot core before the
// first program runs. Afterwards it is only read, by system calls (IF=0) and
// by the installer.
unsafe impl Sync for StoreCell {}

static STORE: StoreCell = StoreCell(UnsafeCell::new(Store {
    catalog: Catalog::EMPTY,
    from_module: false,
    partition: None,
}));

fn store() -> &'static Store {
    // SAFETY: both writers are over before anything calls this: `capture` runs
    // early on the boot path, and `mount` finishes its own borrow before the
    // first program and the installer.
    unsafe { &*STORE.0.get() }
}

/// Take the programs of the `apps` module where the loader put them: nothing is
/// copied, so a boot with the module costs its real size and one without it
/// nothing. `memory::init` keeps every module's frames for the whole boot, and
/// `memory::selftest` has just checked it.
///
/// A module that is there but malformed can only be a broken image: `FATAL` +
/// halt.
pub(crate) fn capture(info: &BootInfo) {
    let mut modules = info
        .modules
        .iter()
        .filter(|module| module.kind == ModuleKind::Apps);
    let Some(module) = modules.next() else {
        return;
    };
    if modules.next().is_some() {
        fatal("two apps modules");
    }
    let Some((start, end)) = module.loader_bounds() else {
        fatal("module range outside the 32-bit loader ABI");
    };
    let Ok(len) = mbi::check_module(start, end, ARCHIVE_CAP) else {
        fatal("module range refused");
    };
    let kernel = info.kernel_image.physical;
    if mbi::ranges_overlap(
        u64::from(start),
        u64::from(end),
        kernel.start.get(),
        kernel.end.get(),
    ) {
        fatal("the module overlaps the kernel");
    }
    // SAFETY: `check_module` proved a non-null range of `len` bytes below
    // 4 GiB, inside the identity map. The frames are reserved for good
    // (`BootInfo::owned_ranges`), and they are not the kernel's, so nothing
    // writes them again.
    let archive: &'static [u8] =
        unsafe { core::slice::from_raw_parts(start as usize as *const u8, len) };
    let found = match apps::read_archive(archive) {
        Ok(found) => found,
        Err(e) => fatal(e),
    };
    // SAFETY: the boot path, before any reader; see `StoreCell`.
    let store = unsafe { &mut *STORE.0.get() };
    store.from_module = true;
    for (name, data) in found.iter() {
        if store.catalog.insert(name, Place::Archive(data)).is_err() {
            fatal("the archive's programs do not fit the store");
        }
    }
    serial_println!(
        "apps: {} programs in the boot module, {} KiB",
        found.len(),
        len.div_ceil(1024)
    );
}

/// List the programs on the system partition, unless the boot module gave
/// them. After `storage::mount`, before the first program.
pub(crate) fn mount() {
    COUNTER_AT_MOUNT.store(counter(), Ordering::Relaxed);
    TICKS_AT_MOUNT.store(pit::ticks(), Ordering::Relaxed);
    // SAFETY: the boot path, before the first program; see `StoreCell`. The
    // borrow ends with this function.
    let store = unsafe { &mut *STORE.0.get() };
    if store.from_module {
        return;
    }
    let Some(partition) = super::storage::disk().and_then(crate::install::system_partition) else {
        return;
    };
    let mut ignored = 0;
    let listed = fat::Fat16::mount(&partition).and_then(|volume| {
        volume.read_dir(apps::DIR, |item| {
            let Some(name) = Name::from_short(&item.short).filter(|_| item.kind == fat::Kind::File)
            else {
                return;
            };
            match store.catalog.insert(name, Place::Disk(item.size)) {
                Ok(()) => {}
                Err(CatalogError::Full | CatalogError::Duplicate) => ignored += 1,
            }
        })
    });
    match listed {
        Ok(()) => serial_println!(
            "apps: {} programs on the disk, {ignored} ignored",
            store.catalog.len()
        ),
        // A system installed without programs has no such directory.
        Err(fat::Error::NotFound) => {}
        Err(e) => {
            // Half a listing would look like programs that went away.
            store.catalog = Catalog::EMPTY;
            serial_println!("apps: the disk's programs cannot be listed: {e:?}");
        }
    }
    store.partition = Some(partition);
}

/// The programs of the boot module, which the installer copies.
pub(crate) fn archived() -> impl Iterator<Item = (Name, &'static [u8])> {
    store()
        .catalog
        .iter()
        .filter_map(|(name, place)| match place {
            Place::Archive(data) => Some((name, data)),
            Place::Disk(_) => None,
        })
}

/// A program's file. What was read from the disk is freed with it.
pub(super) enum Program {
    Archive(&'static [u8]),
    Disk(Vec<u8>),
}

impl Program {
    pub(super) fn bytes(&self) -> &[u8] {
        match self {
            Self::Archive(data) => data,
            Self::Disk(data) => data,
        }
    }
}

/// Read the program `path` names: `ENOENT`, `E2BIG`, `ENOMEM` or `EIO` when it
/// cannot be.
///
/// `#[inline(never)]`: `xtask/src/stack_budget.rs` measures the chain through
/// this function and needs its symbol.
#[inline(never)]
pub(super) fn open(path: &[u8]) -> Result<Program, i64> {
    let store = store();
    let name = Name::from_path(path).ok_or(ENOENT)?;
    let place = store.catalog.find(name).ok_or(ENOENT)?;
    let size = match place {
        Place::Archive(data) => data.len(),
        Place::Disk(size) => size as usize,
    };
    if size > APP_FILE_CAP {
        return Err(E2BIG);
    }
    if let Place::Archive(data) = place {
        return Ok(Program::Archive(data));
    }
    let partition = store.partition.as_ref().ok_or(EIO)?;
    let mut data = Vec::new();
    data.try_reserve_exact(size).map_err(|_| ENOMEM)?;
    data.resize(size, 0);
    let mut path = [0; apps::MAX_PATH];
    let read = fat::Fat16::mount(partition)
        .and_then(|volume| volume.read_file(name.path(&mut path), &mut data));
    if read != Ok(size) {
        return Err(EIO);
    }
    Ok(Program::Disk(data))
}

/// The processor's counter against the timer's ticks, both since [`mount`].
/// Loading a program runs with interrupts off, where the ticks stand still.
static COUNTER_AT_MOUNT: AtomicU64 = AtomicU64::new(0);
static TICKS_AT_MOUNT: AtomicU64 = AtomicU64::new(0);
/// Counts in a millisecond, measured once: before the first program is opened,
/// so that no earlier load has lost ticks. 0 until then.
static COUNTS_PER_MS: AtomicU64 = AtomicU64::new(0);

fn counter() -> u64 {
    // SAFETY: `rdtsc` exists on every x86-64 and only reads a counter; CR4.TSD
    // does not matter in ring 0.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Measures how long a program takes to load.
#[derive(Clone, Copy)]
pub(super) struct Stopwatch(u64);

impl Stopwatch {
    pub(super) fn start() -> Self {
        let now = counter();
        if COUNTS_PER_MS.load(Ordering::Relaxed) == 0 {
            let counts = now.wrapping_sub(COUNTER_AT_MOUNT.load(Ordering::Relaxed));
            let ticks = pit::ticks().saturating_sub(TICKS_AT_MOUNT.load(Ordering::Relaxed));
            if ticks > 0 {
                COUNTS_PER_MS.store(counts / (ticks * 1000 / pit::HZ), Ordering::Relaxed);
            }
        }
        Self(now)
    }

    pub(super) fn elapsed(self) -> u64 {
        counter().wrapping_sub(self.0)
    }
}

/// Say how long a program took to load, `read` of it for its file.
#[inline(never)] // away from the frame that the load itself runs on
pub(super) fn report_load(path: &[u8], bytes: usize, read: u64, clock: Stopwatch) {
    let per_ms = COUNTS_PER_MS.load(Ordering::Relaxed).max(1);
    serial_println!(
        "apps: loaded {} in {} ms, {} ms to read its {} KiB",
        core::str::from_utf8(path).unwrap_or("?"),
        clock.elapsed() / per_ms,
        read / per_ms,
        bytes.div_ceil(1024)
    );
}

/// `app_list`: the names in order, each with a line feed.
#[inline(never)]
pub(super) fn sys_app_list(out: u64, len: u64) -> i64 {
    let mut names = [0; LIST_CAP];
    let Some(written) = store().catalog.list(&mut names) else {
        return EINVAL;
    };
    if written as u64 > len {
        return EINVAL;
    }
    if written == 0 {
        return 0;
    }
    if let Err(e) = userptr::validate_write(out, written) {
        return e;
    }
    // SAFETY: `validate_write` proved that `written` bytes at `out` are a
    // writable user mapping, which cannot change during the call (single core,
    // IF=0). The source is this frame's array and `written <= LIST_CAP`.
    unsafe { core::ptr::copy_nonoverlapping(names.as_ptr(), out as *mut u8, written) };
    written as i64
}

fn fatal(reason: &str) -> ! {
    serial_println!("FATAL: apps: {reason}");
    crate::halt()
}
