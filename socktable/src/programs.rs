//! Which program has which socket: its connections, its listeners, and what
//! waits at them. The system calls are in `kernel/src/userland/{net,socket}.rs`.
//!
//! One table has all of it, and each entry has one socket at most. A socket that
//! waits for a connection at a listener is an entry without a handle; it gets one
//! when its connection is accepted, and another socket takes its turn.
//!
//! Closing never waits. The entry stays in the table, [`Stage::Over`], until
//! somebody has the network for a moment ([`Programs::abort_over`]).
//!
//! `admits` says in every method whether the kernel's heap has so many bytes for
//! programs, as in [`proctable::room_for_one`].

use proctable::handles::{Handles, Stage};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::{AnySocket, tcp};
use smoltcp::time::Duration;
use smoltcp::wire::Ipv4Address;

use crate::{Memory, Set, Tcp, Whose};

/// The ports of this end of a program's connections. Every port below belongs to
/// the kernel's own connections.
pub const FIRST_PORT: u16 = 49_200;

/// Silence limit of a connection that a program made.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
/// While a peer has not finished its handshake. Without it one that sends a SYN
/// and goes silent holds the socket in `SynReceived` forever.
const LISTEN_TIMEOUT: Duration = Duration::from_secs(20);
/// Once accepted. A service's own deadlines are shorter; this only reclaims a
/// socket whose peer vanished.
const ACCEPTED_TIMEOUT: Duration = Duration::from_secs(120);

/// Why there is no socket. Nothing changed then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The handle does not name what the call is for, or it is somebody else's.
    Handle,
    /// There is no memory for one more.
    Memory,
    /// Somebody listens on the port, the listener has one already, or no port is
    /// left to reach that peer from.
    Port,
}

#[derive(Debug)]
enum Kind<S> {
    /// This program called the other end.
    Client {
        peer: Ipv4Address,
        port: u16,
        local: u16,
        /// The TLS session on top.
        secure: Option<S>,
    },
    /// It has no socket: those that wait for it are entries of their own. Port 0
    /// until it is bound.
    Listener { port: u16 },
    /// It listens for the listener in that place, or has its next connection. The
    /// one with the lowest `turn` listens for longest.
    Waiting { listener: usize, turn: u64 },
    /// The other end called this program.
    Accepted,
}

#[derive(Debug)]
struct Entry<S> {
    socket: Option<Tcp>,
    kind: Kind<S>,
}

/// `S` is a TLS session. It is dropped as soon as its connection is closed.
#[derive(Debug)]
pub struct Programs<S> {
    table: Handles<Entry<S>>,
    port: u16,
    turn: u64,
    lost: u32,
}

impl<S> Default for Programs<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Programs<S> {
    pub const fn new() -> Self {
        Self {
            table: Handles::new(),
            port: FIRST_PORT,
            turn: 0,
            lost: 0,
        }
    }

    pub fn socket(&self, index: usize) -> Option<SocketHandle> {
        Some(self.table.get(index)?.socket.as_ref()?.handle())
    }

    fn find(&self, handle: i64, pid: u32, which: impl Fn(&Kind<S>) -> bool) -> Option<usize> {
        let index = self.table.find(handle, pid)?;
        which(&self.table.get(index)?.kind).then_some(index)
    }

    // --- Connections that a program makes ----------------------------------

    /// A closed socket for `pid` to call `peer` with, and the port of this end.
    /// Its place is taken, but it has no handle before [`connected`].
    ///
    /// [`connected`]: Self::connected
    pub fn client<M: Memory>(
        &mut self,
        set: &mut Set<M>,
        pid: u32,
        peer: (Ipv4Address, u16),
        admits: impl FnOnce(usize) -> bool,
    ) -> Result<(usize, u16), Refused> {
        let local = self.free_port(peer).ok_or(Refused::Port)?;
        let kind = Kind::Client {
            peer: peer.0,
            port: peer.1,
            local,
            secure: None,
        };
        let index = self.add(set, pid, kind, admits)?;
        if let Some(handle) = self.socket(index) {
            let socket = set.get_mut::<tcp::Socket>(handle);
            // Reno is the default with its feature; this documents the choice.
            socket.set_congestion_control(tcp::CongestionControl::Reno);
            socket.set_timeout(Some(CLIENT_TIMEOUT));
        }
        Ok((index, local))
    }

    /// The peer answered: from now on the handle that this returns is good.
    pub fn connected(&mut self, index: usize) -> Option<i64> {
        self.table.set_stage(index, Stage::Open);
        self.table.handle(index)
    }

