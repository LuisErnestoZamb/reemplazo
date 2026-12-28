//! Hito 6 — bounded, per-process IPC (syscalls 25..=27).
//!
//! The kernel keeps ownership of the channel storage: every process gets one
//! fixed-size inbox with its PCB, so there is no dynamic queue and no pointer the
//! user can forge into kernel memory. A process never sees a table index — it
//! sends to an **opaque handle** derived from the target pid
//! ([`handle`]) and can only receive from its own inbox.
//!
//! `IpcSend` copies at most [`IPC_CAP`] bytes into the target inbox (a full
//! inbox is refused, never truncated). `IpcRecv` drains the caller's own
//! inbox into a `userptr`-validated buffer. `IpcClose` clears the caller's
//! inbox. Every path is fail-closed: bad handle, bad user buffer, unknown
//! process and over-capacity all return an errno.
//!
//! The channel table is atomics-only, like `vfs.rs`: single-core, `int 0x80`
//! runs with IF=0, and no other agent observes a channel mid-syscall. The
//! one raw write into user memory lives in the tiny [`userbuf`] submodule,
//! which is the only opt-in to unsafe here; all channel logic is unsafe-free.

// `deny` (not `forbid`) at module level so the tiny validated user-buffer
// writer below can opt in to the one raw copy with a documented SAFETY note;
// every other line in this file is unsafe-free.
#![deny(unsafe_code)]

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};

use super::driver_work;
use super::process::{MAX_PROCS, PID_GENERATION_MAX, PID_SLOT_BITS, decode_pid, encode_pid};
use super::sched;
use super::sched::current_pid;
use super::slots;
use super::syscall::{EINVAL, EPERM};
use super::userptr;

// --- Stable syscall numbers (mirrored in `user/git`'s private ABI) --------
/// `IpcSend(handle: u64, buf: *const u8, len: u64) -> i64`
pub const NR_IPC_SEND: u64 = 25;
/// `IpcRecv(buf: *mut u8, len: u64) -> i64`
pub const NR_IPC_RECV: u64 = 26;
/// `IpcClose() -> i64`
pub const NR_IPC_CLOSE: u64 = 27;

/// Hard cap per inbox.
pub const IPC_CAP: usize = 4 * 1024;
/// Chunk used when copying into atomic bytes: keeps the kernel stack small.
const COPY_CHUNK: usize = 64;
/// Tag that makes a handle unmistakably an IPC handle (console fds start at
/// 0, volume fds at `0x4000_0000`, so no other subsystem can alias one).
pub(super) const IPC_TAG: u64 = 0x5000_0000;
/// The bits of a handle that hold the slot; the tag has the rest of the low 32.
const SLOT_MASK: u64 = 0xFF;
const _: () = assert!(SLOT_MASK == (1 << PID_SLOT_BITS) - 1 && IPC_TAG & SLOT_MASK == 0);
const _: () = assert!(MAX_PROCS as u64 - 1 <= SLOT_MASK);

/// One inbox. `open == 0` means "no such channel": every operation on it
/// fails, and a closed inbox can never be reopened by user code (the only
/// writer of `open` on the close path is this module).
///
/// `owner_generation` records which PID generation owns the open inbox. It
/// prevents a stale handle (same slot, older generation) from aliasing a
/// recycled slot's inbox after the original process exited.
///
/// It is part of its process's block (`slots.rs`), whose zeros close it.
pub(super) struct Inbox {
    open: AtomicU8,
    owner_generation: AtomicU32,
    len: AtomicUsize,
    data: [AtomicU8; IPC_CAP],
}

/// Opaque handle for `pid`. Encodes the slot *and* the PID generation so a
/// stale handle cannot alias a recycled slot (same class of bug fixed by the
/// generation-checked PID/surface/window tables).
///
/// Layout (u64): bits [63:32] = generation, bits [31:8] = IPC_TAG,
/// bits [7:0] = slot. The tag in the low 32 bits keeps the handle
/// unmistakably IPC-owned; the generation in the high 32 bits makes the
/// handle specific to one PID lifetime. A PID keeps only 24 generation bits, so
/// bits [63:56] are always zero and [`decode`] refuses a handle that sets them.
#[inline]
pub fn handle(pid: u32) -> u64 {
    let (slot_decoded, generation) = decode_pid(pid);
    IPC_TAG | (u64::from(generation) << 32) | u64::from(slot_decoded)
}

