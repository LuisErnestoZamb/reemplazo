//! smoltcp integration: the NIC behind `phy::Device` ([`Nic`] — the
//! e1000 in QEMU, the sky2 on the real MacBook), the static storage
//! the stack lives in, and the `Stack` the boot chain and the shell
//! drive. The evaluation, verified facts and migration plan live in
//! `docs/smoltcp-eval.md`.
//!
//! Boot phases mirror the smoke's marker order exactly (all16
//! markers keep their meaning — only producers moved):
//!
//! ```text
//! set_static_ipv4 → prove_ping   → NET_OK (ARP-reply sniff) + PING_OK
//!                → wait_lease    → DHCP_OK (slirp values asserted)
//!                → resolve       → DNS_OK  → plain_get_smoke → TCP_OK
//! tls::https_smoke               → TLS_OK + HTTP_OK
//! ```
//!
//! The DHCP socket is added **only after PING_OK** (risk R7): a fresh
//! DHCP socket's first `poll()` reports `Deconfigured`, which would
//! wipe the static address the first two phases rely on.

use crate::clock;
use crate::e1000::E1000;
use crate::sky2::Sky2;
use crate::userland::turn;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use net::http;
use net::{SLIRP_GATEWAY, SLIRP_GUEST_IP};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet, SocketStorage};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::dhcpv4::{self, Event as DhcpEvent};
use smoltcp::socket::dns::{self, GetQueryResultError};
use smoltcp::socket::{icmp, tcp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{
    DnsQueryType, EthernetAddress, HardwareAddress, Icmpv4Packet, Icmpv4Repr, IpAddress, IpCidr,
    Ipv4Address, Ipv4Cidr,
};

/// Link state reported by the active NIC (re-exported so the shell
/// and `netinfo` only need this module) — see `crate::sky2::LinkState`.
pub use crate::sky2::LinkState;

/// Deadline for every boot/shell network operation: DHCP10 s, DNS10 s,
/// TCP10 s (smoltcp retransmits inside the window — spin counts are
/// gone, see docs/smoltcp-eval.md §6).
pub const OP_DEADLINE_MS: u64 = 10_000;
/// Time between two DHCP attempts after nobody answered one.
const DHCP_RETRY_MS: u64 = 30_000;
/// How long two ends take to agree on a speed.
const LINK_MS: u64 = 5_000;
/// Echo identity used everywhere (boot proof and shell `ping`): the
/// ICMP socket is bound to it once, so replies with other ids are
/// filtered by smoltcp itself.
const ECHO_ID: u16 = 0x5252;

fn fatal(msg: &str) -> ! {
    serial_println!("FATAL: net: {msg}");
    crate::halt()
}

/// Ethernet frame size we hand to/from the stack (14 B header +
/// 1500 B MTU) — also the bound of one e1000 ring slot.
pub const FRAME: usize = 1514;

/// Which NIC sits behind the stack: QEMU's Intel e1000 or the real
/// MacBook's Marvell 88E8053 (sky2). The stack only ever needs
/// `mac()`, transmit, receive and (for `netinfo`) link state, so this
/// enum is the whole abstraction — each arm owns its driver plus the
/// ARP-reply sniff state, which is shared behaviour of the RX path
/// (docs/smoltcp-eval.md §9: the boot chain prints `NET_OK` when the
/// gateway's ARP reply is seen on the wire, because smoltcp's
/// neighbor cache is private but the driver sees every frame).
pub enum Nic {
    /// QEMU's NIC (`kernel/src/e1000.rs`) — the only one CI can test.
    E1000 {
        dev: E1000,
        /// The stack resolved the gateway and a reply came back on RX.
        saw_arp_reply: bool,
    },
    /// The MacBook's NIC (`kernel/src/sky2.rs`) — silent in QEMU.
    Sky2 {
        dev: Sky2,
        /// Same sniff as the e1000 arm.
        saw_arp_reply: bool,
    },
}

impl Nic {
    /// Wrap an initialized e1000.
    pub fn e1000(dev: E1000) -> Self {
        Nic::E1000 {
            dev,
            saw_arp_reply: false,
        }
    }

    /// Wrap an initialized sky2.
    pub fn sky2(dev: Sky2) -> Self {
        Nic::Sky2 {
            dev,
            saw_arp_reply: false,
        }
    }

    /// Driver name for log lines (`FATAL: <kind>: …`, `netinfo`).
    pub fn kind(&self) -> &'static str {
        match self {
            Nic::E1000 { .. } => "e1000",
            Nic::Sky2 { .. } => "sky2",
        }
    }

    /// The station MAC address of the active driver.
    pub fn mac(&self) -> [u8; 6] {
        match self {
            Nic::E1000 { dev, .. } => dev.mac(),
            Nic::Sky2 { dev, .. } => dev.mac(),
        }
    }

    /// Send one Ethernet frame through the active driver.
    pub fn send_frame(&mut self, frame: &[u8]) -> Result<(), &'static str> {
        let sent = match self {
            Nic::E1000 { dev, .. } => dev.transmit(frame),
            Nic::Sky2 { dev, .. } => dev.transmit(frame),
        };
        // Driver-boundary counters (D-53): the first real sky2 frame had no
        // observer, so a silent TX or a silent RX was indistinguishable from a
        // dead link. Counted here, at the only place both NICs share, so the
        // number is "frames the wire saw", not "frames smoltcp asked for".
        if sent.is_ok() {
            TX_FRAMES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        } else {
            TX_ERRORS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        sent
    }

    /// Poll one Ethernet frame from the active driver.
    pub fn recv_frame(&mut self, buf: &mut [u8]) -> Option<usize> {
        let len = match self {
            Nic::E1000 { dev, .. } => dev.receive(buf),
            Nic::Sky2 { dev, .. } => dev.receive(buf),
        };
        if len.is_some() {
            RX_FRAMES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        len
    }

    /// Did the gateway's ARP reply pass through the driver yet?
    pub fn saw_arp_reply(&self) -> bool {
        match self {
            Nic::E1000 { saw_arp_reply, .. } | Nic::Sky2 { saw_arp_reply, .. } => *saw_arp_reply,
        }
    }

    /// Same filter the old `arp_resolve` used: an ARP *reply* whose
    /// sender protocol address is the gateway and whose destination
    /// MAC is ours (raw offsets — this must not depend on the frame
    /// helpers the migration deletes).
    fn sniff_arp_reply(&mut self, frame: &[u8]) {
        if frame.len() < 42 {
            return;
        }
        if frame[12..14] != [0x08, 0x06] {
            return; // not Ethernet/ARP
        }
        if frame[20..22] != [0x00, 0x02] {
            return; // not a reply
        }
        if frame[28..32] != SLIRP_GATEWAY {
            return; // not from the gateway we are resolving
        }
        if frame[0..6] != self.mac() {
            return; // not addressed to us
        }
        match self {
            Nic::E1000 { saw_arp_reply, .. } | Nic::Sky2 { saw_arp_reply, .. } => {
                *saw_arp_reply = true
            }
        }
    }

    /// Link state of the active NIC (the sky2 reads its PHY live; the
    /// e1000 driver does not track link).
    pub fn link(&self) -> LinkState {
        match self {
            Nic::E1000 { .. } => LinkState::Unknown,
            Nic::Sky2 { dev, .. } => dev.link(),
        }
    }

    /// Can frames leave the machine? Costs no hardware access.
    pub fn has_link(&self) -> bool {
        match self {
            _ if NIC_OFF.load(Ordering::Relaxed) => false,
            Nic::E1000 { .. } => true,
            Nic::Sky2 { dev, .. } => dev.has_link(),
        }
    }

    /// Can the card take a frame now?
    fn ready(&mut self) -> bool {
        if NIC_OFF.load(Ordering::Relaxed) {
            return false;
        }
        let ready = match self {
            Nic::E1000 { dev, .. } => dev.can_send(),
            Nic::Sky2 { dev, .. } => dev.can_send(),
        };
        ready.unwrap_or_else(|why| {
            self.broken(why);
            false
        })
    }

    /// The card cannot be trusted any more. A boot proof stops here. With
    /// somebody at the machine the card is switched off, so that it touches no
    /// memory, and listed as one that does not work.
    fn broken(&mut self, why: &str) {
        if !SOFT_TX.load(Ordering::Relaxed) {
            serial_println!("FATAL: {}: {why}", self.kind());
            crate::halt();
        }
        if NIC_OFF.swap(true, Ordering::Relaxed) {
            return;
        }
        match self {
            Nic::E1000 { dev, .. } => dev.stop(),
            Nic::Sky2 { dev, .. } => dev.stop(),
        }
        crate::drivers::nic_is_off();
        serial_println!("net: {} switched off: {why}", self.kind());
    }

    /// RX frames the driver had to drop, when it keeps a counter
    /// (today: the sky2's transmit-wait scratch overflow).
    pub fn rx_dropped(&self) -> Option<u32> {
        match self {
            Nic::E1000 { .. } => None,
            Nic::Sky2 { dev, .. } => Some(dev.rx_dropped()),
        }
    }

    /// The driver's TX size-class statistics line (`sky2: tx …`, the
    /// issue-#1 instrumentation), formatted into `out` — `None` when the
    /// active driver does not track size classes (the e1000).
    pub fn tx_stats_line(&self, out: &mut [u8]) -> Option<usize> {
        match self {
            Nic::E1000 { .. } => None,
            Nic::Sky2 { dev, .. } => Some(dev.format_tx_stats(out)),
        }
    }
}

/// Historical name of the stack's device type, kept as an alias of
/// [`Nic`] so `tls.rs` — frozen for the sky2 milestone — compiles
/// untouched. New code should name [`Nic`].
pub type E1000Phy = Nic;

/// RX token: one frame copied out of the ring (the slot is reclaimed
/// inside `E1000::receive`, before the token is even handed over).
pub struct Rx {
    frame: [u8; FRAME],
    len: usize,
}

impl RxToken for Rx {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.frame[..self.len])
    }
}

