//! Runs the drivers that are loaded while the system runs (drivers#15), by the
//! interface in `driver-wire/src/lib.rs` (the loader's rules). What needs no hardware is in the
//! crate `driver_load`: the checks on the module, what a driver holds, and the
//! order in which it starts and ends.
//!
//! [`load`] takes a package that `driver_wire` has verified, for a PCI device
//! that nothing drives, and [`unload`] ends that driver. Neither needs a
//! restart, and afterwards the kernel has back all that the driver had.
//!
//! A driver runs in the kernel, with interrupts off, on the timer's stack, one
//! call at a time. The signature is what protects the system from it: a driver
//! that never returns, or that faults, stops the machine. For the drivers on
//! the disk `userland::driver_work::trial` writes down beforehand which one runs,
//! so that the next boot can tell which one it was (§ 4, "Trial").
//!
//! USB devices are not handed over yet: `usb_submit` and `usb_cancel` say so.

use alloc::boxed::Box;
use alloc::string::String;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering::Relaxed};

use driver_load::module::{self, Module};
use driver_load::resources::{Ledger, Resource};
use driver_load::{abi, config, lifecycle};
use driver_wire::package::Package;

use crate::heap::{restore, save_and_disable};
use crate::pci::{self, Device, Location};
use crate::{clock, drivers, heap, memory, pic, tick_stack};

mod calls;
#[cfg(feature = "lane-account")]
pub(crate) mod proof;
mod window;

use window::{Image, PLACES};

/// More interrupts than this between two ticks, which are 10 ms apart, are a
/// device that nobody makes stop.
const STORM: u32 = 1000;
/// What the interface allows a call.
const CALL_US: u64 = 1000;

struct Loaded {
    name: String,
    device: Device,
    /// The driver has a pointer to it.
    told: Box<abi::Device>,
    table: abi::Driver,
    held: Ledger,
    /// When it wants an event, by [`calls::now_us`].
    timer: Option<u64>,
    /// Its device's command register, as it was before.
    command: u32,
    /// The longest that a call took.
    slowest_us: u64,
    /// Its interrupts did not stop, so they are off.
    stormed: bool,
    /// Last, because the driver's code is in it. Held only to be dropped.
    _image: Image,
}

/// The place in [`Shared::places`] of a driver.
type Place = usize;

struct Shared {
    places: [Option<Box<Loaded>>; PLACES],
    said: calls::Said,
}

struct SharedCell(UnsafeCell<Shared>);

// SAFETY: only `with` makes a reference: one processor, interrupts off, and
// `BUSY` refuses a second one.
unsafe impl Sync for SharedCell {}

static SHARED: SharedCell = SharedCell(UnsafeCell::new(Shared {
    places: [const { None }; PLACES],
    said: calls::Said::new(),
}));
static BUSY: AtomicBool = AtomicBool::new(false);

/// How many drivers there are, so that a tick without any costs nothing.
static COUNT: AtomicU32 = AtomicU32::new(0);
/// Interrupts since the last tick, for each line.
static ARRIVED: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];

/// `f` must not call a driver, nor this again.
fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let flags = save_and_disable();
    if BUSY.swap(true, Relaxed) {
        serial_println!("FATAL: drivers: the table is in use");
        crate::halt();
    }
    // SAFETY: see `SharedCell`; `BUSY` was free and is ours.
    let result = f(unsafe { &mut *SHARED.0.get() });
    BUSY.store(false, Relaxed);
    restore(flags);
    result
}

fn with_driver<R>(place: Place, f: impl FnOnce(&mut Loaded) -> R) -> Option<R> {
    with(|shared| shared.places.get_mut(place)?.as_deref_mut().map(f))
}

/// Why a driver does not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Another driver has the device, or it is one that the kernel uses.
    InUse,
    /// Not an ordinary PCI function.
    Device,
    /// As many as there can be.
    TooMany,
    Module(module::Refusal),
    /// The processor cannot keep data from being executed.
    NoProtection,
    NoMemory,
    /// What its `start` answered.
    Start(i32),
}

