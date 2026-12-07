//! Socket syscalls (ABI 67–72) — bind, listen, accept, send2, recv2, close2.
//!
//! **Scope for first slice:** ONE accepted connection per listen handle.
//! Free-pool/accept-handoff is a LATER increment.
//!
//! Every call validates in the same order: the opaque handle (tag, canonical
//! bit layout, generation and owning PID slot) → the user pointers → the
//! operation. Bind/listen/accept/send2/recv2 are fail-closed stubs that return
//! `EPERM` after those checks; `close2` is the one operation that completes:
//! it releases an owned handle and returns `0`.
//!
//! The fd/socket lifetime is integrated with F1-0 machinery: [`release_pid`]
//! runs in `spawn::terminate`'s reap chain, and every release retires the
//! slot's generation so a closed numeric handle can never name its
//! replacement (the `net.rs` F3 lesson).

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use super::process::MAX_PROCS;
use super::sched::current_pid;
use super::syscall::{
    EINVAL, EPERM, NR_SOCK_ACCEPT, NR_SOCK_BIND, NR_SOCK_CLOSE2, NR_SOCK_LISTEN, NR_SOCK_RECV2,
    NR_SOCK_SEND2,
};
use super::userptr;

// --- Per-PID socket handle table -----------------------------------------
/// Tag bits 31 and 17 mark a socket handle (distinct from the fs and net tags).
const SOCK_TAG: u64 = 0x8002_0000;
/// The index occupies the low bits only; 16 is far above `MAX_PROCS = 8` and
/// stays clear of the tag's lowest bit (17).
const SOCK_INDEX_BITS: u32 = 16;
const SOCK_INDEX_MASK: u64 = (1u64 << SOCK_INDEX_BITS) - 1;
const SOCK_HANDLES: usize = MAX_PROCS; // One per process for first slice

struct SocketEntry {
    used: AtomicU8,
    handle: AtomicU64,
    /// Bumped on every release; carried in bits 32.. of the opaque handle.
    generation: AtomicU32,
}

impl SocketEntry {
    const fn new() -> Self {
        Self {
            used: AtomicU8::new(0),
            handle: AtomicU64::new(0),
            generation: AtomicU32::new(0),
        }
    }
}

static SOCK_TABLE: [SocketEntry; SOCK_HANDLES] = [const { SocketEntry::new() }; SOCK_HANDLES];

/// Keep the tag and the low index bits; bits 32.. carry the generation, so a
/// retired handle cannot name the slot's next owner.
fn encode_socket(index: usize, generation: u32) -> i64 {
    (SOCK_TAG | ((generation as u64) << 32) | (index as u64 & SOCK_INDEX_MASK)) as i64
}

/// Split a handle into `(index, generation)` only when its bit layout is
/// exactly canonical: the full tag, an in-table index, and no bit outside the
/// tag/index/generation fields. A hostile fd is refused here (`None`) instead
/// of being turned into a wild index by a broad mask.
const fn split_handle(h: u64) -> Option<(usize, u32)> {
    if h & SOCK_TAG != SOCK_TAG {
        return None;
    }
    let index = (h & SOCK_INDEX_MASK) as usize;
    let generation = (h >> 32) as u32;
    if index >= SOCK_HANDLES {
        return None;
    }
    // Reassembling the fields must reproduce the handle exactly; any stray
    // bit (bit 16, or one tag bit without the other) is a forgery.
    if h != (SOCK_TAG | ((generation as u64) << 32) | index as u64) {
        return None;
    }
    Some((index, generation))
}

