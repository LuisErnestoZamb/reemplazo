//! USB devices that come and go while the system runs (drivers#15).
//!
//! [`step`] is part of reading the keyboard, so it runs at every timer tick
//! while a program has the screen, with interrupts off. It therefore never
//! waits: a reset or a transfer that takes longer goes on in a later tick. A
//! new device is asked what it is through a pipe that nobody else uses, so the
//! keyboard and the pointer in use go on meanwhile.
//!
//! Every device is identified and told on the serial port. A keyboard or a
//! pointer is put to use if there is none; for the others no driver exists. A
//! keyboard in use is then asked for its consumer control (issue #33), on a
//! pipe of its own: whatever comes of that, the keyboard goes on.
//!
//! Limits: UHCI ports only, so nothing behind a hub, nor on a port that the
//! firmware gave to EHCI. The MacBook's trackpad is only claimed by the boot,
//! because its set-up waits.

use super::*;
use usbwire::consumer::Search;
use usbwire::hotplug::{Identify, Identity, Kind, Next, PortEvent, hid_setup};

/// Between two looks at the ports.
const LOOK_TICKS: u64 = 5;
/// How long a transfer may take. USB 2.0 §9.2.6.4 allows 500 ms.
const ANSWER_TICKS: u64 = 50;
/// How long the port may take to enable itself after the reset.
const ENABLE_TICKS: u64 = 4 * PORT_SETTLE_TICKS;
/// The boot gives out the addresses from 1 on, one per port.
const FIRST_ADDRESS: u8 = 1 + UHCI_PORTS as u8;

struct Watch {
    controllers: Vec<Controller>,
    /// One device at a time.
    work: Option<Work>,
    last_step: u64,
    next_look: u64,
}

/// The same single consumer as [`KBD`].
static mut WATCH: Option<Watch> = None;

/// A device on its way to being identified and put to use.
struct Work {
    controller: usize,
    port: u16,
    pipe: Box<UsbKbd>,
    stage: Stage,
    /// Nothing to do before this tick.
    until: u64,
    /// When the stage has failed.
    deadline: u64,
}

enum Stage {
    /// The controller was told to run.
    Running,
    ResetHeld,
    ResetReleased,
    /// `forced`: the port was told to, because it did not do it by itself.
    Enabling {
        forced: bool,
    },
    Identifying(Identify, Sent),
    /// `at`: which request of [`hid_setup`].
    SettingUp {
        identity: Identity,
        requests: [[u8; 8]; 3],
        at: usize,
        sent: Sent,
    },
    /// The keyboard of this port is in use. Which of its other interfaces has
    /// the media keys?
    Searching(Search, Sent),
}

/// The transfer descriptors on their way, 0 when nothing was asked yet.
type Sent = usize;

enum Progress {
    /// The same stage, in the next tick.
    Again,
    /// Go on after this many ticks.
    Next(Stage, u64),
    Identified(Identity),
    Ready(Identity),
    /// An interface said what it is, in so many transfer descriptors.
    Described(Sent),
}

/// From now on, look at the ports of these controllers.
pub(super) fn watch(controllers: Vec<Controller>) {
    if controllers.is_empty() {
        return;
    }
    let watch = Watch {
        controllers,
        work: None,
        last_step: 0,
        next_look: 0,
    };
    // SAFETY: the boot path, single core, before anybody reads the keyboard.
    unsafe { *core::ptr::addr_of_mut!(WATCH) = Some(watch) };
}

/// Do what is due, at most once per tick and never for longer than a USB frame.
///
/// The parser of [`Watch::described`] takes too much of the small stack of a
/// system call, so from there the search goes on the timer's: interrupts are
/// off in a system call, so the timer is not using it.
#[inline(never)] // it is not on the stack of every key that is read
pub(super) fn step() {
    let in_a_call = !crate::power::interrupts_enabled() && !crate::tick_stack::active();
    if in_a_call && is_searching() {
        crate::tick_stack::run(step_there);
    } else {
        step_here();
    }
}

