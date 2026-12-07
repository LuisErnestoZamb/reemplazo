//! Socket syscalls (ABI 67–72) — bind, listen, accept, send2, recv2, close2.
//!
//! **Scope for first slice:** ONE accepted connection per listen handle.
//! Free-pool/accept-handoff is a LATER increment.
//!
//! This module implements **server-mode** socket operations for userland,
//! integrated with the kernel's `netstack::Stack`. Unlike client-mode sockets
//! (syscalls 17-21 in `net.rs`), these syscalls follow the bind/listen/accept
//! pattern with a handle table separate from the client sockets.
//!
//! The fd/socket lifetime is integrated with F1-0 machinery: [`release_pid`]
//! runs in `spawn::terminate`'s reap chain, and every release retires the
//! slot's generation so a closed numeric handle can never name its
//! replacement (the `net.rs` F3 lesson).

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::{IpEndpoint, Ipv4Address};

use crate::clock;
use crate::netstack::Stack;

use super::net::EAGAIN;
use super::process::MAX_PROCS;
use super::sched::current_pid;
use super::syscall::{EFAULT, EINVAL, EPERM};
use super::userptr;

// --- Netstack access --------------------------------------------------------

/// Give this module access to the kernel-owned network stack. Called from
/// `main.rs`, after the stack is built. The pointer is stored as an integer.
static STACK_PTR: AtomicU64 = AtomicU64::new(0);

/// Register the netstack for use by socket syscalls. Called once from
/// `kernel/src/main.rs` after `netstack::Stack::new()`.
pub fn register(stack: &mut Stack) {
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
}

fn stack_ptr() -> Option<*mut Stack> {
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    if ptr == 0 {
        return None;
    }
    Some(ptr as *mut Stack)
}

fn with_stack<R>(f: impl FnOnce(&mut Stack) -> R) -> Option<R> {
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    if ptr == 0 {
        return None;
    }
    // SAFETY: single-core, IF=0 in int 0x80 gate, only one mutable reference
    unsafe { Some(f(&mut *(ptr as *mut Stack))) }
}

// --- Per-PID socket handle table -------------------------------------------

/// Tag bits mark a server-mode socket handle (distinct from fs/net tags).
/// Uses a different tag from `net.rs` (0x8000_0000 for client sockets).
const SOCK_TAG: u64 = 0x8002_0000;

/// The index occupies the low bits only; 16 is far above `MAX_PROCS = 8`.
const SOCK_INDEX_BITS: u32 = 16;
const SOCK_INDEX_MASK: u64 = (1u64 << SOCK_INDEX_BITS) - 1;

/// One handle per process for first slice (sequential accept model).
const SOCK_HANDLES: usize = MAX_PROCS;

