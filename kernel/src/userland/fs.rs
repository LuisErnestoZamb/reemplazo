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
//! refused with `EINVAL`. All processes share one table of descriptors, and each
//! entry knows whose it is. It grows while there is memory for programs, so no
//! number of files is written anywhere (issue #87).
//!
//! What a descriptor names is an object with the position, which more than one
//! process can have ([`proctable::shared`]): `spawn_stdio` (94) gives a child a
//! descriptor of its own for the parent's open file ([`hold`], [`give`]), and
//! nobody opens the path again (issue #78).
//!
//! Errnos are the ABI's existing set — `EINVAL` for a bad path/fd/flags,
//! `EFAULT` for a refused user buffer, `EPERM` for a path escape, a path that
//! the process may not use ([`access`]) or a permission violation, `ENOMEM` when
//! there is no memory for one more open file, `ENOSPC` for a write that the file
//! cannot hold or a new file or directory that the volume cannot, `ENOSYS` for an
//! unowned number. `EEXIST`, `ENOTDIR` and `ENOTEMPTY` are for exclusive create and
//! for directories.

use core::ptr::addr_of_mut;

use fdtable::files;
use fdtable::stdio::{FILE_FD_BITS, FILE_FD_TAG, Std};
use proctable::shared::Shared;

use super::driver_work::is_desktop;
use super::sched::current_pid;
use super::spawn::EBUSY;
use super::syscall::{EAGAIN, EEXIST, EINVAL, EIO, ENOENT, ENOMEM, ENOSPC, ENOTDIR, EPERM};
use super::userptr;
use super::{access, storage, turn, vfs};
use crate::heap;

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
/// `readdir(fd: u64, out: *mut u8, len: u64, cursor: *mut u64) -> i64`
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

// Fds are tagged so a random integer (including 0/1/2 from the console
// ABI) can never alias a volume descriptor. As many as the kernel's heap could
// ever hold fit below the next tag, which is that of the IPC handles.
const _: () = assert!(
    heap::HEAP_BYTES / Shared::<OpenFile>::BYTES_EACH as u64 <= 1 << FILE_FD_BITS
        && FILE_FD_TAG + (1 << FILE_FD_BITS) <= super::ipc::IPC_TAG as u64
);

const _: () = assert!(files::ENOSPC == ENOSPC);

/// One open file, with its position, for all the descriptors that name it. Nothing
/// here is ever exposed to user memory; the fd is a lookup key, the place of the
/// descriptor in the table.
#[derive(Clone, Copy)]
struct OpenFile {
    /// Its slot of the volume, or [`ROOT_SLOT`].
    slot: usize,
    flags: u64,
    off: usize,
}

/// Volume slot of the root directory's descriptors. `/` has no slot (it is not
/// a valid entry path), and no slot index can be this.
const ROOT_SLOT: usize = usize::MAX;

impl OpenFile {
    fn is_root(&self) -> bool {
        self.slot == ROOT_SLOT
    }

    fn readable(&self) -> bool {
        let access = self.flags & ACCESS_MASK;
        access == O_RDONLY || access == O_RDWR
    }

    fn writable(&self) -> bool {
        writable(self.flags)
    }
}

/// The open files of all processes.
static mut FILES: Shared<OpenFile> = Shared::new();

/// `f` on the table. It must neither wait nor come here again.
fn with_files<R>(f: impl FnOnce(&mut Shared<OpenFile>) -> R) -> R {
    // SAFETY: one processor. System calls and the end of a process come here with
    // interrupts off, and the boot path before there are any; no interrupt
    // handler does. `f` neither waits nor calls this function, by the rule
    // above, so this is the only reference to the table.
    f(unsafe { &mut *addr_of_mut!(FILES) })
}

fn encode_fd(index: usize) -> i64 {
    (FILE_FD_TAG | index as u64) as i64
}

/// The place that a descriptor names, whoever has it.
fn decode_fd(fd: u64) -> Option<usize> {
    usize::try_from(fd.checked_sub(FILE_FD_TAG)?).ok()
}

