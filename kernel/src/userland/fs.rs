//! User filesystem syscalls (hito 4) — numbers 10..=15 plus D-15's `fs_seek`
//! (**46**) and `fs_truncate` (**47**), and `fs_mkdir` and `fs_rmdir` (**91**,
//! **92**).
//!
//! **Additive by design.** This module never edits `syscall.rs`; it only
//! exposes [`dispatch_fs`] for the integrator's default match arm:
//!
//! ```text
//! n => crate::userland::console::dispatch_extra(n, args)
//!         .or_else(|| crate::userland::fs::dispatch_fs(n, args))
//!         .unwrap_or(ENOSYS),
//! ```
//!
//! The kernel keeps `fat` + ATA/AHCI in ring 0. User code supplies only
//! bounded buffers (checked by [`userptr`]) and receives an **opaque**
//! fd: the caller never sees a slot index, and a stale or foreign fd is
//! refused with `EINVAL`. The open-file table is indexed by the current
//! PCB's PID (the scheduler's `current_pid()`), so descriptors are per
//! process even though this file cannot touch `Process.fds` directly.
//!
//! Errnos are the ABI's existing set — `EINVAL` for a bad path/fd/flags,
//! `EFAULT` for a refused user buffer, `EPERM` for a path escape, a path that
//! the process may not use ([`access`]) or a permission violation, `ENOSYS` for
//! an unowned number. `EEXIST`, `ENOTDIR` and `ENOTEMPTY` are for exclusive
//! create and for directories.

use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicUsize, Ordering};

use super::driver_work::is_desktop;
use super::process::{MAX_FDS, PIDS, decode_pid};
use super::sched::current_pid;
use super::slots;
use super::spawn::EBUSY;
use super::syscall::{EEXIST, EINVAL, EIO, ENOENT, ENOTDIR, EPERM};
use super::userptr;
use super::{access, storage, vfs};

// --- Stable syscall numbers (mirrored in `userlib`) ----------------------
/// `open(path: *const u8, len: u64, flags: u64) -> fd`
pub const NR_OPEN: u64 = 10;
/// `close(fd: u64) -> i64`
pub const NR_CLOSE: u64 = 11;
/// `read(fd: u64, buf: *mut u8, len: u64) -> i64`
pub const NR_READ: u64 = 12;
/// `write(fd: u64, buf: *const u8, len: u64) -> i64`
pub const NR_WRITE: u64 = 13;
/// `stat(fd: u64, out: *mut u8, len: u64) -> i64`
pub const NR_STAT: u64 = 14;
/// `readdir(fd: u64, out: *mut u8, len: u64) -> i64`
pub const NR_READDIR: u64 = 15;
/// `fs_seek(fd: u64, offset: i64, whence: u64) -> new offset` (D-15: 46).
pub const NR_SEEK: u64 = 46;
/// `fs_truncate(fd: u64, len: u64) -> 0` (D-15: 47).
pub const NR_TRUNCATE: u64 = 47;
/// `fs_unlink(path: *const u8, path_len: u64) -> 0` (D-15: 48).
pub const NR_FS_UNLINK: u64 = 48;
/// `fs_rename(old: *const u8, old_len: u64, new: *const u8, new_len: u64) -> 0`.
pub const NR_FS_RENAME: u64 = 49;
/// `fs_mkdir(path: *const u8, path_len: u64) -> 0`.
pub const NR_FS_MKDIR: u64 = 91;
/// `fs_rmdir(path: *const u8, path_len: u64) -> 0`.
pub const NR_FS_RMDIR: u64 = 92;

/// `whence` values, POSIX numbering: from the start, the current offset, the
/// current end of file.
const SEEK_SET: u64 = 0;
const SEEK_CUR: u64 = 1;
const SEEK_END: u64 = 2;

// Open flags. Unknown bits are refused (fail closed), not ignored.
pub const O_RDONLY: u64 = 0;
pub const O_WRONLY: u64 = 1;
pub const O_RDWR: u64 = 2;
pub const O_CREAT: u64 = 0x40;
/// With `O_CREAT` only: `EEXIST` when the name is taken, by a directory too.
pub const O_EXCL: u64 = 0x80;
pub const O_TRUNC: u64 = 0x200;
pub const O_APPEND: u64 = 0x400;
const ACCESS_MASK: u64 = O_RDONLY | O_WRONLY | O_RDWR;
const FLAG_MASK: u64 = ACCESS_MASK | O_CREAT | O_EXCL | O_TRUNC | O_APPEND;