/// Decode an opaque IPC handle into `(slot, generation)`.
///
/// Rejects: missing tag, slot 0 (PID0 never owns an inbox), out-of-range
/// slot, and a generation above [`PID_GENERATION_MAX`]. `encode_pid` masks the
/// generation, so a wider one would pass the liveness check of the PID it masks
/// to and then be stored as an owner that no real handle matches: real senders
/// are refused until the target next receives, which empties the inbox. Whether the generation is the current
/// one is not checked here; callers verify it against the live inbox owner /
/// live PID.
fn decode(handle: u64) -> Option<(usize, u32)> {
    if handle & 0xFFFF_FF00 != IPC_TAG {
        return None;
    }
    let slot = (handle & SLOT_MASK) as usize;
    let generation = (handle >> 32) as u32;
    if slot == 0 || slot >= MAX_PROCS || generation > PID_GENERATION_MAX {
        return None;
    }
    Some((slot, generation))
}

/// Open the current process's inbox the first time it needs one. PID0 (the
/// ring-0 idle context) never owns an inbox.
///
/// Records the current PID generation so a stale handle from a previous
/// lifetime of this slot cannot observe or mutate the new inbox.
fn open_current() -> Option<&'static Inbox> {
    let (slot_decoded, generation) = decode_pid(current_pid());
    let slot = usize::try_from(slot_decoded).ok()?;
    let box_ = slots::inbox(slot)?;
    // A recycled slot may carry a closed inbox from a previous generation.
    // Reset ownership/length when opening for a (possibly new) generation.
    if box_.open.load(Ordering::Relaxed) == 0
        || box_.owner_generation.load(Ordering::Relaxed) != generation
    {
        box_.len.store(0, Ordering::Relaxed);
        box_.owner_generation.store(generation, Ordering::Relaxed);
        box_.open.store(1, Ordering::Release);
    }
    Some(box_)
}