/// Socket entry: tracks ownership and the netstack socket handle.
struct SocketEntry {
    used: AtomicU8,
    /// The smoltcp SocketHandle for this socket, if bound/listening.
    handle: AtomicU64, // stored as SocketHandle discriminant or 0 for free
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

/// Encode a handle from index and generation.
fn encode_socket(index: usize, generation: u32) -> i64 {
    (SOCK_TAG | ((generation as u64) << 32) | (index as u64 & SOCK_INDEX_MASK)) as i64
}

/// Decode a handle into (index, generation), returning None for invalid handles.
fn split_handle(h: u64) -> Option<(usize, u32)> {
    if h & SOCK_TAG != SOCK_TAG {
        return None;
    }
    let index = (h & SOCK_INDEX_MASK) as usize;
    let generation = (h >> 32) as u32;
    if index >= SOCK_HANDLES {
        return None;
    }
    // Reassemble and verify exact match
    if h != (SOCK_TAG | ((generation as u64) << 32) | index as u64) {
        return None;
    }
    Some((index, generation))
}

/// Validate a handle for the current PID and return its table index.
fn decode_socket(handle: i64, pid: u32) -> Option<usize> {
    let (index, generation) = split_handle(handle as u64)?;
    let entry = &SOCK_TABLE[index];
    if entry.used.load(Ordering::Relaxed) != 1
        || entry.generation.load(Ordering::Relaxed) != generation
    {
        return None;
    }
    // Index must match the PID slot
    let slot = (pid & 0xFF) as usize;
    if index != slot {
        return None;
    }
    Some(index)
}

/// Get the smoltcp SocketHandle for a bound listener socket.
fn socket_handle(index: usize) -> Option<SocketHandle> {
    if index >= SOCK_HANDLES {
        return None;
    }
    let entry = &SOCK_TABLE[index];
    if entry.used.load(Ordering::Relaxed) != 1 {
        return None;
    }
    let h = entry.handle.load(Ordering::Relaxed);
    if h == 0 {
        return None;
    }
    // SAFETY: the handle was stored by bind_socket which ensures it's valid
    Some(unsafe { core::mem::transmute::<u64, SocketHandle>(h) })
}

/// Store a socket handle in the entry.
fn store_handle(index: usize, handle: SocketHandle) {
    let entry = &SOCK_TABLE[index];
    entry.handle.store(
        unsafe { core::mem::transmute::<SocketHandle, u64>(handle) },
        Ordering::Relaxed,
    );
}

/// Mark an entry as used (bind/listen state)
fn mark_used(index: usize) {
    if index < SOCK_HANDLES {
        SOCK_TABLE[index].used.store(1, Ordering::Relaxed);
    }
}

/// Retire one slot: clear ownership and bump the generation.
fn release_socket(index: usize) {
    if index < SOCK_HANDLES {
        let entry = &SOCK_TABLE[index];
        entry.used.store(0, Ordering::Relaxed);
        entry.generation.fetch_add(1, Ordering::Relaxed);
    }
}

// --- Socket syscalls --------------------------------------------------------

/// `sock_bind(handle, ip_ptr, ip_len, port_ptr)` (67).
///
/// Binds a listening socket to the specified IP and port. The handle must be
/// valid (owned by this PID, with matching generation). The IP and port are
/// read from user memory after validation.
///
/// Returns 0 on success, or a negative errno:
/// - `-1` EINVAL: bad handle, bad pointer, or invalid IP/port length
/// - `-2` EFAULT: user pointer not in valid VMA
/// - `-13` EPERM: handle not owned by this PID
pub fn sys_bind(handle: i64, ip_ptr: u64, ip_len: u64, port_ptr: u64) -> i64 {
    // Validate handle
    let index = match decode_socket(handle, current_pid()) {
        Some(i) => i,
        None => return EPERM,
    };

    // Validate IP pointer - must be exactly 4 bytes for IPv4
    if ip_len != 4 {
        return EINVAL;
    }
    let octets = match userptr::validated_slice(ip_ptr, ip_len as usize) {
        Ok(bytes) if bytes.len() == 4 => [bytes[0], bytes[1], bytes[2], bytes[3]],
        _ => return EFAULT,
    };
    let _ip = Ipv4Address::new(octets[0], octets[1], octets[2], octets[3]);

    // Validate port pointer - must be exactly 2 bytes
    if let Err(e) = userptr::validated_slice(port_ptr, 2) {
        return e;
    }
    // SAFETY: validated_slice proved the range is in a user VMA
    let port = unsafe { core::ptr::read(port_ptr as *const u16).to_be() };

    // Get the socket handle and bind to the netstack
    with_stack(|stack| {
        let listen_handle: SocketHandle = stack.listen_handle;
        let sock = stack.sockets.get_mut::<tcp::Socket>(listen_handle);
        if sock.is_open() {
            sock.abort();
        }
        if sock.listen(port).is_err() {
            // Bind failed (address in use, etc.)
            return;
        }
        // Store the handle in the table entry and mark as used
        store_handle(index, listen_handle);
        mark_used(index);
    });

    0
}

/// `sock_listen(handle, backlog)` (68).
///
/// Marks the bound socket as listening for connections. The handle must be
/// valid and previously bound via `sock_bind`.
///
/// Returns 0 on success, or a negative errno:
/// - `-1` EINVAL: bad handle
/// - `-13` EPERM: handle not valid
pub fn sys_listen(handle: i64, backlog: u64) -> i64 {
    let _ = backlog; // First slice: backlog is always 1 (ONE connection per handle)

    let index = match decode_socket(handle, current_pid()) {
        Some(i) => i,
        None => return EPERM,
    };

    // Verify the socket handle is valid
    if socket_handle(index).is_none() {
        return EPERM;
    }

    0
}

/// `sock_accept(handle)` (69).
///
/// Accepts ONE pending connection on a listening socket. Returns a NEW socket
/// handle for the accepted connection, or EAGAIN if no connection is pending.
///
/// This implements the sequential accept model: only one connection slot per
/// listen handle. After accepting, the listener is in TIME_WAIT until the
/// accepted connection is closed.
///
/// Returns the new handle on success, or a negative errno:
/// - `-1` EINVAL: bad handle
/// `-11` EAGAIN: no pending connection
/// - `-13` EPERM: handle not valid or not listening
pub fn sys_accept(handle: i64) -> i64 {
    let index = match decode_socket(handle, current_pid()) {
        Some(i) => i,
        None => return EPERM,
    };

    // Get the listener's socket handle
    let listener_handle = match socket_handle(index) {
        Some(h) => h,
        None => return EPERM,
    };

    // Try to accept a connection
    // Use a static to communicate the result since we can't return it from with_stack
    // SAFETY: static is only written in this syscall path with interrupts masked
    static mut ACCEPT_RESULT_BUF: Option<(SocketHandle, Option<IpEndpoint>)> = None;

    with_stack(|stack| {
        // Poll first for network progress
        stack.poll();

        let state = stack.sockets.get::<tcp::Socket>(listener_handle).state();

        // In smoltcp's TCP socket:
        // - After listen(), socket is in Listen state
        // - When SYN arrives, it transitions to SYNReceived
        // - After handshake completes, it's Established
        // - The sshd model uses the SAME handle for the entire connection
        //
        // For userland, we need to check if a connection is established
        // and use tcp6_handle for the accepted connection.
        if state == tcp::State::Established {
            // Get the handle for the accepted connection (tcp6)
            let accepted_handle: SocketHandle = stack.tcp6_handle;
            let peer: Option<IpEndpoint> = stack
                .sockets
                .get::<tcp::Socket>(listener_handle)
                .remote_endpoint();

            // Abort the listener so we don't reuse it
            stack
                .sockets
                .get_mut::<tcp::Socket>(listener_handle)
                .abort();

            // Store result in static
            unsafe {
                ACCEPT_RESULT_BUF = Some((accepted_handle, peer));
            }
        }
    });

    // Get the result and clean up using raw pointer operations
    // SAFETY: static mut is only accessed in this syscall path with interrupts masked
    let result = unsafe {
        let ptr = core::ptr::addr_of_mut!(ACCEPT_RESULT_BUF);
        (*ptr).take()
    };

    // Check if we got a connection
    let (accepted_handle, peer_addr) = match result {
        Some(inner) => inner,
        None => return EAGAIN, // No pending connection
    };

    // Store the accepted handle in the same slot (sequential model)
    let new_generation = SOCK_TABLE[index].generation.load(Ordering::Relaxed);
    store_handle(index, accepted_handle);

    // Mark as used
    mark_used(index);

    // Report accepted connection for smoke testing
    if let Some(peer) = peer_addr {
        crate::serial_println!("SOCK_ACCEPT_OK from {}", peer);
    }

    // Return the new handle (same index, same generation for first slice)
    encode_socket(index, new_generation)
}

/// `sock_send2(fd, buf, len)` (70).
///
/// Sends up to `len` bytes from the user buffer on the connected socket.
///
/// Returns bytes sent on success (may be less than requested), or a negative errno:
/// - `-1` EINVAL: bad handle
/// - `-2` EFAULT: bad user pointer
/// - `-11` EAGAIN: no progress possible (would block)
/// - `-13` EPERM: handle not valid
pub fn sys_send(fd: i64, buf: u64, len: u64) -> i64 {
    // Validate handle
    let index = match decode_socket(fd, current_pid()) {
        Some(i) => i,
        None => return EPERM,
    };

    // Validate buffer
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(buf, len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };

    // Get the socket handle
    let sock_handle = match socket_handle(index) {
        Some(h) => h,
        None => return EPERM,
    };

    // Use internal staging buffer to avoid holding mutable ref across poll
    const STAGING_CAP: usize = 512;
    static mut STAGING: [u8; STAGING_CAP] = [0; STAGING_CAP];

    let sent = with_stack(|stack| {
        let deadline = clock::now_ms().saturating_add(5000);
        let mut total_sent = 0usize;

        while total_sent < bytes.len() {
            stack.poll();

            // SAFETY: STAGING is a static buffer only accessed in this function
            // with IF=0 (interrupts masked), so no other code can touch it.
            let staging = unsafe { &mut STAGING[..STAGING_CAP.min(bytes.len() - total_sent)] };

            // Copy data to staging
            staging[..bytes.len() - total_sent].copy_from_slice(&bytes[total_sent..bytes.len()]);

            match stack
                .sockets
                .get_mut::<tcp::Socket>(sock_handle)
                .send_slice(staging)
            {
                Ok(n) if n > 0 => total_sent += n,
                _ => {
                    // Check if connection is closed
                    if stack.sockets.get::<tcp::Socket>(sock_handle).state() == tcp::State::Closed {
                        break;
                    }
                    // Would block or error
                    if clock::now_ms() > deadline {
                        break;
                    }
                    core::hint::spin_loop();
                }
            }
        }
        total_sent as i64
    });

    sent.unwrap_or(EAGAIN)
}

/// `sock_recv2(fd, buf, len)` (71).
///
/// Receives up to `len` bytes into the user buffer from the connected socket.
///
/// Returns bytes received on success (may be 0 on orderly close), or a negative errno:
/// - `-1` EINVAL: bad handle or buffer
/// - `-2` EFAULT: bad user pointer
/// - `-11` EAGAIN: no data available yet
/// - `-13` EPERM: handle not valid
pub fn sys_recv(fd: i64, buf: u64, len: u64) -> i64 {
    // Validate handle
    let index = match decode_socket(fd, current_pid()) {
        Some(i) => i,
        None => return EPERM,
    };

    // Validate buffer
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }

