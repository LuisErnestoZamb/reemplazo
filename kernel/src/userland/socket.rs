//! Socket syscalls (ABI 67–73) — bind, listen, accept, send2, recv2, close2,
//! plus `sock_open` (73), which allocates the system's one server-mode
//! listening socket so a ring-3 service (D-57's sshd) can name it before
//! `bind`.
//!
//! **Scope for first slice:** ONE accepted connection per listen handle.
//! Free-pool/accept-handoff is a LATER increment.
//!
//! This module implements **server-mode** socket operations for userland,
//! integrated with the kernel's `netstack::Stack`. Unlike client-mode sockets
//! (syscalls 17-21 in `net.rs`), these syscalls follow the bind/listen/accept
//! pattern with a handle table separate from the client sockets.
//!
//! **smoltcp 0.14 design:** The listening socket transitions to `Established`
//! when a SYN is fully accepted. There is no separate accept handle — the same
//! handle is used for both listening and data transfer. `accept()` in this
//! module is a state-check syscall: it verifies a connection is ready and
//! returns the same handle (now bound to the connection).
//!
//! The fd/socket lifetime is integrated with F1-0 machinery: [`release_pid`]
//! runs in `spawn::terminate`'s reap chain, and every release retires the
//! slot's generation so a closed numeric handle can never name its
//! replacement (the `net.rs` F3 lesson).

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::time::Duration;
use smoltcp::wire::Ipv4Address;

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

