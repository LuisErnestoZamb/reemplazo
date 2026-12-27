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
//! syscall runs. The five pool sockets are the boot-chain sockets that are
//! already in `Closed`/`TimeWait` by the time a user process runs (AI,
//! AI, git and ssh phases all precede it). Each plain pool socket has
//! one exclusive live handle owner; a process cannot recycle another
//! process's connection. A TLS session owns its socket until `SockClose`;
//! while one is open, plain-socket calls are refused so no aliasing
//! `&mut Stack` is created.
//!
//! Errnos reuse the ABI set plus `EAGAIN` (`-11`) for a non-blocking
//! `SockRecv`: the caller yields and retries.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use embedded_tls::blocking::Aes128GcmSha256;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::Ipv4Address;

use crate::bigstack;
use crate::clock;
use crate::netstack::Stack;

use super::sched::current_pid;
use super::syscall::{EINVAL, EPERM};
use super::turn::Operation;
use super::userptr;

// --- Static parameter slots for bigstack TLS handshake ------------------
// These are written while BUSY is latched by this syscall call, read only
// by the worker function on the big stack. No borrow held across stack switch.

// SAFETY: These statics are written only while BUSY is latched by this call
// (IF=0, syscall path), read only by the worker function on the big stack.
// No concurrent access exists because the BUSY latch serializes syscalls.
struct U16Slot(UnsafeCell<u16>);
unsafe impl Sync for U16Slot {}
static TLS_POOL_INDEX_SLOT: U16Slot = U16Slot(UnsafeCell::new(0));

struct U32Slot(UnsafeCell<u32>);
unsafe impl Sync for U32Slot {}
static TLS_IP_SLOT: U32Slot = U32Slot(UnsafeCell::new(0));

struct U16Slot2(UnsafeCell<u16>);
unsafe impl Sync for U16Slot2 {}
static TLS_PORT_SLOT: U16Slot2 = U16Slot2(UnsafeCell::new(0));

/// Static buffer for hostname - max 128 bytes + 1 for null terminator
struct HostBufSlot(UnsafeCell<[u8; NAME_CAP + 1]>);
unsafe impl Sync for HostBufSlot {}
static TLS_HOST_BUF: HostBufSlot = HostBufSlot(UnsafeCell::new([0u8; NAME_CAP + 1]));
/// Exact validated hostname length; the buffer's NUL padding is not wire data.
static TLS_HOST_LEN_SLOT: U16Slot = U16Slot(UnsafeCell::new(0));

