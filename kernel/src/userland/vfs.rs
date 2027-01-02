//! Bounded user-visible volume for the hito-4 filesystem syscalls.
//!
//! The kernel keeps ownership of `fat` + ATA/AHCI (no IOMMU on the ICH7,
//! FAT16 writes are non-atomic, and the installer must format before a
//! process exists). This module is the *user-visible* side of that rule:
//! an in-memory FAT-like volume with whole-file slots, so the
//! `Open/Close/Read/Write/Stat/Readdir` ABI has real bytes to move even
//! on the diskless `smoke-user` boot. `storage` keeps the slots on the disk
//! of an installed system.
//!
//! Everything here is `forbid(unsafe_code)` and uses only atomics:
//! single-core, `int 0x80` runs with IF=0, and relaxed operations are
//! sufficient because no other agent observes the volume mid-syscall.
//! The number of slots is no constant: [`make_volume`] takes that of the disk's
//! partition, and without one the memory decides. It is set once per boot. The
//! bytes of a file take memory as they are written (`file_memory`), and a write
//! without memory for all of it changes nothing. No `unwrap`/`expect` on disk
//! or user data.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use fdtable::files;
use mmpolicy::access;
use mmpolicy::remote::ROOT;

use super::file_memory::{self, Pages, Table};
use super::syscall::{EEXIST, EINVAL, ENOENT, ENOTDIR, ENOTEMPTY, EPERM};

/// Longest accepted path, including the leading `/` (ABI cap).
pub const MAX_PATH: usize = filestore::PATH_CAP;
/// Longest single path component (also the `Readdir` name cap).
pub const MAX_NAME: usize = 56;
/// Deepest accepted path (components after the leading `/`).
pub const MAX_DEPTH: usize = 8;
/// Bytes per slot, bounded below a 64 KiB syscall.
pub const FILE_CAP: usize = filestore::DATA_CAP;
/// Wire size of one `Stat` record: `size:u64 LE`, `kind:u8`, `flags:u8`, pad.
pub const STAT_LEN: usize = 16;
/// Wire size of one `Readdir` record: `kind:u8`, `len:u8`, name (62 B).
pub const DIRENT_LEN: usize = 64;
/// Name bytes inside one `Readdir` record.
pub const DIRENT_NAME: usize = DIRENT_LEN - 2;

/// Kind byte on the wire and in a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File = 0,
    Dir = 1,
}

impl Kind {
    fn from_byte(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::File),
            1 => Some(Self::Dir),
            _ => None,
        }
    }
}

/// One atomic-backed slot. `used=0` means free; a directory stores no
/// data bytes but participates in path lookup and `Readdir`.
struct Slot {
    used: AtomicU8,
    kind: AtomicU8,
    path: [AtomicU8; MAX_PATH],
    path_len: AtomicUsize,
    data: Pages,
    len: AtomicUsize,
    /// Changed since it was last written to the disk; also after it was freed.
    dirty: AtomicBool,
    /// Has a new name that the disk does not know (`filestore::Waiting`).
    renamed: AtomicBool,
    /// The bytes are in memory, or the file is empty. A file the disk has and
    /// memory does not hold waits for [`ensure`].
    resident: AtomicBool,
    /// The disk has this file as it is now, so its bytes may leave memory.
    backed: AtomicBool,
}

impl Slot {
    const fn new() -> Self {
        Self {
            used: AtomicU8::new(0),
            kind: AtomicU8::new(Kind::File as u8),
            path: [const { AtomicU8::new(0) }; MAX_PATH],
            path_len: AtomicUsize::new(0),
            data: Pages::new(),
            len: AtomicUsize::new(0),
            dirty: AtomicBool::new(false),
            renamed: AtomicBool::new(false),
            resident: AtomicBool::new(true),
            backed: AtomicBool::new(false),
        }
    }

    fn load_path(&self) -> ([u8; MAX_PATH], usize) {
        let n = self.path_len.load(Ordering::Relaxed).min(MAX_PATH);
        let mut out = [0u8; MAX_PATH];
        for (i, b) in out[..n].iter_mut().enumerate() {
            *b = self.path[i].load(Ordering::Relaxed);
        }
        (out, n)
    }