/// Start `package`'s driver for `device`. It took effect when this returns, and
/// after a refusal nothing of it is left. Not from an interrupt.
pub(crate) fn load(package: &Package<'_>, device: &Device) -> Result<(), Refusal> {
    if is_the_kernels(device) || !drivers::is_missing(device) {
        return Err(Refusal::InUse);
    }
    let id = drivers::service_id(device).ok_or(Refusal::Device)?;
    let module = Module::parse(package.module).map_err(Refusal::Module)?;
    let free = with(|shared| shared.places.iter().position(Option::is_none));
    let place = free.ok_or(Refusal::TooMany)?;
    if !window::protect_the_kernel() {
        return Err(Refusal::NoProtection);
    }

    let mut image = Image::new(place, module.memory_len()).ok_or(Refusal::NoMemory)?;
    let address = image.address();
    if !module.place(image.bytes(), address) {
        return Err(Refusal::NoMemory);
    }
    image.seal(|page| module.access(page));
    // SAFETY: `Module::parse` found the whole table inside the module, aligned,
    // of this version, with its three functions in the module's code. `place`
    // has just written it there, relocated to this very address, and nothing
    // writes it before the driver runs.
    let table = unsafe { ((address + module.table_at() as u64) as *const abi::Driver).read() };

    let at = device.location;
    let loaded = Box::new(Loaded {
        name: package.name.into(),
        device: *device,
        told: Box::new(abi::Device {
            size: size_of::<abi::Device>() as u32,
            version: abi::VERSION,
            bus: abi::BUS_PCI,
            location: u32::from(at.bus) << 16 | u32::from(at.device) << 8 | u32::from(at.function),
            vendor: id.vendor,
            device: id.device,
            subsystem_vendor: id.subsystem_vendor,
            subsystem: id.subsystem,
            class: id.class,
            subclass: id.subclass,
            interface: id.prog_if,
            revision: id.revision,
        }),
        table,
        held: Ledger::new(),
        timer: None,
        command: pci::read32(at, config::COMMAND),
        slowest_us: 0,
        stormed: false,
        _image: image,
    });
    with(|shared| shared.places[place] = Some(loaded));
    COUNT.fetch_add(1, Relaxed);

    let started = lifecycle::start(&Host(place));
    if started.is_err() {
        forget(place);
    }
    report();
    started.map_err(Refusal::Start)
}

/// End the driver of the device at `location`. `false` if it has none that was
/// loaded. Not from an interrupt.
pub(crate) fn unload(location: Location) -> bool {
    let Some(place) = place_of(location) else {
        return false;
    };
    lifecycle::stop(&Host(place));
    forget(place);
    report();
    true
}

/// Has the device at `location` a driver that was loaded?
pub(crate) fn drives(location: Location) -> bool {
    place_of(location).is_some()
}

/// Had the kernel to silence a driver of a device that `is_it`?
pub(crate) fn in_trouble(is_it: impl Fn(Location) -> bool) -> bool {
    let bad = |loaded: &Loaded| loaded.stormed && is_it(loaded.device.location);
    with(|shared| shared.places.iter().flatten().any(|loaded| bad(loaded)))
}

fn place_of(location: Location) -> Option<Place> {
    if COUNT.load(Relaxed) == 0 {
        return None;
    }
    let is_its = |loaded: &Option<Box<Loaded>>| {
        let loaded = loaded.as_ref();
        loaded.is_some_and(|loaded| loaded.device.location == location)
    };
    with(|shared| shared.places.iter().position(is_its))
}

/// The screen, the disks' and the keyboard's controllers and the bridges:
/// `hwdetect` lists some of them as lacking a driver of their own, but the
/// kernel is using them. Changing those needs a restart.
fn is_the_kernels(device: &Device) -> bool {
    matches!(
        (device.class, device.subclass),
        (0x01, 0x01 | 0x06) | (0x03, _) | (0x06, _) | (0x0C, 0x03)
    )
}

/// Its memory goes back outside the lock: that takes a while.
fn forget(place: Place) {
    let loaded = with(|shared| shared.places[place].take());
    COUNT.fetch_sub(1, Relaxed);
    if let Some(loaded) = loaded
        && loaded.slowest_us > CALL_US
    {
        let Loaded {
            name, slowest_us, ..
        } = *loaded;
        serial_println!("driver {name}: a call took {slowest_us} us, and may take {CALL_US}");
    }
}

/// One driver, for [`lifecycle`].
struct Host(Place);

impl lifecycle::Host for Host {
    fn call_start(&self) -> i32 {
        let call = with_driver(self.0, |loaded| {
            Call::Start(loaded.table, &raw const *loaded.told)
        });
        call.map_or(abi::error::INVALID, |call| run(self.0, call))
    }

    fn call_stop(&self) {
        if let Some(call) = with_driver(self.0, |loaded| Call::Stop(loaded.table)) {
            run(self.0, call);
        }
    }

    fn silence(&self) {
        with_driver(self.0, |loaded| {
            loaded.timer = None;
            let at = loaded.device.location;
            pci::write32(at, config::COMMAND, config::silent(loaded.command));
            // Reading it back waits until what the device was writing is there.
            pci::read32(at, config::COMMAND);
        });
    }

    fn take(&self) -> Option<Resource> {
        with_driver(self.0, |loaded| loaded.held.take()).flatten()
    }

    fn give_back(&self, resource: Resource) {
        give_back(resource);
    }
}