/// Worker function for the bigstack TLS handshake.
/// Reads parameters from the static slots, calls tls_open_soft, and stores result.
fn tls_worker() {
    // Verify we're actually on the big stack (runtime safety check)
    bigstack::verify_bigstack_sp();

    // SAFETY: sys_tls_upgrade acquired BUSY before publishing these slots and
    // keeps it held until after this worker returns, so no writer can race the
    // four plain-value reads.
    let (pool_index, ip_raw, port, host_len) = unsafe {
        (
            *TLS_POOL_INDEX_SLOT.0.get(),
            *TLS_IP_SLOT.0.get(),
            *TLS_PORT_SLOT.0.get(),
            *TLS_HOST_LEN_SLOT.0.get() as usize,
        )
    };

    // SAFETY: BUSY excludes every other writer while this worker reads the
    // slot. sys_tls_upgrade validated exactly host_len UTF-8 bytes before
    // publishing them; re-check both rather than trusting the static's state.
    let host_buf = unsafe { &*TLS_HOST_BUF.0.get() };
    let Some(host_bytes) = host_buf.get(..host_len) else {
        bigstack::set_failure();
        return;
    };
    let host = match core::str::from_utf8(host_bytes) {
        Ok(host) if !host.is_empty() => host,
        _ => {
            bigstack::set_failure();
            return;
        }
    };

    // Get the socket handle and construct IP address
    let Some(handle) = pool_handle(pool_index as usize) else {
        bigstack::set_failure();
        return;
    };
    let ip = Ipv4Address::new(
        ((ip_raw >> 24) & 0xFF) as u8,
        ((ip_raw >> 16) & 0xFF) as u8,
        ((ip_raw >> 8) & 0xFF) as u8,
        (ip_raw & 0xFF) as u8,
    );

    // Get the stack pointer from the global registry.
    // STACK_PTR is set by register() which runs on the single boot core.
    // Use the same pattern as with_stack(): ptr.load() returns u64, cast to *mut Stack
    let stack_ptr = STACK_PTR.load(Ordering::Relaxed) as *mut Stack;
    if stack_ptr.is_null() {
        bigstack::set_failure();
        return;
    }
    // SAFETY: register() published a live Stack before any socket handle could
    // exist. BUSY excludes other bigstack users and tls_busy excludes a second
    // network-session borrow; the pointer was checked for null immediately above.
    let stack = unsafe { &mut *stack_ptr };

    // SAFETY: The stack is the dedicated 64 KiB stack, no borrow held across.
    // This runs on the big stack, so the handshake can use enough stack space.
    let session_result = crate::tls::tls_open_soft(stack, handle, ip, host, port);

    match session_result {
        Ok(session) => {
            // Store the session in the global slot so subsequent operations can use it
            // SAFETY: single core, IF=0, and we're the only TLS operation in flight
            unsafe {
                *SESSION.0.get() = Some(session);
            }
            bigstack::set_success();
        }
        Err(_) => {
            bigstack::set_failure();
        }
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
/// Local ports for the user sockets begin above every boot-chain port
/// (49152..=49167), so a lingering TIME-WAIT never collides.
const LOCAL_PORT_BASE: u16 = 49_200;
/// Each range stays below u16::MAX while leaving thousands of distinct
/// tuples for sequential connections from the same handle slot.
const LOCAL_PORT_SPAN: u16 = 8_000;
const TLS_LOCAL_PORT_BASE: u16 = LOCAL_PORT_BASE + LOCAL_PORT_SPAN;
/// The plain sockets, which all processes share. The fifth pool socket is
/// reserved for TLS.
const POOL_PLAIN: usize = 4;
const POOL_LEN: usize = POOL_PLAIN + 1;

/// Hosts whose chains terminate at the pinned USERTrust ECC root already
/// used by `tls.rs`. Nothing else may be handed to an embedded-tls
/// handshake: a user-supplied hostname cannot widen the trust anchor.
const TLS_HOSTS: &[&str] = &["github.com", "api.github.com"];

/// Sockets are tagged so a console fd, a volume fd or a random integer can
/// never alias a network handle.
const SOCK_TAG: u64 = 0x8000_0000;

// --- Kernel stack registry ------------------------------------------------
static STACK_PTR: AtomicU64 = AtomicU64::new(0);

/// Pool of kernel-owned `SocketHandle`s, captured from the live stack by
/// [`register`]. `SocketHandle`'s field is private to smoltcp, so handles
/// are copied by value instead of reconstructed from an integer.
struct HandlePool(UnsafeCell<[Option<SocketHandle>; POOL_LEN]>);

// SAFETY: written once by `register` on the single boot core with
// interrupts off, read only from hito-5 syscalls on that same core while
// the `int 0x80` gate has IF=0. No concurrent access exists.
unsafe impl Sync for HandlePool {}

static POOL: HandlePool = HandlePool(UnsafeCell::new([None; POOL_LEN]));

/// Give this module access to the kernel-owned network stack. Called once
/// from `main.rs`, before any user process can issue a syscall. The pointer
/// is stored as an integer (no `&mut` outlives this call).
pub fn register(stack: &mut Stack) {
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
    // SAFETY: single-core boot, IF=0, `register` is called once before any
    // reader. All five source handles belong to this stack's socket set.
    let pool = unsafe { &mut *POOL.0.get() };
    pool[0] = Some(stack.tcp5_handle);
    pool[1] = Some(stack.tcp6_handle);
    pool[2] = Some(stack.tcp7_handle);
    pool[3] = Some(stack.tcp8_handle);
    pool[4] = Some(stack.tcp9_handle);
}

fn pool_handle(index: usize) -> Option<SocketHandle> {
    if index >= POOL_LEN {
        return None;
    }
    // SAFETY: `register` filled the pool before any user syscall can run;
    // single core, IF=0 in the gate, and the entries are `Copy`.
    unsafe { (*POOL.0.get())[index] }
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
    // other `&mut Stack` is live during `f`. A live TLS session is checked
    // by `tls_busy()` before any plain-socket call creates a second borrow.
    let stack = unsafe { &mut *(ptr as *mut Stack) };
    Some(f(stack))
}

/// Sockets closed while another program was waiting in the middle of using the
/// stack: one bit per entry of the pool, and [`LISTENER`].
static LEFTOVERS: AtomicU8 = AtomicU8::new(0);
pub(super) const LISTENER: u8 = 1 << POOL_LEN;

/// End the connection of the socket whose bit is `bit`. It never waits, so that
/// closing a program does not either: while somebody has the stack, also through
/// a TLS session, this is left to whoever uses it next.
pub(super) fn abort(bit: u8) {
    LEFTOVERS.fetch_or(bit, Ordering::Relaxed);
    if !crate::netstack::in_use() && !tls_busy() {
        let _ = with_stack(abort_leftovers);
    }
}

/// What [`abort`] could not do. Before anybody uses those sockets again.
pub(crate) fn abort_leftovers(stack: &mut Stack) {
    let bits = LEFTOVERS.swap(0, Ordering::Relaxed);
    if bits == 0 {
        return;
    }
    for index in 0..POOL_LEN {
        if bits & 1 << index != 0
            && let Some(handle) = pool_handle(index)
        {
            stack.sockets.get_mut::<tcp::Socket>(handle).abort();
        }
    }
    if bits & LISTENER != 0 {
        for handle in [stack.listen_handle, stack.next_handle] {
            stack.sockets.get_mut::<tcp::Socket>(handle).abort();
        }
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
    if !tls_busy() {
        let _ = with_stack(abort_leftovers);
    }
    Some(operation)
}

// --- Handle table ---------------------------------------------------------
/// The state of one plain socket of the pool: entry `i` is about `POOL[i]`, so
/// no two processes ever use the same one. System calls change it with
/// interrupts off, on the one processor.
struct Socket {
    state: AtomicU8,
    /// Whose it is, unless it is [`FREE`].
    pid: AtomicU32,
    /// Changes whenever this entry is given back.
    generation: AtomicU32,
    /// Remote address, retained so `TlsUpgrade` can reconnect to the same
    /// peer on the dedicated TLS pool socket.
    ip: AtomicU32,
    /// 1 once the handle refers to the TLS session (TLS owns its socket).
    tls: AtomicU8,
}

const FREE: u8 = 0;
/// Its process waits for the peer, and has no handle yet.
const CONNECTING: u8 = 1;
const OPEN: u8 = 2;

impl Socket {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(FREE),
            pid: AtomicU32::new(u32::MAX),
            generation: AtomicU32::new(0),
            ip: AtomicU32::new(0),
            tls: AtomicU8::new(0),
        }
    }
}

static SOCKS: [Socket; POOL_PLAIN] = [const { Socket::new() }; POOL_PLAIN];

/// Give the entry back. No handle to it is valid after this.
fn retire(index: usize) {
    let entry = &SOCKS[index];
    entry.state.store(FREE, Ordering::Relaxed);
    entry.tls.store(0, Ordering::Relaxed);
    entry.generation.fetch_add(1, Ordering::Relaxed);
}

/// Keep the existing tag and low index bits; the upper 32 bits carry the
/// generation, so a closed numeric handle cannot name its replacement.
fn encode(index: usize, generation: u32) -> i64 {
    (SOCK_TAG | ((generation as u64) << 32) | index as u64) as i64
}

/// Reusing one local port for every generation can make a quick page-to-page
/// navigation inherit the previous tuple's closing state. Rotate within a
/// bounded ephemeral range; different entries remain distinct and a retired
/// generation cannot collide with its immediate successor.
fn connection_port(base: u16, index: usize, generation: u32) -> u16 {
    let offset = (index as u32).wrapping_add(generation.wrapping_mul(POOL_PLAIN as u32))
        % u32::from(LOCAL_PORT_SPAN);
    base + offset as u16
}

fn find(handle: i64, pid: u32) -> Option<usize> {
    let h = handle as u64;
    if h & SOCK_TAG == 0 {
        return None;
    }
    let index = (h & (SOCK_TAG - 1)) as usize;
    let generation = (h >> 32) as u32;
    let entry = SOCKS.get(index)?;
    if entry.state.load(Ordering::Relaxed) != OPEN
        || entry.pid.load(Ordering::Relaxed) != pid
        || entry.generation.load(Ordering::Relaxed) != generation
    {
        return None;
    }
    Some(index)
}

/// Take a free socket for `pid`. [`retire`] gives it back, also after a failed
/// connect. Single-core, IF=0 syscall dispatch makes the check/store sequence
/// indivisible.
fn claim(pid: u32) -> Result<usize, i64> {
    if pid == 0 {
        return Err(EPERM);
    }
    let of = |entry: &Socket, state| entry.state.load(Ordering::Relaxed) == state;
    let mine = |entry: &&Socket| of(entry, OPEN) && entry.pid.load(Ordering::Relaxed) == pid;
    if SOCKS.iter().filter(mine).count() == POOL_PLAIN {
        return Err(EPERM); // it has as many as a process may have
    }
    // Without one, every socket has a live owner.
    let index = SOCKS
        .iter()
        .position(|entry| of(entry, FREE))
        .ok_or(EAGAIN)?;
    SOCKS[index].pid.store(pid, Ordering::Relaxed);
    SOCKS[index].state.store(CONNECTING, Ordering::Relaxed);
    Ok(index)
}

// --- TLS session ----------------------------------------------------------
type Session =
    embedded_tls::blocking::TlsConnection<'static, crate::tls::Stream<'static>, Aes128GcmSha256>;

struct SessionSlot(UnsafeCell<Option<Session>>);

// SAFETY: one core, IF=0 in the gate, and `tls_busy()` prevents a second
// borrow of the stack while a TLS session is live. The slot is touched
// only from these syscalls on the single boot core.
unsafe impl Sync for SessionSlot {}

static SESSION: SessionSlot = SessionSlot(UnsafeCell::new(None));

pub(crate) fn tls_busy() -> bool {
    // SAFETY: see `SessionSlot`. The Option tag is read atomically-ish on
    // one core with interrupts masked by the gate; no writer races it.
    unsafe { (*SESSION.0.get()).is_some() }
}

/// Close and forget any live TLS session. Called from `SockClose` and
/// `release_pid`; the connection borrows the kernel stack, so it must be
/// dropped before any other socket syscall creates a fresh `&mut Stack`.
fn drop_session() {
    // SAFETY: single core, IF=0 in the gate, and the calling PID owns the TLS
    // handle. No thread is parked with a borrow of the session: `sys_close` has
    // the network, which such a thread keeps, and `release_pid` runs after all
    // operations of the process are over.
    unsafe { *SESSION.0.get() = None };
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
        Some(ip) => ip, // local: no stack borrow, safe beside a TLS session
        None if whitelisted(name) => {
            // A live TLS session owns the only `&mut Stack`; a named DNS
            // query would alias it. Fail closed instead.
            if tls_busy() {
                return EPERM;
            }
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
    if tls_busy() {
        return EPERM;
    }
    let bytes = match userptr::validated_slice(ip_ptr, IP_CAP) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let mut octets = [0u8; IP_CAP];
    octets.copy_from_slice(bytes);
    let ip = Ipv4Address::new(octets[0], octets[1], octets[2], octets[3]);
    let pid = current_pid();
    let index = match claim(pid) {
        Ok(claimed) => claimed,
        Err(e) => return e,
    };
    let Some(handle) = pool_handle(index) else {
        retire(index);
        return EPERM; // integrator did not register the stack
    };
    let entry = &SOCKS[index];
    let generation = entry.generation.load(Ordering::Relaxed);
    let local_port = connection_port(LOCAL_PORT_BASE, index, generation);
    let connected = with_stack(|stack| {
        if !stack.online() {
            return false;
        }
        {
            let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
            if sock.is_open() {
                // Exclusive ownership proves this cannot be another live
                // process's connection; only an abandoned attempt is reset.
                sock.abort();
            }
        }
        stack.poll();
        if stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .connect(stack.iface.context(), (ip, port as u16), local_port)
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
    })
    .unwrap_or(false);
    if !connected {
        let _ = with_stack(|stack| {
            stack.sockets.get_mut::<tcp::Socket>(handle).abort();
        });
        retire(index);
        return EAGAIN;
    }
    entry
        .ip
        .store(u32::from_be_bytes(octets), Ordering::Relaxed);
    entry.state.store(OPEN, Ordering::Relaxed);
    encode(index, generation)
}

fn sys_send(handle: i64, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    let pid = current_pid();
    let Some(index) = find(handle, pid) else {
        return EINVAL;
    };
    let entry = &SOCKS[index];
    if entry.tls.load(Ordering::Relaxed) != 0 {
        let bytes = match userptr::validated_slice(buf, len as usize) {
            Ok(b) => b,
            Err(e) => return e,
        };
        // SAFETY: the only live `Session` was created by `TlsUpgrade` for
        // this PID; single core, IF=0, and `copy_out`/plain calls refuse
        // to touch the stack while it is live.
        let session = unsafe { &mut *SESSION.0.get() };
        let Some(conn) = session.as_mut() else {
            return EINVAL;
        };
        return crate::tls::at_once(|| {
            let Ok(n) = conn.write(bytes) else {
                return EAGAIN;
            };
            // What does not leave now goes with the next call.
            let _ = conn.flush();
            n as i64
        });
    }
    if tls_busy() {
        return EPERM;
    }
    let bytes = match userptr::validated_slice(buf, len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let Some(socket_handle) = pool_handle(index) else {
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
    let entry = &SOCKS[index];
    if len == 0 {
        return 0;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }
    if entry.tls.load(Ordering::Relaxed) != 0 {
        // SAFETY: see `sys_send`. The session belongs to this PID's handle.
        let session = unsafe { &mut *SESSION.0.get() };
        let Some(conn) = session.as_mut() else {
            return EINVAL;
        };
        let mut staged = [0u8; RECV_STAGE];
        let take = staged.len().min(len as usize);
        let read = crate::tls::at_once(|| {
            let _ = conn.flush(); // the rest of a record that did not fit
            conn.read(&mut staged[..take])
        });
        return match read {
            // orderly TLS close
            Ok(0) | Err(embedded_tls::TlsError::ConnectionClosed) => 0,
            Ok(n) => {
                let w = copy_out(buf, &staged[..n]);
                if w < 0 { w } else { n as i64 }
            }
            Err(_) => EAGAIN,
        };
    }
    if tls_busy() {
        return EPERM;
    }
    let Some(socket_handle) = pool_handle(index) else {
        return EINVAL;
    };
    // Bounded internal polling (≤64 iterations / 2 ms): short enough to
    // stay non-blocking from the process's point of view, long enough that
    // a just-sent request's reply normally arrives in the same syscall —
    // so the process rarely has to `Yield` and retry. Staging in kernel
    // memory keeps no `&mut` to user pages alive across `stack.poll()`.
    let mut staged = [0u8; RECV_STAGE];
    let got = with_stack(|stack| {
        let deadline = clock::now_ms() + 10;
        for _ in 0..64 {
            stack.poll();
            let sock = stack.sockets.get_mut::<tcp::Socket>(socket_handle);
            let take = staged.len().min(len as usize);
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
/// `Err` when the caller must leave the session alone. Two threads may close the
/// same `handle`: the second one to get the network finds it closed, and the
/// session may already be somebody else's. One that does not get the network
/// (its process was ended) may have the other one inside the session still;
/// [`release_pid`] drops it when all of them are out.
#[inline(never)]
fn send_the_rest(handle: i64) -> Result<(), i64> {
    let _operation = Operation::begin();
    if !crate::netstack::wait_until_free() {
        return Err(EAGAIN);
    }
    if find(handle, current_pid()).is_none() {
        return Err(EINVAL);
    }
    // SAFETY: as in `sys_send`. The caller owns the session, and while it waits
    // here nobody else gets to it: every call on it is refused to others, and
    // the operation puts off the end of this process.
    let Some(conn) = (unsafe { &mut *SESSION.0.get() }).as_mut() else {
        return Ok(());
    };
    let deadline = clock::now_ms() + CLOSE_MS;
    let mut idle = 0;
    // Any other error is a connection that ended: nobody would get the rest.
    while let Err(embedded_tls::TlsError::Io(embedded_io::ErrorKind::TimedOut)) =
        crate::tls::at_once(|| conn.flush())
    {
        if crate::netstack::is_late(deadline) {
            break;
        }
        crate::netstack::wait_for_network(&mut idle);
    }
    Ok(())
}

fn sys_close(handle: i64) -> i64 {
    let pid = current_pid();
    let Some(index) = find(handle, pid) else {
        return EINVAL;
    };
    let entry = &SOCKS[index];
    if entry.tls.load(Ordering::Relaxed) != 0 {
        if let Err(errno) = send_the_rest(handle) {
            return errno;
        }
        drop_session();
    } else {
        abort(1 << index);
    }
    retire(index);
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
    let host = match core::str::from_utf8(bytes) {
        Ok(h) => h,
        Err(_) => return EINVAL,
    };
    // Trust is fixed: only hosts whose pinned-root chain the existing TLS
    // milestone validates may be upgraded. No wildcard, no suffix match.
    if !whitelisted(host) {
        return EPERM;
    }
    // Check TLS busy early - already protects against concurrent upgrades.
    let pid = current_pid();
    let Some(index) = find(handle, pid) else {
        return EINVAL;
    };
    if tls_busy() {
        // Per docs/syscall-abi.md:104-105, errno 21's busy/unavailable case
        // uses EPERM (-13).
        return EPERM;
    }
    let entry = &SOCKS[index];
    let ip_packed = entry.ip.load(Ordering::Relaxed);
    let Some(handle_plain) = pool_handle(index) else {
        return EINVAL;
    };
    // Verify the TLS pool handle exists
    let _handle_tls = pool_handle(POOL_PLAIN);
    let Some(_handle_tls) = _handle_tls else {
        return EINVAL;
    };
    let raw = ip_packed.to_be_bytes();
    // IP stored as u32 in the entry, reconstructed for reference
    let _ip = Ipv4Address::new(raw[0], raw[1], raw[2], raw[3]);
    let local_port = connection_port(
        TLS_LOCAL_PORT_BASE,
        index,
        entry.generation.load(Ordering::Relaxed),
    );
    // The plain connection is dropped: `tls_open_soft` connects its own
    // socket to :443 against the same IP. The old handle is no longer usable.
    let _ = with_stack(|stack| {
        stack.sockets.get_mut::<tcp::Socket>(handle_plain).abort();
    });

    // Take the BUSY latch FIRST before writing any shared state.
    // This ensures proper ordering: latch -> parameters -> worker -> execution.
    // The latch prevents races with other syscalls using the big stack.
    if !bigstack::try_acquire_busy() {
        // Per docs/syscall-abi.md:104-105, return EPERM (-13) for busy/unavailable.
        return EPERM;
    }

    // Store parameters in static slots for the worker function on the big stack.
    // SAFETY: These are written only after BUSY is latched by this call
    // (IF=0, syscall path), read only by the worker function on the big stack.
    // The hostname is copied to a static buffer to provide 'static lifetime.
    let host_bytes = host.as_bytes();
    let copy_len = host_bytes.len().min(NAME_CAP);
    unsafe {
        core::ptr::copy_nonoverlapping(
            host_bytes.as_ptr(),
            (*TLS_HOST_BUF.0.get()).as_mut_ptr(),
            copy_len,
        );
        // Null-terminate
        core::ptr::write((*TLS_HOST_BUF.0.get()).as_mut_ptr().add(copy_len), 0u8);
    }

    unsafe {
        *TLS_POOL_INDEX_SLOT.0.get() = POOL_PLAIN as u16;
        *TLS_IP_SLOT.0.get() = ip_packed;
        *TLS_PORT_SLOT.0.get() = local_port;
        *TLS_HOST_LEN_SLOT.0.get() = copy_len as u16;
    };

    // SAFETY: The int 0x80 syscall uses a DPL3 interrupt gate (idt.rs line 24-27),
    // so IF=0 on entry. The worker lets other processes run while it waits for
    // the network; BUSY, taken above, keeps them off this stack until it ends.
    // The worker reads parameters from TLS_*_SLOT statics, calls tls_open_soft,
    // and writes result via bigstack::set_success/failure.
    unsafe { bigstack::set_worker(tls_worker) };

    let bigstack_result = bigstack::on_big_stack();

    match bigstack_result {
        None => {
            // BUSY latch was set - another operation is using the big stack.
            // Per docs/syscall-abi.md:104-105, return EPERM (-13) for busy/unavailable.
            EPERM
        }
        // Another thread closed the handle meanwhile: nobody could use or close
        // the session.
        Some(1) if find(handle, pid) != Some(index) => {
            drop_session();
            EINVAL
        }
        Some(1) => {
            // Worker reported success - handle the session storage
            entry.tls.store(1, Ordering::Relaxed);
            encode(index, entry.generation.load(Ordering::Relaxed))
        }
        Some(2) => {
            // The worker ran and the ordinary bounded handshake was refused.
            EAGAIN
        }
        Some(_) => {
            // Status zero means the worker never published a verdict; any
            // other value is invalid. Neither may borrow success's handle path.
            EPERM
        }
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

/// Release every socket a terminated process still owns. Optional
/// integrator line in the `Exit` path (without it the table keeps a
/// dead PID's entries, which no other PID can use).
pub fn release_pid(pid: u32) {
    for (index, entry) in SOCKS.iter().enumerate() {
        if entry.state.load(Ordering::Relaxed) == FREE || entry.pid.load(Ordering::Relaxed) != pid {
            continue;
        }
        if entry.tls.load(Ordering::Relaxed) != 0 {
            // `find` gives every TLS handle one PID, so this cannot drop a
            // different process's session. Dropping first releases its
            // exclusive stack borrow before any later plain-socket abort.
            drop_session();
        } else {
            abort(1 << index);
        }
        retire(index);
    }
}