/// TX token: fills a scratch frame through the closure, then commits
/// it to the active driver — the "payload written, descriptor
/// published" pairing `E1000::transmit` / `Sky2::transmit` implement.
pub struct Tx<'a> {
    nic: &'a mut Nic,
}

/// Somebody uses this machine: the desktop or the tab shell runs. There a
/// broken network card is switched off and everything else goes on
/// ([`Nic::broken`]). Every other boot is a proof and keeps the fail-closed
/// halt. Nothing turns this off.
static SOFT_TX: AtomicBool = AtomicBool::new(false);
/// The card was switched off for good.
static NIC_OFF: AtomicBool = AtomicBool::new(false);

/// Driver-boundary frame counters (D-53). Incremented at `Nic::send_frame`
/// and `Nic::recv_frame` — the one place every NIC shares — so `tx` counts
/// frames the driver accepted and the wire left, and `rx` counts frames the
/// driver really produced. A zero on the real machine therefore localises the
/// failure: `tx>0, rx=0` is a receive-path or link problem, `tx=0` a stack that
/// never transmitted, `err>0` a transmit ring that refused the frame.
static TX_FRAMES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static RX_FRAMES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static TX_ERRORS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// `(tx frames, rx frames, failed transmits)` since boot.
pub fn frame_counters() -> (u64, u64, u64) {
    (
        TX_FRAMES.load(core::sync::atomic::Ordering::Relaxed),
        RX_FRAMES.load(core::sync::atomic::Ordering::Relaxed),
        TX_ERRORS.load(core::sync::atomic::Ordering::Relaxed),
    )
}

/// See [`SOFT_TX`].
pub(crate) fn set_soft_tx() {
    SOFT_TX.store(true, Ordering::Relaxed);
}

impl TxToken for Tx<'_> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut buf = [0u8; FRAME];
        let result = f(&mut buf[..len]);
        if let Err(e) = self.nic.send_frame(&buf[..len]) {
            self.nic.broken(e);
        }
        result
    }
}
impl Nic {
    /// Let the next poll take frames again. Whoever polls the interface calls
    /// this first, or it hears nothing.
    pub(crate) fn refill(&mut self) {
        RX_LEFT.store(RX_PER_POLL, Ordering::Relaxed);
    }
}

impl Device for Nic {
    type RxToken<'a>
        = Rx
    where
        Self: 'a;
    type TxToken<'a>
        = Tx<'a>
    where
        Self: 'a;