    /// The connection that `handle` names, if `pid` made it.
    pub fn find_client(&self, handle: i64, pid: u32) -> Option<usize> {
        self.find(handle, pid, |kind| matches!(kind, Kind::Client { .. }))
    }

    /// The same socket is about to call another `port` of its peer: that peer, and
    /// a new port of this end.
    pub fn call_again(&mut self, index: usize, port: u16) -> Result<(Ipv4Address, u16), Refused> {
        let peer = match self.table.get(index).map(|entry| &entry.kind) {
            Some(Kind::Client { peer, .. }) => *peer,
            _ => return Err(Refused::Handle),
        };
        let free = self.free_port((peer, port)).ok_or(Refused::Port)?;
        if let Some(entry) = self.table.get_mut(index)
            && let Kind::Client {
                port: old, local, ..
            } = &mut entry.kind
        {
            (*old, *local) = (port, free);
        }
        Ok((peer, free))
    }

    /// The TLS session of the connection in that place.
    pub fn secure(&mut self, index: usize) -> Option<&mut S> {
        match &mut self.table.get_mut(index)?.kind {
            Kind::Client { secure, .. } => secure.as_mut(),
            _ => None,
        }
    }

    pub fn set_secure(&mut self, index: usize, session: S) {
        if let Some(entry) = self.table.get_mut(index)
            && let Kind::Client { secure, .. } = &mut entry.kind
        {
            *secure = Some(session);
        }
    }

    /// Two connections to the same peer need different ports here, also when one
    /// of them is only about to be aborted. They take turns, so that the next one
    /// does not meet what is left of the last one.
    fn free_port(&mut self, to: (Ipv4Address, u16)) -> Option<u16> {
        for _ in FIRST_PORT..=u16::MAX {
            let next = self.port;
            self.port = next.checked_add(1).unwrap_or(FIRST_PORT);
            let taken = self.table.iter().any(|(.., entry)| {
                matches!(&entry.kind, Kind::Client { peer, port, local, .. }
                    if *local == next && (*peer, *port) == to)
            });
            if !taken {
                return Some(next);
            }
        }
        None
    }

    // --- Listeners ---------------------------------------------------------

    /// A listener for `pid`, without a port yet.
    pub fn listener(
        &mut self,
        pid: u32,
        admits: impl FnOnce(usize) -> bool,
    ) -> Result<i64, Refused> {
        let entry = Entry {
            socket: None,
            kind: Kind::Listener { port: 0 },
        };
        let index = self.table.add(pid, entry, admits);
        index
            .and_then(|index| self.table.handle(index))
            .ok_or(Refused::Memory)
    }

    /// The listener that `handle` names, and its port.
    pub fn find_listener(&self, handle: i64, pid: u32) -> Option<(usize, u16)> {
        let index = self.find(handle, pid, |_| true)?;
        match self.table.get(index)?.kind {
            Kind::Listener { port } => Some((index, port)),
            _ => None,
        }
    }

    /// The listener gets connections to `port` from now on.
    pub fn bind<M: Memory>(
        &mut self,
        set: &mut Set<M>,
        (handle, pid): (i64, u32),
        port: u16,
        admits: impl FnOnce(usize) -> bool,
    ) -> Result<(), Refused> {
        let (listener, before) = self.find_listener(handle, pid).ok_or(Refused::Handle)?;
        if before != 0 || port == 0 || self.is_taken(set, port) {
            return Err(Refused::Port);
        }
        self.arm(set, pid, (listener, port), admits)?;
        if let Some(entry) = self.table.get_mut(listener) {
            entry.kind = Kind::Listener { port };
        }
        Ok(())
    }

    /// Does somebody listen on `port`: a program, or a service of the kernel,
    /// which has its own sockets in the set?
    fn is_taken<M: Memory>(&self, set: &Set<M>, port: u16) -> bool {
        let mut entries = self.table.iter();
        // One that is over still has its sockets on the port.
        if entries.any(
            |(.., entry)| matches!(entry.kind, Kind::Listener { port: other } if other == port),
        ) {
            return true;
        }
        set.iter().any(|(handle, socket)| {
            let listens = <tcp::Socket as AnySocket>::downcast(socket)
                .is_some_and(|tcp| tcp.is_open() && tcp.listen_endpoint().port == port);
            listens && !self.has(handle)
        })
    }

    fn has(&self, handle: SocketHandle) -> bool {
        let mut sockets = self.table.iter().filter_map(|(.., e)| e.socket.as_ref());
        sockets.any(|socket| socket.handle() == handle)
    }