/// Fds are tagged so a random integer (including 0/1/2 from the console
/// ABI) can never alias a volume descriptor.
const FD_TAG: u64 = 0x4000_0000;
// The descriptors of all processes that can have a PID, one after another, end
// before the IPC handles, which are the next tag.
const _: () = assert!(FD_TAG + (PIDS.places() * MAX_FDS) as u64 <= super::ipc::IPC_TAG as u64);

/// One entry in the kernel-owned open file table, a part of each process's
/// block (`slots.rs`), whose zeros close them all. Nothing here is ever exposed
/// to user memory; the fd is a lookup key: the slot of the process and the place
/// in its table.
pub(super) struct OpenFile {
    used: AtomicU8,
    pid: AtomicU32,
    vslot: AtomicU8,
    /// Wide enough for every bit of `FLAG_MASK`, `O_APPEND` included.
    flags: AtomicU16,
    off: AtomicUsize,
}

/// Volume slot of the root directory's descriptors. `/` has no slot (it is not
/// a valid entry path), and no slot index can be this: `filestore::SLOTS` is 32.
const ROOT_SLOT: u8 = u8::MAX;

fn is_root(entry: &OpenFile) -> bool {
    entry.vslot.load(Ordering::Relaxed) == ROOT_SLOT
}

fn encode_fd(index: usize) -> u64 {
    FD_TAG | index as u64
}

/// Every descriptor of every process.
fn all() -> impl Iterator<Item = &'static OpenFile> {
    (0..slots::count()).filter_map(slots::files).flatten()
}

fn find_fd(fd: u64, pid: u32) -> Option<&'static OpenFile> {
    if fd < FD_TAG {
        return None;
    }
    let index = (fd - FD_TAG) as usize;
    let entry = slots::files(index / MAX_FDS)?.get(index % MAX_FDS)?;
    // Compare against the PID's slot, not the full encoded PID
    let (slot_decoded, _generation) = decode_pid(pid);
    if entry.used.load(Ordering::Relaxed) == 0 || entry.pid.load(Ordering::Relaxed) != slot_decoded
    {
        return None;
    }
    Some(entry)
}

/// Unlink/replace must not recycle storage underneath any live descriptor.
/// Source rename is different: its slot survives, so source fds stay valid.
fn slot_is_open(slot: usize) -> bool {
    all().any(|entry| {
        entry.used.load(Ordering::Relaxed) != 0
            && entry.vslot.load(Ordering::Relaxed) as usize == slot
    })
}

/// Some program has the slot open for writing.
pub(super) fn is_being_written(slot: usize) -> bool {
    all().any(|entry| {
        entry.used.load(Ordering::Relaxed) != 0
            && entry.vslot.load(Ordering::Relaxed) as usize == slot
            && writable(entry.flags.load(Ordering::Relaxed))
    })
}

/// `EIO` when the change to `slot` did not reach the disk.
fn stored(saved: bool) -> i64 {
    if saved { 0 } else { EIO }
}

fn readable(flags: u16) -> bool {
    let access = u64::from(flags) & ACCESS_MASK;
    access == O_RDONLY || access == O_RDWR
}

fn writable(flags: u16) -> bool {
    let access = u64::from(flags) & ACCESS_MASK;
    access == O_WRONLY || access == O_RDWR
}

fn create(path: &[u8]) -> Result<usize, i64> {
    access::check_new(path)?;
    vfs::create(path)
}

/// Can the current process open one more file? Asked before a file is made, so
/// that a refused `open` leaves none behind for the next exclusive create.
fn has_free_fd() -> bool {
    let (slot, _generation) = decode_pid(current_pid());
    let is_free = |entry: &OpenFile| entry.used.load(Ordering::Relaxed) == 0;
    slot > 0 && slots::files(slot as usize).is_some_and(|files| files.iter().any(is_free))
}