    fn receive(&mut self, _timestamp: Instant) -> Option<(Rx, Tx<'_>)> {
        let left = RX_LEFT.load(Ordering::Relaxed);
        if left == 0 || !self.ready() {
            return None; // no turn, or an answer could not leave: the frame waits
        }
        RX_LEFT.store(left - 1, Ordering::Relaxed);
        let mut frame = [0u8; FRAME];
        let len = self.recv_frame(&mut frame)?;
        self.sniff_arp_reply(&frame[..len]);
        Some((Rx { frame, len }, Tx { nic: self }))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Tx<'_>> {
        self.ready().then_some(Tx { nic: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = FRAME; // default is 0 — must be set
        caps.max_burst_size = Some(16); // matches the e1000 ring
        caps
    }
}

/// What the DHCP lease gave us — kept for the shell's `netinfo` and
/// for the boot assertions (the old parser regression tests).
#[derive(Debug, Clone, Copy)]
pub struct LeaseInfo {
    pub address: Ipv4Cidr,
    pub router: Option<Ipv4Address>,
    /// DNS servers from the lease (at most `DHCP_MAX_DNS_SERVER_COUNT`
    /// fit; `count` says how many of the slots are real).
    pub dns: [Ipv4Address; 4],
    pub dns_count: usize,
}

/// Fruitless polls before [`wait_for_network`] sleeps: a reply from the local
/// network arrives well within them.
const BUSY_POLLS: u32 = 1024;
/// A system call is sleeping in the middle of using the stack. Other programs
/// may be running, and must not touch it.
static WAITING: AtomicBool = AtomicBool::new(false);

/// One step of a loop that polls the stack until something arrives. `idle`
/// counts the polls since there was progress.
///
/// In a system call interrupts are off, so without the sleep the clock would
/// stand still: no deadline would pass, smoltcp would never retransmit, and
/// the CPU would spin at full speed.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn wait_for_network(idle: &mut u32) {
    *idle += 1;
    if *idle < BUSY_POLLS || crate::power::interrupts_enabled() {
        core::hint::spin_loop();
        return;
    }
    WAITING.store(true, Ordering::Relaxed);
    if turn::may_share() {
        turn::pause(crate::pit::ticks() + 1);
    } else {
        // SAFETY: interrupts are only off here inside a system call, long after
        // the timer was armed. No scheduler borrow is live in a network wait,
        // and the timer's own use of the stack is held off by `WAITING`.
        unsafe { crate::power::idle_syscall() };
    }
    WAITING.store(false, Ordering::Relaxed);
}

/// Is it time to give up a wait? Also when its program was ended meanwhile, or
/// the person cancelled it.
pub(crate) fn is_late(deadline_ms: u64) -> bool {
    clock::now_ms() > deadline_ms || turn::dying() || given_up()
}

/// When [`cancellable`] gives up; 0 outside it.
static LIMIT_MS: AtomicU64 = AtomicU64::new(0);
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Run `f`, whose waits for the network all end when the person presses Escape
/// or after `limit_ms`. Also tells whether it was Escape. Every other key
/// pressed meanwhile is lost. Before the first program only: from then on the
/// keys belong to the programs.
pub(crate) fn cancellable<R>(limit_ms: u64, f: impl FnOnce() -> R) -> (R, bool) {
    CANCELLED.store(false, Ordering::Relaxed);
    LIMIT_MS.store(clock::now_ms() + limit_ms, Ordering::Relaxed);
    let result = f();
    LIMIT_MS.store(0, Ordering::Relaxed);
    (result, CANCELLED.load(Ordering::Relaxed))
}

fn given_up() -> bool {
    static LOOKED: AtomicU64 = AtomicU64::new(0);
    let limit = LIMIT_MS.load(Ordering::Relaxed);
    if limit == 0 {
        return false;
    }
    // The keyboard is slow to read, and nobody types faster than the ticks.
    let now = crate::pit::ticks();
    if LOOKED.swap(now, Ordering::Relaxed) != now
        && let Some(crate::keyboard::Key::Esc) = crate::keyboard::next_event()
    {
        CANCELLED.store(true, Ordering::Relaxed);
    }
    CANCELLED.load(Ordering::Relaxed) || clock::now_ms() > limit
}

/// Wait until no other program is in the middle of using the stack. `false`
/// when this one cannot wait for it. Within a [`turn::Operation`].
pub(crate) fn wait_until_free() -> bool {
    while in_use() {
        if !turn::may_share() || turn::dying() {
            return false;
        }
        turn::pause(crate::pit::ticks() + 1);
    }
    true
}

/// Set while a remote command runs.
static HELD: AtomicBool = AtomicBool::new(false);

/// Keep the timer and the other programs off the stack while a system call has
/// it for longer than its own network waits.
pub(crate) fn hold(on: bool) {
    HELD.store(on, Ordering::Relaxed);
}

/// Is a system call in the middle of using the stack? The timer must not touch
/// it.
pub(crate) fn in_use() -> bool {
    WAITING.load(Ordering::Relaxed) || HELD.load(Ordering::Relaxed)
}

/// Frames that the current poll may still take. A flood must not keep the
/// kernel, and least of all the timer tick, from everything else.
static RX_LEFT: AtomicU32 = AtomicU32::new(0);
const RX_PER_POLL: u32 = 64;

/// One TCP receive buffer. It caps a download at one buffer per round trip,
/// and stays below what the NIC rings hold between two polls.
const RX_BUFFER: usize = 16 * 1024;

/// Everything the stack lives in, `const`-constructible for a
/// `static mut` (the same idiom as the TLS record buffers).
pub struct Storage {
    pub slots: [SocketStorage<'static>; 15],
    /// First connection (the plain-HTTP proof).
    pub tcp_rx: [u8; RX_BUFFER],
    pub tcp_tx: [u8; 4096],
    /// Second connection (TLS): a socket in TIME-WAIT cannot be
    /// reused for ten seconds — the smoke has no budget for that.
    pub tcp2_rx: [u8; RX_BUFFER],
    pub tcp2_tx: [u8; 4096],
    /// Third connection (`git ls-remote` over TLS): same TIME-WAIT
    /// reason — each sequential connection needs its own socket.
    pub tcp3_rx: [u8; RX_BUFFER],
    pub tcp3_tx: [u8; 4096],
    /// Fourth connection (SSH banner + KEXINIT, milestone S1): same
    /// TIME-WAIT reason — each sequential connection needs its own.
    pub tcp4_rx: [u8; RX_BUFFER],
    pub tcp4_tx: [u8; 4096],
    /// Fifth connection (AI chat POST against the mock, milestone A3):
    /// same TIME-WAIT reason — each sequential connection needs its own.
    pub tcp5_rx: [u8; RX_BUFFER],
    pub tcp5_tx: [u8; 4096],
    /// Sixth connection (plain HTTP, local port 49164): intermediate
    /// redirects abort (RST, no TIME-WAIT) so this socket recycles.
    pub tcp6_rx: [u8; RX_BUFFER],
    pub tcp6_tx: [u8; 4096],
    /// Seventh connection (TLS, local port 49165), recycled the same way
    /// between sequential exchanges.
    pub tcp7_rx: [u8; RX_BUFFER],
    pub tcp7_tx: [u8; 4096],
    /// Eighth connection (git fetch, milestone G3): the smart-HTTP
    /// POST carrying the want/deepen/done request and the pack reply
    /// (local port 49166). The pack is far larger than this buffer —
    /// smoltcp refills it as [`tls::tls_post`] drains, so its size is
    /// throughput, not a limit.
    pub tcp8_rx: [u8; RX_BUFFER],
    pub tcp8_tx: [u8; 4096],
    /// Ninth connection (S5 sshd harness probe client, local port
    /// 49167): the client VM dials the peer VM's sshd.
    pub tcp9_rx: [u8; RX_BUFFER],
    pub tcp9_tx: [u8; 4096],
    /// The sshd listener (S5): created closed, `listen(2222)` is called
    /// only when a disk carries a server key — a diskless boot never
    /// touches a port, so the 27-marker `smoke` chain is neutral.
    pub tcp10_rx: [u8; RX_BUFFER],
    pub tcp10_tx: [u8; 4096],
    /// The netlog listener (serial over TCP, port 2224): created
    /// closed; `netlog_listen` is called **only** by the hardware
    /// bring-up mode (`kernel/src/hwtest.rs`), so a normal boot never
    /// opens the port and never answers a SYN on it.
    pub tcp11_rx: [u8; RX_BUFFER],
    pub tcp11_tx: [u8; 4096],
    /// The one-shot screenshot listener (packet 46, :2226): created
    /// closed, armed **only** by an authenticated ssh `copy` exec, and
    /// disarmed after one transfer. Normal boots never listen on it.
    pub tcp12_rx: [u8; RX_BUFFER],
    pub tcp12_tx: [u8; 4096],
    pub icmp_rx_pkts: [icmp::PacketMetadata; 1],
    pub icmp_rx: [u8; 256],
    pub icmp_tx_pkts: [icmp::PacketMetadata; 1],
    pub icmp_tx: [u8; 256],
    pub dns_queries: [Option<dns::DnsQuery>; 1],
    pub dns_servers: [IpAddress; 1],
}

/// The ICMP socket's `'static` buffers, kept as pointers so the socket can be
/// rebuilt after an unanswered echo ([`Stack::reset_icmp`]).
struct IcmpBuffers {
    rx_pkts: *mut [icmp::PacketMetadata; 1],
    rx: *mut [u8; 256],
    tx_pkts: *mut [icmp::PacketMetadata; 1],
    tx: *mut [u8; 256],
}

impl IcmpBuffers {
    /// A fresh, empty ICMP socket over the buffers.
    ///
    /// # Safety
    /// No other socket over these buffers may be alive.
    unsafe fn socket(&self) -> icmp::Socket<'static> {
        // SAFETY: the pointers come from exclusive `'static` borrows, so they
        // are valid and aligned for good; the caller rules out a second user.
        let (rx_pkts, rx, tx_pkts, tx) = unsafe {
            (
                &mut *self.rx_pkts,
                &mut *self.rx,
                &mut *self.tx_pkts,
                &mut *self.tx,
            )
        };
        icmp::Socket::new(
            icmp::PacketBuffer::new(&mut rx_pkts[..], &mut rx[..]),
            icmp::PacketBuffer::new(&mut tx_pkts[..], &mut tx[..]),
        )
    }
}

impl Storage {
    pub const fn new() -> Self {
        Storage {
            slots: [SocketStorage::EMPTY; 15],
            tcp_rx: [0; RX_BUFFER],
            tcp_tx: [0; 4096],
            tcp2_rx: [0; RX_BUFFER],
            tcp2_tx: [0; 4096],
            tcp3_rx: [0; RX_BUFFER],
            tcp3_tx: [0; 4096],
            tcp4_rx: [0; RX_BUFFER],
            tcp4_tx: [0; 4096],
            tcp5_rx: [0; RX_BUFFER],
            tcp5_tx: [0; 4096],
            tcp6_rx: [0; RX_BUFFER],
            tcp6_tx: [0; 4096],
            tcp7_rx: [0; RX_BUFFER],
            tcp7_tx: [0; 4096],
            tcp8_rx: [0; RX_BUFFER],
            tcp8_tx: [0; 4096],
            tcp9_rx: [0; RX_BUFFER],
            tcp9_tx: [0; 4096],
            tcp10_rx: [0; RX_BUFFER],
            tcp10_tx: [0; 4096],
            tcp11_rx: [0; RX_BUFFER],
            tcp11_tx: [0; 4096],
            tcp12_rx: [0; RX_BUFFER],
            tcp12_tx: [0; 4096],
            icmp_rx_pkts: [icmp::PacketMetadata::EMPTY; 1],
            icmp_rx: [0; 256],
            icmp_tx_pkts: [icmp::PacketMetadata::EMPTY; 1],
            icmp_tx: [0; 256],
            dns_queries: [None; 1],
            dns_servers: [IpAddress::Ipv4(Ipv4Address::UNSPECIFIED); 1],
        }
    }
}

/// Single-use stack storage (see `READ_STORAGE`-style SAFETY in
/// tls.rs): written once by [`Stack::new`] on a single core; the only
/// handler in play (IRQ0) never touches it.
static mut STORAGE: Storage = Storage::new();

/// The stack: interface + driver + socket set + the handles the boot
/// phases and the shell drive, all static-backed (no allocator).
pub struct Stack {
    pub iface: Interface,
    pub dev: Nic,
    pub sockets: SocketSet<'static>,
    pub tcp_handle: SocketHandle,
    pub tcp2_handle: SocketHandle,
    pub tcp3_handle: SocketHandle,
    pub tcp4_handle: SocketHandle,
    /// AI chat POST against the mock (A3).
    pub tcp5_handle: SocketHandle,
    /// Browser fetch (B1): plain-HTTP redirect hop, local port 49164.
    pub tcp6_handle: SocketHandle,
    /// Browser fetch (B1): TLS hop, local port 49165.
    pub tcp7_handle: SocketHandle,
    /// git fetch (G3): the smart-HTTP POST that carries the pack,
    /// local port 49166 — like every sequential smoke connection it
    /// needs its own socket (TIME-WAIT).
    pub tcp8_handle: SocketHandle,
    /// S5 sshd harness probe client (local port 49167).
    pub tcp9_handle: SocketHandle,
    /// The one server socket of the socket system calls: `Closed` until
    /// `sock_bind` puts it in `Listen`.
    pub listen_handle: SocketHandle,
    /// netlog listener (serial over TCP, :2224): a socket that stays
    /// `Closed` until [`Stack::netlog_listen`] puts it in `Listen` —
    /// which only the hardware bring-up mode does.
    pub netlog_handle: SocketHandle,
    /// netlog armed by [`Stack::netlog_listen`]: `pump` returns
    /// after this bool test is `false`, which is every normal boot.
    pub netlog_enabled: bool,
    /// The one-shot screenshot listener (`:2226`, packet 46): created
    /// closed and put into `Listen` only by `screenshot::arm` (boots
    /// without the services pump) or `screenshot::pump` (the combined
    /// mode's timer slice) — both reachable only after the authenticated
    /// ssh `screenshot` exec records the arm.
    pub shot_handle: SocketHandle,
    /// A netlog client is connected and being streamed (session
    /// state: history replay → live tail → reset on disconnect).
    pub netlog_streaming: bool,
    /// Absolute ring cursor of the current netlog session.
    pub netlog_cursor: u64,
    /// Bytes that fell out of the ring but are not yet reported to
    /// the client (the report line waits for tx-buffer space).
    pub netlog_report: u64,
    /// Deadline (ms) of the netlog listener's half-open connection
    /// (D-58): set when the socket is first seen in `SynReceived`,
    /// cleared on `Listen`/`Established`. The service has no idle
    /// timeout (a quiet established client must live), so this is the
    /// only bound on an abandoned handshake — without it the listener's
    /// 4-tuple stays pinned and the service is deaf for the rest of the
    /// boot.
    pub netlog_syn_deadline: u64,
    pub icmp_handle: SocketHandle,
    icmp_buffers: IcmpBuffers,
    pub dns_handle: SocketHandle,
    /// Added only after PING_OK (R7 — see module docs).
    pub dhcp_handle: Option<SocketHandle>,
    /// The combined-mode lazy DHCP attempt is active (packet 46 §2
    /// increment 3): one non-blocking step per pump tick until a lease or
    /// the deadline. `wait_lease` never runs in this mode.
    lazy_dhcp_active: bool,
    /// Wall-clock deadline (ms) of the lazy attempt; past it the attempt
    /// stops and prints `TABSHELL_DHCP_TIMEOUT` once — the static address
    /// keeps working.
    lazy_dhcp_deadline: u64,
    /// See [`Self::use_dhcp`].
    dhcp_on_demand: bool,
    /// Until then a link that is not up yet may still come.
    link_due_ms: u64,
    /// No new DHCP attempt before this time.
    dhcp_retry_ms: u64,
    /// The network may have changed since the lease.
    lease_doubtful: bool,
    /// The lazy attempt's outcome for the fixed status bar (D-54):
    /// `mmpolicy::DHCP_PENDING` until a lease or the deadline, then
    /// `DHCP_OK` or `DHCP_TIMEOUT`. Read and written only with interrupts
    /// masked on the single core (the pump paths), never concurrently.
    lazy_dhcp_state: u8,
    /// The leased address; meaningful only when `lazy_dhcp_state` is
    /// `DHCP_OK`.
    lazy_dhcp_address: Ipv4Address,
    /// The applied lease, for `netinfo`.
    pub lease: Option<LeaseInfo>,
}

impl Stack {
    /// Wrap the initialized NIC (`Nic::e1000` in QEMU, `Nic::sky2`
    /// on the MacBook). `random_seed` is **mandatory**
    /// (risk R1 of docs/smoltcp-eval.md): smoltcp draws TCP ISNs,
    /// source ports and DHCP transaction ids from an sPCG32 seeded
    /// here — default 0 would be a per-boot-constant ISN stream, a
    /// regression against the CSPRNG defense in `entropy.rs`.
    pub fn new(nic: Nic, random_seed: u64) -> Self {
        // SAFETY: single-use static (see STORAGE); single core, the
        // IRQ0 handler never touches it.
        let storage: &'static mut Storage = unsafe { &mut *addr_of_mut!(STORAGE) };
        let Storage {
            slots,
            tcp_rx,
            tcp_tx,
            tcp2_rx,
            tcp2_tx,
            tcp3_rx,
            tcp3_tx,
            tcp4_rx,
            tcp4_tx,
            tcp5_rx,
            tcp5_tx,
            tcp6_rx,
            tcp6_tx,
            tcp7_rx,
            tcp7_tx,
            tcp8_rx,
            tcp8_tx,
            tcp9_rx,
            tcp9_tx,
            tcp10_rx,
            tcp10_tx,
            tcp11_rx,
            tcp11_tx,
            tcp12_rx,
            tcp12_tx,
            icmp_rx_pkts,
            icmp_rx,
            icmp_tx_pkts,
            icmp_tx,
            dns_queries,
            dns_servers,
        } = storage;
        dns_servers[0] = IpAddress::Ipv4(Ipv4Address::new(
            net::SLIRP_DNS[0],
            net::SLIRP_DNS[1],
            net::SLIRP_DNS[2],
            net::SLIRP_DNS[3],
        ));

        let mut dev = nic;
        let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(dev.mac())));
        config.random_seed = random_seed; // R1 condition
        let iface = Interface::new(config, &mut dev, clock::now());

