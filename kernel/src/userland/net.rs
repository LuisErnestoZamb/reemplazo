//! User network syscalls (hito 5) — numbers 16..=21.
//!
//! **Additive by design.** This module never edits `syscall.rs`; it exposes
//! [`dispatch_net`] for the integrator's default match arm:
//!
//! ```text
//! n => crate::userland::console::dispatch_extra(n, args)
//!         .or_else(|| crate::userland::fs::dispatch_fs(n, args))
//!         .or_else(|| crate::userland::net::dispatch_net(n, args))
//!         .unwrap_or(ENOSYS),
//! ```
//!
//! The kernel keeps `netstack::Stack` (smoltcp) and `tls` in ring 0. A
//! process supplies only bounded byte buffers, checked by
//! [`userptr`](super::userptr) before any dereference, and receives an
//! **opaque** handle: neither a socket index nor a `SocketHandle` nor a
//! resolver object ever crosses the boundary. Handles are tagged,
//! generation-checked and indexed by the current PCB's PID, exactly like
//! hito 4's fds.
//!
//! # Integrator surface (two lines outside this file)
//!
//! 1. `kernel/src/main.rs`, next to `capture_hello` / after the stack is
//!    built: `crate::userland::net::register(stack.as_mut());` — this is the
//!    only place that hands the kernel-owned stack to this module.
//! 2. `kernel/src/userland/mod.rs`: `pub mod net;` plus the `dispatch_net`
//!    arm above.
//!
//! `register` stores a raw pointer; single core + the `int 0x80` gate's
//! interrupt masking mean no second `&mut Stack` can be live while a
//! syscall runs. Every connection has a socket, buffers and, after
//! `TlsUpgrade`, a TLS session of its own on page frames, so a program can
//! have as many as there is memory for (issue #87); [`socktable::programs`]
//! says whose they are. TLS handshakes are made one after another, on the one
//! big stack.
//!
//! Errnos reuse the ABI set plus `EAGAIN` (`-11`) for a non-blocking
//! `SockRecv`: the caller yields and retries. `ENOMEM` is for one more
//! connection or session without memory for it.

use core::cell::UnsafeCell;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU64, Ordering};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::Ipv4Address;
use socktable::programs::{Programs, Refused};

use crate::netstack::Stack;
use crate::tls::{Connection, Session};
use crate::{bigstack, clock, heap};

use super::sched::current_pid;
use super::syscall::{EINVAL, ENOMEM, EPERM};
use super::turn::Operation;
use super::userptr;

// --- The handshake on the big stack ----------------------------------------

/// What [`tls_worker`] works on.
struct Upgrade {
    /// Gets the connection.
    session: Session,
    socket: SocketHandle,
    peer: Ipv4Address,
    port: u16,
    host: [u8; NAME_CAP],
    host_len: usize,
}

struct UpgradeSlot(UnsafeCell<Option<Upgrade>>);

// SAFETY: only `sys_tls_upgrade` and the worker that it starts use it, while the
// latch of the big stack keeps every other thread out, and on one processor.
unsafe impl Sync for UpgradeSlot {}

static UPGRADE: UpgradeSlot = UpgradeSlot(UnsafeCell::new(None));

/// Make the TLS connection of [`UPGRADE`]. It has its session only after success.
fn tls_worker() {
    // Verify we're actually on the big stack (runtime safety check)
    bigstack::verify_bigstack_sp();
    bigstack::set_failure();
    // SAFETY: `sys_tls_upgrade` wrote the order before it started this worker, and
    // does not look at it before this returns.
    let Some(order) = (unsafe { &mut *UPGRADE.0.get() }) else {
        return;
    };
    let name = order.host.get(..order.host_len);
    let Some(Ok(host)) = name.map(core::str::from_utf8) else {
        return;
    };
    let stack = STACK_PTR.load(Ordering::Relaxed) as *mut Stack;
    if stack.is_null() {
        return;
    }
    // SAFETY: `register` got the stack that lives as long as the machine runs. The
    // caller has the network (`enter`), and `bigstack` holds it for the handshake.
    // Later every call on the connection has it too, and the timer leaves the
    // stack alone meanwhile.
    let (stream, records) = unsafe { order.session.transport(stack, order.socket) };
    if let Ok(connection) = crate::tls::open_soft(stream, records, order.peer, host, order.port) {
        order.session.set(connection);
        bigstack::set_success();
    }
}

