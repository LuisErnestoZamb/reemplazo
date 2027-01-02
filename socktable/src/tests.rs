//! Real connections between the sockets of one set, over a wire that brings every
//! frame back to the same interface.

use std::alloc::{Layout, alloc, dealloc};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use smoltcp::iface::{Config, Interface};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr, Ipv4Address};

use super::*;
use crate::programs::{FIRST_PORT, Programs, Refused};

const ME: u32 = 0x101;
const OTHER: u32 = 0x102;
const HOST: Ipv4Address = Ipv4Address::new(10, 0, 2, 15);
const FIRST: usize = 16;

/// Frames with a limit. What comes back is overwritten, so that nobody can go on
/// using it without a test that fails.
#[derive(Default)]
struct Ram {
    free: Cell<usize>,
    given: RefCell<HashMap<usize, usize>>,
}

fn layout(frames: usize) -> Layout {
    Layout::from_size_align(frames * FRAME, FRAME).unwrap()
}

// SAFETY: every run is an allocation of its own of that size and alignment, which
// ends in `give_back`.
unsafe impl Memory for Rc<Ram> {
    fn take(&self, frames: usize, _: Whose) -> Option<NonNull<u8>> {
        assert!(frames > 0);
        self.free.set(self.free.get().checked_sub(frames)?);
        // SAFETY: the size is not zero.
        let at = NonNull::new(unsafe { alloc(layout(frames)) }).unwrap();
        // SAFETY: the allocation has this many bytes.
        unsafe { at.write_bytes(0xaa, frames * FRAME) };
        self.given.borrow_mut().insert(at.as_ptr() as usize, frames);
        Some(at)
    }

    unsafe fn give_back(&self, at: NonNull<u8>, frames: usize) {
        let given = self.given.borrow_mut().remove(&(at.as_ptr() as usize));
        assert_eq!(given, Some(frames), "not what was taken");
        self.free.set(self.free.get() + frames);
        // SAFETY: it is an allocation of this size, as was just checked, and the
        // caller says that nobody uses it.
        unsafe {
            at.write_bytes(0x55, frames * FRAME);
            dealloc(at.as_ptr(), layout(frames));
        }
    }
}

fn ram(frames: usize) -> Rc<Ram> {
    let ram = Rc::new(Ram::default());
    ram.free.set(frames);
    ram
}

fn set(ram: &Rc<Ram>) -> Set<Rc<Ram>> {
    let first = Box::leak(Box::new([Storage::EMPTY; FIRST]));
    Set::new(first, ram.clone())
}

#[derive(Default)]
struct Wire(VecDeque<Vec<u8>>);
struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut Wire);

impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        self.0.0.push_back(frame);
        result
    }
}