/// The place of a descriptor of the calling process, and a copy of its open file.
fn find_fd(fd: u64) -> Option<(usize, OpenFile)> {
    let index = decode_fd(fd)?;
    let file = with_files(|files| files.open(index, current_pid()).copied())?;
    Some((index, file))
}

/// The next `read` or `write` of the open file at `index` starts at `off`, for
/// every process that has it.
fn set_offset(index: usize, off: usize) {
    with_files(|files| {
        if let Some(file) = files.get_mut(index) {
            file.off = off;
        }
    });
}

/// Unlink/replace must not recycle storage underneath any live descriptor.
/// Source rename is different: its slot survives, so source fds stay valid.
fn slot_is_open(slot: usize) -> bool {
    with_files(|files| files.iter().any(|(_, file)| file.slot == slot))
}

/// Some program has the slot open for writing.
pub(super) fn is_being_written(slot: usize) -> bool {
    let writes = |file: &OpenFile| file.slot == slot && file.writable();
    with_files(|files| files.iter().any(|(_, file)| writes(file)))
}

/// `EIO` when the change to `slot` did not reach the disk.
fn stored(saved: bool) -> i64 {
    if saved { 0 } else { EIO }
}

fn writable(flags: u64) -> bool {
    let access = flags & ACCESS_MASK;
    access == O_WRONLY || access == O_RDWR
}

fn create(path: &[u8]) -> Result<usize, i64> {
    access::check_new(path)?;
    vfs::create(path)
}

/// Is there memory for one more open file? Asked before a file is made, so that
/// a refused `open` leaves none behind for the next exclusive create.
fn has_room() -> bool {
    with_files(|files| files.make_room(heap::admits_for_program))
}

/// Give the calling process an open file.
fn add(file: OpenFile) -> Result<usize, i64> {
    let pid = current_pid();
    if pid == 0 {
        return Err(EINVAL); // the kernel itself opens none
    }
    with_files(|files| files.add(pid, file, heap::admits_for_program)).ok_or(ENOMEM)
}