    fn store_path(&self, path: &[u8]) {
        let n = path.len().min(MAX_PATH);
        for (i, b) in path[..n].iter().enumerate() {
            self.path[i].store(*b, Ordering::Relaxed);
        }
        self.path_len.store(n, Ordering::Relaxed);
        self.touch();
    }

    fn touch(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.backed.store(false, Ordering::Relaxed);
    }

    fn path_eq(&self, path: &[u8]) -> bool {
        let n = self.path_len.load(Ordering::Relaxed);
        n == path.len() && (0..n).all(|i| self.path[i].load(Ordering::Relaxed) == path[i])
    }

    fn kind(&self) -> Option<Kind> {
        Kind::from_byte(self.kind.load(Ordering::Relaxed))
    }

    fn read(&self, off: usize, out: &mut [u8]) -> usize {
        let len = self.len.load(Ordering::Relaxed).min(FILE_CAP);
        if off >= len || !self.resident.load(Ordering::Relaxed) {
            return 0;
        }
        let n = out.len().min(len - off);
        self.data.read(off, &mut out[..n]);
        n
    }

    /// How much of `src` it took: what fits in a file, or nothing when there is
    /// no memory for that.
    fn write(&self, off: usize, src: &[u8]) -> usize {
        let old = self.len.load(Ordering::Relaxed).min(FILE_CAP);
        let end = match off.checked_add(src.len()) {
            Some(e) => e.min(FILE_CAP),
            None => return 0,
        };
        if off >= FILE_CAP || end <= off || !self.resident.load(Ordering::Relaxed) {
            return 0;
        }
        let n = end - off;
        if !self.data.write(off, &src[..n]) {
            return 0;
        }
        if end > old {
            self.len.store(end, Ordering::Relaxed);
        }
        self.touch();
        n
    }

    fn truncate(&self) {
        self.data.cut(0);
        self.len.store(0, Ordering::Relaxed);
        self.resident.store(true, Ordering::Relaxed);
        self.touch();
    }

    /// Set the length. A grow reads as zeros, and a shrink clears the tail, so a
    /// later grow cannot resurrect bytes the file no longer owns.
    fn set_len(&self, len: usize) {
        if !self.resident.load(Ordering::Relaxed) {
            // `ensure` comes first; a length without bytes would read garbage.
            return;
        }
        let new = len.min(FILE_CAP);
        self.data.cut(new);
        self.len.store(new, Ordering::Relaxed);
        self.touch();
    }

    /// Remove one unopened slot, a file or an empty directory. Clearing bytes
    /// before `used` keeps a later create from exposing the old contents or path.
    fn clear(&self) {
        self.data.cut(0);
        for byte in &self.path {
            byte.store(0, Ordering::Relaxed);
        }
        self.len.store(0, Ordering::Relaxed);
        self.resident.store(true, Ordering::Relaxed);
        self.backed.store(false, Ordering::Relaxed);
        self.path_len.store(0, Ordering::Relaxed);
        self.kind.store(Kind::File as u8, Ordering::Relaxed);
        self.used.store(0, Ordering::Relaxed);
        self.touch();
    }
}

static SLOTS: Table<Slot> = Table::new();
static INIT: AtomicBool = AtomicBool::new(false);

/// Make the volume, with `count` empty slots. Once, before anything uses it:
/// `false` when there is one already, or no memory for it.
pub fn make_volume(count: usize) -> bool {
    let mut made = Vec::new();
    if SLOTS.get().is_some() || made.try_reserve_exact(count).is_err() {
        return false;
    }
    made.resize_with(count, Slot::new);
    SLOTS.set(made.leak())
}

/// What the table of `count` slots takes of the kernel's heap.
pub const fn volume_bytes(count: usize) -> usize {
    count.saturating_mul(size_of::<Slot>())
}