impl Device for Wire {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        Some((Rx(self.0.pop_front()?), Tx(self)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        Some(Tx(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = 1514;
        capabilities
    }
}

/// A TLS session, which says when it ends.
struct Session(Rc<Cell<usize>>);

impl Drop for Session {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

/// A machine whose programs call each other.
struct Machine {
    ram: Rc<Ram>,
    set: Set<Rc<Ram>>,
    programs: Programs<Session>,
    iface: Interface,
    wire: Wire,
    now: Instant,
}

impl Machine {
    fn new(frames: usize) -> Self {
        let ram = ram(frames);
        let mut wire = Wire::default();
        let address = HardwareAddress::Ethernet(EthernetAddress([2, 0, 0, 0, 0, 1]));
        let mut iface = Interface::new(Config::new(address), &mut wire, Instant::ZERO);
        iface.update_ip_addrs(|all| all.push(IpCidr::new(HOST.into(), 24)).unwrap());
        Self {
            set: set(&ram),
            ram,
            programs: Programs::new(),
            iface,
            wire,
            now: Instant::ZERO,
        }
    }

    fn free(&self) -> usize {
        self.ram.free.get()
    }

    fn poll(&mut self) {
        for _ in 0..12 {
            self.now += Duration::from_millis(20);
            self.iface.poll(self.now, &mut self.wire, &mut self.set);
        }
    }

    /// What the kernel does after a close and at the end of a process.
    fn settle(&mut self) {
        if self.programs.abort_over(&mut self.set) {
            self.poll();
            self.programs.remove_over(&mut self.set);
            self.programs.trim();
        }
    }

    fn close(&mut self, index: usize) {
        self.programs.close(index);
        self.settle();
    }

    fn listener(&mut self, pid: u32, port: u16) -> i64 {
        let handle = self.programs.listener(pid, |_| true).unwrap();
        self.bind(handle, pid, port).unwrap();
        handle
    }

    fn bind(&mut self, handle: i64, pid: u32, port: u16) -> Result<(), Refused> {
        self.programs
            .bind(&mut self.set, (handle, pid), port, |_| true)
    }

    fn accept(&mut self, handle: i64, pid: u32) -> Result<Option<i64>, Refused> {
        self.programs.accept(&mut self.set, (handle, pid), |_| true)
    }

    fn call(&mut self, pid: u32, port: u16) -> Result<(usize, i64), Refused> {
        let peer = (HOST, port);
        let (index, local) = self.programs.client(&mut self.set, pid, peer, |_| true)?;
        let socket = self.programs.socket(index).unwrap();
        self.set
            .get_mut::<tcp::Socket>(socket)
            .connect(self.iface.context(), peer, local)
            .unwrap();
        Ok((index, self.programs.connected(index).unwrap()))
    }

    fn socket(&mut self, index: usize) -> &mut tcp::Socket<'static> {
        let handle = self.programs.socket(index).unwrap();
        self.set.get_mut(handle)
    }

    fn accepted(&mut self, handle: i64, pid: u32) -> &mut tcp::Socket<'static> {
        let index = self.programs.find_accepted(handle, pid).unwrap();
        self.socket(index)
    }
}

#[test]
fn the_set_grows_until_the_memory_refuses_and_then_nothing_changed() {
    let ram = ram(1_000);
    let mut set = set(&ram);
    let mut all = Vec::new();
    while let Some(tcp) = set.add_tcp(Whose::Program) {
        // The number says which socket it is, whatever moves.
        set.get_mut::<tcp::Socket>(tcp.handle())
            .listen(1 + all.len() as u16)
            .unwrap();
        all.push(tcp);
    }
    assert!(all.len() > 190, "{}", all.len());
    let (free, places) = (ram.free.get(), set.places());
    assert!(set.add_tcp(Whose::Program).is_none());
    assert_eq!((ram.free.get(), set.places()), (free, places));
    for (index, tcp) in all.iter().enumerate() {
        let port = set.get::<tcp::Socket>(tcp.handle()).listen_endpoint().port;
        assert_eq!(usize::from(port), index + 1);
    }
    // The free place is used again, and with it its number.
    let gone = all.swap_remove(20);
    let handle = gone.handle();
    set.remove_tcp(gone);
    let again = set.add_tcp(Whose::Program).unwrap();
    assert_eq!(again.handle(), handle);
    all.push(again);
    for tcp in all {
        set.remove_tcp(tcp);
    }
    assert_eq!((ram.free.get(), set.places()), (1_000, FIRST));
}

#[test]
fn without_a_larger_place_for_the_sockets_there_is_no_socket() {
    let ram = ram(FIRST * TCP_FRAMES + TCP_FRAMES);
    let mut set = set(&ram);
    let all = [(); FIRST].map(|()| set.add_tcp(Whose::Kernel).unwrap());
    // Buffers for one more, but no frame for the place.
    assert!(set.add_tcp(Whose::Kernel).is_none());
    assert_eq!((ram.free.get(), set.places()), (TCP_FRAMES, FIRST));
    all.into_iter().for_each(|tcp| set.remove_tcp(tcp));
}

#[test]
fn a_socket_is_replaced_in_a_full_set_without_memory() {
    let ram = ram(FIRST * TCP_FRAMES);
    let mut set = set(&ram);
    let mut all = Vec::from([(); FIRST - 1].map(|()| set.add_tcp(Whose::Kernel).unwrap()));
    let make = || {
        tcp::Socket::new(
            tcp::SocketBuffer::new(&mut [][..]),
            tcp::SocketBuffer::new(&mut [][..]),
        )
    };
    let own = set.add(make(), Whose::Kernel).unwrap();
    set.remove_tcp(all.remove(0));
    all.push(set.add_tcp(Whose::Kernel).unwrap());
    let own = set.replace(own, make);
    assert_eq!(set.iter().count(), FIRST);
    _ = set.remove(own);
    all.into_iter().for_each(|tcp| set.remove_tcp(tcp));
    assert_eq!(ram.free.get(), FIRST * TCP_FRAMES);
}

#[test]
fn it_goes_back_to_the_first_places_as_soon_as_all_fit() {
    let ram = ram(1_000);
    let mut set = set(&ram);
    let mut all: Vec<_> = (0..FIRST + 2)
        .map(|_| set.add_tcp(Whose::Program).unwrap())
        .collect();
    assert!(set.places() > FIRST);
    // Sixteen are left, but one of them has a number past the first places.
    let last = all.pop().unwrap();
    set.remove_tcp(all.remove(0));
    set.remove_tcp(all.remove(0));
    assert!(set.places() > FIRST);
    set.remove_tcp(all.pop().unwrap());
    set.remove_tcp(last);
    assert_eq!(set.places(), FIRST);
    assert_eq!(set.iter().count(), all.len());
    all.into_iter().for_each(|tcp| set.remove_tcp(tcp));
    assert_eq!(ram.free.get(), 1_000);
}

#[test]
fn ten_thousand_connections_leave_no_frame_behind() {
    let mut machine = Machine::new(1_000);
    let mut ports = HashSet::new();
    for n in 0..10_000u32 {
        // Nobody listens there; the socket is what counts here.
        let (index, handle) = machine.call(ME, 80).unwrap();
        assert_eq!(machine.programs.find_client(handle, ME), Some(index));
        if n < 1_000 {
            ports.insert(machine.socket(index).local_endpoint().unwrap().port);
        }
        machine.programs.close(index);
        assert!(machine.programs.abort_over(&mut machine.set));
        machine.programs.remove_over(&mut machine.set);
        assert_eq!(machine.programs.find_client(handle, ME), None);
        assert_eq!(machine.free(), 1_000);
    }
    // Not the port of the connection before.
    assert_eq!(ports.len(), 1_000);
    assert_eq!(machine.set.iter().count(), 0);
}

#[test]
fn many_connections_at_once_each_have_their_own_data() {
    let mut machine = Machine::new(4_000);
    let server = machine.listener(OTHER, 80);
    let mut pairs = Vec::new();
    for n in 0..100u8 {
        let (index, _) = machine.call(ME, 80).unwrap();
        machine.poll();
        let accepted = machine.accept(server, OTHER).unwrap().unwrap();
        machine.socket(index).send_slice(&[n; 100]).unwrap();
        pairs.push((index, accepted, n));
    }
    machine.poll();
    let handles: HashSet<_> = pairs.iter().map(|(_, accepted, _)| *accepted).collect();
    assert_eq!(handles.len(), 100);
    for (_, accepted, n) in &pairs {
        let mut data = [0; 200];
        let len = machine
            .accepted(*accepted, OTHER)
            .recv_slice(&mut data)
            .unwrap();
        assert_eq!(&data[..len], &[*n; 100]);
        // It is not the other program's.
        assert_eq!(machine.programs.find_accepted(*accepted, ME), None);
        assert_eq!(machine.programs.find_client(*accepted, OTHER), None);
    }
    machine.programs.release(ME);
    machine.settle();
    // Their peers heard of it.
    for (_, accepted, _) in &pairs {
        assert!(!machine.accepted(*accepted, OTHER).is_open());
    }
    machine.programs.release(OTHER);
    machine.settle();
    assert_eq!(machine.free(), 4_000);
}

#[test]
fn a_connection_without_memory_is_refused_and_the_others_stay() {
    let mut machine = Machine::new(200);
    let mut all = Vec::new();
    let refused = loop {
        match machine.call(ME, 80) {
            Ok(one) => all.push(one),
            Err(refused) => break refused,
        }
    };
    assert_eq!(refused, Refused::Memory);
    assert!(all.len() > FIRST);
    let free = machine.free();
    // Neither a socket nor its place in the table is left behind.
    assert_eq!(machine.call(ME, 80), Err(Refused::Memory));
    assert_eq!(machine.free(), free);
    let peer = (HOST, 80);
    let no_heap = machine
        .programs
        .client(&mut machine.set, ME, peer, |_| false);
    assert_eq!(no_heap, Err(Refused::Memory));
    for (index, handle) in &all {
        assert_eq!(machine.programs.find_client(*handle, ME), Some(*index));
    }
    machine.close(all[3].0);
    assert_eq!(machine.call(ME, 80).unwrap().0, all[3].0);
    machine.programs.release(ME);
    machine.settle();
    assert_eq!(machine.free(), 200);
}

#[test]
fn a_port_is_not_used_twice_to_the_same_peer() {
    let mut machine = Machine::new(1_000);
    let port = |machine: &mut Machine, peer| {
        let peer = (HOST, peer);
        let (programs, set) = (&mut machine.programs, &mut machine.set);
        programs.client(set, ME, peer, |_| true).unwrap()
    };
    let (kept, first) = port(&mut machine, 80);
    assert_eq!(first, FIRST_PORT);
    // Once around, with the first one still there.
    for expected in FIRST_PORT + 1..=u16::MAX {
        let (index, local) = port(&mut machine, 80);
        assert_eq!(local, expected);
        machine.programs.close(index);
        machine.programs.remove_over(&mut machine.set);
    }
    assert_eq!(port(&mut machine, 80).1, FIRST_PORT + 1);
    // TLS calls again with the same socket, from another port.
    let (peer, local) = machine.programs.call_again(kept, 443).unwrap();
    assert_eq!((peer, local), (HOST, FIRST_PORT + 2));
    assert_eq!(machine.programs.call_again(999, 443), Err(Refused::Handle));
}

#[test]
fn a_session_ends_with_its_connection() {
    let mut machine = Machine::new(1_000);
    let ended = Rc::new(Cell::new(0));
    let (first, _) = machine.call(ME, 443).unwrap();
    let (second, _) = machine.call(ME, 443).unwrap();
    assert!(machine.programs.secure(first).is_none());
    for index in [first, second] {
        machine.programs.set_secure(index, Session(ended.clone()));
        assert!(machine.programs.secure(index).is_some());
    }
    // Before anybody has the network.
    machine.programs.close(first);
    assert_eq!(ended.get(), 1);
    assert!(machine.programs.secure(second).is_some());
    machine.programs.release(ME);
    assert_eq!(ended.get(), 2);
}

#[test]
fn several_listeners_get_their_own_connections() {
    let mut machine = Machine::new(1_000);
    let web = machine.listener(ME, 80);
    let mail = machine.listener(ME, 25);
    let other = machine.listener(OTHER, 8080);
    assert_eq!(machine.accept(web, ME), Ok(None));
    for (n, port) in [25, 8080, 80].into_iter().enumerate() {
        let (index, _) = machine.call(ME, port).unwrap();
        machine.poll();
        machine.socket(index).send_slice(&[n as u8]).unwrap();
    }
    machine.poll();
    for (listener, pid, n) in [(web, ME, 2), (mail, ME, 0), (other, OTHER, 1)] {
        let handle = machine.accept(listener, pid).unwrap().unwrap();
        assert_ne!(handle, listener);
        let mut data = [9; 4];
        let len = machine.accepted(handle, pid).recv_slice(&mut data).unwrap();
        assert_eq!(data[..len], [n]);
        // One only.
        assert_eq!(machine.accept(listener, pid), Ok(None));
    }
    // A listener is no connection, and it is not somebody else's.
    assert_eq!(machine.programs.find_accepted(web, ME), None);
    assert!(machine.programs.find_server(web, ME).is_some());
    assert_eq!(machine.programs.find_server(web, OTHER), None);
    assert_eq!(machine.accept(web, OTHER), Err(Refused::Handle));
    machine.programs.release(ME);
    machine.settle();
    // The end of one program takes nothing from the other.
    assert!(machine.programs.find_listener(other, OTHER).is_some());
    let (_, port) = machine.programs.find_listener(other, OTHER).unwrap();
    assert_eq!(port, 8080);
    machine.programs.release(OTHER);
    machine.settle();
    assert_eq!(machine.free(), 1_000);
}

#[test]
fn the_backlog_waits_and_is_accepted_in_order() {
    let mut machine = Machine::new(1_000);
    let server = machine.listener(ME, 80);
    let arm = |machine: &mut Machine, backlog| loop {
        let (programs, set) = (&mut machine.programs, &mut machine.set);
        match programs.wait_for(set, (server, ME), backlog, |_| true) {
            Ok(false) => (),
            end => break end,
        }
    };
    assert_eq!(machine.programs.missing(server, ME, 4), Ok(4));
    assert_eq!(arm(&mut machine, 4), Ok(true));
    assert_eq!(machine.programs.missing(server, ME, 4), Ok(0));
    assert_eq!(
        machine.programs.missing(server, OTHER, 4),
        Err(Refused::Handle)
    );
    let mut clients = Vec::new();
    for _ in 0..6 {
        clients.push(machine.call(OTHER, 80).unwrap().0);
        machine.poll();
    }
    // Five wait, and the sixth was refused.
    let open: Vec<_> = clients
        .iter()
        .map(|client| machine.socket(*client).may_send())
        .collect();
    assert_eq!(open, [true, true, true, true, true, false]);
    for client in &clients[..5] {
        let expected = machine.socket(*client).local_endpoint().unwrap().port;
        let handle = machine.accept(server, ME).unwrap().unwrap();
        let from = machine.accepted(handle, ME).remote_endpoint().unwrap();
        assert_eq!(from.port, expected);
    }
    assert_eq!(machine.accept(server, ME), Ok(None));

    // More than there is memory for: everything is as before.
    let (free, turn) = (machine.free(), machine.programs.next_turn());
    assert_eq!(arm(&mut machine, u64::MAX), Err(Refused::Memory));
    machine.programs.disarm(server, ME, turn);
    machine.settle();
    assert_eq!(machine.free(), free);
    machine.call(OTHER, 80).unwrap();
    machine.poll();
    assert!(machine.accept(server, ME).unwrap().is_some());
}

#[test]
fn a_connection_waits_while_there_is_no_memory_to_accept_it() {
    let mut machine = Machine::new(1_000);
    let server = machine.listener(ME, 80);
    machine.call(OTHER, 80).unwrap();
    machine.poll();
    let free = machine.ram.free.replace(0);
    assert_eq!(machine.accept(server, ME), Err(Refused::Memory));
    machine.ram.free.set(free);
    assert!(machine.accept(server, ME).unwrap().is_some());
}

#[test]
fn a_listener_outlives_what_peers_do_before_they_are_accepted() {
    let mut machine = Machine::new(1_000);
    let server = machine.listener(ME, 80);
    for _ in 0..50 {
        let (client, _) = machine.call(OTHER, 80).unwrap();
        machine.poll();
        machine.close(client);
        assert_eq!(machine.accept(server, ME), Ok(None));
        assert_eq!(machine.programs.take_lost(), 1);
        assert_eq!(machine.programs.take_lost(), 0);
    }
    let (client, _) = machine.call(OTHER, 80).unwrap();
    machine.poll();
    // It said all that it had to say before anybody accepted it.
    machine.socket(client).send_slice(b"bye").unwrap();
    machine.socket(client).close();
    machine.poll();
    let handle = machine.accept(server, ME).unwrap().unwrap();
    let mut data = [0; 8];
    let len = machine.accepted(handle, ME).recv_slice(&mut data).unwrap();
    assert_eq!(&data[..len], b"bye");
}

#[test]
fn a_port_has_one_listener() {
    let mut machine = Machine::new(1_000);
    let web = machine.listener(ME, 80);
    let second = machine.programs.listener(OTHER, |_| true).unwrap();
    // Without a port nothing can be accepted, nor wait.
    assert_eq!(machine.accept(second, OTHER), Err(Refused::Handle));
    assert_eq!(machine.bind(second, OTHER, 80), Err(Refused::Port));
    assert_eq!(machine.bind(second, OTHER, 0), Err(Refused::Port));
    assert_eq!(machine.bind(web, ME, 81), Err(Refused::Port));
    assert_eq!(machine.bind(second, ME, 81), Err(Refused::Handle));
    // The kernel's own services are in the set, and not in the table.
    let service = machine.set.add_tcp(Whose::Kernel).unwrap();
    let handle = service.handle();
    machine
        .set
        .get_mut::<tcp::Socket>(handle)
        .listen(2226)
        .unwrap();
    assert_eq!(machine.bind(second, OTHER, 2226), Err(Refused::Port));

    // The port is free as soon as its listener is closed, though a connection that
    // it accepted goes on.
    machine.call(OTHER, 80).unwrap();
    machine.poll();
    let accepted = machine.accept(web, ME).unwrap().unwrap();
    let (index, _) = machine.programs.find_listener(web, ME).unwrap();
    machine.close(index);
    assert!(machine.accepted(accepted, ME).may_send());
    assert_eq!(machine.bind(second, OTHER, 80), Ok(()));
    machine.set.remove_tcp(service);
}

#[test]
fn ten_thousand_listeners_leave_no_frame_behind() {
    let mut machine = Machine::new(1_000);
    for _ in 0..10_000 {
        let handle = machine.listener(ME, 80);
        let (index, _) = machine.programs.find_listener(handle, ME).unwrap();
        machine.programs.close(index);
        machine.programs.abort_over(&mut machine.set);
        machine.programs.remove_over(&mut machine.set);
        assert_eq!(machine.free(), 1_000);
    }
    assert_eq!(machine.set.iter().count(), 0);
}

#[test]
fn each_of_two_accepted_connections_is_found_by_its_own_handle() {
    let mut machine = Machine::new(1_000);
    let server = machine.listener(ME, 80);
    let mut accept = || {
        machine.call(OTHER, 80).unwrap();
        machine.poll();
        machine.accept(server, ME).unwrap().unwrap()
    };
    let (first, second) = (accept(), accept());
    let socket = |programs: &Programs<_>, handle, pid| {
        let index = programs.find_accepted(handle, pid)?;
        programs.socket(index)
    };
    let programs = &mut machine.programs;
    let (one, other) = (socket(programs, first, ME), socket(programs, second, ME));
    assert!(one.is_some() && other.is_some() && one != other);
    assert_eq!(socket(programs, first, OTHER), None);
    // A listener is no connection, and one that was closed is not found again.
    assert_eq!(socket(programs, server, ME), None);
    let index = programs.find_accepted(first, ME).unwrap();
    programs.close(index);
    assert_eq!(socket(programs, first, ME), None);
    assert_eq!(socket(programs, second, ME), other);
}