    /// Sockets that wait at the listener in that place.
    fn waiting(&self, listener: usize) -> impl Iterator<Item = (usize, u64, SocketHandle)> {
        self.table.iter().filter_map(move |(index, _, stage, e)| {
            let Kind::Waiting { listener: of, turn } = e.kind else {
                return None;
            };
            let mine = of == listener && stage != Stage::Over;
            mine.then(|| Some((index, turn, e.socket.as_ref()?.handle())))?
        })
    }

    /// Sockets that [`wait_for`](Self::wait_for) still has to add, one with each
    /// step.
    pub fn missing(&self, handle: i64, pid: u32, backlog: u64) -> Result<u64, Refused> {
        let (listener, port) = self.find_listener(handle, pid).ok_or(Refused::Handle)?;
        if port == 0 {
            return Err(Refused::Handle);
        }
        let there = self.waiting(listener).count() as u64;
        Ok(backlog.saturating_add(1).saturating_sub(there))
    }

    /// Whatever begins to wait from now on has at least this turn.
    pub fn next_turn(&self) -> u64 {
        self.turn
    }

    /// One step towards a listener where `backlog` connections can wait besides
    /// the one that is accepted next. `true`: it is there. After an error the
    /// caller says from which turn on they go again ([`disarm`](Self::disarm)).
    pub fn wait_for<M: Memory>(
        &mut self,
        set: &mut Set<M>,
        (handle, pid): (i64, u32),
        backlog: u64,
        admits: impl FnOnce(usize) -> bool,
    ) -> Result<bool, Refused> {
        if self.missing(handle, pid, backlog)? == 0 {
            return Ok(true);
        }
        let (listener, port) = self.find_listener(handle, pid).ok_or(Refused::Handle)?;
        self.arm(set, pid, (listener, port), admits)?;
        Ok(false)
    }

    /// Those that wait at the listener since `turn` or later are over.
    pub fn disarm(&mut self, handle: i64, pid: u32, turn: u64) {
        let Some((listener, _)) = self.find_listener(handle, pid) else {
            return;
        };
        self.end_waiting(listener, turn);
    }

    fn end_waiting(&mut self, listener: usize, since: u64) {
        while let Some((index, ..)) = {
            let mut waiting = self.waiting(listener);
            waiting.find(|(_, turn, _)| *turn >= since)
        } {
            self.table.set_stage(index, Stage::Over);
        }
    }

    /// The connection that waits for longest at the listener, with a handle of its
    /// own from now on; a new socket listens in its place. `None`: no connection
    /// waits. Without memory for the new socket the connection goes on waiting.
    pub fn accept<M: Memory>(
        &mut self,
        set: &mut Set<M>,
        (handle, pid): (i64, u32),
        admits: impl FnOnce(usize) -> bool,
    ) -> Result<Option<i64>, Refused> {
        let (listener, port) = self.find_listener(handle, pid).ok_or(Refused::Handle)?;
        if port == 0 {
            return Err(Refused::Handle);
        }
        let mut first: Option<(u64, usize, SocketHandle)> = None;
        let mut nobody = true;
        let mut lost = 0;
        for (index, turn, socket) in self.waiting(listener) {
            nobody = false;
            match set.get::<tcp::Socket>(socket).state() {
                // `CloseWait`: the peer has already said that it sends no more.
                // Its program reads what it sent, and then the end.
                tcp::State::Established | tcp::State::CloseWait => {
                    if first.is_none_or(|(longest, ..)| turn < longest) {
                        first = Some((turn, index, socket));
                    }
                }
                tcp::State::Listen | tcp::State::SynReceived => {}
                // The peer reset or timed out before anybody accepted it.
                _ => {
                    listen(set, socket, port);
                    lost += 1;
                }
            }
        }
        self.lost += lost;
        if nobody || first.is_some() {
            self.arm(set, pid, (listener, port), admits)?;
        }
        let Some((_, index, socket)) = first else {
            return Ok(None);
        };
        set.get_mut::<tcp::Socket>(socket)
            .set_timeout(Some(ACCEPTED_TIMEOUT));
        if let Some(entry) = self.table.get_mut(index) {
            entry.kind = Kind::Accepted;
        }
        Ok(self.connected(index))
    }

    /// How many peers were gone before [`accept`](Self::accept), since the last
    /// time this was asked.
    pub fn take_lost(&mut self) -> u32 {
        core::mem::take(&mut self.lost)
    }

    /// The listener or the accepted connection that `handle` names.
    pub fn find_server(&self, handle: i64, pid: u32) -> Option<usize> {
        self.find(handle, pid, |kind| {
            matches!(kind, Kind::Listener { .. } | Kind::Accepted)
        })
    }