/// The root opens read-only and lists the top-level names; it has no slot, so
/// nothing that indexes the volume's slots ever sees it (see [`is_root`]).
fn open_root(flags: u64) -> i64 {
    if flags & ACCESS_MASK != O_RDONLY || flags & (O_CREAT | O_TRUNC | O_APPEND) != 0 {
        return EPERM;
    }
    let (slot_decoded, _generation) = decode_pid(current_pid());
    let pid_slot = match usize::try_from(slot_decoded) {
        Ok(s) if s > 0 => s,
        _ => return EINVAL,
    };
    let files = slots::files(pid_slot).into_iter().flatten();
    for (local, entry) in files.enumerate() {
        if entry.used.load(Ordering::Relaxed) != 0 {
            continue;
        }
        entry.vslot.store(ROOT_SLOT, Ordering::Relaxed);
        entry.flags.store(flags as u16, Ordering::Relaxed);
        entry.off.store(0, Ordering::Relaxed);
        entry.pid.store(slot_decoded, Ordering::Relaxed);
        entry.used.store(1, Ordering::Relaxed);
        return encode_fd(pid_slot * MAX_FDS + local) as i64;
    }
    EPERM
}

#[inline(never)]
fn sys_open(path_ptr: u64, path_len: u64, flags: u64) -> i64 {
    if flags & !FLAG_MASK != 0 || flags & 3 == 3 || flags & (O_CREAT | O_EXCL) == O_EXCL {
        return EINVAL;
    }
    if path_len == 0 || path_len > vfs::MAX_PATH as u64 {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(path_ptr, path_len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    // First, so that the answer does not tell what exists.
    // The root is refused before the path is validated: `/` is not an entry.
    if bytes == b"/" {
        // Listing the whole volume is the desktop's; any other program gets EPERM.
        if !is_desktop(current_pid()) {
            return EPERM;
        }
        return open_root(flags);
    }
    if let Err(e) = access::check(bytes) {
        return e;
    }
    if let Err(e) = vfs::check_parent(bytes) {
        return e;
    }
    let slot = match vfs::lookup(bytes) {
        Ok(_) if flags & O_EXCL != 0 => return EEXIST,
        Ok(s) => s,
        Err(ENOENT) if flags & O_CREAT != 0 && !has_free_fd() => return EPERM,
        Err(ENOENT) if flags & O_CREAT != 0 => match create(bytes) {
            Ok(s) => {
                storage::forget_name(s);
                s
            }
            Err(e) => return e,
        },
        Err(e) => return e,
    };
    if vfs::kind(slot) == Some(vfs::Kind::Dir) && flags & ACCESS_MASK != O_RDONLY {
        return EPERM;
    }
    if flags & O_TRUNC != 0 && !writable(flags as u16) {
        return EPERM;
    }
    let (slot_decoded, _generation) = decode_pid(current_pid());
    let pid_slot = match usize::try_from(slot_decoded) {
        Ok(s) if s > 0 => s,
        _ => return EINVAL,
    };
    let files = slots::files(pid_slot).into_iter().flatten();
    for (local, entry) in files.enumerate() {
        if entry.used.load(Ordering::Relaxed) != 0 {
            continue;
        }
        // Truncate only after a free fd is secured, and before computing an
        // append offset: O_TRUNC|O_APPEND must append at the new (zero) EOF,
        // never preserve the old tail or the old length.
        if flags & O_TRUNC != 0 {
            vfs::truncate(slot);
        }
        let off = if flags & O_APPEND != 0 {
            vfs::size(slot)
        } else {
            0
        };
        // Store the slot (not the full encoded pid) for future release_pid comparison
        entry.vslot.store(slot as u8, Ordering::Relaxed);
        entry.flags.store(flags as u16, Ordering::Relaxed);
        entry.off.store(off, Ordering::Relaxed);
        entry.pid.store(slot_decoded, Ordering::Relaxed);
        entry.used.store(1, Ordering::Relaxed);
        return encode_fd(pid_slot * MAX_FDS + local) as i64;
    }
    EPERM // per-process fd table full
}

#[inline(never)]
fn sys_close(fd: u64) -> i64 {
    let Some(entry) = find_fd(fd, current_pid()) else {
        return EINVAL;
    };
    entry.used.store(0, Ordering::Relaxed);
    if is_root(entry) {
        return 0;
    }
    let slot = entry.vslot.load(Ordering::Relaxed) as usize;
    if is_being_written(slot) || storage::is_saved(slot) {
        return 0;
    }
    // Read before the wait: a process that opens a file may take the entry.
    let flags = entry.flags.load(Ordering::Relaxed);
    let saved = storage::commit(Some(slot));
    // A reader is not to blame for what somebody else could not save.
    if writable(flags) || u64::from(flags) & O_CREAT != 0 {
        stored(saved)
    } else {
        0
    }
}

fn sys_read(fd: u64, buf: u64, len: u64) -> i64 {
    let Some(entry) = find_fd(fd, current_pid()) else {
        return EINVAL;
    };
    if is_root(entry) {
        return EPERM;
    }
    let flags = entry.flags.load(Ordering::Relaxed);
    if !readable(flags) {
        return EPERM;
    }
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if len == 0 {
        return 0;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }
    let off = entry.off.load(Ordering::Relaxed);
    let slot = entry.vslot.load(Ordering::Relaxed) as usize;
    // SAFETY: `userptr::validate` proved `buf..buf+len` lies wholly in one
    // registered user VMA inside the user window and within 64 KiB. The
    // CPL3 process cannot run concurrently (single core, IF=0 in the
    // int 0x80 gate), so the bytes cannot change during this copy. No
    // reference survives the syscall.
    let dst = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, len as usize) };
    let n = vfs::read(slot, off, dst);
    entry.off.store(off.saturating_add(n), Ordering::Relaxed);
    n as i64
}