pub(crate) fn with_stack<R>(f: impl FnOnce(&mut Stack) -> R) -> Option<R> {
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    if ptr == 0 {
        return None;
    }
    // SAFETY: single core, and the int 0x80 gate runs with IF=0. A network
    // wait does let the timer in, but `services::tick_timer` leaves the stack
    // alone while `netstack::in_use`. So nothing else uses the stack during
    // `f`. An open TLS session (`net.rs`) stores a borrow of its parts, used
    // only inside that module's own system calls.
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

/// `sock_open()` (73).
///
/// Allocate **this process's** one server-mode listening socket and return
/// its opaque handle, *without* binding. Before this call the per-PID slot
/// is empty by construction (the `SOCK_TABLE` entry is only filled by this
/// syscall or by a stale `bind`), so a ring-3 service had no way to name a
/// socket to `bind`: D-57/§2.3's ring-3 sshd is the first consumer.
///
/// The slot is keyed by PID (index == PID slot, as every server-mode handle
/// is), so the system has exactly one listener. The handle must then be
/// bound (`sock_bind`, 67) and listened (`sock_listen`, 68) before
/// `sock_accept` (69) can name it. The netstack must be registered
/// (`socket::register`), otherwise the call reports `EPERM` — the neutral
/// boot never reaches this path.
///
/// Returns the opaque handle on success, or a negative errno:
///
/// - `-1` EINVAL: the PID slot is out of range
/// - `-13` EPERM: the netstack is not registered, a process (this one or
///   another) already owns the listener, or it is reserved for the SSH service
pub fn sys_open() -> i64 {
    let pid = current_pid();
    let slot = (pid & 0xFF) as usize;
    if slot >= SOCK_HANDLES {
        return EINVAL;
    }
    // The stack has one server socket: while any process holds it, another
    // open would let the caller abort or read that process's connection.
    if SOCK_TABLE
        .iter()
        .any(|entry| entry.used.load(Ordering::Relaxed) == 1)
    {
        return EPERM;
    }
    // Where the SSH service runs, that socket is its own, also between two
    // connections.
    if !crate::sshd::may_listen(pid) {
        return EPERM;
    }
    // The first slice reuses the stack's one server socket. A missing stack
    // (the neutral boot path) is a refusal, never a nil handle.
    let Some(listen_handle) = with_stack(|stack| stack.listen_handle) else {
        return EPERM;
    };
    store_handle(slot, listen_handle);
    mark_used(slot);
    encode_socket(slot, SOCK_TABLE[slot].generation.load(Ordering::Relaxed))
}

/// Silence limit while a handshake is pending (ring 0's accept-window value).
const LISTEN_TIMEOUT_SECS: u64 = 20;
/// Silence limit once connected. The service's own deadlines are shorter; this
/// only reclaims a socket whose peer vanished.
const CONNECTED_TIMEOUT_SECS: u64 = 120;

/// `sock_bind(handle, ip_ptr, ip_len, port)` (67).
///
/// Binds a listening socket to the specified IP and port. The handle must be
/// valid (owned by this PID, with matching generation). The IP and port are
/// read from user memory after validation.
///
/// Per ABI: port is passed as a value (u64), not a pointer.
///
/// Returns 0 on success, or a negative errno:
///
/// - `-1` EINVAL: bad handle, bad pointer, invalid IP/port length, or the
///   netstack refused the bind
/// - `-2` EFAULT: user pointer not in valid VMA
/// - `-13` EPERM: handle not owned by this PID, or no netstack registered
pub fn sys_bind(handle: i64, ip_ptr: u64, ip_len: u64, port: u64) -> i64 {
    // Validate handle - must be a valid socket handle for this PID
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

    // Validate port - ABI says port is u64 (value), must be valid u16
    if port == 0 || port > u16::MAX as u64 {
        return EINVAL;
    }
    let port = port as u16;

    // Get the socket handle and bind to the netstack. A refused `listen` is
    // reported, not swallowed: the ring-3 sshd (D-57) treats a zero return as
    // "the listener is up", so a half-armed listener must never look healthy.
    let bound = with_stack(|stack| {
        // Nobody can reach a machine without an address. Without one this
        // still listens: it works once another call gets the address.
        stack.online();
        let listen_handle: SocketHandle = stack.listen_handle;
        let sock = stack.sockets.get_mut::<tcp::Socket>(listen_handle);
        if sock.is_open() {
            sock.abort();
        }
        // Without it a peer that sends a SYN and goes silent holds the one
        // listener in `SynReceived` forever.
        sock.set_timeout(Some(Duration::from_secs(LISTEN_TIMEOUT_SECS)));
        if sock.listen(port).is_err() {
            // Bind failed (address in use, no address assigned, …).
            return false;
        }
        // Store the handle in the table entry and mark as used
        store_handle(index, listen_handle);
        mark_used(index);
        true
    });
    match bound {
        Some(true) => {
            crate::sshd::note_listening(current_pid());
            0
        }
        Some(false) => EINVAL,
        None => EPERM, // no registered netstack (the neutral boot)
    }
}

/// `sock_listen(handle, backlog)` (68).
///
/// Marks the bound socket as listening for connections. The handle must be
/// valid and previously bound via `sock_bind`.
///
/// Returns 0 on success, or a negative errno:
///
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
/// Waits for a connection to be established on the listening socket.
/// In smoltcp 0.14, the listening socket transitions to `Established` state
/// when a connection is fully accepted — there is no separate accept handle.
///
/// Returns the same handle on success (now bound to the connection), or
/// EAGAIN if no connection is pending.
///
/// **Important smoltcp semantics:** After `accept()`, the same handle is
/// used for send/recv. The listener is NOT a separate socket.
///
/// Returns the handle on success, or a negative errno:
///
/// - `-1` EINVAL: the socket is no longer listening (the peer reset or timed
///   out before the accept): close the handle and open a new one
/// - `-11` EAGAIN: no pending connection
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

    // Poll for connection establishment. In smoltcp 0.14, the listening
    // socket transitions to Established when a SYN is fully accepted.
    with_stack(|stack| {
        stack.poll();
        crate::hwtest::probe(stack);
    });

    let state = with_stack(|stack| stack.sockets.get::<tcp::Socket>(listener_handle).state());

    let state = match state {
        Some(s) => s,
        None => return EINVAL,
    };

    match state {
        // `CloseWait` is a completed handshake whose peer already sent FIN:
        // it is accepted, and the caller reads the orderly close.
        tcp::State::Established | tcp::State::CloseWait => {}
        tcp::State::Listen | tcp::State::SynReceived => return EAGAIN,
        // Nothing can arrive on this socket any more. EAGAIN here would make
        // the caller wait forever with no listener.
        _ => return EINVAL,
    }
    with_stack(|stack| {
        stack
            .sockets
            .get_mut::<tcp::Socket>(listener_handle)
            .set_timeout(Some(Duration::from_secs(CONNECTED_TIMEOUT_SECS)));
    });

    // The accepted handle is the same as the listener - in smoltcp 0.14,
    // the listening socket becomes the connected socket.
    // We keep the same generation for this slice.
    let new_generation = SOCK_TABLE[index].generation.load(Ordering::Relaxed);

    // Report accepted connection for smoke testing
    let peer = with_stack(|stack| {
        stack
            .sockets
            .get::<tcp::Socket>(listener_handle)
            .remote_endpoint()
    });

    if let Some(peer) = peer.flatten() {
        crate::serial_println!("SOCK_ACCEPT_OK from {}", peer);
    }

    // Return the same handle (now bound to the connection)
    encode_socket(index, new_generation)
}