/// Every slot. A machine without a place on the disk for the files gets a volume
/// by its memory; without memory for that, it has no slots.
fn slots() -> &'static [Slot] {
    SLOTS.get().unwrap_or_else(|| {
        make_volume(file_memory::slots_without_disk());
        SLOTS.get().unwrap_or_default()
    })
}

/// Files and directories that the volume can have together.
pub fn count() -> usize {
    slots().len()
}

/// Validate an absolute volume path. This is the *only* path grammar the
/// user ABI accepts: one leading `/`, ASCII graphic components, no `.`,
/// no `..`, no empty component, no backslash/NUL, bounded depth/length.
/// A path escape is a permission failure (`EPERM`); malformed paths are
/// `EINVAL`. Never dereferences user memory — the caller supplies an
/// already-validated `&[u8]`.
pub fn validate_path(path: &[u8]) -> Result<(), i64> {
    if path.is_empty() || path.len() > MAX_PATH || path[0] != b'/' {
        return Err(if path.is_empty() { EINVAL } else { EPERM });
    }
    let mut depth = 0usize;
    let mut comp = 0usize;
    let mut first = 0u8;
    let mut i = 1usize;
    while i <= path.len() {
        let at_end = i == path.len();
        if at_end || path[i] == b'/' {
            if comp == 0 {
                return Err(EINVAL); // "//" or trailing '/'
            }
            if comp > MAX_NAME || depth >= MAX_DEPTH {
                return Err(EINVAL);
            }
            // "." and ".." are the classic volume-escape trick. They are
            // graphic ASCII, so they need their own explicit check.
            if comp == 1 && first == b'.' || comp == 2 && first == b'.' && path[i - 1] == b'.' {
                return Err(EPERM);
            }
            depth += 1;
            comp = 0;
            first = 0;
        } else {
            let b = path[i];
            if b == 0 || b == b'\\' || !(0x21..=0x7e).contains(&b) {
                return Err(EPERM);
            }
            if comp == 0 {
                first = b;
            }
            comp += 1;
        }
        i += 1;
    }
    Ok(())
}

/// True when `path` is a component-prefix of `child` (both validated).
fn is_ancestor(path: &[u8], child: &[u8]) -> bool {
    child.len() > path.len()
        && child.starts_with(path)
        && child[path.len()] == b'/'
        && child[path.len() + 1..].iter().all(|b| *b != b'/')
}

fn find(path: &[u8]) -> Option<usize> {
    slots()
        .iter()
        .position(|s| s.used.load(Ordering::Relaxed) != 0 && s.path_eq(path))
}

/// Seed the volume once. The two fixtures give the hito-4 proof a real
/// file to open and a deterministic initial byte string to compare the
/// editor's write-back against. No file is ever created by a boot marker
/// outside the explicit `Open(O_CREAT)` path.
fn seed(path: &[u8], kind: Kind, data: &[u8]) {
    for slot in slots() {
        if slot.used.load(Ordering::Relaxed) != 0 {
            continue;
        }
        slot.store_path(path);
        slot.kind.store(kind as u8, Ordering::Relaxed);
        if kind == Kind::File {
            slot.write(0, data);
        }
        slot.used.store(1, Ordering::Relaxed);
        return;
    }
}

/// Idempotent volume initialization. Called from every entry point that
/// touches a file so the first user syscall cannot see an empty volume.
pub fn init() {
    if INIT.swap(true, Ordering::Relaxed) {
        return;
    }
    seed(b"/DOC", Kind::Dir, b"");
    seed(
        b"/HELLO.TXT",
        Kind::File,
        b"hello from the userland volume\n",
    );
    seed(b"/NOTES.TXT", Kind::File, b"reemplazo user editor\n");
    seed(b"/DOC/README.TXT", Kind::File, b"nested userland file\n");
}