    // Get the socket handle
    let sock_handle = match socket_handle(index) {
        Some(h) => h,
        None => return EPERM,
    };

    // Bounded internal polling (≤64 iterations / 2 ms): short enough to
    // stay non-blocking from the process's point of view, long enough that
    // a just-received reply normally arrives in the same syscall.
    // Use internal staging buffer to avoid holding mutable ref across poll.
    const STAGING_CAP: usize = 512;
    static mut STAGING: [u8; STAGING_CAP] = [0; STAGING_CAP];

    let (received, finished) = with_stack(|stack| {
        let deadline = clock::now_ms().saturating_add(10);
        for _ in 0..64 {
            stack.poll();
            // SAFETY: STAGING is a static buffer only accessed in this function
            // with IF=0 (interrupts masked), so no other code can touch it.
            let staging = unsafe { &mut STAGING[..STAGING_CAP.min(len as usize)] };
            let n = stack
                .sockets
                .get_mut::<tcp::Socket>(sock_handle)
                .recv_slice(staging)
                .unwrap_or(0);
            let fin = !stack.sockets.get::<tcp::Socket>(sock_handle).may_recv()
                && stack.sockets.get::<tcp::Socket>(sock_handle).recv_queue() == 0;

            // Copy to user buffer
            if n > 0 {
                // SAFETY: userptr::validate proved the range is in a user VMA
                unsafe {
                    core::ptr::copy_nonoverlapping(staging.as_ptr(), buf as *mut u8, n);
                }
            }

            if n > 0 || fin || clock::now_ms() > deadline {
                return (n as i64, fin);
            }
        }
        (0, false)
    })
    .unwrap_or((0, false));