fn sys_write(fd: u64, buf: u64, len: u64) -> i64 {
    let Some(entry) = find_fd(fd, current_pid()) else {
        return EINVAL;
    };
    let flags = entry.flags.load(Ordering::Relaxed);
    if !writable(flags) {
        return EPERM;
    }
    let off = if u64::from(flags) & O_APPEND != 0 {
        let slot = entry.vslot.load(Ordering::Relaxed) as usize;
        vfs::size(slot)
    } else {
        entry.off.load(Ordering::Relaxed)
    };
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(buf, len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    // Fail closed instead of silently truncating a full volume slot.
    if off.saturating_add(bytes.len()) > vfs::FILE_CAP {
        return EPERM;
    }
    let slot = entry.vslot.load(Ordering::Relaxed) as usize;
    let n = vfs::write(slot, off, bytes);
    if n != bytes.len() {
        return EPERM;
    }
    entry.off.store(off + n, Ordering::Relaxed);
    n as i64
}

fn sys_stat(fd: u64, out: u64, len: u64) -> i64 {
    let Some(entry) = find_fd(fd, current_pid()) else {
        return EINVAL;
    };
    if is_root(entry) {
        return EPERM;
    }
    if len < vfs::STAT_LEN as u64 || len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(out, len as usize) {
        return e;
    }
    let slot = entry.vslot.load(Ordering::Relaxed) as usize;
    // SAFETY: `userptr::validate` proved the whole `out..out+len` range is
    // inside one registered user VMA; single-core IF=0 dispatch means no
    // aliasing writer. The slice is dropped before this call returns.
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, len as usize) };
    if !vfs::encode_stat(slot, storage::is_temporary(slot), dst) {
        return EINVAL;
    }
    vfs::STAT_LEN as i64
}

fn sys_seek(fd: u64, offset: i64, whence: u64) -> i64 {
    let Some(entry) = find_fd(fd, current_pid()) else {
        return EINVAL;
    };
    if is_root(entry) {
        return EPERM;
    }
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => entry.off.load(Ordering::Relaxed) as i64,
        SEEK_END => {
            let slot = entry.vslot.load(Ordering::Relaxed) as usize;
            vfs::size(slot) as i64
        }
        _ => return EINVAL,
    };
    let Some(next) = base.checked_add(offset) else {
        return EINVAL;
    };
    // Fail-closed window: the volume can neither read nor write beyond
    // `FILE_CAP`, so an offset outside `0..=FILE_CAP` can never be useful and
    // would only make later arithmetic able to overflow.
    if next < 0 || next as usize > vfs::FILE_CAP {
        return EINVAL;
    }
    entry.off.store(next as usize, Ordering::Relaxed);
    next
}

