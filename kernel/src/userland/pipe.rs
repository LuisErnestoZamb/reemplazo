//! Anonymous pipes (D-15 syscall **60**, `pipe_create`) — the `std::process`
//! stdio-piping primitive.
//!
//! **Additive by design**, exactly like `fs.rs`: the module owns its own
//! bounded table and exposes one entry point, [`dispatch_pipe`], chained
//! **before** `fs` in `syscall.rs`. It claims `pipe_create` (60) plus the
//! `close`/`read`/`write` numbers (11..=13) **only** when the descriptor
//! carries [`PIPE_FD_TAG`]; every other descriptor falls through to the volume
//! table unchanged.
//!
//! # Contract
//!
//! `pipe_create(out: *mut u8, out_len: u64) -> 0` writes two little-endian
//! `u64` fds — **read end first, write end second** — into a 16-byte buffer.
//! The fds carry `PIPE_FD_TAG`, so they can never alias a console fd (`0..=2`)
//! or a volume fd (`0x4000_0000 | index`).
//!
//! | operation | empty/full ring | peer closed |
//! |---|---|---|
//! | `read` | `EAGAIN` while a writer is open; `0` (EOF) once every writer closed | — |
//! | `write` | `EAGAIN` when no byte fits; short counts are legal | `EPERM` (the ABI has no `EPIPE`) |
//! | `close` | — | double close is `EINVAL` |
//!
//! # Inheritance (S3) — the settled shape, and the flagged choice
//!
//! The acceptance here is a ring-3 child *whose output is piped*: parent creates
//! the pipe, spawns the child, child writes, parent reads. The spawn ABI is
//! `spawn_path(path, argv)` — **no fd-map argument** — and nothing
//! else settles whether fds pass as spawn args or by inheritance. **FLAG: this slice
//! takes the inheritance-by-ownership shape**, the minimal one that makes the
//! S3 flow work without touching the spawn ABI:
//!
//! * At `spawn`/`spawn_path` commit time the kernel adds the child as a
//!   **second owner** of every pipe end the caller holds (`inherit`, called
//!   from `spawn::commit_child`). The caller keeps its own handle.
//! * Descriptors are **process-independent**: the same `PIPE_FD_TAG | index |
//!   end` number names the same end in the child, so the parent can pass the
//!   write end's fd number in the child's `argv` and the child writes to it
//!   directly. No `dup2`, no stdout remap, no fd table: an end carries at most
//!   two owners (`fdtable::MAX_END_OWNERS` = creator + one child), so a
//!   grandchild inherits nothing this slice.
//! * Ownership rules: `close` clears **only the caller's** slot, so the parent
//!   closing its copy cannot cut the child off and vice versa. A read sees EOF
//!   when the write end has **no** owners left; a write is `EPERM` once the
//!   read end has none. A terminated process's ends are closed by
//!   [`release_pid`], which the `spawn::terminate` path already calls, so a
//!   killed child can never leave a reader waiting forever — and a recycled
//!   PID slot never inherits a stale pipe (the owner set is cleared, and
//!   `fdtable` refuses to resurrect a closed end).
//!
//! # A map instead of the inheritance (94)
//!
//! `spawn_stdio` names what the child has as 0, 1 and 2, and [`give`] makes it
//! an owner of those ends and of no other. The numbers 0, 1 and 2 are then
//! names of the pipe for the child ([`fdtable::stdio`]): [`dispatch_pipe`]
//! takes them in `close`/`read`/`write` (11..=13), and [`console_call`] in the
//! console's own `write` (0) and `read` (4), so that a program prints into the
//! pipe without knowing. A process that was not started with a map has the
//! console there and sees no change. What came through a map is not handed on by
//! `spawn` and `spawn_path`, which would keep the pipe open behind the back of
//! whoever waits for its end.
//!
//! # Bounds and fail-closed rules
//!
//! * `MAX_PIPES` (8) entries × `PIPE_CAP` (4 KiB) = 32 KiB of static BSS. The
//!   plan is silent on the size; 4 KiB matches the page size and is the
//!   smallest bound that keeps a `printf`-sized burst from returning `EAGAIN`
//!   every other write.
//! * Every descriptor is owner-checked (PID **slot**, like `fs.rs`); a
//!   foreign, stale or fully-closed fd is `EINVAL`.
//! * No heap, no `unwrap`, no panicking arithmetic; every loop is bounded by
//!   `PIPE_CAP` or `MAX_PIPES`.

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use fdtable::OwnerSet;
use fdtable::stdio::{Closing, PIPE_FD_TAG, STDIO_COUNT, Std, StdTable};