// --- Stable syscall numbers (mirrored in `userlib`) -----------------------
/// `DnsResolve(name, buf, len) -> ip` (16).
pub const NR_DNS_RESOLVE: u64 = 16;
/// `SockConnect(ip, port) -> handle` (17).
pub const NR_SOCK_CONNECT: u64 = 17;
/// `SockSend(handle, buf, len) -> bytes` (18).
pub const NR_SOCK_SEND: u64 = 18;
/// `SockRecv(handle, buf, len) -> bytes | EAGAIN` (19).
pub const NR_SOCK_RECV: u64 = 19;
/// `SockClose(handle) -> 0` (20).
pub const NR_SOCK_CLOSE: u64 = 20;
/// `TlsUpgrade(handle, hostname) -> handle` (21).
pub const NR_TLS_UPGRADE: u64 = 21;

/// No data ready yet; the process should `yield_now()` and retry. Mirrored
/// in `userlib` (the milestone-1 errno table has no EAGAIN of its own).
pub const EAGAIN: i64 = -11;

/// Longest hostname accepted from user space.
const NAME_CAP: usize = 128;
/// Same cap for a wire-format IPv4 address (exactly four octets expected).
const IP_CAP: usize = 4;
/// Bounded kernel staging for one `SockRecv` (`userptr`'s 64 KiB cap stays
/// the outer bound; a single poll never produces anywhere near that).
const RECV_STAGE: usize = 2048;
/// Per-operation deadline (wall clock ms), bounded even if the mock dies.
const OP_MS: u64 = 5_000;
/// The port of the TLS servers.
const TLS_PORT: u16 = 443;

/// Hosts whose chains end in a root that `tls.rs` pins for them. Nothing else may be handed to an embedded-tls
/// handshake: a user-supplied hostname cannot widen the trust anchor.
const TLS_HOSTS: &[&str] = &["github.com", "api.github.com"];

// --- Kernel stack registry ------------------------------------------------
static STACK_PTR: AtomicU64 = AtomicU64::new(0);

/// The connections and the listeners of all programs.
static mut PROGRAMS: Programs<Session> = Programs::new();

/// `f` on them. It must neither wait nor come here again.
pub(super) fn programs<R>(f: impl FnOnce(&mut Programs<Session>) -> R) -> R {
    // SAFETY: one processor. System calls and the end of a process come here with
    // interrupts off. So does the timer, which cannot interrupt them there: the
    // waits, and the handshake with interrupts on, are outside of every `f`. By
    // the rule above no `f` is inside another, so this is the only reference.
    f(unsafe { &mut *addr_of_mut!(PROGRAMS) })
}

/// Give this module access to the kernel-owned network stack. Called once
/// from `main.rs`, before any user process can issue a syscall. The pointer
/// is stored as an integer (no `&mut` outlives this call).
pub fn register(stack: &mut Stack) {
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
}

/// Drive one stack iteration so netlog (and any other socket-backed
/// service) makes progress while userland runs without the boot network
/// chain. Fail-soft: no registered stack → no-op.
pub fn pump() {
    let _ = with_stack(|stack| stack.poll());
}

/// Run `f` with the registered kernel stack. `None` means the integrator
/// did not call `register` (fail closed — no user process can touch the
/// network stack by accident).
fn with_stack<R>(f: impl FnOnce(&mut Stack) -> R) -> Option<R> {
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    if ptr == 0 {
        return None;
    }
    // SAFETY: `register` received `&mut Stack` from `main.rs` and stored
    // only its address. The stack is a pinned local that outlives every
    // user syscall; one core and IF=0 in the `int 0x80` gate guarantee no
    // other `&mut Stack` is live during `f`: a TLS session has none either
    // while it is not used, and its own calls do not come here.
    let stack = unsafe { &mut *(ptr as *mut Stack) };
    Some(f(stack))
}