fn sys_truncate(fd: u64, len: u64) -> i64 {
    let Some(entry) = find_fd(fd, current_pid()) else {
        return EINVAL;
    };
    if is_root(entry) {
        return EPERM;
    }
    if !writable(entry.flags.load(Ordering::Relaxed)) {
        return EPERM;
    }
    if len > vfs::FILE_CAP as u64 {
        return EINVAL;
    }
    let slot = entry.vslot.load(Ordering::Relaxed) as usize;
    match vfs::set_len(slot, len as usize) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

#[inline(never)]
fn sys_unlink(path_ptr: u64, path_len: u64) -> i64 {
    if path_len == 0 || path_len > vfs::MAX_PATH as u64 {
        return EINVAL;
    }
    let path = match userptr::validated_slice(path_ptr, path_len as usize) {
        Ok(bytes) => bytes,
        Err(errno) => return errno,
    };
    if let Err(errno) = access::check(path) {
        return errno;
    }
    if let Err(errno) = vfs::check_parent(path) {
        return errno;
    }
    let slot = match vfs::lookup(path) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    if vfs::kind(slot) != Some(vfs::Kind::File) || slot_is_open(slot) {
        return EPERM;
    }
    match vfs::unlink(path) {
        Ok(()) => stored(storage::commit(Some(slot))),
        Err(errno) => errno,
    }
}

/// The path of `fs_mkdir` or `fs_rmdir`, which this process may use and which
/// has no file on the way to it.
fn directory_path<'a>(ptr: u64, len: u64) -> Result<&'a [u8], i64> {
    if len == 0 || len > vfs::MAX_PATH as u64 {
        return Err(EINVAL);
    }
    let path = userptr::validated_slice(ptr, len as usize)?;
    access::check(path)?;
    // The path is good, so this refuses only a file where a directory must be.
    vfs::check_parent(path).map_err(|_| ENOTDIR)?;
    Ok(path)
}

#[inline(never)]
fn sys_mkdir(path_ptr: u64, path_len: u64) -> i64 {
    match directory_path(path_ptr, path_len).and_then(vfs::mkdir) {
        Ok(slot) => {
            storage::forget_name(slot);
            stored(storage::commit(Some(slot)))
        }
        Err(errno) => errno,
    }
}

#[inline(never)]
fn sys_rmdir(path_ptr: u64, path_len: u64) -> i64 {
    let path = match directory_path(path_ptr, path_len) {
        Ok(path) => path,
        Err(errno) => return errno,
    };
    let slot = match vfs::lookup(path) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    if vfs::kind(slot) == Some(vfs::Kind::Dir) && slot_is_open(slot) {
        return EBUSY;
    }
    match vfs::rmdir(path) {
        Ok(()) => stored(storage::commit(Some(slot))),
        Err(errno) => errno,
    }
}

#[inline(never)]
fn sys_rename(old_ptr: u64, old_len: u64, new_ptr: u64, new_len: u64) -> i64 {
    if old_len == 0
        || old_len > vfs::MAX_PATH as u64
        || new_len == 0
        || new_len > vfs::MAX_PATH as u64
    {
        return EINVAL;
    }
    let old = match userptr::validated_slice(old_ptr, old_len as usize) {
        Ok(bytes) => bytes,
        Err(errno) => return errno,
    };
    let new = match userptr::validated_slice(new_ptr, new_len as usize) {
        Ok(bytes) => bytes,
        Err(errno) => return errno,
    };
    if let Err(errno) = access::check(old).and_then(|()| access::check_new(new)) {
        return errno;
    }
    if let Err(errno) = vfs::check_parent(old) {
        return errno;
    }
    if let Err(errno) = vfs::check_parent(new) {
        return errno;
    }
    let source = match vfs::lookup(old) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    if vfs::kind(source) != Some(vfs::Kind::File) {
        return EPERM;
    }
    if old == new {
        return 0;
    }
    // The source slot survives rename, so an open source is valid. An open
    // destination would retain the cleared target slot and could alias a
    // later create; refuse that replacement instead of silently relinking it.
    if let Ok(target) = vfs::lookup(new)
        && slot_is_open(target)
    {
        return EPERM;
    }
    match vfs::rename(old, new) {
        Ok(()) => stored(storage::commit_renamed(source)),
        Err(errno) => errno,
    }
}

/// `fd` names a directory that [`sys_open`] let this process open.
#[inline(never)]
fn sys_readdir(fd: u64, out: u64, len: u64) -> i64 {
    let Some(entry) = find_fd(fd, current_pid()) else {
        return EINVAL;
    };
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(out, len as usize) {
        return e;
    }
    // Bounded staging buffer: at most MAX_FILES directory records, so a
    // hostile user length cannot inflate kernel work or allocate memory.
    let mut staged = [0u8; vfs::MAX_FILES * vfs::DIRENT_LEN];
    let cap = (len as usize).min(staged.len());
    let slot = entry.vslot.load(Ordering::Relaxed) as usize;
    let listed = if is_root(entry) {
        vfs::readdir_root(&mut staged[..cap])
    } else {
        vfs::readdir(slot, &mut staged[..cap])
    };
    let n = match listed {
        Ok(n) => n,
        Err(e) => return e,
    };
    if n == 0 {
        // An empty result must not build a slice from an arbitrary
        // (possibly null) output pointer: Rust requires non-null even
        // for empty slices (L9).
        return 0;
    }
    // SAFETY: same single-core, IF=0, one-registered-VMA contract as
    // `sys_stat`; `n <= cap <= len`, so the destination is in range.
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, n) };
    dst.copy_from_slice(&staged[..n]);
    n as i64
}