/// Put back a file of the disk in `slot`, before any program runs: its name and
/// its size, not its bytes. The bytes come in with [`ensure`] when a program needs
/// them. `EINVAL` for what no volume of ours has.
pub fn restore_lazy(slot: usize, kind: Kind, path: &[u8], size: usize) -> Result<(), i64> {
    let entry = slots().get(slot).ok_or(EINVAL)?;
    if validate_path(path).is_err() || size > FILE_CAP {
        return Err(EINVAL);
    }
    entry.store_path(path);
    entry.kind.store(kind as u8, Ordering::Relaxed);
    entry.len.store(size, Ordering::Relaxed);
    entry.resident.store(size == 0, Ordering::Relaxed);
    entry.used.store(1, Ordering::Relaxed);
    entry.backed.store(true, Ordering::Relaxed);
    set_dirty(slot, false);
    Ok(())
}

/// Make the bytes of `slot` ready before a program reads or changes them. A file
/// the disk has is loaded now, and others run while the disk works: what the
/// caller checked before may not hold any more. `ENOSPC` without memory for it, `EAGAIN` when the
/// disk cannot be used at this moment.
pub fn ensure(slot: usize) -> Result<(), i64> {
    let entry = slots().get(slot).ok_or(EINVAL)?;
    if entry.resident.load(Ordering::Relaxed) {
        return Ok(());
    }
    super::storage::load(slot)
}

/// Put the bytes the disk had for `slot` into memory. `ENOSPC` without memory.
pub fn fill(slot: usize, bytes: &[u8]) -> Result<(), i64> {
    let entry = slots().get(slot).ok_or(EINVAL)?;
    if entry.resident.load(Ordering::Relaxed) {
        return Ok(());
    }
    if bytes.len() != entry.len.load(Ordering::Relaxed) || !entry.data.write(0, bytes) {
        entry.data.cut(0);
        return Err(files::ENOSPC);
    }
    entry.resident.store(true, Ordering::Relaxed);
    Ok(())
}

/// Drop the bytes of `slot` from memory, when the disk has the same file and no
/// program has it open (the caller checks that). The next [`ensure`] loads them.
pub fn evict(slot: usize) {
    let Some(entry) = slots().get(slot) else {
        return;
    };
    let clean = entry.backed.load(Ordering::Relaxed) && !entry.dirty.load(Ordering::Relaxed);
    if clean && entry.kind() == Some(Kind::File) && entry.used.load(Ordering::Relaxed) != 0 {
        entry.data.cut(0);
        entry.resident.store(false, Ordering::Relaxed);
    }
}

/// Whether the bytes of `slot` are in memory (or the file is empty).
pub fn is_resident(slot: usize) -> bool {
    slots()
        .get(slot)
        .is_some_and(|s| s.resident.load(Ordering::Relaxed))
}

/// The disk has `slot` as it is now (`true`), or not (`false`).
pub fn set_backed(slot: usize, backed: bool) {
    if let Some(slot) = slots().get(slot) {
        slot.backed.store(backed, Ordering::Relaxed);
    }
}

/// Keep `slot` out of use: no path finds it and no new file takes it.
pub fn reserve(slot: usize) {
    if let Some(slot) = slots().get(slot) {
        slot.used.store(1, Ordering::Relaxed);
    }
}

/// Everything on the disk is back: a `new` disk gets the first files.
pub fn finish_restore(new: bool) {
    if new {
        init();
    } else if !INIT.swap(true, Ordering::Relaxed) && find(b"/DOC").is_none() {
        // The editor lists this one, so it comes back even if it was removed.
        seed(b"/DOC", Kind::Dir, b"");
    }
}

/// Make the folder of the SSH sessions when nothing has its name. It stays empty:
/// what is in it is what the person put there to share, and nothing of the system
/// belongs to that. `false` when there is no directory with that name after all.
pub fn make_remote_root() -> bool {
    match lookup(ROOT) {
        Ok(slot) => kind(slot) == Some(Kind::Dir),
        Err(_) => mkdir(ROOT).is_ok(),
    }
}

pub fn is_used(slot: usize) -> bool {
    slots()
        .get(slot)
        .is_some_and(|s| s.used.load(Ordering::Relaxed) != 0)
}

pub fn is_dirty(slot: usize) -> bool {
    slots()
        .get(slot)
        .is_some_and(|s| s.dirty.load(Ordering::Relaxed))
}

pub fn set_dirty(slot: usize, dirty: bool) {
    if let Some(slot) = slots().get(slot) {
        slot.dirty.store(dirty, Ordering::Relaxed);
    }
}