// The kernel is never host-tested (D-11), so the decode proof is also a
// compile-time test: the compiler evaluates these assertions on every
// `cargo xtask check` cross-build. The `#[cfg(test)]` tests at the bottom of
// this file are the executable version, runnable only through a host harness
// that `#[path]`-includes this file (the `xtask/tests/elf_hostile.rs` pattern).
const _: () = {
    // The module's own encoding round-trips to its fields.
    assert!(matches!(
        split_handle(SOCK_TAG | (7u64 << 32) | 3),
        Some((3, 7))
    ));
    // The old bug: the whole low word was the index, so the tag bits became
    // index 0x2_0000. The canonical split reads index 0.
    assert!(matches!(split_handle(SOCK_TAG), Some((0, 0))));
    // Bits outside the fields are refused, never decoded.
    assert!(split_handle(SOCK_TAG | (1u64 << 16)).is_none());
    assert!(split_handle(0x8000_0000).is_none());
    assert!(split_handle(3).is_none());
    // A wild index is out of table bounds.
    assert!(split_handle(SOCK_TAG | SOCK_HANDLES as u64).is_none());
    // A negative fd is all ones and must never decode.
    assert!(split_handle(u64::MAX).is_none());
};

fn decode_socket(handle: i64, pid: u32) -> Option<usize> {
    let (index, generation) = split_handle(handle as u64)?;
    let entry = &SOCK_TABLE[index];
    if entry.used.load(Ordering::Relaxed) != 1
        || entry.generation.load(Ordering::Relaxed) != generation
    {
        return None;
    }
    // One slot per process in the first slice: the index is the PID's slot.
    let slot = (pid & 0xFF) as usize;
    if index != slot {
        return None;
    }
    Some(index)
}

fn claim_socket(handle: i64) -> Result<usize, i64> {
    let pid = current_pid();
    let slot = (pid & 0xFF) as usize;
    if slot == 0 {
        return Err(EPERM);
    }
    let entry = &SOCK_TABLE[slot];
    if entry
        .used
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        entry.handle.store(handle as u64, Ordering::Relaxed);
        Ok(slot)
    } else {
        Err(EPERM) // Already owned
    }
}

/// Retire one slot: clear ownership and bump the generation so the handle
/// just closed can never decode again.
fn release_socket(index: usize) {
    if index < SOCK_HANDLES {
        let entry = &SOCK_TABLE[index];
        entry.used.store(0, Ordering::Relaxed);
        entry.generation.fetch_add(1, Ordering::Relaxed);
    }
}

// --- Socket syscalls ------------------------------------------------------

/// `sock_bind(handle, ip, ip_len, port)` (67). Fail-closed stub: the handle
/// and both buffers are proved first, then the operation is refused.
pub fn sys_bind(handle: i64, ip_ptr: u64, ip_len: u64, port_ptr: u64) -> i64 {
    if decode_socket(handle, current_pid()).is_none() {
        return EPERM;
    }
    if ip_len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validated_slice(ip_ptr, ip_len as usize) {
        return e;
    }
    if let Err(e) = userptr::validated_slice(port_ptr, 2) {
        return e;
    }
    // Scope: ONE accepted connection per listen handle; the netstack binding
    // is the later increment.
    EPERM
}

/// `sock_listen(handle, backlog)` (68). Fail-closed stub after the handle proof.
pub fn sys_listen(handle: i64, backlog: u64) -> i64 {
    let _ = backlog; // first slice: backlog is always 1
    if decode_socket(handle, current_pid()).is_none() {
        return EPERM;
    }
    EPERM
}

/// `sock_accept(handle)` (69). Fail-closed stub after the handle proof.
pub fn sys_accept(handle: i64) -> i64 {
    if decode_socket(handle, current_pid()).is_none() {
        return EPERM;
    }
    EPERM
}

/// `sock_send2(fd, buf, len)` (70). Fail-closed stub: handle → buffer → EPERM.
pub fn sys_send(fd: i64, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if decode_socket(fd, current_pid()).is_none() {
        return EPERM;
    }
    if let Err(e) = userptr::validated_slice(buf, len as usize) {
        return e;
    }
    EPERM
}

/// `sock_recv2(fd, buf, len)` (71). Fail-closed stub: handle → writable
/// buffer → EPERM.
pub fn sys_recv(fd: i64, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if decode_socket(fd, current_pid()).is_none() {
        return EPERM;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }
    EPERM
}