        let mut sockets = SocketSet::new(&mut slots[..]);
        let tcp_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp_rx[..]),
            tcp::SocketBuffer::new(&mut tcp_tx[..]),
        ));
        let tcp2_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp2_rx[..]),
            tcp::SocketBuffer::new(&mut tcp2_tx[..]),
        ));
        let tcp3_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp3_rx[..]),
            tcp::SocketBuffer::new(&mut tcp3_tx[..]),
        ));
        let tcp4_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp4_rx[..]),
            tcp::SocketBuffer::new(&mut tcp4_tx[..]),
        ));
        let tcp5_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp5_rx[..]),
            tcp::SocketBuffer::new(&mut tcp5_tx[..]),
        ));
        let tcp6_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp6_rx[..]),
            tcp::SocketBuffer::new(&mut tcp6_tx[..]),
        ));
        let tcp7_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp7_rx[..]),
            tcp::SocketBuffer::new(&mut tcp7_tx[..]),
        ));
        let tcp8_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp8_rx[..]),
            tcp::SocketBuffer::new(&mut tcp8_tx[..]),
        ));
        let tcp9_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp9_rx[..]),
            tcp::SocketBuffer::new(&mut tcp9_tx[..]),
        ));
        let listen_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp10_rx[..]),
            tcp::SocketBuffer::new(&mut tcp10_tx[..]),
        ));
        // netlog (serial over TCP): same closed-until-listen shape as
        // the sshd listener, one buffer pair more. Deliberately **not**
        // in the timeout/congestion loop below: a netlog client may sit
        // quiet between lines, so the connection must live until the
        // client hangs up — no smoltcp idle timeout.
        let netlog_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp11_rx[..]),
            tcp::SocketBuffer::new(&mut tcp11_tx[..]),
        ));
        // The one-shot screenshot listener (packet 46): same
        // closed-until-armed shape. It is deliberately **not** in the
        // timeout loop below — its own arm deadline and bounded row
        // batches are the whole lifecycle.
        let shot_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut tcp12_rx[..]),
            tcp::SocketBuffer::new(&mut tcp12_tx[..]),
        ));
        let icmp_buffers = IcmpBuffers {
            rx_pkts: icmp_rx_pkts,
            rx: icmp_rx,
            tx_pkts: icmp_tx_pkts,
            tx: icmp_tx,
        };
        // SAFETY: the pointers were just made from the exclusive `'static`
        // borrows of `storage`, and no socket uses them yet.
        let icmp_handle = sockets.add(unsafe { icmp_buffers.socket() });
        let dns_handle = sockets.add(dns::Socket::new(&dns_servers[..], &mut dns_queries[..]));
        for handle in [
            tcp_handle,
            tcp2_handle,
            tcp3_handle,
            tcp4_handle,
            tcp5_handle,
            tcp6_handle,
            tcp7_handle,
            tcp8_handle,
            tcp9_handle,
        ] {
            // With `socket-tcp-reno` enabled Reno is already the
            // default; setting it documents the choice (cubic is f64
            // and deliberately off — docs/smoltcp-eval.md §1.2).
            sockets
                .get_mut::<tcp::Socket>(handle)
                .set_congestion_control(tcp::CongestionControl::Reno);
            sockets
                .get_mut::<tcp::Socket>(handle)
                .set_timeout(Some(Duration::from_secs(10)));
        }

        Stack {
            iface,
            dev,
            sockets,
            tcp_handle,
            tcp2_handle,
            tcp3_handle,
            tcp4_handle,
            tcp5_handle,
            tcp6_handle,
            tcp7_handle,
            tcp8_handle,
            tcp9_handle,
            listen_handle,
            netlog_handle,
            netlog_enabled: false,
            netlog_streaming: false,
            netlog_cursor: 0,
            netlog_report: 0,
            netlog_syn_deadline: 0,
            shot_handle,
            icmp_handle,
            icmp_buffers,
            dns_handle,
            dhcp_handle: None,
            lazy_dhcp_active: false,
            lazy_dhcp_deadline: 0,
            dhcp_on_demand: false,
            link_due_ms: 0,
            dhcp_retry_ms: 0,
            lease_doubtful: false,
            lazy_dhcp_state: mmpolicy::DHCP_PENDING,
            lazy_dhcp_address: Ipv4Address::UNSPECIFIED,
            lease: None,
        }
    }

    /// Put the netlog socket into `Listen` on `port` (milestone
    /// netlog): the serial ring served to one TCP client at a time
    /// through `netlog::pump`. Called **only** by the hardware
    /// bring-up mode (`kernel/src/hwtest.rs`) — every other boot
    /// leaves the socket `Closed`, so `netlog::pump` exits on its
    /// bool test and no port is ever touched (the smoke's neutrality
    /// requirement). No idle timeout is set: a client may sit quiet
    /// between log lines; the connection ends when the *client*
    /// hangs up.
    pub fn netlog_listen(&mut self, port: u16) -> bool {
        let sock = self.sockets.get_mut::<tcp::Socket>(self.netlog_handle);
        if sock.is_open() {
            sock.abort();
        }
        self.netlog_syn_deadline = 0;
        let ok = sock.listen(port).is_ok();
        if ok {
            self.netlog_enabled = true;
        }
        ok
    }

    /// Put the screenshot socket into `Listen` on `port` for the armed
    /// peer (packet 46). Called only from `screenshot` (the module owns
    /// the whole lifecycle): `arm` for a boot without the services pump,
    /// `pump` for the combined mode's timer slice — never at boot. A
    /// short idle timeout bounds a peer that connects and stalls; the
    /// dump itself is bounded by the arm deadline and the row-batch
    /// budget.
    pub fn screenshot_listen(&mut self, port: u16, timeout_secs: u64) -> bool {
        let sock = self.sockets.get_mut::<tcp::Socket>(self.shot_handle);
        if sock.is_open() {
            sock.abort();
        }
        sock.set_timeout(Some(Duration::from_secs(timeout_secs)));
        sock.listen(port).is_ok()
    }

    /// Run one stack iteration: ingress, egress, timers. Every phase
    /// loops on this (docs/smoltcp-eval.md §4-M2). The netlog pump
    /// runs last — one bool test unless `netlog_listen` armed it — and
    /// the screenshot pump right after it, likewise inert until an
    /// authenticated exec armed the one-shot port (packet 46).
    pub fn poll(&mut self) {
        self.dev.refill();
        self.iface
            .poll(clock::now(), &mut self.dev, &mut self.sockets);
        crate::netlog::pump(self);
        crate::screenshot::pump(self);
    }

    /// Static addressing for the pre-DHCP phase: the smoke's
    /// NET_OK/PING_OK have always used slirp's guest address, and DHCP
    /// sources 0.0.0.0 regardless, so the DISCOVER is unaffected
    /// (docs/smoltcp-eval.md §7).
    pub fn set_static_ipv4(&mut self) {
        self.set_static_ipv4_at(SLIRP_GUEST_IP, 24, SLIRP_GATEWAY);
    }

    /// The same assignment for a caller-chosen address — the hardware
    /// bring-up mode (`kernel/src/hwtest.rs`) uses the real LAN's
    /// numbers, where the slirp constants do not apply.
    pub fn set_static_ipv4_at(&mut self, addr: [u8; 4], prefix: u8, gateway: [u8; 4]) {
        let guest = Ipv4Address::new(addr[0], addr[1], addr[2], addr[3]);
        let gateway = Ipv4Address::new(gateway[0], gateway[1], gateway[2], gateway[3]);
        self.iface.update_ip_addrs(|addrs| {
            addrs.clear();
            let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(guest, prefix)));
        });
        let _ = self.iface.routes_mut().add_default_ipv4_route(gateway);
        // Slirp answers DNS on its own address, which the socket starts with;
        // on a real LAN the router does.
        if gateway.octets() != SLIRP_GATEWAY {
            self.sockets
                .get_mut::<dns::Socket>(self.dns_handle)
                .update_servers(&[IpAddress::Ipv4(gateway)]);
        }
    }

    /// Push an **additional** address (the hardware bring-up repro
    /// harness needs the slirp guest address alongside the LAN one so
    /// QEMU's `hostfwd` reaches the guest; claiming it on a real LAN
    /// is harmless — nothing routes there).
    pub fn add_ipv4(&mut self, addr: [u8; 4], prefix: u8) {
        let ip = Ipv4Address::new(addr[0], addr[1], addr[2], addr[3]);
        self.iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(ip, prefix)));
        });
    }

    /// Arm the combined-mode **lazy** DHCP attempt (packet 46 §2 increment
    /// 3): add the DHCP socket and let the pump take one non-blocking step
    /// per tick. No I/O happens here. A normal boot never calls this —
    /// `wait_lease` owns the socket after PING_OK — and the static address
    /// stays valid throughout, so a timeout is a silent no-op.
    pub fn enable_lazy_dhcp(&mut self) {
        if self.dhcp_handle.is_some() {
            return;
        }
        let handle = self.sockets.add(dhcpv4::Socket::new());
        self.dhcp_handle = Some(handle);
        self.lazy_dhcp_active = true;
        self.lazy_dhcp_state = mmpolicy::DHCP_PENDING;
        self.lazy_dhcp_address = Ipv4Address::UNSPECIFIED;
        self.lazy_dhcp_deadline = 0; // set by the first step with a link
    }

    /// One non-blocking DHCP step (one socket `poll`, no loop). On
    /// `Configured`, **append** the lease address and its DNS servers via
    /// [`Self::apply_lease_additive`] and print `TABSHELL_DHCP_OK <ip>`
    /// once; on timeout, print `TABSHELL_DHCP_TIMEOUT` once and **stop**.
    /// Never prints `DHCP_OK` — that marker means slirp's exact asserted lease
    /// in the 27-marker boot chain.
    ///
    /// # Why the socket is removed on give-up (D-53)
    ///
    /// Clearing `lazy_dhcp_active` only stopped *this* step; the socket stays
    /// in the set, and `Stack::poll` keeps dispatching it — smoltcp's DHCP
    /// socket retransmits DISCOVER/REQUEST on its own timer forever. With the
    /// real sky2 that meant packets leaving the wire minutes after the
    /// giveaway, each one paying the driver's bounded TX wait, and no
    /// observable evidence that the attempt had ended. Removing the socket
    /// makes the give-up final and silent on the wire.
    pub fn lazy_dhcp_step(&mut self) {
        if !self.lazy_dhcp_active {
            return;
        }
        let Some(handle) = self.dhcp_handle else {
            self.lazy_dhcp_active = false;
            return;
        };
        // Without a cable nobody hears the request, so the attempt starts, with
        // a new request, when there is one.
        if !self.dev.has_link() {
            self.lazy_dhcp_deadline = 0;
            return;
        }
        if self.lazy_dhcp_deadline == 0 {
            self.lazy_dhcp_deadline = clock::now_ms().saturating_add(OP_DEADLINE_MS);
            self.sockets.get_mut::<dhcpv4::Socket>(handle).reset();
        }
        // Extract owned copies first: the event borrows the socket, and
        // applying the lease borrows it again (the `wait_lease` idiom).
        let configured = match self.sockets.get_mut::<dhcpv4::Socket>(handle).poll() {
            Some(DhcpEvent::Configured(config)) => {
                let address = config.address;
                let router = config.router;
                let mut servers = [IpAddress::Ipv4(Ipv4Address::UNSPECIFIED); 1];
                let server_count = config.dns_servers.len().min(servers.len());
                for (slot, server) in servers.iter_mut().zip(config.dns_servers.iter()) {
                    *slot = IpAddress::Ipv4(*server);
                }
                let mut dns = [Ipv4Address::UNSPECIFIED; 4];
                let dns_count = config.dns_servers.len().min(dns.len());
                for (slot, server) in dns.iter_mut().zip(config.dns_servers.iter()) {
                    *slot = *server;
                }
                Some((address, router, servers, server_count, dns, dns_count))
            }
            // R7 as in `wait_lease`: a fresh socket's initial Deconfigured
            // must never clear the static address; there is no lease to lose.
            Some(DhcpEvent::Deconfigured) | None => None,
        };
        if let Some((address, router, servers, server_count, dns, dns_count)) = configured {
            self.apply_lease_additive(address, &servers[..server_count]);
            self.lease = Some(LeaseInfo {
                address,
                router,
                dns,
                dns_count,
            });
            self.lazy_dhcp_active = false;
            self.lazy_dhcp_state = mmpolicy::DHCP_OK;
            self.lazy_dhcp_address = address.address();
            serial_println!("TABSHELL_DHCP_OK {}", address.address());
            return;
        }
        if clock::now_ms() > self.lazy_dhcp_deadline {
            // One visible line instead of the old deliberate silence: on the
            // real machine this is the only evidence that DHCP gave up (the
            // static address keeps working, so the shell survives).
            self.lazy_dhcp_active = false;
            self.lazy_dhcp_state = mmpolicy::DHCP_TIMEOUT;
            self.dhcp_handle = None;
            // Free the socket so `Stack::poll` stops dispatching (and
            // retransmitting) it. The handle was just polled above, so it
            // names a live socket in this set; `SocketSet::remove` refunds it.
            self.sockets.remove(handle);
            serial_println!("TABSHELL_DHCP_TIMEOUT");
        }
    }

    /// The lazy DHCP outcome for the fixed status bar (D-54): the state code
    /// (`mmpolicy::DHCP_PENDING`/`DHCP_OK`/`DHCP_TIMEOUT`) and the leased
    /// address (unspecified unless the state is `DHCP_OK`).
    pub fn lazy_dhcp_status(&self) -> (u8, [u8; 4]) {
        (self.lazy_dhcp_state, self.lazy_dhcp_address.octets())
    }

    /// Append a lease **without** clearing the address list — the static LAN
    /// address and the slirp address must survive (`wait_lease`'s
    /// `update_ip_addrs(clear)` would wipe them). The static default route
    /// already names the LAN gateway, so no route is added here. A lease
    /// that repeats an address already present is not pushed twice.
    pub fn apply_lease_additive(&mut self, address: Ipv4Cidr, servers: &[IpAddress]) {
        let cidr = IpCidr::Ipv4(address);
        let present = self.iface.ip_addrs().contains(&cidr);
        if !present {
            self.iface.update_ip_addrs(|addrs| {
                let _ = addrs.push(cidr);
            });
        }
        if !servers.is_empty() {
            self.sockets
                .get_mut::<dns::Socket>(self.dns_handle)
                .update_servers(servers);
        }
    }

    /// ICMP echo roundtrip to the gateway: prints `NET_OK` the moment
    /// the gateway's ARP reply is sniffed (historical meaning kept —
    /// smoltcp resolved the neighbor itself) and `PING_OK` when the
    /// reply matches id, seq, payload and both addresses. Fatal on
    /// timeout (boot-time policy).
    pub fn prove_ping(&mut self) {
        const SEQ: u16 = 7;
        let payload = *b"pingtest";
        let gateway = Ipv4Address::new(
            SLIRP_GATEWAY[0],
            SLIRP_GATEWAY[1],
            SLIRP_GATEWAY[2],
            SLIRP_GATEWAY[3],
        );
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        let mut net_ok = false;
        let mut sent = false;
        loop {
            self.poll();
            if !net_ok && self.dev.saw_arp_reply() {
                serial_println!("NET_OK"); // machine-checked by `cargo xtask smoke`
                net_ok = true;
            }
            if !sent && self.icmp_can_send() {
                if let Err(e) = self.icmp_send_echo(IpAddress::Ipv4(gateway), SEQ, &payload) {
                    fatal(e);
                }
                serial_println!(
                    "net: ICMP echo -> {}.{}.{}.{}",
                    SLIRP_GATEWAY[0],
                    SLIRP_GATEWAY[1],
                    SLIRP_GATEWAY[2],
                    SLIRP_GATEWAY[3]
                );
                sent = true;
            }
            if let Some(from) = self.icmp_take_echo_reply(SEQ, &payload) {
                if from != gateway {
                    fatal("echo reply addressed from the wrong host");
                }
                serial_println!(
                    "net: ICMP echo reply from {}.{}.{}.{} (payload intact)",
                    SLIRP_GATEWAY[0],
                    SLIRP_GATEWAY[1],
                    SLIRP_GATEWAY[2],
                    SLIRP_GATEWAY[3]
                );
                serial_println!("PING_OK"); // machine-checked by `cargo xtask smoke`
                return;
            }
            if clock::now_ms() > deadline {
                fatal("timeout waiting for ICMP echo reply");
            }
        }
    }

    /// Add the DHCP socket (**only after PING_OK** — R7: a fresh
    /// socket's first `poll()` reports `Deconfigured`, which would
    /// wipe the static address the first phases proved) and wait for
    /// a lease, applying it — smoltcp never applies configuration
    /// itself. The slirp values are asserted exactly as the old
    /// parser tests did (they are parser regression tests).
    /// Prints `DHCP_OK`.
    pub fn wait_lease(&mut self) {
        let handle = self.sockets.add(dhcpv4::Socket::new());
        self.dhcp_handle = Some(handle);
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        loop {
            self.poll();
            // Extract owned copies first: the DHCP event borrows the
            // socket, and applying the lease borrows it again.
            let configured = match self.sockets.get_mut::<dhcpv4::Socket>(handle).poll() {
                Some(DhcpEvent::Configured(config)) => {
                    let want_ip = Ipv4Address::new(
                        SLIRP_GUEST_IP[0],
                        SLIRP_GUEST_IP[1],
                        SLIRP_GUEST_IP[2],
                        SLIRP_GUEST_IP[3],
                    );
                    let want_router = Ipv4Address::new(
                        SLIRP_GATEWAY[0],
                        SLIRP_GATEWAY[1],
                        SLIRP_GATEWAY[2],
                        SLIRP_GATEWAY[3],
                    );
                    let want_dns = Ipv4Address::new(
                        net::SLIRP_DNS[0],
                        net::SLIRP_DNS[1],
                        net::SLIRP_DNS[2],
                        net::SLIRP_DNS[3],
                    );
                    if config.address.address() != want_ip
                        || config.router != Some(want_router)
                        || config.dns_servers.first().copied() != Some(want_dns)
                    {
                        fatal("unexpected DHCP lease (parser regression vs slirp)");
                    }
                    let address = config.address;
                    let router = config.router;
                    let mut servers = [IpAddress::Ipv4(Ipv4Address::UNSPECIFIED); 1];
                    let server_count = config.dns_servers.len().min(servers.len());
                    for (slot, server) in servers.iter_mut().zip(config.dns_servers.iter()) {
                        *slot = IpAddress::Ipv4(*server);
                    }
                    let mut dns = [Ipv4Address::UNSPECIFIED; 4];
                    let dns_count = config.dns_servers.len().min(dns.len());
                    for (slot, server) in dns.iter_mut().zip(config.dns_servers.iter()) {
                        *slot = *server;
                    }
                    Some((address, router, servers, server_count, dns, dns_count))
                }
                // R7: the initial Deconfigured event of a fresh socket
                // must not clear the static address; there is no lease
                // to lose before the first Configured.
                Some(DhcpEvent::Deconfigured) | None => None,
            };
            if let Some((address, router, servers, server_count, dns, dns_count)) = configured {
                self.iface.update_ip_addrs(|addrs| {
                    addrs.clear();
                    let _ = addrs.push(IpCidr::Ipv4(address));
                });
                if let Some(router) = router {
                    let _ = self.iface.routes_mut().add_default_ipv4_route(router);
                }
                self.sockets
                    .get_mut::<dns::Socket>(self.dns_handle)
                    .update_servers(&servers[..server_count]);
                let lease = LeaseInfo {
                    address,
                    router,
                    dns,
                    dns_count,
                };
                self.lease = Some(lease);
                serial_println!("dhcp: lease {}", lease.address);
                match lease.router {
                    Some(router) => {
                        serial_println!("dhcp:   router {router} dns servers {}", lease.dns_count)
                    }
                    None => {
                        serial_println!("dhcp:   router (none) dns servers {}", lease.dns_count)
                    }
                }
                serial_println!("DHCP_OK"); // machine-checked by `cargo xtask smoke`
                return;
            }
            if clock::now_ms() > deadline {
                fatal("timeout waiting for DHCP lease (internet up?)");
            }
        }
    }

    /// Does this machine hold an address from the network's DHCP server?
    pub fn has_lease(&self) -> bool {
        self.lease.is_some()
    }

    /// Take the address from the network's DHCP server, when a program first
    /// needs one: starting the machine never waits for a network.
    pub fn use_dhcp(&mut self) {
        self.dhcp_on_demand = true;
        self.link_due_ms = clock::now_ms() + LINK_MS;
    }

    /// Does this machine have an address to talk from? After
    /// [`Self::use_dhcp`], this is what asks for it.
    pub fn online(&mut self) -> bool {
        if !self.dhcp_on_demand || (self.has_lease() && !self.lease_doubtful) {
            return true;
        }
        // Notices a cable plugged in since. Nobody waited for the card while
        // the machine started, so it may still be talking to the other end.
        let mut idle = 0;
        loop {
            self.poll();
            if self.dev.has_link() {
                break;
            }
            if is_late(self.link_due_ms) {
                return false;
            }
            wait_for_network(&mut idle);
        }
        if clock::now_ms() >= self.dhcp_retry_ms {
            // Each attempt holds up the program that needed it.
            let _ = self.acquire_lease();
            if turn::dying() {
                return false; // cut short: that says nothing about the network
            }
            self.dhcp_retry_ms = clock::now_ms() + DHCP_RETRY_MS;
        }
        // An address in doubt is better than none.
        self.has_lease()
    }

    /// [`Self::resolve`] for a program. No answer may mean that the address
    /// belongs to another network by now, so the next use asks for a new one.
    pub fn lookup(&mut self, name: &str) -> Option<Ipv4Address> {
        if !self.online() {
            return None;
        }
        let ip = self.resolve(name);
        self.lease_doubtful = ip.is_none();
        ip
    }

    /// Ask the network for an address and use it instead of the static one.
    /// `false`, with the static address kept, when no server answers in time.
    pub fn acquire_lease(&mut self) -> bool {
        let mut socket = dhcpv4::Socket::new();
        // The default repeats a lost request only when the deadline is over.
        let mut retry = socket.get_retry_config();
        retry.discover_timeout = smoltcp::time::Duration::from_millis(OP_DEADLINE_MS / 4);
        socket.set_retry_config(retry);
        let handle = self.sockets.add(socket);
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        let mut lease = None;
        let mut idle = 0;
        while lease.is_none() && !is_late(deadline) {
            self.poll();
            wait_for_network(&mut idle);
            if let Some(DhcpEvent::Configured(config)) =
                self.sockets.get_mut::<dhcpv4::Socket>(handle).poll()
            {
                let mut dns = [Ipv4Address::UNSPECIFIED; 4];
                let dns_count = config.dns_servers.len().min(dns.len());
                for (slot, server) in dns.iter_mut().zip(config.dns_servers.iter()) {
                    *slot = *server;
                }
                lease = Some(LeaseInfo {
                    address: config.address,
                    router: config.router,
                    dns,
                    dns_count,
                });
            }
        }
        // Nothing would act on a renewal, so the client does not stay.
        self.sockets.remove(handle);
        let Some(lease) = lease else {
            serial_println!("dhcp: no answer");
            return false;
        };
        self.iface.update_ip_addrs(|addrs| {
            addrs.clear();
            let _ = addrs.push(IpCidr::Ipv4(lease.address));
        });
        // The old route belonged to the old address.
        self.iface.routes_mut().remove_default_ipv4_route();
        if let Some(router) = lease.router {
            let _ = self.iface.routes_mut().add_default_ipv4_route(router);
        }
        // A network that names no DNS server usually has it on the router.
        let server = (lease.dns_count > 0).then_some(lease.dns[0]);
        if let Some(server) = server.or(lease.router) {
            self.sockets
                .get_mut::<dns::Socket>(self.dns_handle)
                .update_servers(&[IpAddress::Ipv4(server)]);
        }
        serial_println!("dhcp: lease {}", lease.address);
        self.lease = Some(lease);
        self.lease_doubtful = false;
        true
    }

    /// One A-record query with a deadline: prints the old resolver's
    /// `dns: name -> ip` line and returns the first address (`None` =
    /// no answer — the shell must not die on a typo).
    pub fn resolve(&mut self, name: &str) -> Option<Ipv4Address> {
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        let query = {
            let dns_sock = self.sockets.get_mut::<dns::Socket>(self.dns_handle);
            dns_sock
                .start_query(self.iface.context(), name, DnsQueryType::A)
                .ok()?
        };
        let mut idle = 0;
        loop {
            self.poll();
            let dns_sock = self.sockets.get_mut::<dns::Socket>(self.dns_handle);
            match dns_sock.get_query_result(query) {
                Ok(addrs) => {
                    return match addrs.first() {
                        Some(IpAddress::Ipv4(ip)) => {
                            let ip = *ip; // matched through a reference
                            serial_println!("dns: {name} -> {ip}");
                            Some(ip)
                        }
                        _ => None,
                    };
                }
                Err(GetQueryResultError::Pending) => {
                    if is_late(deadline) {
                        dns_sock.cancel_query(query);
                        return None;
                    }
                    wait_for_network(&mut idle);
                }
                // smoltcp already freed the query; cancelling it would panic.
                Err(GetQueryResultError::Failed) => return None,
            }
        }
    }

    /// Echo reply roundtrip to `ip` (shell `ping`): same identity as
    /// the boot proof, deadline-bounded, returns without panicking.
    pub fn ping(&mut self, ip: Ipv4Address) -> bool {
        const SEQ: u16 = 1;
        let payload = *b"pinging";
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        let mut sent = false;
        let mut idle = 0;
        serial_println!("ping: ICMP echo -> {ip}");
        loop {
            self.poll();
            if !sent && self.icmp_can_send() {
                if self
                    .icmp_send_echo(IpAddress::Ipv4(ip), SEQ, &payload)
                    .is_err()
                {
                    serial_println!("ping: cannot send (icmp tx buffer busy)");
                    return false;
                }
                sent = true;
            }
            if let Some(from) = self.icmp_take_echo_reply(SEQ, &payload)
                && from == ip
            {
                serial_println!("ping: reply from {ip} ({} bytes)", payload.len());
                return true;
            }
            if is_late(deadline) {
                serial_println!("ping: no reply (timeout)");
                self.reset_icmp();
                return false;
            }
            wait_for_network(&mut idle);
        }
    }

    /// Drop an echo nobody answered. smoltcp cannot empty a transmit queue, and
    /// a request to an address with no ARP reply would stay in it for good:
    /// `ping` has room for one packet, and the retry takes the one ARP request
    /// per second the interface allows, so DNS could not find its server.
    fn reset_icmp(&mut self) {
        drop(self.sockets.remove(self.icmp_handle));
        // SAFETY: the only socket over these buffers was dropped just above.
        self.icmp_handle = self.sockets.add(unsafe { self.icmp_buffers.socket() });
    }

    fn icmp_can_send(&mut self) -> bool {
        let sock = self.sockets.get_mut::<icmp::Socket>(self.icmp_handle);
        if !sock.is_open() {
            let _ = sock.bind(icmp::Endpoint::Ident(ECHO_ID));
        }
        sock.can_send()
    }

    fn icmp_send_echo(
        &mut self,
        to: IpAddress,
        seq: u16,
        payload: &[u8],
    ) -> Result<(), &'static str> {
        let caps = self.dev.capabilities();
        let sock = self.sockets.get_mut::<icmp::Socket>(self.icmp_handle);
        if !sock.is_open() {
            let _ = sock.bind(icmp::Endpoint::Ident(ECHO_ID));
        }
        let repr = Icmpv4Repr::EchoRequest {
            ident: ECHO_ID,
            seq_no: seq,
            data: payload,
        };
        let buf = sock
            .send(repr.buffer_len(), to)
            .map_err(|_| "icmp tx buffer full")?;
        let mut pkt = Icmpv4Packet::new_unchecked(buf);
        repr.emit(&mut pkt, &caps.checksum);
        Ok(())
    }

    /// Take one echo reply if it matches seq + payload exactly
    /// (checksum and bounds are verified by smoltcp's parser);
    /// strays are consumed and dropped so one poll cannot wedge.
    fn icmp_take_echo_reply(&mut self, seq: u16, payload: &[u8]) -> Option<Ipv4Address> {
        let caps = self.dev.capabilities();
        let sock = self.sockets.get_mut::<icmp::Socket>(self.icmp_handle);
        if !sock.can_recv() {
            return None;
        }
        let (data, from) = sock.recv().ok()?;
        let pkt = Icmpv4Packet::new_checked(data).ok()?;
        let repr = Icmpv4Repr::parse(&pkt, &caps.checksum).ok()?;
        match repr {
            Icmpv4Repr::EchoReply {
                ident,
                seq_no,
                data: got,
            } if ident == ECHO_ID && seq_no == seq && got == payload => {
                // IPv6 is not compiled in, so `IpAddress` has a single
                // variant — the destructure is irrefutable today.
                let IpAddress::Ipv4(ip) = from;
                Some(ip)
            }
            _ => None, // stray or mismatched echo: consumed and dropped
        }
    }

    /// The plain-HTTP proof (`TCP_OK`): connect to `:80`, one GET
    /// with `Connection: close`, read to the server's FIN, orderly
    /// close, and require the connection to reach TimeWait or Closed
    /// — the old smoke's full bidirectional-close proof (R5), now with
    /// smoltcp's retransmission, reassembly and Reno behind it.
    pub fn plain_get_smoke(&mut self, ip: Ipv4Address, host: &str) {
        const LOCAL_PORT: u16 = 49152;
        {
            let sock = self.sockets.get_mut::<tcp::Socket>(self.tcp_handle);
            if let Err(e) = sock.connect(self.iface.context(), (ip, 80u16), LOCAL_PORT) {
                serial_println!("tcp: connect rejected: {e:?}");
                crate::halt();
            }
        }

        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        loop {
            self.poll();
            if self.sockets.get::<tcp::Socket>(self.tcp_handle).state() == tcp::State::Established {
                break;
            }
            if clock::now_ms() > deadline {
                fatal("tcp connect timeout");
            }
        }
        serial_println!("tcp: connected to {ip}:80");

        let mut req = [0u8; 256];
        let Some(req_len) = http::build_get(&mut req, host, "/") else {
            fatal("GET request does not fit the buffer");
        };
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        let mut sent = 0usize;
        while sent < req_len {
            self.poll();
            match self
                .sockets
                .get_mut::<tcp::Socket>(self.tcp_handle)
                .send_slice(&req[sent..])
            {
                Ok(n) => sent += n,
                Err(_) => fatal("tcp send rejected (connection lost)"),
            }
            if clock::now_ms() > deadline {
                fatal("tcp send timeout");
            }
        }

        let mut resp = [0u8; 4096];
        let mut got = 0usize;
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        loop {
            self.poll();
            let (can_recv, may_recv, queued, closed) = {
                let sock = self.sockets.get::<tcp::Socket>(self.tcp_handle);
                (
                    sock.can_recv(),
                    sock.may_recv(),
                    sock.recv_queue(),
                    sock.state() == tcp::State::Closed,
                )
            };
            if can_recv {
                if got >= resp.len() {
                    fatal("HTTP response exceeds the fixed buffer");
                }
                let n = self
                    .sockets
                    .get_mut::<tcp::Socket>(self.tcp_handle)
                    .recv_slice(&mut resp[got..])
                    .unwrap_or(0);
                got += n;
                continue;
            }
            if (!may_recv && queued == 0) || closed {
                break; // server FIN (or reset: validation below decides)
            }
            if clock::now_ms() > deadline {
                fatal("timeout waiting for the HTTP response");
            }
        }

        // A real HTTP status line and a complete header block, or we
        // did not get what we asked for. Same log-injection guard as
        // always: only a printable-ASCII line reaches the serial log.
        let resp = &resp[..got];
        if !resp.starts_with(b"HTTP/1.") || !http::headers_complete(resp) {
            fatal("response is not a complete HTTP/1.x header block");
        }
        let line_end = resp
            .iter()
            .position(|&b| b == b'\r' || b == b'\n')
            .unwrap_or(resp.len());
        if resp[..line_end].iter().all(|b| (0x20..=0x7E).contains(b)) {
            if let Ok(line) = core::str::from_utf8(&resp[..line_end]) {
                serial_println!("tcp: {line}");
            }
        } else {
            serial_println!("tcp: (status line contains non-printable bytes)");
        }

        // Orderly teardown: FIN, then require the full close.
        self.sockets.get_mut::<tcp::Socket>(self.tcp_handle).close();
        let deadline = clock::now_ms() + OP_DEADLINE_MS;
        loop {
            self.poll();
            let state = self.sockets.get::<tcp::Socket>(self.tcp_handle).state();
            if state == tcp::State::TimeWait || state == tcp::State::Closed {
                serial_println!("tcp: connection closed cleanly ({state})");
                serial_println!("TCP_OK"); // machine-checked by `cargo xtask smoke`
                return;
            }
            if clock::now_ms() > deadline {
                fatal("timeout closing connection (never reached TimeWait/Closed)");
            }
        }
    }
}
