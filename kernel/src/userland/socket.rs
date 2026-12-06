//! Socket syscalls (ABI 67–72) — bind, listen, accept, send2, recv2, close2.
//!
//! **Scope for first slice:** ONE accepted connection per listen handle.
//! Free-pool/accept-handoff is a LATER increment.
//!
//! The fd/socket lifetime is integrated with F1-0 machinery — PCB recycling
//! reaps net handles on exit/kill. See `mm::teardown_pid` + `net::release_pid`
//! in the termination path.

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use super::net;
use super::process::{decode_pid, MAX_PROCS};
use super::sched::current_pid;
use super::syscall::{EINVAL, EPERM};
use super::userptr;

// --- Stable syscall numbers (mirrored in `userlib`) -----------------------
/// `SockBind(handle, ip, port) -> 0 | EAGAIN` (67).
pub const NR_SOCK_BIND: u64 = 67;
/// `SockListen(handle, backlog) -> 0` (68).
pub const NR_SOCK_LISTEN: u64 = 68;
/// `SockAccept(handle) -> fd` (69).
pub const NR_SOCK_ACCEPT: u64 = 69;
/// `SockSend2(fd, buf, len) -> bytes` (70) — server-mode send.
pub const NR_SOCK_SEND2: u64 = 70;
/// `SockRecv2(fd, buf, len) -> bytes | EAGAIN` (71) — server-mode recv.
pub const NR_SOCK_RECV2: u64 = 71;
/// `SockClose2(fd) -> 0` (72) — server-mode close.
pub const NR_SOCK_CLOSE2: u64 = 72;

// --- Per-PID socket handle table -----------------------------------------
const SOCK_TAG: u64 = 0x8002_0000;
const SOCK_HANDLES: usize = MAX_PROCS; // One per process for first slice

struct SocketEntry {
    used: AtomicU8,
    handle: AtomicU64,
}

impl SocketEntry {
    const fn new() -> Self {
        Self {
            used: AtomicU8::new(0),
            handle: AtomicU64::new(0),
        }
    }
}

static SOCK_TABLE: [SocketEntry; SOCK_HANDLES] = [const { SocketEntry::new() }; SOCK_HANDLES];

fn encode_socket(index: usize) -> i64 {
    (SOCK_TAG | index as u64) as i64
}

fn decode_socket(handle: i64, pid: u32) -> Option<usize> {
    let h = handle as u64;
    if h & SOCK_TAG == 0 {
        return None;
    }
    let index = (h & 0xFFFF_FFFF) as usize;
    if index >= SOCK_HANDLES {
        return None;
    }
    let entry = &SOCK_TABLE[index];
    if entry.used.load(Ordering::Relaxed) != 1 {
        return None;
    }
    // Verify PID ownership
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
    if entry.used.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        entry.handle.store(handle as u64, Ordering::Relaxed);
        Ok(slot)
    } else {
        Err(EPERM) // Already owned
    }
}

fn release_socket(index: usize) {
    if index < SOCK_HANDLES {
        SOCK_TABLE[index].used.store(0, Ordering::Relaxed);
    }
}

// --- Socket syscalls ------------------------------------------------------

#[allow(unused_variables)]
pub fn sys_bind(handle: i64, ip_ptr: u64, ip_len: u64, port_ptr: u64) -> i64 {
    // Validate user pointers
    if let Err(e) = userptr::validated_slice(ip_ptr, ip_len as usize) {
        return e;
    }
    if let Err(e) = userptr::validated_slice(port_ptr, 2) {
        return e;
    }
    
    let ip_bytes = unsafe { core::slice::from_raw_parts(ip_ptr as *const u8, ip_len as usize) };
    let port = u16::from_be_bytes([
        ip_bytes[0], ip_bytes[1],
        unsafe { core::ptr::read(port_ptr as *const u8) },
        unsafe { core::ptr::read(port_ptr.add(1) as *const u8) },
    ]);
    
    // Scope: ONE accepted connection per listen handle
    // For first slice, we use the existing netstack's listen_ssh pattern
    // This is a placeholder - actual implementation depends on netstack integration
    Err(EPERM)
}

pub fn sys_listen(handle: i64, backlog: u64) -> i64 {
    // Scope: ONE accepted connection per listen handle
    // For first slice, backlog is 1
    let _ = (handle, backlog);
    Err(EPERM)
}

pub fn sys_accept(handle: i64) -> i64 {
    let pid = current_pid();
    let index = match decode_socket(handle, pid) {
        Some(i) => i,
        None => return EINVAL,
    };
    
    // Scope: ONE accepted connection per listen handle
    // Return a new fd that can be used with send/recv/close
    // This is a placeholder for the actual accept implementation
    Err(EPERM)
}

pub fn sys_send(fd: i64, buf: u64, len: u64) -> i64 {
    // Validate user buffer
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    
    let pid = current_pid();
    let index = match decode_socket(fd, pid) {
        Some(i) => i,
        None => return EINVAL,
    };
    
    let _ = (buf, len);
    Err(EPERM)
}

pub fn sys_recv(fd: i64, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    
    let pid = current_pid();
    let index = match decode_socket(fd, pid) {
        Some(i) => i,
        None => return EINVAL,
    };
    
    let _ = (buf, len);
    Err(EPERM)
}

pub fn sys_close(fd: i64) -> i64 {
    let pid = current_pid();
    let index = match decode_socket(fd, pid) {
        Some(i) => i,
        None => return EINVAL,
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

/// Release socket handles owned by a dying process. Integrated with F1-0.
pub fn release_pid(pid: u32) {
    let slot = (pid & 0xFF) as usize;
    if slot < SOCK_HANDLES {
        let entry = &SOCK_TABLE[slot];
        if entry.used.load(Ordering::Relaxed) != 0 {
            entry.used.store(0, Ordering::Relaxed);
        }
    }
}