/// The root opens read-only and lists the top-level names; it has no slot, so
/// nothing that indexes the volume's slots ever sees it (see [`is_root`]).
fn open_root(flags: u64) -> i64 {
    if flags & ACCESS_MASK != O_RDONLY || flags & (O_CREAT | O_TRUNC | O_APPEND) != 0 {
        return EPERM;
    }
    let root = OpenFile {
        slot: ROOT_SLOT,
        flags,
        off: 0,
    };
    add(root).map_or_else(|errno| errno, encode_fd)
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
    let mut place = access::NO_PLACE;
    let bytes = match access::resolve(bytes, &mut place) {
        Ok(bytes) => bytes,
        Err(errno) => return errno,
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
        Err(ENOENT) if flags & O_CREAT != 0 && !has_room() => return ENOMEM,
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
    if flags & O_TRUNC != 0 && !writable(flags) {
        return EPERM;
    }
    let index = match add(OpenFile {
        slot,
        flags,
        off: 0,
    }) {
        Ok(index) => index,
        Err(errno) => return errno,
    };
    // Truncate only after the fd is secured, and before computing an append
    // offset: O_TRUNC|O_APPEND must append at the new (zero) EOF, never preserve
    // the old tail or the old length.
    if flags & O_TRUNC != 0 {
        vfs::truncate(slot);
    }
    if flags & O_APPEND != 0 {
        set_offset(index, vfs::size(slot));
    }
    encode_fd(index)
}

#[inline(never)]
pub(super) fn sys_close(fd: u64) -> i64 {
    let Some((index, file)) = find_fd(fd) else {
        return EINVAL;
    };
    super::pipe::forget_standard(Std::File(fd));
    close_at(index, file)
}

/// Close the descriptor at `index`, which names `file`. With the last one that can
/// write it, the disk gets what changed.
#[inline(always)] // the rows of the stack budget gate go from its callers to `commit`
fn close_at(index: usize, file: OpenFile) -> i64 {
    with_files(|files| {
        files.close(index);
        files.trim();
    });
    if file.is_root() {
        return 0;
    }
    let pending = !is_being_written(file.slot) && !storage::is_saved(file.slot);
    let saved = !pending || storage::commit(Some(file.slot));
    release_if_unopened(file.slot);
    // A reader is not to blame for what somebody else could not save.
    if pending && (file.writable() || file.flags & O_CREAT != 0) {
        stored(saved)
    } else {
        0
    }
}

/// Drop the bytes of `slot` from memory when the disk has them and no descriptor
/// is open on it. Nothing is lost: the next read loads them again.
pub(super) fn release_if_unopened(slot: usize) {
    if !slot_is_open(slot) {
        vfs::evict(slot);
    }
}

/// May the calling process give `fd` to a child as its input, or as an output?
/// `EINVAL`: it has no such descriptor. `EPERM`: it is a directory, or not open for
/// that.
pub(super) fn check_stream(fd: u64, is_input: bool) -> Result<(), i64> {
    let (_, file) = find_fd(fd).ok_or(EINVAL)?;
    let is_file = !file.is_root() && vfs::kind(file.slot) == Some(vfs::Kind::File);
    let fits = if is_input {
        file.readable()
    } else {
        file.writable()
    };
    if is_file && fits { Ok(()) } else { Err(EPERM) }
}

/// A second descriptor for the open file `fd` of the calling process. It has its
/// memory and keeps the file, but no process can use it before [`give`]. If that
/// never comes, [`let_go`] closes it, or the end of the process.
pub(super) fn hold(fd: u64) -> Result<u64, i64> {
    let index = decode_fd(fd).ok_or(EINVAL)?;
    let pid = current_pid();
    with_files(|files| {
        files.open(index, pid).ok_or(EINVAL)?;
        let held = files.hold(index, pid, heap::admits_for_program);
        held.map(|held| encode_fd(held) as u64).ok_or(ENOMEM)
    })
}

/// The descriptor that `parent` [holds](hold) is open, and `child`'s. It cannot
/// fail for want of memory. `false`: `parent` holds no such one.
pub(super) fn give(fd: u64, parent: u32, child: u32) -> bool {
    decode_fd(fd).is_some_and(|index| with_files(|files| files.give(index, parent, child)))
}

/// Close what the calling process [holds](hold). As in [`sys_close`], the disk may
/// make it wait: another thread may have closed the file itself meanwhile.
#[inline(always)] // as `close_at`
pub(super) fn let_go(fd: u64) {
    let pid = current_pid();
    let held = decode_fd(fd).and_then(|index| {
        let file = with_files(|files| {
            let held = files.is_held(index, pid);
            files.get_mut(index).filter(|_| held).copied()
        })?;
        Some((index, file))
    });
    if let Some((index, file)) = held {
        // No call of the program is about this file, so nobody gets its errno; the
        // disk's failure is in the log, and the next commit tries again.
        let _ = close_at(index, file);
    }
}

/// Bring the bytes of `slot` from the disk, if memory does not have them. It
/// takes one chunk at a time and the others run between two of them, as in any
/// system call that waits (issue #88, D-66).
///
/// `Ok(true)`: it waited. Another thread of the program may have closed the
/// descriptor or unmapped the buffer meanwhile, so the caller looks at all its
/// arguments again (issue #66). `Ok(false)`: nobody else ran.
fn waited_for_bytes(slot: usize) -> Result<bool, i64> {
    if vfs::is_resident(slot) {
        return Ok(false);
    }
    // A program that is ended meanwhile gives its half of the load back first.
    let _operation = turn::Operation::begin();
    let mut busy = 0u32;
    loop {
        if turn::dying() {
            storage::abandon_load(slot);
            return Err(EAGAIN); // nobody gets it
        }
        match storage::load_chunk(slot) {
            Ok(true) => {
                // Nobody would ever drop them if the descriptor is gone.
                release_if_unopened(slot);
                return Ok(true);
            }
            Ok(false) => busy = 0,
            Err(EAGAIN) if busy < BUSY_RETRIES => busy += 1,
            Err(e) => return Err(e),
        }
        turn::pause_for_others();
    }
}

const BUSY_RETRIES: u32 = 64;

pub(super) fn sys_read(fd: u64, buf: u64, len: u64) -> i64 {
    loop {
        let Some((index, file)) = find_fd(fd) else {
            return EINVAL;
        };
        if file.is_root() || !file.readable() {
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
        match waited_for_bytes(file.slot) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => return e,
        }
        // SAFETY: `userptr::validate` proved `buf..buf+len` lies wholly in one
        // registered user VMA inside the user window and within 64 KiB, and
        // nobody else ran since: `waited_for_bytes` did not wait. The CPL3
        // process cannot run concurrently (single core, IF=0 in the int 0x80
        // gate), so the bytes cannot change during this copy. No reference
        // survives the syscall.
        let dst = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, len as usize) };
        let n = vfs::read(file.slot, file.off, dst);
        set_offset(index, file.off.saturating_add(n));
        return n as i64;
    }
}