fn is_searching() -> bool {
    // SAFETY: as in `step_here`; read-only, and the reference ends here.
    let watch = unsafe { (*core::ptr::addr_of!(WATCH)).as_ref() };
    watch
        .and_then(|watch| watch.work.as_ref())
        .is_some_and(|work| matches!(work.stage, Stage::Searching(..)))
}

extern "C" fn step_there() {
    step_here();
}

#[inline(never)] // apart from `step`, which a system call may be deep in
fn step_here() {
    // SAFETY: one consumer at a time (see `KBD`), and nothing below comes back
    // here; `addr_of_mut!` avoids a direct reference to the `static mut`.
    let watch = unsafe { (*core::ptr::addr_of_mut!(WATCH)).as_mut() };
    let now = crate::pit::ticks();
    let Some(watch) = watch.filter(|watch| watch.last_step != now) else {
        return;
    };
    watch.last_step = now;
    if !watch.take_back_keyboard() {
        return;
    }
    if let Some(work) = watch.work.take() {
        watch.go_on(work, now);
    } else if now >= watch.next_look {
        watch.next_look = now + LOOK_TICKS;
        watch.look(now);
    }
}

/// Acknowledge a change of the port's connection, and leave the rest as it is.
fn acknowledge(io: u16, port: u16, status: u16) {
    reg_write(
        io,
        PORTSC1 + 2 * port,
        (status & PORT_PE) | PORT_CSC | PORT_PEC,
    );
}

impl Watch {
    /// Sample every port until one has a new device.
    fn look(&mut self, now: u64) {
        for index in 0..self.controllers.len() {
            for port in 0..UHCI_PORTS {
                let controller = &mut self.controllers[index];
                let io = controller.io;
                let status = reg_read(io, PORTSC1 + 2 * port);
                if status == u16::MAX {
                    continue; // the controller itself does not answer
                }
                let changed = status & PORT_CSC != 0;
                if changed {
                    acknowledge(io, port, status);
                }
                let watch = &mut controller.ports[usize::from(port)];
                match watch.sample(status & PORT_CCS != 0, changed, now) {
                    None => {}
                    Some(PortEvent::Left) => self.left(index, port),
                    Some(PortEvent::Arrived) => {
                        self.begin(index, port, now);
                        return;
                    }
                }
            }
        }
    }

    fn begin(&mut self, index: usize, port: u16, now: u64) {
        let controller = &mut self.controllers[index];
        let Some(mut pipe) = controller.pipes.iter_mut().find_map(Option::take) else {
            serial_println!(
                "usb: {} port {port}: connected, and no pipe is free",
                controller.location
            );
            return;
        };
        if !controller.running {
            reg_write(controller.io, USBCMD, USBCMD_RS | USBCMD_MAXP | USBCMD_CF);
            controller.running = true;
        }
        pipe.renew(port);
        self.work = Some(Work {
            controller: index,
            port,
            pipe,
            stage: Stage::Running,
            until: now + 1,
            deadline: now + RESET_TICKS,
        });
    }

    fn go_on(&mut self, mut work: Work, now: u64) {
        if now < work.until {
            self.work = Some(work);
            return;
        }
        match work.advance(now) {
            Ok(Progress::Again) => self.work = Some(work),
            Ok(Progress::Next(stage, ticks)) => {
                work.until = now + ticks;
                work.deadline = work.until + stage.patience();
                work.stage = stage;
                self.work = Some(work);
            }
            Ok(Progress::Identified(identity)) => self.identified(work, identity, now),
            Ok(Progress::Ready(identity)) => self.put_to_use(work, identity, now),
            Ok(Progress::Described(sent)) => self.described(work, sent, now),
            // The port has a keyboard in use, so it is not tried again.
            Err(why) if matches!(work.stage, Stage::Searching(..)) => {
                let location = self.controllers[work.controller].location;
                serial_println!(
                    "usb: {location} port {}: no consumer control ({why})",
                    work.port
                );
                self.give_back(work.controller, work.pipe);
            }
            Err(why) => {
                let controller = &mut self.controllers[work.controller];
                let again = controller.ports[usize::from(work.port)].failed();
                serial_println!(
                    "usb: {} port {}: not identified ({why}){}",
                    controller.location,
                    work.port,
                    if again { ", trying again" } else { "" }
                );
                self.give_back(work.controller, work.pipe);
            }
        }
    }