/// `sock_close2(fd)` (72) — the one operation that completes: release an
/// owned handle. A handle that is not live for this process is `EINVAL`.
pub fn sys_close(fd: i64) -> i64 {
    let Some(index) = decode_socket(fd, current_pid()) else {
        return EINVAL;
    };
    release_socket(index);
    0
}

/// Dispatch one socket syscall. `None` means "not mine".
pub fn dispatch_socket(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_SOCK_BIND => sys_bind(args[0] as i64, args[1], args[2], args[3]),
        NR_SOCK_LISTEN => sys_listen(args[0] as i64, args[1]),
        NR_SOCK_ACCEPT => sys_accept(args[0] as i64),
        NR_SOCK_SEND2 => sys_send(args[0] as i64, args[1], args[2]),
        NR_SOCK_RECV2 => sys_recv(args[0] as i64, args[1], args[2]),
        NR_SOCK_CLOSE2 => sys_close(args[0] as i64),
        _ => return None,
    };
    Some(ret)
}

/// Release the socket handle a dying process owns. Called from
/// `spawn::terminate`'s reap chain (F1-0), like `net::release_pid`.
pub fn release_pid(pid: u32) {
    let slot = (pid & 0xFF) as usize;
    if slot < SOCK_HANDLES && SOCK_TABLE[slot].used.load(Ordering::Relaxed) != 0 {
        release_socket(slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tag bits are not index bits: the old `& 0xFFFF_FFFF` mask read
    /// `SOCK_TAG` as index `0x2_0000`; the canonical split reads index `0`.
    #[test]
    fn tag_bits_never_become_index_bits() {
        assert_eq!(split_handle(SOCK_TAG), Some((0, 0)));
        assert_eq!(split_handle(SOCK_TAG | (1 << 16)), None);
        assert_eq!(split_handle(0x8000_0000), None);
        assert_eq!(split_handle(u64::MAX), None);
    }

    /// A handle decodes only for its owning PID slot and only while its
    /// generation is live; release retires it for good.
    #[test]
    fn decode_checks_generation_and_owner() {
        let fd = encode_socket(3, 9);
        SOCK_TABLE[3].used.store(1, Ordering::Relaxed);
        SOCK_TABLE[3].generation.store(9, Ordering::Relaxed);
        assert_eq!(decode_socket(fd, 3), Some(3));
        assert_eq!(decode_socket(fd, 4), None); // foreign PID slot
        assert_eq!(decode_socket(encode_socket(3, 8), 3), None); // stale generation
        release_socket(3);
        assert_eq!(decode_socket(fd, 3), None); // retired
        assert_eq!(SOCK_TABLE[3].generation.load(Ordering::Relaxed), 10);
    }

    /// A hostile fd is refused before it can name any table slot: `EPERM`
    /// from the stubs, `EINVAL` from `close2` (which owns no handle).
    #[test]
    fn hostile_fd_is_refused() {
        let forged = (SOCK_TAG | (1 << 16) | 1) as i64;
        assert_eq!(sys_send(forged, 0, 0), EPERM);
        assert_eq!(sys_recv(forged, 0, 0), EPERM);
        assert_eq!(sys_bind(forged, 0, 0, 0), EPERM);
        assert_eq!(sys_listen(forged, 1), EPERM);
        assert_eq!(sys_accept(forged), EPERM);
        assert_eq!(sys_close(forged), EINVAL);
    }

    /// `release_pid` retires the dying process's handle (the spawn wiring).
    #[test]
    fn release_pid_retires_the_handle() {
        let fd = encode_socket(5, 2);
        SOCK_TABLE[5].used.store(1, Ordering::Relaxed);
        SOCK_TABLE[5].generation.store(2, Ordering::Relaxed);
        assert_eq!(decode_socket(fd, 5), Some(5));
        release_pid(5);
        assert_eq!(decode_socket(fd, 5), None);
    }
}