pub(super) fn sys_write(fd: u64, buf: u64, len: u64) -> i64 {
    loop {
        let Some((index, file)) = find_fd(fd) else {
            return EINVAL;
        };
        if !file.writable() {
            return EPERM;
        }
        let off = if file.flags & O_APPEND != 0 {
            vfs::size(file.slot)
        } else {
            file.off
        };
        if len > userptr::MAX_IO_LEN as u64 {
            return EINVAL;
        }
        if let Err(e) = userptr::validate_read(buf, len as usize) {
            return e;
        }
        // Fail closed instead of silently truncating a full volume slot.
        let end = match files::end_of_write(off, len as usize, vfs::FILE_CAP) {
            Ok(end) => end,
            Err(errno) => return errno,
        };
        match waited_for_bytes(file.slot) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => return e,
        }
        // Only now: no slice of the program's memory is alive during a wait.
        let bytes = match userptr::validated_slice(buf, len as usize) {
            Ok(b) => b,
            Err(e) => return e,
        };
        // All of it or nothing: it fits, so what is missing now is memory.
        let n = vfs::write(file.slot, off, bytes);
        if n != bytes.len() {
            return ENOSPC;
        }
        set_offset(index, end);
        return n as i64;
    }
}

fn sys_stat(fd: u64, out: u64, len: u64) -> i64 {
    let Some((_, file)) = find_fd(fd) else {
        return EINVAL;
    };
    if file.is_root() {
        return EPERM;
    }
    if len < vfs::STAT_LEN as u64 || len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(out, len as usize) {
        return e;
    }
    // SAFETY: `userptr::validate` proved the whole `out..out+len` range is
    // inside one registered user VMA; single-core IF=0 dispatch means no
    // aliasing writer. The slice is dropped before this call returns.
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, len as usize) };
    if !vfs::encode_stat(file.slot, storage::is_temporary(file.slot), dst) {
        return EINVAL;
    }
    vfs::STAT_LEN as i64
}

fn sys_seek(fd: u64, offset: i64, whence: u64) -> i64 {
    let Some((index, file)) = find_fd(fd) else {
        return EINVAL;
    };
    if file.is_root() {
        return EPERM;
    }
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => file.off as i64,
        SEEK_END => vfs::size(file.slot) as i64,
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
    set_offset(index, next as usize);
    next
}