/// End what was closed. It never waits, so that closing a program does not
/// either: while somebody is in the middle of using the stack, this is left to
/// whoever uses it next, or to the timer.
pub(super) fn settle() {
    if !crate::netstack::in_use() {
        let _ = with_stack(abort_leftovers);
        programs(Programs::trim);
    }
}

/// Reset the closed connections, tell the peers and give the memory back. Also in
/// the timer's handler, so it leaves the kernel's heap alone.
pub(crate) fn abort_leftovers(stack: &mut Stack) {
    if programs(|programs| programs.abort_over(&mut stack.sockets)) {
        stack.poll();
        programs(|programs| programs.remove_over(&mut stack.sockets));
    }
}

/// Before a call that uses the stack. One that `waits` anyway waits here too
/// until nobody else is in the middle of using it, and keeps it until the
/// operation it gets is over. `None`: not now.
pub(super) fn enter(waits: bool) -> Option<Option<Operation>> {
    let operation = waits.then(Operation::begin);
    if waits && !crate::netstack::wait_until_free() || crate::netstack::in_use() {
        return None;
    }
    settle();
    Some(operation)
}

/// The socket of the connection `handle`, which `pid` accepted and has not closed.
pub(crate) fn accepted(handle: i64, pid: u32) -> Option<SocketHandle> {
    programs(|programs| programs.socket(programs.find_accepted(handle, pid)?))
}

/// Reset every connection of `pid` before the machine restarts. The caller has the
/// stack, and nobody runs afterwards.
pub(crate) fn hang_up(stack: &mut Stack, pid: u32) {
    programs(|programs| programs.release(pid));
    abort_leftovers(stack);
}

/// The connection that `handle` names, if it is of `pid`.
fn find(handle: i64, pid: u32) -> Option<usize> {
    programs(|programs| programs.find_client(handle, pid))
}

/// Its socket.
pub(super) fn socket(index: usize) -> Option<SocketHandle> {
    programs(|programs| programs.socket(index))
}

fn errno(refused: Refused) -> i64 {
    match refused {
        Refused::Handle => EINVAL,
        Refused::Memory => ENOMEM,
        // All of them go to that peer. Some will be closed.
        Refused::Port => EAGAIN,
    }
}

// --- Buffer helpers -------------------------------------------------------

/// Copy kernel bytes into a validated user buffer. `userptr::validate`
/// re-checks the range at write time (no `&mut` is created until then).
fn copy_out(ptr: u64, bytes: &[u8]) -> i64 {
    if let Err(e) = userptr::validate(ptr, bytes.len()) {
        return e;
    }
    // SAFETY: `userptr::validate` proved the whole `ptr..ptr+len` range
    // lies inside one registered user VMA and inside the user window,
    // with `len <= 64 KiB`; the CPL3 process cannot run concurrently
    // (single core, IF=0 in the `int 0x80` gate), and no reference
    // survives this call.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len()) };
    bytes.len() as i64
}

fn packed_ip(octets: [u8; 4]) -> i64 {
    u32::from_be_bytes(octets) as i64
}

fn whitelisted(host: &str) -> bool {
    TLS_HOSTS.contains(&host)
}

// --- Syscalls -------------------------------------------------------------