/// The file in `slot` got a new name, or a new file took the slot.
pub fn set_renamed(slot: usize, renamed: bool) {
    if let Some(slot) = slots().get(slot) {
        slot.renamed.store(renamed, Ordering::Relaxed);
    }
}

pub fn is_renamed(slot: usize) -> bool {
    slots()
        .get(slot)
        .is_some_and(|s| s.renamed.load(Ordering::Relaxed))
}

/// Copy the path of `slot` to `out` and return its length.
pub fn path(slot: usize, out: &mut [u8; MAX_PATH]) -> usize {
    let Some(slot) = slots().get(slot) else {
        return 0;
    };
    let (path, len) = slot.load_path();
    *out = path;
    len
}

/// Look up `path`: `ENOENT` when nothing has that name, `EINVAL` when the path
/// is malformed. `EPERM` is
/// reserved for escaping the volume via a directory slot.
pub fn lookup(path: &[u8]) -> Result<usize, i64> {
    init();
    validate_path(path)?;
    find(path).ok_or(ENOENT)
}

/// Create a new file slot. Only `Open(O_CREAT)` reaches this; the parent
/// must be an existing directory (or the volume root), or that of a program's
/// own files. A path whose parent is a file is refused with `EPERM`, and any new
/// one with `ENOSPC` when no slot is free.
pub fn create(path: &[u8]) -> Result<usize, i64> {
    init();
    validate_path(path)?;
    make_app_root(path)?;
    make(path, Kind::File)
}

/// Make the directory `/APP/<NAME>` with the first file that goes into it, and
/// not before: each one takes a slot, and most programs keep no file.
fn make_app_root(path: &[u8]) -> Result<(), i64> {
    let Some(root) = access::app_root(path) else {
        return Ok(());
    };
    for dir in [access::APP_DIR, root] {
        if find(dir).is_none() {
            make(dir, Kind::Dir)?;
        }
    }
    Ok(())
}

fn make(path: &[u8], kind: Kind) -> Result<usize, i64> {
    if find(path).is_some() {
        return Err(EINVAL);
    }
    if let Some(slash) = path.iter().rposition(|b| *b == b'/')
        && slash > 0
    {
        let parent = &path[..slash];
        let slot = find(parent).ok_or(ENOENT)?;
        if slots()[slot].kind() != Some(Kind::Dir) {
            return Err(EPERM);
        }
    }
    let used = slots().iter().map(|s| s.used.load(Ordering::Relaxed) != 0);
    let slot = &slots()[files::free_slot(used)?];
    slot.store_path(path);
    slot.kind.store(kind as u8, Ordering::Relaxed);
    slot.len.store(0, Ordering::Relaxed);
    slot.used.store(1, Ordering::Relaxed);
    find(path).ok_or(EINVAL)
}

/// Refuse a path that tries to leave its volume through a file slot.
pub fn check_parent(path: &[u8]) -> Result<(), i64> {
    validate_path(path)?;
    let mut i = 1usize;
    while i < path.len() {
        if path[i] == b'/' {
            let prefix = &path[..i];
            if prefix.len() > 1
                && let Some(slot) = find(prefix)
                && slots()[slot].kind() != Some(Kind::Dir)
            {
                return Err(EPERM);
            }
        }
        i += 1;
    }
    Ok(())
}

pub fn read(slot: usize, off: usize, out: &mut [u8]) -> usize {
    if slot < slots().len() {
        slots()[slot].read(off, out)
    } else {
        0
    }
}

pub fn write(slot: usize, off: usize, src: &[u8]) -> usize {
    if slot < slots().len() {
        slots()[slot].write(off, src)
    } else {
        0
    }
}

pub fn truncate(slot: usize) {
    if slot < slots().len() {
        slots()[slot].truncate();
    }
}