fn sys_truncate(fd: u64, len: u64) -> i64 {
    loop {
        let Some((_, file)) = find_fd(fd) else {
            return EINVAL;
        };
        if file.is_root() || !file.writable() {
            return EPERM;
        }
        if len > vfs::FILE_CAP as u64 {
            return EINVAL;
        }
        match waited_for_bytes(file.slot) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => return e,
        }
        return vfs::set_len(file.slot, len as usize).map_or_else(|e| e, |()| 0);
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
    let mut place = access::NO_PLACE;
    let path = match access::resolve(path, &mut place) {
        Ok(path) => path,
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
fn directory_path(ptr: u64, len: u64, place: &mut access::Place) -> Result<&[u8], i64> {
    if len == 0 || len > vfs::MAX_PATH as u64 {
        return Err(EINVAL);
    }
    let path = access::resolve(userptr::validated_slice(ptr, len as usize)?, place)?;
    access::check(path)?;
    // The path is good, so this refuses only a file where a directory must be.
    vfs::check_parent(path).map_err(|_| ENOTDIR)?;
    Ok(path)
}

#[inline(never)]
fn sys_mkdir(path_ptr: u64, path_len: u64) -> i64 {
    let mut place = access::NO_PLACE;
    match directory_path(path_ptr, path_len, &mut place).and_then(vfs::mkdir) {
        Ok(slot) => {
            storage::forget_name(slot);
            stored(storage::commit(Some(slot)))
        }
        Err(errno) => errno,
    }
}

#[inline(never)]
fn sys_rmdir(path_ptr: u64, path_len: u64) -> i64 {
    let mut place = access::NO_PLACE;
    let path = match directory_path(path_ptr, path_len, &mut place) {
        Ok(path) => path,
        Err(errno) => return errno,
    };
    if let Err(errno) = access::check_remove(path) {
        return errno;
    }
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
    let mut places = [access::NO_PLACE; 2];
    let [old_place, new_place] = &mut places;
    let old = match access::resolve(old, old_place) {
        Ok(path) => path,
        Err(errno) => return errno,
    };
    let new = match access::resolve(new, new_place) {
        Ok(path) => path,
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

/// `fd` names a directory that [`sys_open`] let this process open. `cursor` is
/// where to go on and where to put the next one, as `basep` of FreeBSD's
/// `getdirentries`; it only changes when the call succeeds.
#[inline(never)]
fn sys_readdir(fd: u64, out: u64, len: u64, cursor: u64) -> i64 {
    let Some((_, file)) = find_fd(fd) else {
        return EINVAL;
    };
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate_write(cursor, size_of::<u64>()) {
        return e;
    }
    // SAFETY: `validate_write` proved that the 8 bytes are mapped and the
    // caller's; the load is unaligned, and single-core IF=0 dispatch keeps the
    // mapping stable. No reference to them is made.
    let from = unsafe { core::ptr::read_unaligned(cursor as *const u64) };
    let listed = match userptr::validated_slice_mut(out, len as usize) {
        Ok(dst) if file.is_root() => vfs::readdir_root(from, dst),
        Ok(dst) => vfs::readdir(file.slot, from, dst),
        Err(errno) => Err(errno),
    };
    match listed {
        Ok((written, next)) => {
            // SAFETY: as the load above, and writable. The slice over `out` is
            // gone, so nothing borrows these bytes even if the two overlap.
            unsafe { core::ptr::write_unaligned(cursor as *mut u64, next) };
            written as i64
        }
        Err(errno) => errno,
    }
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
        NR_READDIR => sys_readdir(args[0], args[1], args[2], args[3]),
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

/// Close every descriptor of a process that ends; what another process has of the
/// same file stays. `true`: it had one open that the disk does not have as it is now.
pub fn release_pid(pid: u32) -> bool {
    access::release_pid(pid);
    let wrote = has_unsaved(pid);
    with_files(|files| {
        files.close_all(pid);
        files.trim();
    });
    wrote
}

/// Has `pid` a file open that the disk does not have as it is now?
pub(super) fn has_unsaved(pid: u32) -> bool {
    let unsaved = |owner, file: &OpenFile| owner == pid && vfs::is_dirty(file.slot);
    with_files(|files| files.iter().any(|(owner, file)| unsaved(owner, file)))
}