/// What a driver had, and has no longer in its ledger.
fn give_back(resource: Resource) {
    match resource {
        Resource::Interrupt(line) => {
            let shared = with(|shared| {
                let mut others = shared.places.iter().flatten();
                others.any(|other| other.held.has(resource))
            });
            if !shared {
                let flags = save_and_disable();
                pic::set_masked(line, true);
                restore(flags);
            }
        }
        // They are where the device has them, and nothing was made for it.
        Resource::Registers(_) => {}
        Resource::Memory { at, size, align } => heap::free_for_program(at, size, align),
        Resource::Dma { at, pages } => {
            let frames = (0..pages)
                .filter_map(|page| memory::Frame::from_phys((at + page * module::PAGE) as u64));
            frames.for_each(memory::free);
        }
    }
}

#[derive(Clone, Copy)]
enum Call {
    Start(abi::Driver, *const abi::Device),
    Stop(abi::Driver),
    Event(abi::Driver, u32, u64),
}

/// The driver that is being called, as its place plus 1.
static RUNNING: AtomicUsize = AtomicUsize::new(0);
/// It is in `start` or `stop`, and not inside an interrupt.
static MAY_ALLOCATE: AtomicBool = AtomicBool::new(false);

struct CallCell(UnsafeCell<Option<Call>>);

// SAFETY: written and taken by `run` and `answer`, with interrupts off on the
// one processor, one right after the other.
unsafe impl Sync for CallCell {}

static CALL: CallCell = CallCell(UnsafeCell::new(None));
static ANSWER: AtomicI32 = AtomicI32::new(0);

/// Call the driver, and say what it answered.
fn run(place: Place, call: Call) -> i32 {
    let flags = save_and_disable();
    if RUNNING.swap(place + 1, Relaxed) != 0 {
        serial_println!("FATAL: drivers: one is called from inside another");
        crate::halt();
    }
    MAY_ALLOCATE.store(!matches!(call, Call::Event(..)), Relaxed);
    // SAFETY: see `CallCell`; `RUNNING` was free, so no call is pending.
    unsafe { *CALL.0.get() = Some(call) };
    let before = clock::counter();
    if tick_stack::active() {
        answer();
    } else {
        tick_stack::run(answer);
    }
    let took = clock::counts_to_us(clock::counter().saturating_sub(before));
    RUNNING.store(0, Relaxed);
    with_driver(place, |loaded| {
        loaded.slowest_us = loaded.slowest_us.max(took)
    });
    restore(flags);
    ANSWER.load(Relaxed)
}

/// On the timer's stack.
extern "C" fn answer() {
    // SAFETY: see `CallCell`.
    let call = unsafe { (*CALL.0.get()).take() };
    let answer = match call {
        Some(Call::Start(table, device)) => (table.start)(&raw const calls::KERNEL, device),
        Some(Call::Stop(table)) => {
            (table.stop)();
            0
        }
        Some(Call::Event(table, kind, value)) => {
            (table.event)(kind, value);
            0
        }
        None => abi::error::INVALID,
    };
    ANSWER.store(answer, Relaxed);
}

/// Send the event to each driver that `wants` it, which is asked once.
fn send(kind: u32, value: u64, wants: impl Fn(&mut Loaded) -> bool) {
    for place in 0..PLACES {
        let table = with_driver(place, |loaded| wants(loaded).then_some(loaded.table));
        if let Some(table) = table.flatten() {
            run(place, Call::Event(table, kind, value));
        }
    }
}

/// The timer's part, in its interrupt.
pub(crate) fn tick() {
    if COUNT.load(Relaxed) == 0 {
        return;
    }
    ARRIVED.iter().for_each(|line| line.store(0, Relaxed));
    let now = calls::now_us();
    send(abi::event::TIMER, 0, |loaded| {
        loaded.timer.take_if(|due| *due <= now).is_some()
    });
}

/// Interrupt `line` came, and the caller ends it afterwards. `false` if no
/// driver has it.
pub(crate) fn interrupt(line: u8) -> bool {
    let its = Resource::Interrupt(line);
    let has = |loaded: &mut Loaded| loaded.held.has(its);
    let mine = with(|shared| shared.places.iter().flatten().any(|l| l.held.has(its)));
    if !mine {
        return false;
    }
    if ARRIVED[usize::from(line) & 15].fetch_add(1, Relaxed) >= STORM {
        // It would never stop, and nobody else would run.
        pic::set_masked(line, true);
        with(|shared| {
            let storm = "its interrupts do not stop, so they are off";
            let all = shared.places.iter_mut().flatten();
            for loaded in all.filter(|l| l.held.has(its)) {
                loaded.stormed = true;
                shared.said.push(&loaded.name, storm.as_bytes());
            }
        });
        return true;
    }
    send(abi::event::INTERRUPT, line.into(), has);
    true
}

/// Print what drivers said. Not in an interrupt, which may have come in the
/// middle of another line.
pub(crate) fn report() {
    while let Some(line) = with(|shared| shared.said.pop()) {
        serial_println!("{line}");
    }
}