    /// Set a keyboard or a pointer up, if there is none.
    fn identified(&mut self, mut work: Work, identity: Identity, now: u64) {
        let (role, config, interface, endpoint, taken) = match identity.kind {
            Kind::Keyboard(boot) => (
                Role::Keyboard,
                boot.config_value,
                boot.interface_number,
                boot.endpoint,
                AVAILABLE.load(Ordering::Relaxed),
            ),
            Kind::Pointer(boot) => (
                Role::Pointer,
                boot.config_value,
                boot.interface_number,
                boot.endpoint,
                POINTER_AVAILABLE.load(Ordering::Relaxed),
            ),
            Kind::Other => {
                self.tell(&work, &identity, "no driver");
                return self.give_back(work.controller, work.pipe);
            }
        };
        if taken {
            let what = match role {
                Role::Keyboard => "not used, there is a keyboard already",
                _ => "not used, there is a pointer already",
            };
            self.tell(&work, &identity, what);
            return self.give_back(work.controller, work.pipe);
        }
        work.pipe.role = role;
        work.pipe.endpoint = endpoint;
        work.pipe.special = SpecialKeys::for_device(identity.vendor, identity.product);
        work.stage = Stage::SettingUp {
            identity,
            requests: hid_setup(config, interface),
            at: 0,
            sent: 0,
        };
        work.until = now + 1;
        work.deadline = work.until + ANSWER_TICKS;
        self.work = Some(work);
    }

    fn put_to_use(&mut self, work: Work, identity: Identity, now: u64) {
        let what = match identity.kind {
            Kind::Keyboard(_) => "keyboard in use",
            _ => "pointer in use",
        };
        self.tell(&work, &identity, what);
        let pipe = work.pipe;
        if let Kind::Keyboard(boot) = identity.kind {
            let bus = (pipe.addr, pipe.maxpkt0, pipe.low_speed);
            note_keyboard(identity.vendor, identity.product, &boot, bus);
            // SAFETY: this is the consumer of `KBD`, which holds no reference
            // to it now: `poll` calls `step` before it makes one.
            unsafe { *core::ptr::addr_of_mut!(KBD) = Some(pipe) };
            AVAILABLE.store(true, Ordering::Relaxed);
            let search = Search::new(identity.consumers, DATA_BUF_LEN);
            self.search(work.controller, work.port, bus, search, now);
        } else {
            // SAFETY: as for `KBD`; `poll_pointer` has returned.
            unsafe { *core::ptr::addr_of_mut!(POINTER) = Some(pipe) };
            POINTER_AVAILABLE.store(true, Ordering::Relaxed);
        }
    }

    /// Ask the keyboard that was just put to use for its consumer control. `bus`:
    /// its address, the packet size of its endpoint 0, and if it is low speed.
    fn search(&mut self, index: usize, port: u16, bus: (u8, u8, bool), search: Search, now: u64) {
        // SAFETY: as in `put_to_use`: no other reference to it exists now.
        let taken = unsafe { (*core::ptr::addr_of!(CONSUMER)).is_some() };
        if search.request().is_none() || taken {
            return;
        }
        let controller = &mut self.controllers[index];
        let Some(mut pipe) = controller.pipes.iter_mut().find_map(Option::take) else {
            serial_println!("usb: consumer control skipped (no free HID pipe)");
            return;
        };
        pipe.renew(port);
        (pipe.addr, pipe.maxpkt0, pipe.low_speed) = bus;
        pipe.role = Role::Consumer;
        self.work = Some(Work {
            controller: index,
            port,
            pipe,
            stage: Stage::Searching(search, 0),
            until: now + 1,
            deadline: now + 1 + ANSWER_TICKS,
        });
    }