fn sys_send(target: u64, buf: u64, len: u64) -> i64 {
    let Some((slot, generation)) = decode(target) else {
        return EPERM;
    };
    // Before anything is read or opened, and also while the target still loads.
    if !driver_work::may_send(current_pid(), encode_pid(slot as u32, generation)) {
        return EPERM;
    }
    if len > IPC_CAP as u64 {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(buf, len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    // The first message opens the target's inbox: a child normally sends
    // before its parent has had a chance to call IpcRecv. Only a close (or a
    // forged/invalid handle) ever makes a channel unusable.
    //
    // Generation check: a stale handle (same slot, old generation) must not
    // open or write a recycled slot's inbox. When opening a closed inbox we
    // require the target PID to be live *with this generation*; when the inbox
    // is already open we require the recorded owner generation to match.
    let box_ = match slots::inbox(slot) {
        Some(b) if b.open.load(Ordering::Relaxed) == 0 => {
            let pid = encode_pid(slot as u32, generation);
            if !sched::process_is_live(pid) {
                return EPERM;
            }
            b.len.store(0, Ordering::Relaxed);
            b.owner_generation.store(generation, Ordering::Relaxed);
            b.open.store(1, Ordering::Release);
            b
        }
        Some(b) => {
            if b.owner_generation.load(Ordering::Relaxed) != generation {
                return EPERM;
            }
            b
        }
        None => return EPERM,
    };
    let used = box_.len.load(Ordering::Relaxed).min(IPC_CAP);
    if used.saturating_add(bytes.len()) > IPC_CAP {
        return EPERM; // bounded: full inbox is refused, never truncated
    }
    let mut at = 0usize;
    while at < bytes.len() {
        let n = (bytes.len() - at).min(COPY_CHUNK);
        let mut chunk = [0u8; COPY_CHUNK];
        chunk[..n].copy_from_slice(&bytes[at..at + n]);
        for (i, byte) in chunk[..n].iter().enumerate() {
            box_.data[used + at + i].store(*byte, Ordering::Relaxed);
        }
        at += n;
    }
    // Publish the new length only after every byte is in place so a reader on
    // the same core can never observe a half-written message.
    box_.len.store(used + bytes.len(), Ordering::Release);
    sched::wake(encode_pid(slot as u32, generation));
    bytes.len() as i64
}

fn sys_recv(buf: u64, len: u64) -> i64 {
    if len > IPC_CAP as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }
    let Some(box_) = open_current() else {
        return EPERM;
    };
    let used = box_.len.load(Ordering::Acquire).min(IPC_CAP);
    let n = (len as usize).min(used);
    if n == 0 {
        return 0;
    }
    let mut staged = [0u8; COPY_CHUNK];
    let mut at = 0usize;
    while at < n {
        let count = (n - at).min(COPY_CHUNK);
        for (i, byte) in staged[..count].iter_mut().enumerate() {
            *byte = box_.data[at + i].load(Ordering::Relaxed);
        }
        // SAFETY (in `userbuf`): `userptr::validate` proved `buf..buf+len`
        // lies wholly inside one registered VMA of the current process;
        // `at + count <= n <= len`; single-core, IF=0 dispatch means no
        // concurrent writer. The slice is dropped before this call returns.
        userbuf::write(buf + at as u64, &staged[..count]);
        at += count;
    }
    // Consume the message: shift the unread tail down and shrink the length.
    let mut i = n;
    while i < used {
        box_.data[i - n].store(box_.data[i].load(Ordering::Relaxed), Ordering::Relaxed);
        i += 1;
    }
    box_.len.store(used - n, Ordering::Release);
    n as i64
}

fn sys_close() -> i64 {
    let Some(box_) = open_current() else {
        return EPERM;
    };
    box_.len.store(0, Ordering::Release);
    box_.open.store(0, Ordering::Release);
    0
}

/// Dispatch the three IPC syscall numbers. `None` means "not mine".
pub fn dispatch_ipc(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_IPC_SEND => sys_send(args[0], args[1], args[2]),
        NR_IPC_RECV => sys_recv(args[0], args[1]),
        NR_IPC_CLOSE => sys_close(),
        _ => return None,
    };
    Some(ret)
}

/// Close and drain a terminated process's inbox. Receives are non-blocking,
/// so no blocked receiver needs to be woken. PID0 never owns an inbox.
/// Uses slot-based indexing (decoded from PID) to match entries created
/// during handle() and open_current().
pub fn release_pid(pid: u32) {
    let (slot_decoded, generation) = decode_pid(pid);
    if slot_decoded == 0 {
        return;
    }
    let slot = match usize::try_from(slot_decoded) {
        Ok(s) => s,
        Err(_) => return,
    };
    if let Some(box_) = slots::inbox(slot) {
        // Only clear if this inbox belongs to the terminating generation.
        // A stale release must not clobber a recycled slot's live inbox.
        let open = box_.open.load(Ordering::Acquire);
        let owner = box_.owner_generation.load(Ordering::Relaxed);
        if open == 0 || owner == generation {
            box_.len.store(0, Ordering::Release);
            box_.owner_generation.store(0, Ordering::Relaxed);
            box_.open.store(0, Ordering::Release);
        }
    }
}

/// The single piece of unsafe in this file: a validated write into user
/// memory. Kept in its own scope so `forbid(unsafe_code)` still covers the
/// channel logic above.
mod userbuf {
    #[allow(unsafe_code)]
    pub fn write(ptr: u64, src: &[u8]) {
        // SAFETY: the caller proved the whole `ptr..ptr+src.len()` range is
        // inside one registered user VMA via `userptr::validate`, the process
        // cannot run concurrently (single core, IF=0 in the int 0x80 gate),
        // and `src` is a private stack buffer that cannot alias user memory.
        unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), ptr as *mut u8, src.len()) };
    }
}
