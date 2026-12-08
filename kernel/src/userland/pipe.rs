//! Anonymous pipes (D-15 syscall **60**, `pipe_create`) — the `std::process`
//! stdio-piping primitive (`docs/std-port-plan.md` §S3).
//!
//! **Additive by design**, exactly like `fs.rs`: the module owns its own
//! bounded table and exposes two entry points, so the concurrent in-flight
//! edits to `syscall.rs` are never touched.
//!
//! * [`sys_pipe_create`] is called from `spawn::dispatch_spawn`'s match.
//! * [`dispatch_fd`] is called from the top of `fs::dispatch_fs`, because it
//!   must see `close`/`read`/`write` (11..=13) **before** the volume table:
//!   those numbers are shared, and `fs` owns them only for its own fds.
//!
//! The split is a concurrency accommodation, not a design preference. Once
//! `syscall.rs` is free, both calls collapse into one
//! `pipe::dispatch_pipe(n, args)` arm placed **before** `fs` in the chain.
//!
//! # Contract
//!
//! `pipe_create(out: *mut u8, out_len: u64) -> 0` writes two little-endian
//! `u64` fds — **read end first, write end second** — into a 16-byte buffer.
//! The fds carry `PIPE_FD_TAG`, so they can never alias a console fd (`0..=2`)
//! or a volume fd (`0x4000_0000 | index`). Both ends belong to the creating
//! process; no child inherits them yet (`spawn_path` carries no fd map).
//!
//! | operation | empty/full ring | peer closed |
//! |---|---|---|
//! | `read` | `EAGAIN` while a writer is open; `0` (EOF) once every writer closed | — |
//! | `write` | `EAGAIN` when no byte fits; short counts are legal | `EPERM` (the ABI has no `EPIPE`) |
//! | `close` | — | double close is `EINVAL` |
//!
//! # Bounds and fail-closed rules
//!
//! * `MAX_PIPES` (8) entries × `PIPE_CAP` (4 KiB) = 32 KiB of static BSS. The
//!   plan is silent on the size; 4 KiB matches the page size and is the
//!   smallest bound that keeps a `printf`-sized burst from returning `EAGAIN`
//!   every other write.
//! * Every descriptor is owner-checked against the caller's PID slot, like
//!   `fs.rs`; a foreign or stale fd is `EINVAL`.
//! * `release_pid` closes a terminated process's ends; without it a recycled
//!   PID slot could inherit a stale pipe.
//! * No heap, no `unwrap`, no panicking arithmetic; every loop is bounded by
//!   `PIPE_CAP` or `MAX_PIPES`.

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};

use super::process::decode_pid;
use super::sched::current_pid;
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

/// Pipe fds are tagged so they can never be mistaken for a console fd or a
/// volume fd (`fs::FD_TAG` is `0x4000_0000`).
const PIPE_FD_TAG: u64 = 0x8000_0000;
const END_READ: u64 = 0;
const END_WRITE: u64 = 1;

struct Pipe {
    used: AtomicU8,
    /// PID *slot* (not the generation-encoded pid), matching `fs.rs`'s
    /// ownership check.
    pid_slot: AtomicU32,
    read_open: AtomicU8,
    write_open: AtomicU8,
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
            pid_slot: AtomicU32::new(u32::MAX),
            read_open: AtomicU8::new(0),
            write_open: AtomicU8::new(0),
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

/// Resolve a pipe fd to its entry and end, or `None` if it is not a live
/// descriptor of the calling process (stale, foreign, closed or not ours).
fn find(fd: u64) -> Option<(&'static Pipe, u64)> {
    let body = fd.checked_sub(PIPE_FD_TAG)?;
    // Exactly `MAX_PIPES` entries × two ends: anything wider is not an fd this
    // module ever minted, no matter how the tag bits are set.
    if body >= (MAX_PIPES as u64) << 1 {
        return None;
    }
    let end = body & 1;
    let index = usize::try_from(body >> 1).ok()?;
    let pipe = PIPES.get(index)?;
    let open = if end == END_READ {
        pipe.read_open.load(Ordering::Relaxed)
    } else {
        pipe.write_open.load(Ordering::Relaxed)
    };
    if pipe.used.load(Ordering::Relaxed) == 0
        || open == 0
        || pipe.pid_slot.load(Ordering::Relaxed) != caller_slot()
    {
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
    pipe.pid_slot.store(slot, Ordering::Relaxed);
    pipe.read_open.store(1, Ordering::Relaxed);
    pipe.write_open.store(1, Ordering::Relaxed);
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

/// Claim `close`/`read`/`write` when `args[0]` is a pipe fd. `None` means
/// "not a pipe", so `fs::dispatch_fs` keeps its normal path unchanged.
pub fn dispatch_fd(nr: u64, args: [u64; 6]) -> Option<i64> {
    let fd = args[0];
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
    let flag = if end == END_READ {
        &pipe.read_open
    } else {
        &pipe.write_open
    };
    flag.store(0, Ordering::Relaxed);
    if pipe.read_open.load(Ordering::Relaxed) == 0 && pipe.write_open.load(Ordering::Relaxed) == 0 {
        pipe.used.store(0, Ordering::Relaxed);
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
        return if pipe.write_open.load(Ordering::Relaxed) == 0 {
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
    if pipe.read_open.load(Ordering::Relaxed) == 0 {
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
/// `fs::release_pid`; called from `spawn::terminate` beside it.
pub fn release_pid(pid: u32) {
    let slot = decode_pid(pid).0;
    for pipe in PIPES.iter() {
        if pipe.used.load(Ordering::Relaxed) == 0 || pipe.pid_slot.load(Ordering::Relaxed) != slot {
            continue;
        }
        pipe.read_open.store(0, Ordering::Relaxed);
        pipe.write_open.store(0, Ordering::Relaxed);
        pipe.used.store(0, Ordering::Relaxed);
    }
}