    /// Put the consumer control to use, or ask the next interface.
    #[inline(never)] // the parser is not on the stack of the other stages
    fn described(&mut self, mut work: Work, sent: Sent, now: u64) {
        let Stage::Searching(search, asked) = &mut work.stage else {
            return self.give_back(work.controller, work.pipe);
        };
        let mut data = [0; DATA_BUF_LEN];
        let got = work.pipe.control_in_data(sent, &mut data);
        match search.answer(&data[..got]) {
            Some(Ok((keys, endpoint))) => {
                serial_println!(
                    "usb: {} port {}: consumer control ep {:#04x} in use",
                    self.controllers[work.controller].location,
                    work.port,
                    endpoint.address
                );
                let mut pipe = work.pipe;
                pipe.endpoint = endpoint;
                // SAFETY: as in `put_to_use`; `poll_consumer` makes its
                // reference after `poll`, which called this, has returned.
                // `search` saw that there is none, and only it starts one.
                unsafe { *core::ptr::addr_of_mut!(CONSUMER) = Some(Consumer { pipe, keys }) };
                return;
            }
            Some(Err((number, why))) => {
                serial_println!("usb: iface {number} is no consumer control ({why:?})");
            }
            None => {}
        }
        if search.request().is_none() {
            return self.give_back(work.controller, work.pipe);
        }
        *asked = 0;
        work.until = now + 1;
        work.deadline = work.until + ANSWER_TICKS;
        self.work = Some(work);
    }

    fn tell(&self, work: &Work, identity: &Identity, what: &str) {
        serial_println!(
            "usb: {} port {}: connected {:04x}:{:04x} class {:02x}{:02x}{:02x}, {what}",
            self.controllers[work.controller].location,
            work.port,
            identity.vendor,
            identity.product,
            identity.class,
            identity.subclass,
            identity.protocol
        );
    }

    /// The device of this port is gone. Whatever used it stops.
    fn left(&mut self, index: usize, port: u16) {
        let Controller { io, location, .. } = self.controllers[index];
        serial_println!("usb: {location} port {port}: disconnected");
        // SAFETY: as in `put_to_use`: no other reference to any of them exists now.
        let (keyboard, pointer, consumer) = unsafe {
            (
                (*core::ptr::addr_of_mut!(KBD)).as_mut(),
                &mut *core::ptr::addr_of_mut!(POINTER),
                &mut *core::ptr::addr_of_mut!(CONSUMER),
            )
        };
        if let Some(keyboard) = keyboard.filter(|pipe| pipe.is_on(io, port)) {
            // It stays until its last bytes are read: `take_back_keyboard`.
            keyboard.unplugged();
        }
        if let Some(mut pipe) = pointer.take_if(|pipe| pipe.is_on(io, port)) {
            POINTER_AVAILABLE.store(false, Ordering::Relaxed);
            // No button stays down.
            let _ = pipe.inject_pointer(MouseEvent {
                dx: 0,
                dy: 0,
                buttons: MouseButtons::empty(),
                overflow: false,
            });
            pipe.retire();
            self.give_back(index, pipe);
        }
        if let Some(mut consumer) = consumer.take_if(|consumer| consumer.pipe.is_on(io, port)) {
            consumer.pipe.retire();
            self.give_back(index, consumer.pipe);
        }
        self.rest(index);
    }

    /// `false` while an unplugged keyboard still has something to say.
    fn take_back_keyboard(&mut self) -> bool {
        // SAFETY: as in `put_to_use`: no other reference to it exists now.
        let keyboard = unsafe { &mut *core::ptr::addr_of_mut!(KBD) };
        if !keyboard.as_ref().is_some_and(|pipe| pipe.gone) {
            return true;
        }
        let Some(pipe) = keyboard.take_if(|pipe| !pipe.has_bytes()) else {
            return false;
        };
        AVAILABLE.store(false, Ordering::Relaxed);
        if let Some(index) = self.controllers.iter().position(|c| c.io == pipe.io) {
            self.give_back(index, pipe);
        }
        true
    }