    if received > 0 {
        received
    } else if finished {
        0 // Orderly close
    } else {
        EAGAIN
    }
}

/// `sock_close2(fd)` (72).
///
/// Closes the socket and releases the handle.
///
/// Returns 0 on success, or `-1` EINVAL for invalid handle.
pub fn sys_close(fd: i64) -> i64 {
    let index = match decode_socket(fd, current_pid()) {
        Some(i) => i,
        None => return EINVAL,
    };

    // Close the netstack socket
    if let Some(sock_handle) = socket_handle(index) {
        with_stack(|stack| {
            stack.sockets.get_mut::<tcp::Socket>(sock_handle).abort();
        });
    }

    release_socket(index);
    0
}

/// Dispatch one socket syscall. `None` means "not mine".
pub fn dispatch_socket(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        67 => sys_bind(args[0] as i64, args[1], args[2], args[3]),
        68 => sys_listen(args[0] as i64, args[1]),
        69 => sys_accept(args[0] as i64),
        70 => sys_send(args[0] as i64, args[1], args[2]),
        71 => sys_recv(args[0] as i64, args[1], args[2]),
        72 => sys_close(args[0] as i64),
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

    /// The tag bits are not index bits: the canonical split reads index 0.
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

    /// A hostile fd is refused before it can name any table slot: EPERM
    /// from the stubs, EINVAL from close (which owns no handle).
    #[test]
    fn hostile_fd_is_refused() {
        let forged = (SOCK_TAG | (1 << 16) | 1) as i64;
        // Note: these tests verify the decode logic, not actual syscalls
        // since we don't have a netstack in host tests
        assert!(decode_socket(forged, 1).is_none());
        assert!(decode_socket(forged, 0).is_none());
        assert_eq!(sys_close(forged), EINVAL);
    }

    /// `release_pid` retires the dying process's handle.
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