/// Set a file slot's length (`fs_truncate`). `EINVAL` past [`FILE_CAP`],
/// `EPERM` for anything that is not a regular file. The delta is zeroed in
/// both directions (see [`Slot::set_len`]), so growth reads as zeros and a
/// shrink cannot leave a tail for a later grow to expose.
pub fn set_len(slot: usize, len: usize) -> Result<(), i64> {
    if slot >= slots().len() {
        return Err(EINVAL);
    }
    if kind(slot) != Some(Kind::File) {
        return Err(EPERM);
    }
    if len > FILE_CAP {
        return Err(EINVAL);
    }
    slots()[slot].set_len(len);
    Ok(())
}

/// Remove one regular file by path. The syscall layer proves no open fd names
/// the slot first, so clearing it cannot make a later create alias a live fd.
pub fn unlink(path: &[u8]) -> Result<(), i64> {
    init();
    validate_path(path)?;
    let slot = find(path).ok_or(ENOENT)?;
    if kind(slot) != Some(Kind::File) {
        return Err(EPERM);
    }
    slots()[slot].clear();
    Ok(())
}

/// Create an empty directory; its parent must be there. A program's own
/// directory, and the one that holds those, are made on the way, as for a file.
/// `ENOSPC` when no slot is free.
pub fn mkdir(path: &[u8]) -> Result<usize, i64> {
    init();
    validate_path(path)?;
    if find(path).is_some() {
        return Err(EEXIST);
    }
    if path != access::APP_DIR && access::is_app_dir(path) && find(access::APP_DIR).is_none() {
        make(access::APP_DIR, Kind::Dir)?;
    }
    make_app_root(path)?;
    make(path, Kind::Dir)
}

/// Remove an empty directory. As with [`unlink`], the syscall layer proves first
/// that no open fd names the slot.
#[inline(never)] // its copies of paths must not stay on the stack during the save
pub fn rmdir(path: &[u8]) -> Result<(), i64> {
    init();
    validate_path(path)?;
    let dir = find(path).ok_or(ENOENT)?;
    if kind(dir) != Some(Kind::Dir) {
        return Err(ENOTDIR);
    }
    let holds = |slot: &Slot| {
        let (name, len) = slot.load_path();
        slot.used.load(Ordering::Relaxed) != 0 && access::is_below(path, &name[..len])
    };
    if slots().iter().any(holds) {
        return Err(ENOTEMPTY);
    }
    slots()[dir].clear();
    Ok(())
}

/// Rename a regular file while preserving its slot (and therefore any open
/// source fds). Replacing an existing destination is handled in the same
/// preflighted operation; the syscall layer refuses an open destination.
pub fn rename(old: &[u8], new: &[u8]) -> Result<(), i64> {
    init();
    validate_path(old)?;
    validate_path(new)?;
    let source = find(old).ok_or(ENOENT)?;
    if kind(source) != Some(Kind::File) {
        return Err(EPERM);
    }
    if old == new {
        return Ok(());
    }
    make_app_root(new)?;
    if let Some(slash) = new.iter().rposition(|byte| *byte == b'/')
        && slash > 0
    {
        let parent = find(&new[..slash]).ok_or(ENOENT)?;
        if kind(parent) != Some(Kind::Dir) {
            return Err(EPERM);
        }
    }
    if let Some(target) = find(new) {
        if kind(target) != Some(Kind::File) {
            return Err(EPERM);
        }
        slots()[target].clear();
    }
    slots()[source].store_path(new);
    Ok(())
}

pub fn size(slot: usize) -> usize {
    if slot < slots().len() {
        slots()[slot].len.load(Ordering::Relaxed).min(FILE_CAP)
    } else {
        0
    }
}

pub fn kind(slot: usize) -> Option<Kind> {
    slots().get(slot).and_then(Slot::kind)
}

/// Encode a `Stat` record into `out` (little-endian, fixed [`STAT_LEN`]).
/// Returns `false` when the caller's buffer is too small.
pub fn encode_stat(slot: usize, temporary: bool, out: &mut [u8]) -> bool {
    if out.len() < STAT_LEN {
        return false;
    }
    let len = size(slot) as u64;
    for (i, b) in out[..8].iter_mut().enumerate() {
        *b = (len >> (8 * i)) as u8;
    }
    out[8] = match kind(slot) {
        Some(Kind::Dir) => Kind::Dir as u8,
        _ => Kind::File as u8,
    };
    out[9] = u8::from(temporary);
    for b in &mut out[10..STAT_LEN] {
        *b = 0;
    }
    true
}