/// Dispatch one hito-4 syscall number. `None` means "not mine", so the
/// caller can keep its existing `ENOSYS` fallthrough unchanged. Pipe
/// descriptors share `close`/`read`/`write` (11..=13) with volume descriptors
/// but live in `pipe`'s own table, which claims only its own tagged fds; it
/// has its own arm **before** this one in `syscall.rs` (`pipe::dispatch_pipe`),
/// so every fd reaching the loop below is a volume fd or foreign.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_fs(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_OPEN => sys_open(args[0], args[1], args[2]),
        NR_CLOSE => sys_close(args[0]),
        NR_READ => sys_read(args[0], args[1], args[2]),
        NR_WRITE => sys_write(args[0], args[1], args[2]),
        NR_STAT => sys_stat(args[0], args[1], args[2]),
        NR_READDIR => sys_readdir(args[0], args[1], args[2]),
        NR_SEEK => sys_seek(args[0], args[1] as i64, args[2]),
        NR_TRUNCATE => sys_truncate(args[0], args[1]),
        NR_FS_UNLINK => sys_unlink(args[0], args[1]),
        NR_FS_RENAME => sys_rename(args[0], args[1], args[2], args[3]),
        NR_FS_MKDIR => sys_mkdir(args[0], args[1]),
        NR_FS_RMDIR => sys_rmdir(args[0], args[1]),
        _ => return None,
    };
    Some(ret)
}

/// Close every descriptor a terminated process still owns. The
/// integrator can call this from its `Exit` path; without it the table
/// simply keeps a tombstoned PID's entries, which no other PID can use.
/// Uses slot-based indexing (decoded from PID) to match entries created
/// during sys_open.
pub fn release_pid(pid: u32) -> bool {
    access::release_pid(pid);
    let wrote = has_unsaved(pid);
    for entry in open_files(pid) {
        entry.used.store(0, Ordering::Relaxed);
    }
    wrote
}

/// Has `pid` a file open that the disk does not have as it is now?
pub(super) fn has_unsaved(pid: u32) -> bool {
    open_files(pid).any(|entry| vfs::is_dirty(entry.vslot.load(Ordering::Relaxed) as usize))
}

fn open_files(pid: u32) -> impl Iterator<Item = &'static OpenFile> {
    let (slot, _generation) = decode_pid(pid);
    let files = slots::files(slot as usize).into_iter().flatten();
    files.filter(move |entry| {
        entry.pid.load(Ordering::Relaxed) == slot && entry.used.load(Ordering::Relaxed) != 0
    })
}