use super::process::decode_pid;
use super::sched::current_pid;
use super::slots;
use super::spawn::EBUSY;
use super::syscall::{EINVAL, EPERM};
use super::userptr;

/// D-15: `pipe_create` is syscall **60**.
pub const NR_PIPE_CREATE: u64 = 60;

/// No byte is ready yet (or no space is left) but the peer is still open.
/// The number matches `net.rs`'s `EAGAIN` and the ABI's `-11`.
pub const EAGAIN: i64 = -11;

/// Bytes in one pipe's ring buffer.
pub const PIPE_CAP: usize = 4096;
const _: () = assert!(PIPE_CAP.is_power_of_two());
/// Concurrent pipes in the kernel. 32 KiB of BSS total.
pub const MAX_PIPES: usize = 8;
/// `pipe_create`'s output record: two little-endian `u64` fds.
pub const PIPE_FDS_LEN: usize = 16;

/// `spawn_stdio`'s map: three little-endian `u64`s, for 0, 1 and 2.
pub const STDIO_MAP_LEN: usize = 8 * STDIO_COUNT;

// Pipe fds are tagged so they can never be mistaken for a console fd or a
// volume fd (`fs::FD_TAG` is `0x4000_0000`).
const _: () = assert!(PIPE_FD_TAG == 0x8000_0000);
const END_READ: u64 = 0;
const END_WRITE: u64 = 1;

struct Pipe {
    used: AtomicU8,
    /// Who may use each end (PID *slots*, like `fs.rs`, not generation-encoded
    /// pids). Each end has `fdtable::MAX_END_OWNERS` slots: creator + one child.
    read_owners: OwnerSet,
    write_owners: OwnerSet,
    /// Next byte the reader consumes.
    head: AtomicUsize,
    /// Next byte the writer fills.
    tail: AtomicUsize,
    buf: [AtomicU8; PIPE_CAP],
}