    /// The pipe is free for the next device.
    fn give_back(&mut self, index: usize, pipe: Box<UsbKbd>) {
        let slot = pipe.slot;
        self.controllers[index].pipes[slot] = Some(pipe);
        self.rest(index);
    }

    /// Halt a controller whose pipes are all free: nothing uses its schedule,
    /// and reading that keeps the processor from its deeper sleep. An idle
    /// device does not need it either; it is reset before it is spoken to again.
    fn rest(&mut self, index: usize) {
        let controller = &mut self.controllers[index];
        if controller.running && controller.pipes.iter().all(Option::is_some) {
            reg_write(controller.io, USBCMD, USBCMD_MAXP | USBCMD_CF); // RS = 0
            controller.running = false;
        }
    }
}

impl Stage {
    /// How long it may take.
    fn patience(&self) -> u64 {
        match self {
            Stage::Running | Stage::ResetHeld | Stage::ResetReleased => RESET_TICKS,
            Stage::Enabling { .. } => ENABLE_TICKS,
            Stage::Identifying(..) | Stage::SettingUp { .. } | Stage::Searching(..) => ANSWER_TICKS,
        }
    }
}

impl Work {
    #[inline(never)]
    fn advance(&mut self, now: u64) -> Result<Progress, &'static str> {
        let io = self.pipe.io;
        let register = PORTSC1 + 2 * self.port;
        let status = reg_read(io, register);
        if status & PORT_CCS == 0 {
            return Err("unplugged");
        }
        let late = now >= self.deadline;
        match &mut self.stage {
            Stage::Running => {
                if reg_read(io, USBSTS) & USBSTS_HCH != 0 {
                    return if late {
                        Err("the controller does not run")
                    } else {
                        Ok(Progress::Again)
                    };
                }
                reg_write(io, register, PORT_PR | PORT_CSC | PORT_PEC);
                Ok(Progress::Next(Stage::ResetHeld, 1 + PORT_RESET_TICKS))
            }
            Stage::ResetHeld => {
                // As in the boot's scan: end the reset without enabling the port,
                // which the real controller does by itself.
                reg_write(io, register, PORT_CSC | PORT_PEC);
                Ok(Progress::Next(Stage::ResetReleased, 1 + PORT_SETTLE_TICKS))
            }
            Stage::ResetReleased => Ok(Progress::Next(Stage::Enabling { forced: false }, 0)),
            Stage::Enabling { forced } => {
                if status & PORT_PE != 0 {
                    // The reset itself may count as a change.
                    acknowledge(io, self.port, status);
                    self.pipe.low_speed = status & PORT_LSDA != 0;
                    let identify = Identify::new(FIRST_ADDRESS + self.port as u8);
                    return Ok(Progress::Next(Stage::Identifying(identify, 0), 1));
                }
                if !late {
                    return Ok(Progress::Again);
                }
                if *forced {
                    return Err("the port does not enable");
                }
                reg_write(io, register, PORT_PE | PORT_CSC | PORT_PEC);
                let stage = Stage::Enabling { forced: true };
                Ok(Progress::Next(stage, PORT_SETTLE_TICKS))
            }
            Stage::Identifying(identify, sent) => {
                if *sent == 0 {
                    self.pipe.addr = identify.address();
                    self.pipe.maxpkt0 = identify.max_packet();
                    let (request, length) = identify.request();
                    *sent = self.pipe.ask(&request, length)?;
                    return Ok(Progress::Again);
                }
                if !self.pipe.answered(*sent, late)? {
                    return Ok(Progress::Again);
                }
                let mut data = [0; DATA_BUF_LEN];
                let length = identify.request().1;
                let got = match length {
                    0 => 0,
                    _ => self.pipe.control_in_data(*sent, &mut data[..length]),
                };
                match identify.answer(&data[..got]) {
                    Ok(Next::Ask) => {
                        *sent = 0;
                        self.deadline = now + ANSWER_TICKS;
                        Ok(Progress::Again)
                    }
                    Ok(Next::Done(identity)) => {
                        self.pipe.addr = identify.address();
                        Ok(Progress::Identified(identity))
                    }
                    Err(_) => Err("its descriptors do not add up"),
                }
            }
            Stage::SettingUp {
                identity,
                requests,
                at,
                sent,
            } => {
                if *sent == 0 {
                    *sent = self.pipe.ask(&requests[*at], 0)?;
                    return Ok(Progress::Again);
                }
                let last = *at + 1 == requests.len();
                match self.pipe.answered(*sent, late) {
                    Ok(false) => return Ok(Progress::Again),
                    Ok(true) => {}
                    // SET_IDLE, which a mouse may refuse (HID 1.11 §7.2.4).
                    Err(_) if last && !late => {}
                    Err(why) => return Err(why),
                }
                if last {
                    return Ok(Progress::Ready(*identity));
                }
                (*at, *sent) = (*at + 1, 0);
                self.deadline = now + ANSWER_TICKS;
                Ok(Progress::Again)
            }
            Stage::Searching(search, sent) => {
                if *sent == 0 {
                    let (request, length) = search.request().ok_or("nothing left to ask")?;
                    *sent = self.pipe.ask(&request, length)?;
                    return Ok(Progress::Again);
                }
                match self.pipe.answered(*sent, late)? {
                    true => Ok(Progress::Described(*sent)),
                    false => Ok(Progress::Again),
                }
            }
        }
    }
}