    /// The accepted connection that `handle` names.
    pub fn find_accepted(&self, handle: i64, pid: u32) -> Option<usize> {
        self.find(handle, pid, |kind| matches!(kind, Kind::Accepted))
    }

    /// The accepted connection of a program that has exactly one.
    pub fn only_accepted(&self, pid: u32) -> Option<SocketHandle> {
        let mut mine = self.table.iter().filter(|(_, owner, stage, entry)| {
            let open = *owner == pid && *stage == Stage::Open;
            open && matches!(entry.kind, Kind::Accepted)
        });
        let (.., entry) = mine.next()?;
        if mine.next().is_some() {
            return None;
        }
        Some(entry.socket.as_ref()?.handle())
    }

    fn arm<M: Memory>(
        &mut self,
        set: &mut Set<M>,
        pid: u32,
        (listener, port): (usize, u16),
        admits: impl FnOnce(usize) -> bool,
    ) -> Result<(), Refused> {
        let turn = self.turn;
        let index = self.add(set, pid, Kind::Waiting { listener, turn }, admits)?;
        let listens = self
            .socket(index)
            .is_some_and(|socket| listen(set, socket, port));
        if !listens {
            self.forget(set, index);
            return Err(Refused::Port);
        }
        self.turn += 1;
        Ok(())
    }

    // --- Both --------------------------------------------------------------

    fn add<M: Memory>(
        &mut self,
        set: &mut Set<M>,
        pid: u32,
        kind: Kind<S>,
        admits: impl FnOnce(usize) -> bool,
    ) -> Result<usize, Refused> {
        let entry = Entry { socket: None, kind };
        let index = self.table.reserve(pid, entry, admits);
        let index = index.ok_or(Refused::Memory)?;
        let Some(tcp) = set.add_tcp(Whose::Program) else {
            self.table.take(index);
            self.table.trim();
            return Err(Refused::Memory);
        };
        if let Some(entry) = self.table.get_mut(index) {
            entry.socket = Some(tcp);
        }
        Ok(index)
    }

    /// No handle to the entry in that place is good any more. A listener takes
    /// those that wait at it along, but no connection that it accepted.
    pub fn close(&mut self, index: usize) {
        self.table.set_stage(index, Stage::Over);
        let Some(entry) = self.table.get_mut(index) else {
            return;
        };
        end(entry);
        if let Kind::Listener { .. } = entry.kind {
            self.end_waiting(index, 0);
        }
    }

    /// Close all that a process has when it ends.
    pub fn release(&mut self, pid: u32) {
        self.table.end_all(pid, end);
    }

    /// Reset the connections that are over. `true`: there are some. The caller
    /// polls, which tells their peers, and then [`remove_over`](Self::remove_over).
    pub fn abort_over<M: Memory>(&self, set: &mut Set<M>) -> bool {
        let mut some = false;
        for (.., stage, entry) in self.table.iter() {
            if stage == Stage::Over {
                some = true;
                if let Some(tcp) = &entry.socket {
                    set.get_mut::<tcp::Socket>(tcp.handle()).abort();
                }
            }
        }
        some
    }

    /// The memory and the places of what is over are free after this. It leaves
    /// the kernel's heap alone, so an interrupt handler may call it;
    /// [`trim`](Self::trim) is for everybody else.
    pub fn remove_over<M: Memory>(&mut self, set: &mut Set<M>) {
        let over = |_, stage| stage == Stage::Over;
        self.table.take_all(over, |entry| {
            if let Some(tcp) = entry.socket {
                set.remove_tcp(tcp);
            }
        });
    }

    /// Give the memory of an empty table back.
    pub fn trim(&mut self) {
        self.table.trim();
    }

    fn forget<M: Memory>(&mut self, set: &mut Set<M>, index: usize) {
        if let Some(tcp) = self.table.take(index).and_then(|entry| entry.socket) {
            set.remove_tcp(tcp);
        }
    }
}

/// The session has memory of its own, and a closed connection needs none.
fn end<S>(entry: &mut Entry<S>) {
    if let Kind::Client { secure, .. } = &mut entry.kind {
        *secure = None;
    }
}

fn listen<M: Memory>(set: &mut Set<M>, handle: SocketHandle, port: u16) -> bool {
    let socket = set.get_mut::<tcp::Socket>(handle);
    if socket.is_open() {
        socket.abort();
    }
    socket.set_timeout(Some(LISTEN_TIMEOUT));
    socket.listen(port).is_ok()
}