impl Pipe {
    const fn new() -> Self {
        Self {
            used: AtomicU8::new(0),
            read_owners: OwnerSet::new(),
            write_owners: OwnerSet::new(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            buf: [const { AtomicU8::new(0) }; PIPE_CAP],
        }
    }
}

static PIPES: [Pipe; MAX_PIPES] = [const { Pipe::new() }; MAX_PIPES];

fn encode_fd(index: usize, end: u64) -> u64 {
    PIPE_FD_TAG | ((index as u64) << 1) | end
}

fn caller_slot() -> u32 {
    decode_pid(current_pid()).0
}

fn owners(pipe: &'static Pipe, end: u64) -> &'static OwnerSet {
    if end == END_READ {
        &pipe.read_owners
    } else {
        &pipe.write_owners
    }
}

/// Resolve a pipe fd to its entry and end, or `None` if it is not a live
/// descriptor of the calling process (stale, foreign, closed or not ours).
fn find(fd: u64) -> Option<(&'static Pipe, u64)> {
    find_for(caller_slot(), fd)
}

/// [`find`] for the process in `slot`.
fn find_for(slot: u32, fd: u64) -> Option<(&'static Pipe, u64)> {
    let body = fd.checked_sub(PIPE_FD_TAG)?;
    // Exactly `MAX_PIPES` entries × two ends: anything wider is not an fd this
    // module ever minted, no matter how the tag bits are set.
    if body >= (MAX_PIPES as u64) << 1 {
        return None;
    }
    let end = body & 1;
    let index = usize::try_from(body >> 1).ok()?;
    let pipe = PIPES.get(index)?;
    if pipe.used.load(Ordering::Relaxed) == 0 || !owners(pipe, end).holds(slot) {
        return None;
    }
    Some((pipe, end))
}

/// Live bytes in the ring. `head`/`tail` are monotonic byte counters; only
/// their low `PIPE_CAP` bits index the buffer, so the ring holds exactly
/// `PIPE_CAP` bytes and the full/empty states never alias.
fn ring_used(pipe: &Pipe) -> usize {
    pipe.tail
        .load(Ordering::Relaxed)
        .wrapping_sub(pipe.head.load(Ordering::Relaxed))
}

fn free_pipe(pipe: &Pipe) {
    pipe.used.store(0, Ordering::Relaxed);
}

/// `pipe_create(out: *mut u8, out_len: u64) -> 0`.
pub fn sys_pipe_create(out: u64, out_len: u64) -> i64 {
    if out_len != PIPE_FDS_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(out, PIPE_FDS_LEN) {
        return e;
    }
    let slot = caller_slot();
    let Some(index) = PIPES
        .iter()
        .position(|pipe| pipe.used.load(Ordering::Relaxed) == 0)
    else {
        return EPERM; // pipe table exhausted
    };
    let pipe = &PIPES[index];
    pipe.head.store(0, Ordering::Relaxed);
    pipe.tail.store(0, Ordering::Relaxed);
    pipe.read_owners.reset(slot);
    pipe.write_owners.reset(slot);
    pipe.used.store(1, Ordering::Relaxed);

    let read_fd = encode_fd(index, END_READ).to_le_bytes();
    let write_fd = encode_fd(index, END_WRITE).to_le_bytes();
    // SAFETY: `userptr::validate(out, 16)` proved the whole range lies in one
    // registered user VMA inside the user window. Single core with IF=0 in the
    // `int 0x80` gate, so CPL3 cannot run concurrently; no reference survives
    // this call.
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, PIPE_FDS_LEN) };
    dst[..8].copy_from_slice(&read_fd);
    dst[8..].copy_from_slice(&write_fd);
    0
}

/// Hand every pipe end `parent` owns to the freshly spawned `child` (S3
/// inheritance, see the module docs). Called from `spawn::commit_child` after
/// the PCB exists and before the child can run (it starts `Ready`).
///
/// The parent keeps its own handle; the child gets a second owner slot. An end
/// whose owner set is already full is skipped, so a grandchild inherits
/// nothing rather than stealing the slot from a live process.
pub fn inherit(parent: u32, child: u32) {
    let parent_slot = decode_pid(parent).0;
    let child_slot = decode_pid(child).0;
    if child_slot == parent_slot {
        return;
    }
    let given = table(parent_slot);
    for (index, pipe) in PIPES.iter().enumerate() {
        if pipe.used.load(Ordering::Relaxed) == 0 {
            continue;
        }
        for end in [END_READ, END_WRITE] {
            let came_by_map = given.is_some_and(|table| table.has(encode_fd(index, end)));
            if owners(pipe, end).contains(parent_slot) && !came_by_map {
                owners(pipe, end).add(child_slot);
            }
        }
    }
}

/// What a new process gets as 0, 1 and 2.
pub type Stdio = [Std; STDIO_COUNT];

fn table(slot: u32) -> Option<&'static StdTable> {
    slots::stdio(slot as usize)
}