impl UsbKbd {
    fn is_on(&self, io: u16, port: u16) -> bool {
        (self.io, self.port) == (io, port)
    }

    /// The same place in the schedule, for another device.
    fn renew(&mut self, port: u16) {
        let new = new_pipe(self.io, self._fl_frame, self._arena_frame, self.chain_next);
        *self = UsbKbd {
            slot: self.slot,
            port,
            last_unlink_frame: self.last_unlink_frame,
            ..new
        };
    }

    /// Take the interrupt transfer out of the schedule, if there is one.
    fn retire(&mut self) {
        if self.int_in_flight {
            self.unlink_specs();
            self.int_in_flight = false;
        }
    }

    /// The keyboard is not there any more: no key stays down.
    fn unplugged(&mut self) {
        self.retire();
        self.pending
            .copy_within(self.pending_pos..self.pending_len, 0);
        self.pending_len -= self.pending_pos;
        self.pending_pos = 0;
        let _ = self.enqueue(&[0; usbwire::BOOT_REPORT_LEN]);
        self.dead = true;
        self.gone = true;
    }

    /// Send a control request that reads `length` bytes, and do not wait. The
    /// frame before it is over: at least a tick passed since the last one.
    fn ask(&mut self, request: &[u8; 8], length: usize) -> Result<Sent, &'static str> {
        if length == 0 {
            let specs = self.control_out_specs(request);
            self.schedule_specs(&specs, true)?;
            return Ok(specs.len());
        }
        let mut specs = [TdSpec::NONE; MAX_TDS];
        let sent = self.control_in_specs(request, length, &mut specs)?;
        self.schedule_specs(&specs[..sent], true)?;
        Ok(sent)
    }

    /// Is the transfer of [`UsbKbd::ask`] complete? It is out of the schedule
    /// once this says so, or an error.
    fn answered(&mut self, sent: Sent, late: bool) -> Result<bool, &'static str> {
        // SAFETY: our TD ring, `sent <= MAX_TDS`; the device writes `status`
        // by DMA, hence the volatile read.
        let status = |i: usize| unsafe { read_volatile(self.td_ptr(i)) }.status;
        let failed = (0..sent)
            .map(status)
            .filter(|status| status & TD_ACTIVE == 0)
            .find_map(td_error);
        let done = status(sent - 1) & TD_ACTIVE == 0;
        if failed.is_none() && !done && !late {
            return Ok(false);
        }
        self.unlink_specs();
        match failed {
            Some(why) => Err(why),
            None if done => Ok(true),
            None => Err("no answer"),
        }
    }
}