fn sys_dns(name_ptr: u64, name_len: u64, out_ptr: u64, out_len: u64) -> i64 {
    if name_len == 0 || name_len > NAME_CAP as u64 || out_len < IP_CAP as u64 {
        return EINVAL;
    }
    let name_bytes = match userptr::validated_slice(name_ptr, name_len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    // The lookup waits, and meanwhile another thread may unmap the name.
    let mut own = [0; NAME_CAP];
    let own = &mut own[..name_bytes.len()];
    own.copy_from_slice(name_bytes);
    let Ok(name) = core::str::from_utf8(own) else {
        return EINVAL;
    };
    // An IPv4 literal is resolved locally: the mock's DNS server address
    // (`10.0.2.3`) is reachable without any outbound DNS query, so this
    // proof stays offline. Named hosts go through the kernel resolver,
    // but only if they are on the pinned-root whitelist.
    let octets = match net::parse_ipv4(name) {
        Some(ip) => ip,
        None if whitelisted(name) => {
            let Some(ip) = with_stack(|s| s.lookup(name)).flatten() else {
                return EAGAIN;
            };
            ip.octets()
        }
        None => return EPERM,
    };
    let written = copy_out(out_ptr, &octets);
    if written < 0 {
        return written;
    }
    packed_ip(octets)
}

fn sys_connect(ip_ptr: u64, ip_len: u64, port: u64) -> i64 {
    if ip_len != IP_CAP as u64 || port == 0 || port > u16::MAX as u64 {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(ip_ptr, IP_CAP) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let mut octets = [0u8; IP_CAP];
    octets.copy_from_slice(bytes);
    let ip = Ipv4Address::new(octets[0], octets[1], octets[2], octets[3]);
    let pid = current_pid();
    if pid == 0 {
        return EPERM; // the kernel itself has no handles
    }
    let port = port as u16;
    with_stack(|stack| {
        if !stack.online() {
            return EAGAIN;
        }
        let claimed = programs(|programs| {
            let peer = (ip, port);
            programs.client(&mut stack.sockets, pid, peer, heap::admits_for_program)
        });
        let (index, local_port) = match claimed {
            Ok(claimed) => claimed,
            Err(refused) => return errno(refused),
        };
        if connect(stack, index, (ip, port), local_port)
            && let Some(handle) = programs(|programs| programs.connected(index))
        {
            return handle;
        }
        programs(|programs| programs.close(index));
        abort_leftovers(stack);
        programs(Programs::trim);
        EAGAIN
    })
    .unwrap_or(EPERM) // integrator did not register the stack
}

/// Call `peer` with the socket at `index`, and wait until it answers.
fn connect(stack: &mut Stack, index: usize, peer: (Ipv4Address, u16), local_port: u16) -> bool {
    let Some(handle) = socket(index) else {
        return false;
    };
    let socket = stack.sockets.get_mut::<tcp::Socket>(handle);
    if socket
        .connect(stack.iface.context(), peer, local_port)
        .is_err()
    {
        return false;
    }
    let deadline = clock::now_ms() + OP_MS;
    let mut idle = 0;
    loop {
        stack.poll();
        if stack.sockets.get::<tcp::Socket>(handle).state() == tcp::State::Established {
            return true;
        }
        if crate::netstack::is_late(deadline) {
            return false;
        }
        crate::netstack::wait_for_network(&mut idle);
    }
}

/// `f` on the TLS connection at `index`, without any wait in it. `None`: the
/// connection is a plain one.
fn on_session<R>(index: usize, f: impl FnOnce(&mut Connection<'static>) -> R) -> Option<R> {
    programs(|programs| {
        let connection = programs.secure(index)?.connection()?;
        Some(crate::tls::at_once(|| f(connection)))
    })
}

fn sys_send(handle: i64, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    let pid = current_pid();
    let Some(index) = find(handle, pid) else {
        return EINVAL;
    };
    let bytes = match userptr::validated_slice(buf, len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let secure = on_session(index, |connection| {
        let Ok(n) = connection.write(bytes) else {
            return EAGAIN;
        };
        // What does not leave now goes with the next call.
        let _ = connection.flush();
        n as i64
    });
    if let Some(sent) = secure {
        return sent;
    }
    let Some(socket_handle) = socket(index) else {
        return EINVAL;
    };
    with_stack(|stack| {
        stack.poll();
        let sock = stack.sockets.get_mut::<tcp::Socket>(socket_handle);
        let sent = sock.send_slice(bytes).unwrap_or(0);
        if sent == 0 && !bytes.is_empty() && sock.state() != tcp::State::Closed {
            return EAGAIN;
        }
        stack.poll();
        sent as i64
    })
    .unwrap_or(EINVAL)
}

fn sys_recv(handle: i64, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    let pid = current_pid();
    let Some(index) = find(handle, pid) else {
        return EINVAL;
    };
    if len == 0 {
        return 0;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }
    let mut staged = [0u8; RECV_STAGE];
    let take = staged.len().min(len as usize);
    let secure = on_session(index, |connection| {
        let _ = connection.flush(); // the rest of a record that did not fit
        connection.read(&mut staged[..take])
    });
    if let Some(read) = secure {
        return match read {
            // orderly TLS close
            Ok(0) | Err(embedded_tls::TlsError::ConnectionClosed) => 0,
            Ok(n) => copy_out(buf, &staged[..n]),
            Err(_) => EAGAIN,
        };
    }
    let Some(socket_handle) = socket(index) else {
        return EINVAL;
    };
    // Bounded internal polling (≤64 iterations / 2 ms): short enough to
    // stay non-blocking from the process's point of view, long enough that
    // a just-sent request's reply normally arrives in the same syscall —
    // so the process rarely has to `Yield` and retry. Staging in kernel
    // memory keeps no `&mut` to user pages alive across `stack.poll()`.
    let got = with_stack(|stack| {
        let deadline = clock::now_ms() + 10;
        for _ in 0..64 {
            stack.poll();
            let sock = stack.sockets.get_mut::<tcp::Socket>(socket_handle);
            let n = sock.recv_slice(&mut staged[..take]).unwrap_or(0);
            let fin = !sock.may_recv() && sock.recv_queue() == 0;
            if n > 0 || fin || clock::now_ms() > deadline {
                return (n, fin);
            }
        }
        (0, false)
    })
    .unwrap_or((0, false));
    if got.0 > 0 {
        let w = copy_out(buf, &staged[..got.0]);
        return if w < 0 { w } else { got.0 as i64 };
    }
    if got.1 {
        0 // peer FIN with no data left
    } else {
        EAGAIN
    }
}

/// How long closing a TLS connection waits for what was not sent yet.
const CLOSE_MS: u64 = 2_000;

/// `sys_send` accepts bytes that do not leave at once. Before the connection
/// goes they get a last, short chance; other programs run meanwhile.
///
/// `Err` when the caller must leave the connection alone. Two threads may close
/// the same `handle`: the second one to get the network finds it closed. One that
/// does not get the network (its process was ended) leaves the session to
/// [`release_pid`].
#[inline(never)]
fn send_the_rest(handle: i64) -> Result<(), i64> {
    let _operation = Operation::begin();
    if !crate::netstack::wait_until_free() {
        return Err(EAGAIN);
    }
    let deadline = clock::now_ms() + CLOSE_MS;
    let mut idle = 0;
    loop {
        // Others run in the wait below, so the connection is looked up again.
        let Some(index) = find(handle, current_pid()) else {
            return Err(EINVAL);
        };
        match on_session(index, |connection| connection.flush()) {
            Some(Err(embedded_tls::TlsError::Io(embedded_io::ErrorKind::TimedOut)))
                if !crate::netstack::is_late(deadline) =>
            {
                crate::netstack::wait_for_network(&mut idle);
            }
            // Any other error is a connection that ended: nobody would get the
            // rest.
            _ => return Ok(()),
        }
    }
}

fn sys_close(handle: i64) -> i64 {
    let Some(index) = find(handle, current_pid()) else {
        return EINVAL;
    };
    let secure = programs(|programs| programs.secure(index).is_some());
    if secure && let Err(errno) = send_the_rest(handle) {
        return errno;
    }
    programs(|programs| programs.close(index));
    settle();
    0
}

fn sys_tls_upgrade(handle: i64, host_ptr: u64, host_len: u64) -> i64 {
    if host_len == 0 || host_len > NAME_CAP as u64 {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(host_ptr, host_len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    // Trust is fixed: only hosts whose pinned-root chain the existing TLS
    // milestone validates may be upgraded. No wildcard, no suffix match.
    match core::str::from_utf8(bytes) {
        Ok(host) if whitelisted(host) => {}
        Ok(_) => return EPERM,
        Err(_) => return EINVAL,
    }
    // Another thread may unmap the name during the handshake.
    let mut host = [0; NAME_CAP];
    host[..bytes.len()].copy_from_slice(bytes);
    let pid = current_pid();
    let Some(index) = find(handle, pid) else {
        return EINVAL;
    };
    let secure = programs(|programs| programs.secure(index).is_some());
    let Some(socket) = socket(index) else {
        return EINVAL;
    };
    if secure {
        return EPERM; // it has its session
    }
    // Until here, and with these refusals, the plain connection goes on.
    let Some(session) = Session::new() else {
        return ENOMEM;
    };
    if !bigstack::try_acquire_busy() {
        return EPERM;
    }
    // The same socket connects to the TLS port of the peer, from a new port.
    let (peer, port) = match programs(|programs| programs.call_again(index, TLS_PORT)) {
        Ok(called) => called,
        Err(refused) => {
            bigstack::release_busy();
            return errno(refused);
        }
    };
    // SAFETY: the latch of the big stack, taken above, keeps every other upgrade
    // out, and the worker does not run yet.
    unsafe {
        *UPGRADE.0.get() = Some(Upgrade {
            session,
            socket,
            peer,
            port,
            host,
            host_len: bytes.len(),
        });
    }
    // SAFETY: The int 0x80 syscall uses a DPL3 interrupt gate (idt.rs line 24-27),
    // so IF=0 on entry. The worker lets other processes run while it waits for
    // the network; BUSY, taken above, keeps them off this stack until it ends.
    // The worker reads its order from `UPGRADE` and writes its result there and
    // via bigstack::set_success/failure.
    unsafe { bigstack::set_worker(tls_worker) };
    let result = bigstack::on_big_stack();
    // SAFETY: the worker is done, and nobody ran since: the next upgrade cannot
    // have begun.
    let order = unsafe { (*UPGRADE.0.get()).take() };
    match (result, order) {
        // Another thread closed the handle meanwhile: nobody could use the
        // session, which ends here.
        (Some(1), Some(_)) if find(handle, pid) != Some(index) => EINVAL,
        (Some(1), Some(order)) => {
            programs(|programs| programs.set_secure(index, order.session));
            handle
        }
        // The worker ran and the ordinary bounded handshake was refused.
        (Some(2), _) => EAGAIN,
        // No worker, or one without a verdict. Neither may borrow success's path.
        _ => EPERM,
    }
}

/// Dispatch one hito-5 syscall. `None` means "not mine", so the caller's
/// `ENOSYS` fallthrough stays unchanged.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_net(nr: u64, args: [u64; 6]) -> Option<i64> {
    let _operation = match nr {
        NR_DNS_RESOLVE | NR_SOCK_CONNECT | NR_TLS_UPGRADE | NR_SOCK_SEND | NR_SOCK_RECV => {
            match enter(!matches!(nr, NR_SOCK_SEND | NR_SOCK_RECV)) {
                Some(operation) => operation,
                None => return Some(EAGAIN),
            }
        }
        _ => None,
    };
    let ret = match nr {
        NR_DNS_RESOLVE => sys_dns(args[0], args[1], args[2], args[3]),
        NR_SOCK_CONNECT => sys_connect(args[0], args[1], args[2]),
        NR_SOCK_SEND => sys_send(args[0] as i64, args[1], args[2]),
        NR_SOCK_RECV => sys_recv(args[0] as i64, args[1], args[2]),
        NR_SOCK_CLOSE => sys_close(args[0] as i64),
        NR_TLS_UPGRADE => sys_tls_upgrade(args[0] as i64, args[1], args[2]),
        _ => return None,
    };
    Some(ret)
}

/// End every connection and listener a terminated process still has. All its operations are
/// over, so no thread is inside a session.
pub fn release_pid(pid: u32) {
    programs(|programs| programs.release(pid));
    settle();
}