/// Read the map of `spawn_stdio` and check it for the calling process, before
/// anything is made. `EINVAL`: not 24 bytes, or a value that is neither a
/// request nor an open pipe descriptor of the caller. `EPERM`: the wrong end.
/// `EBUSY`: that end already has its two owners.
#[inline(never)] // keep it out of the frame of `dispatch_spawn`
pub fn requested_stdio(map: u64, map_len: u64) -> Result<Stdio, i64> {
    if map_len != STDIO_MAP_LEN as u64 {
        return Err(EINVAL);
    }
    let bytes = userptr::validated_slice(map, STDIO_MAP_LEN)?;
    let own = table(caller_slot());
    let mut stdio = [Std::Closed; STDIO_COUNT];
    let values = bytes.as_chunks::<8>().0;
    for (place, (std, value)) in stdio.iter_mut().zip(values).enumerate() {
        let mine = own.map_or(Std::Console, |table| table.get(place));
        *std = Std::requested(u64::from_le_bytes(*value), mine).ok_or(EINVAL)?;
        if let Std::Pipe(fd) = *std {
            let (pipe, end) = find(fd).ok_or(EINVAL)?;
            if end != end_of(place) {
                return Err(EPERM);
            }
            if !owners(pipe, end).has_room() {
                return Err(EBUSY);
            }
        }
    }
    Ok(stdio)
}

/// The end that a standard descriptor uses.
fn end_of(place: usize) -> u64 {
    if place == 0 { END_READ } else { END_WRITE }
}

/// Make `child` an owner of the ends in `stdio`, and of nothing else. In the
/// place of [`inherit`], and like it before the child can run.
///
/// The disk may have let others run since [`requested_stdio`]. An end that the
/// parent lost meanwhile stays closed for the child.
pub fn give(parent: u32, child: u32, stdio: &Stdio) {
    let parent_slot = decode_pid(parent).0;
    let child_slot = decode_pid(child).0;
    let Some(table) = table(child_slot) else {
        return;
    };
    for (place, &std) in stdio.iter().enumerate() {
        let given = match std {
            Std::Pipe(fd) => find_for(parent_slot, fd).is_some_and(|(pipe, end)| {
                let owners = owners(pipe, end);
                owners.contains(child_slot) || owners.add(child_slot)
            }),
            _ => true,
        };
        table.set(place, if given { std } else { Std::Closed });
    }
}

/// `close`, `read` or `write` (11..=13) on 0, 1 or 2. `None`: it is the
/// console, whose calls are others.
fn standard_call(nr: u64, place: usize, buf: u64, len: u64) -> Option<i64> {
    let table = table(caller_slot())?;
    if nr == super::fs::NR_CLOSE {
        return match table.close(place) {
            Closing::Console => None,
            Closing::Stale => Some(EINVAL),
            Closing::Done => Some(0),
            Closing::Release(fd) => Some(sys_close(fd)),
        };
    }
    let reads = nr == super::fs::NR_READ;
    let ret = match table.get(place) {
        Std::Console => return None,
        Std::Closed => EINVAL,
        Std::Pipe(fd) if reads => sys_read(fd, buf, len),
        Std::Pipe(fd) => sys_write(fd, buf, len),
        Std::Null if reads != (end_of(place) == END_READ) => EPERM,
        Std::Null => null_call(reads, buf, len),
    };
    Some(ret)
}

/// The end of the input, or all of the output taken.
fn null_call(reads: bool, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if reads {
        return userptr::validate_write(buf, len as usize).map_or_else(|e| e, |()| 0);
    }
    userptr::validate_read(buf, len as usize).map_or_else(|e| e, |()| len as i64)
}

/// The console's `write` (0) and `read` (4) of a process that has something
/// else as `fd`. `None`: it has the console.
#[inline(never)] // keep it out of the frames of the console's calls
pub fn console_call(reads: bool, fd: u64, buf: u64, len: u64) -> Option<i64> {
    let nr = if reads {
        super::fs::NR_READ
    } else {
        super::fs::NR_WRITE
    };
    standard_call(nr, fd as usize, buf, len)
}