/// `sock_send2(fd, buf, len)` (70).
///
/// Sends up to `len` bytes from the user buffer on the connected socket.
///
/// Returns bytes sent on success (may be less than requested), or a negative errno:
///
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
    const STAGING_CAP: usize = 2048;
    static mut STAGING: [u8; STAGING_CAP] = [0; STAGING_CAP];

    // Bounds the wait if the timer ever stops, like net.rs.
    const MAX_NET_ITERS: u32 = 2_000_000;

    let sent = with_stack(|stack| {
        let deadline = clock::now_ms().saturating_add(5000);
        let mut total_sent = 0usize;
        let mut iters = 0u32;
        let mut idle = 0;

        while total_sent < bytes.len() {
            stack.poll();

            // Calculate how much to send this iteration
            let remaining = bytes.len() - total_sent;
            let chunk = STAGING_CAP.min(remaining);

            // SAFETY: STAGING is a static buffer only accessed in this function
            // with IF=0 (interrupts masked), so no other code can touch it.
            let staging = unsafe { &mut STAGING[..chunk] };

            // Copy data to staging
            staging.copy_from_slice(&bytes[total_sent..total_sent + chunk]);

            match stack
                .sockets
                .get_mut::<tcp::Socket>(sock_handle)
                .send_slice(staging)
            {
                Ok(n) if n > 0 => {
                    total_sent += n;
                    idle = 0;
                }
                _ => {
                    // Check if connection is closed
                    if stack.sockets.get::<tcp::Socket>(sock_handle).state() == tcp::State::Closed {
                        break;
                    }
                    // Would block or error - check deadline and iteration budget
                    iters += 1;
                    if iters > MAX_NET_ITERS || clock::now_ms() > deadline {
                        break;
                    }
                    crate::netstack::wait_for_network(&mut idle);
                }
            }
        }
        // Offer the last chunk to the wire now: the caller may close right
        // away. Nagle can still hold it behind unacknowledged data.
        stack.poll();
        total_sent as i64
    });

    sent.unwrap_or(EAGAIN)
}

/// `sock_recv2(fd, buf, len)` (71).
///
/// Receives up to `len` bytes into the user buffer from the connected socket.
///
/// Returns bytes received on success (may be 0 on orderly close), or a negative errno:
///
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
    const STAGING_CAP: usize = 2048;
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
            // Flush queued data, then send the reset now: the next `listen`
            // clears the peer's address, and the peer would wait forever.
            stack.poll();
            stack.sockets.get_mut::<tcp::Socket>(sock_handle).abort();
            stack.poll();
        });
    }

    release_socket(index);
    0
}

/// Dispatch one socket syscall. `None` means "not mine".
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_socket(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        73 => sys_open(),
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
/// This also aborts any active connection to prevent leaks.
pub fn release_pid(pid: u32) {
    let slot = (pid & 0xFF) as usize;
    if slot < SOCK_HANDLES && SOCK_TABLE[slot].used.load(Ordering::Relaxed) != 0 {
        // Abort the socket if it's open before releasing
        if let Some(sock_handle) = socket_handle(slot) {
            with_stack(|stack| {
                stack.sockets.get_mut::<tcp::Socket>(sock_handle).abort();
            });
        }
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

    /// `sock_open` without a registered netstack is a refusal, never a nil
    /// handle: the neutral boot path can call 73 but must not get a usable fd.
    #[test]
    fn open_without_a_stack_is_refused() {
        assert_eq!(sys_open(), EPERM);
    }
}