/// Fill `out` with the direct children of an existing directory slot, from
/// `cursor` on: 0 for the first call, and then what the call before returned.
/// Each record is [`DIRENT_LEN`] bytes: `kind`, `name length`, then the
/// name (no trailing NUL). Returns the number of bytes written, always a
/// multiple of `DIRENT_LEN`, and the next cursor. No bytes means that there are
/// no more entries, and nothing else: `EINVAL` for a buffer without room for
/// one record, for a cursor past the last slot, and for a non-directory.
///
/// The cursor is the slot to go on from. An entry keeps its slot while it is
/// there, so one that stays is listed exactly once, whatever is made, renamed or
/// removed between two calls.
pub fn readdir(dir: usize, cursor: u64, out: &mut [u8]) -> Result<(usize, u64), i64> {
    let (prefix, len) = directory(dir)?;
    list(&prefix[..len], Some(dir), cursor, out)
}

/// The volume root has no slot (`/` is not a valid entry path); its children
/// are the names directly under it.
pub fn readdir_root(cursor: u64, out: &mut [u8]) -> Result<(usize, u64), i64> {
    list(b"/", None, cursor, out)
}

fn list(
    prefix: &[u8],
    skip: Option<usize>,
    cursor: u64,
    out: &mut [u8],
) -> Result<(usize, u64), i64> {
    let from = usize::try_from(cursor).map_err(|_| EINVAL)?;
    if from > slots().len() || out.len() < DIRENT_LEN {
        return Err(EINVAL);
    }
    let mut used = 0;
    let next = children(prefix, skip, from, records(out, &mut used));
    Ok((used, next as u64))
}

/// Call `each` with the kind and the name of every direct child of the directory
/// in `dir`, until it says `false`. `EINVAL` for what is no directory.
pub fn for_each_child(dir: usize, each: impl FnMut(Kind, &[u8]) -> bool) -> Result<(), i64> {
    let (prefix, len) = directory(dir)?;
    children(&prefix[..len], Some(dir), 0, each);
    Ok(())
}

/// The path of the directory in `dir`, or `EINVAL` for what is no directory.
fn directory(dir: usize) -> Result<([u8; MAX_PATH], usize), i64> {
    if kind(dir) != Some(Kind::Dir) {
        return Err(EINVAL);
    }
    Ok(slots()[dir].load_path())
}

/// Returns the slot whose entry `each` refused, or the number of slots.
fn children(
    prefix: &[u8],
    skip: Option<usize>,
    from: usize,
    mut each: impl FnMut(Kind, &[u8]) -> bool,
) -> usize {
    for (idx, slot) in slots().iter().enumerate().skip(from) {
        if Some(idx) == skip || slot.used.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let (path, n) = slot.load_path();
        let path = &path[..n];
        let rest = if is_ancestor(prefix, path) {
            &path[prefix.len() + 1..]
        } else if prefix == b"/" && path.starts_with(b"/") && path[1..].iter().all(|b| *b != b'/') {
            &path[1..]
        } else {
            continue;
        };
        if rest.is_empty() || rest.len() > MAX_NAME || rest.contains(&b'/') {
            continue;
        }
        if !each(slot.kind().unwrap_or(Kind::File), rest) {
            return idx;
        }
    }
    slots().len()
}

/// Puts one record after another in `out`, as many as fit.
fn records(out: &mut [u8], used: &mut usize) -> impl FnMut(Kind, &[u8]) -> bool {
    move |kind, name| {
        let Some(rec) = out.get_mut(*used..*used + DIRENT_LEN) else {
            return false;
        };
        rec.fill(0);
        rec[0] = kind as u8;
        rec[1] = name.len() as u8;
        rec[2..2 + name.len()].copy_from_slice(name);
        *used += DIRENT_LEN;
        true
    }
}