/// One chain arm for the S3 process/stdio family: `pipe_create` (60) and the
/// pipe-fd `close`/`read`/`write` (11..=13), also by the names 0, 1 and 2. `None` means "not a pipe", so the
/// next arm in `syscall.rs` (`fs`) sees every other descriptor unchanged.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_pipe(nr: u64, args: [u64; 6]) -> Option<i64> {
    if nr == NR_PIPE_CREATE {
        return Some(sys_pipe_create(args[0], args[1]));
    }
    let fd = args[0];
    if fd < STDIO_COUNT as u64
        && matches!(
            nr,
            super::fs::NR_CLOSE | super::fs::NR_READ | super::fs::NR_WRITE
        )
    {
        return standard_call(nr, fd as usize, args[1], args[2]);
    }
    if fd < PIPE_FD_TAG {
        return None;
    }
    let ret = match nr {
        super::fs::NR_CLOSE => sys_close(fd),
        super::fs::NR_READ => sys_read(fd, args[1], args[2]),
        super::fs::NR_WRITE => sys_write(fd, args[1], args[2]),
        _ => return None,
    };
    Some(ret)
}

fn sys_close(fd: u64) -> i64 {
    let Some((pipe, end)) = find(fd) else {
        return EINVAL;
    };
    owners(pipe, end).remove(caller_slot());
    if let Some(table) = table(caller_slot()) {
        table.forget(fd);
    }
    if pipe.read_owners.is_empty() && pipe.write_owners.is_empty() {
        free_pipe(pipe);
    }
    0
}

fn sys_read(fd: u64, buf: u64, len: u64) -> i64 {
    let Some((pipe, end)) = find(fd) else {
        return EINVAL;
    };
    if end != END_READ {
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
    let available = ring_used(pipe);
    if available == 0 {
        // EOF is legal only once every writer has closed; a live writer means
        // "try again", never a silent zero (that would truncate a pipeline).
        return if pipe.write_owners.is_empty() {
            0
        } else {
            EAGAIN
        };
    }
    let n = available.min(len as usize);
    // SAFETY: `userptr::validate(buf, len)` proved the whole destination range
    // is inside one registered user VMA; `n <= len`. Single core with IF=0 in
    // the syscall gate, so no CPL3 aliasing writer exists.
    let dst = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, n) };
    let mut head = pipe.head.load(Ordering::Relaxed);
    for byte in dst.iter_mut() {
        *byte = pipe.buf[head & (PIPE_CAP - 1)].load(Ordering::Relaxed);
        head = head.wrapping_add(1);
    }
    pipe.head.store(head, Ordering::Relaxed);
    n as i64
}

fn sys_write(fd: u64, buf: u64, len: u64) -> i64 {
    let Some((pipe, end)) = find(fd) else {
        return EINVAL;
    };
    if end != END_WRITE {
        return EPERM;
    }
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if len == 0 {
        return 0;
    }
    let src = match userptr::validated_slice(buf, len as usize) {
        Ok(src) => src,
        Err(e) => return e,
    };
    if pipe.read_owners.is_empty() {
        return EPERM; // no reader can ever drain it (no EPIPE in the ABI)
    }
    let used = ring_used(pipe);
    if used > PIPE_CAP {
        return EPERM; // impossible by construction; fail closed regardless
    }
    let free = PIPE_CAP - used;
    if free == 0 {
        return EAGAIN;
    }
    let n = free.min(src.len());
    let mut tail = pipe.tail.load(Ordering::Relaxed);
    for byte in &src[..n] {
        pipe.buf[tail & (PIPE_CAP - 1)].store(*byte, Ordering::Relaxed);
        tail = tail.wrapping_add(1);
    }
    pipe.tail.store(tail, Ordering::Relaxed);
    n as i64
}

/// Close every pipe end a terminated process still owns. Mirrors
/// `fs::release_pid`; called from `spawn::terminate` beside it. Removing a
/// dead PID's slot is what lets a reader see EOF when its child is killed.
pub fn release_pid(pid: u32) {
    let slot = decode_pid(pid).0;
    for pipe in PIPES.iter() {
        if pipe.used.load(Ordering::Relaxed) == 0 {
            continue;
        }
        pipe.read_owners.remove(slot);
        pipe.write_owners.remove(slot);
        if pipe.read_owners.is_empty() && pipe.write_owners.is_empty() {
            free_pipe(pipe);
        }
    }
}
