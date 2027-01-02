//! Gets the drivers this machine lacks while its programs run (issue #44).
//!
//! It is a process that never leaves the kernel, with its own stack, so its
//! waits let everybody else run (issue #65). It asks the service about the
//! list that the account console sent, and about no other, downloads what is
//! offered into a partition of its own, and checks it (`driver_wire`). One that
//! passes every check becomes the stored driver at once, without a question to
//! the person, and one that does not is refused. A build that the person
//! declined stays declined until they take that back. The stored drivers are
//! started from here too, in the module [`trial`]: what the disk had when the
//! boot began, and what is stored later as soon as it is, without a restart
//! (issue #100).
//!
//! While it uses the network nobody else does (`bigstack::on_big_stack` holds it), for as long
//! as one request takes: [`FETCH_MS`], in most cases.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use driver_wire::answer::{self, Status};
use driver_wire::download::{self, Download};
use driver_wire::package::{Context, Purpose};
use driver_wire::record::Choice;
use driver_wire::request::{MAX_DEVICES, PciId};
use driver_wire::retry::{DEFAULT_S, Reply, Schedule};
use driver_wire::rows::{Answer, Row, Rows};
use driver_wire::store::{self, File, Next, PARTITION_TYPE, Table};
use driver_wire::{ARCH, DRIVER_ABI};
use filestore::SECTOR;
use mmpolicy::apps::Name;
use mmpolicy::drivers::{MAX_RECORDS, RECORD_BYTES, Reason, State, search};
use mmpolicy::priority::{Level, Wake};
use mmpolicy::setup::Outcome;
use mmpolicy::steps::{Kind, Step, Task};

use super::syscall::{EAGAIN, EINVAL, EPERM};
use super::turn::{self, Operation};
use super::{launch, sched, socket, spawn, storage, userptr};
use crate::tls::{PostEvent, ReadFlow};
use crate::{account, ata, bigstack, clock, drivers, netstack, pci, pit, session, steplog};

pub(crate) mod trial;

/// `driver_work(out: *mut u8, len: u64) -> bytes written` (82).
pub const NR_DRIVER_WORK: u64 = 82;
/// `driver_answer(location: u64, revision: u64, yes: u64) -> 0` (83).
pub const NR_DRIVER_ANSWER: u64 = 83;
/// `driver_retry() -> 0` (85).
pub const NR_DRIVER_RETRY: u64 = 85;

/// The longest one request for a package may take, so that the others get the
/// network in between: the next one asks for the rest.
const FETCH_MS: u64 = 10_000;
/// The same from a service that always sends the whole file.
const FETCH_WHOLE_MS: u64 = 120_000;
/// Requests that bring nothing new before the package waits like any other
/// failure.
const FETCHES: u32 = 3;

const _: () = assert!(MAX_RECORDS == MAX_DEVICES);

/// The partition for drivers.
struct Part {
    disk: &'static ata::Disk,
    first: u32,
}

impl filestore::Disk for Part {
    fn read(&self, sector: u32, out: &mut [u8]) -> bool {
        crate::power::shut(|| self.disk.read_sectors(self.first + sector, out))
    }

    fn write(&self, sector: u32, data: &[u8]) -> bool {
        self.disk.write_sectors(self.first + sector, data)
    }

    fn flush(&self) -> bool {
        self.disk.flush()
    }
}

/// For the installer: make the partition that starts at `first` an empty one.
pub(crate) fn format(disk: &ata::Disk, first: u32) -> bool {
    struct New<'a>(&'a ata::Disk, u32);
    impl filestore::Disk for New<'_> {
        fn read(&self, sector: u32, out: &mut [u8]) -> bool {
            self.0.read_sectors(self.1 + sector, out)
        }

        fn write(&self, sector: u32, data: &[u8]) -> bool {
            self.0.write_sectors(self.1 + sector, data)
        }

        fn flush(&self) -> bool {
            self.0.flush()
        }
    }
    Table::format(&New(disk, first))
}

struct Place {
    part: Part,
    table: Table,
}

impl Place {
    /// On the disk that keeps the user's files. `None` on one installed before
    /// there was such a partition.
    fn find() -> Option<Self> {
        let disk = storage::disk()?;
        #[cfg(feature = "temporary-install")]
        if let Some(parts) = crate::install::beside::own_parts(disk) {
            let (first, last) = parts.drivers;
            let part = Part { disk, first };
            let table = Table::mount(&part, last - first + 1)?;
            return Some(Place { part, table });
        }
        let part = crate::install::read_table(disk, |gpt| {
            let mut parts = gpt.partitions().iter();
            parts
                .find(|part| part.type_guid.to_bytes() == PARTITION_TYPE)
                .copied()
        })
        .ok()??;
        // The driver takes 32-bit sector numbers, so the end has to fit too.
        let last = u32::try_from(part.last_lba).ok()?;
        let first = u32::try_from(part.first_lba).ok()?;
        let part = Part { disk, first };
        let table = Table::mount(&part, last.checked_sub(first)?.checked_add(1)?)?;
        Some(Place { part, table })
    }

    /// Run `f` with what a package for `device` is checked against.
    fn with_context<R>(
        &self,
        device: PciId,
        purpose: Purpose,
        f: impl FnOnce(&Context<'_>) -> R,
    ) -> R {
        let context = Context {
            keys: account::DRIVER_KEYS,
            // There is no list of revoked ones yet; `Table::decide` refuses
            // what is new as soon as the service has one.
            revoked_keys: &[],
            revoked_builds: &[],
            set_aside: &self.table.set_aside(),
            installed: &self.table.installed(),
            arch: ARCH,
            driver_abi: DRIVER_ABI,
            device,
            purpose,
        };
        // The signature takes tens of milliseconds without a pause. Outside
        // `Part::read`, which shuts the timer out, `f` only computes on its
        // own memory.
        crate::power::wide_open(|| f(&context))
    }

    fn check(&self, file: File, device: PciId, purpose: Purpose) -> Result<store::Checked, Reason> {
        if account::DRIVER_KEYS.is_empty() {
            return Err(Reason::NoKey);
        }
        self.with_context(device, purpose, |context| {
            store::check(&self.part, file, context)
        })
    }
}

struct SharedCell(UnsafeCell<Rows>);

// SAFETY: single core. Only `shared` makes a reference, whose closures neither
// wait nor let anybody else run, and no interrupt handler comes here.
unsafe impl Sync for SharedCell {}

static SHARED: SharedCell = SharedCell(UnsafeCell::new(Rows::new()));
/// The process, while it lives.
static PID: AtomicU32 = AtomicU32::new(0);
/// This boot has the desktop, and maybe a network.
static WANTED: AtomicBool = AtomicBool::new(false);
static NETWORK: AtomicBool = AtomicBool::new(false);

/// `f` must not wait, nor call this again.
fn shared<R>(f: impl FnOnce(&mut Rows) -> R) -> R {
    // SAFETY: interrupts are off in a system call and in this module's process,
    // `f` does not give the processor away, and it does not nest.
    f(unsafe { &mut *SHARED.0.get() })
}

/// The desktop is about to start: [`spawn`] may begin the work. `network`: a
/// card is in use.
pub(crate) fn allow(network: bool) {
    NETWORK.store(network, Relaxed);
    WANTED.store(true, Relaxed);
}

/// Begin beside the first program, if there is anything to do: a list the
/// person sent, or drivers on the disk. On the boot path, after the first
/// process got its place.
pub(super) fn spawn() {
    if !WANTED.swap(false, Relaxed) {
        return;
    }
    let missing = pci::boot_scan().devices.iter().flatten();
    // The same list, in the same order, as the console's.
    let devices: Vec<_> = missing
        .filter(|dev| drivers::is_missing(dev))
        .filter_map(|dev| {
            let at = dev.location;
            let location = [at.bus, at.device, at.function];
            Some((location, drivers::service_id(dev)?, *dev))
        })
        .take(MAX_DEVICES)
        .collect();
    let ids: Vec<_> = devices.iter().map(|&(_, id, _)| id).collect();
    let pci = devices.iter().map(|&(_, _, dev)| dev).collect();
    let agreed = !ids.is_empty() && session::choice(&ids) == Some(Choice::Sent);
    let place = Place::find();
    let stored = |place: &Place| !place.table.entries().is_empty();
    if !agreed && !place.as_ref().is_some_and(stored) {
        return;
    }
    let network = NETWORK.load(Relaxed);
    let (state, reason) = search(agreed, network);
    shared(|rows| {
        for (location, device, _) in devices {
            rows.push(location, device, state, reason);
        }
    });
    // What this boot already asked says when to ask again. What the one before
    // it asked is not known, so it waits as long as the service usually wants.
    let first = match account::not_before_ms() {
        0 => clock::now_ms() + u64::from(DEFAULT_S) * 1000,
        ms => ms,
    };
    let work = Work {
        ids,
        pci,
        place,
        trials: trial::Trials::default(),
        agreed,
        schedule: (agreed && network).then(|| Schedule::not_before(first)),
        not_again: Vec::new(),
        partial: None,
        jobs: Vec::new(),
        cut: false,
        answer: None,
    };
    // SAFETY: the boot path, before the process that takes it exists.
    unsafe { *WORK.0.get() = Some(Box::new(work)) };
    let Some(pid) = sched::spawn_in_kernel(run) else {
        serial_println!("drivers: no process slot to look for them");
        return;
    };
    sched::set_level(pid, Level::Background);
    if !spawn::adopt(pid) {
        // Nothing has run it yet, so it can be ended here.
        let _ = spawn::terminate(pid, 1);
        serial_println!("drivers: no child record to look for them");
        return;
    }
    PID.store(pid, Relaxed);
    if agreed && network {
        say_wait(first);
    }
}

/// The service is asked again at `due_ms`.
fn say_wait(due_ms: u64) {
    let wait_s = due_ms.saturating_sub(clock::now_ms()).div_ceil(1000);
    // A download may have taken longer than the wait: then it asks at once.
    if wait_s > 0 {
        steplog::push(Step::Retry(u32::try_from(wait_s).unwrap_or(u32::MAX)));
    }
}

fn kind(device: PciId) -> Kind {
    Kind {
        class: device.class,
        subclass: device.subclass,
    }
}

/// What the person is told when a row becomes this. The steps in between are
/// told where they are done.
fn news(row: &Row) -> Option<Step> {
    let kind = kind(row.device);
    match (row.state, row.reason) {
        (State::Stored, _) => Some(Step::Stored(kind, row.build)),
        (State::Refused, reason) => Some(Step::Refused(kind, reason)),
        (State::Waiting, Reason::Disk) => Some(Step::NotStored(kind)),
        (State::Waiting, Reason::None) => Some(Step::Asked(kind, row.build)),
        (State::Unsupported, _) => Some(Step::Unsupported(kind)),
        _ => None,
    }
}

struct WorkCell(UnsafeCell<Option<Box<Work>>>);

// SAFETY: written by `spawn` before the process exists, and taken once by the
// process itself.
unsafe impl Sync for WorkCell {}

static WORK: WorkCell = WorkCell(UnsafeCell::new(None));

/// The process. It starts and stays in the kernel, with interrupts off.
extern "C" fn run() -> ! {
    crate::latency::no_call();
    // SAFETY: see `WorkCell`.
    if let Some(mut work) = unsafe { (*WORK.0.get()).take() } {
        work.go_on();
    }
    let pid = PID.swap(0, Relaxed);
    serial_println!("drivers: nothing more to look for");
    let _ = spawn::terminate(pid, 0);
    turn::leave()
}

/// A package to download, once for all the devices that it is offered for.
struct Job {
    rows: Vec<usize>,
    name: String,
    build: u64,
    size: usize,
    url: String,
    /// The service does not send only a part.
    whole: bool,
}

struct Work {
    /// What the rows are about, in the same order.
    ids: Vec<PciId>,
    pci: Vec<pci::Device>,
    place: Option<Place>,
    /// The stored drivers that run, or wait for it.
    trials: trial::Trials,
    /// The person sent the list.
    agreed: bool,
    /// `None` without a list to send or a card to send it with.
    schedule: Option<Schedule>,
    /// Builds that were refused in this boot, and why.
    not_again: Vec<(String, u64, Reason)>,
    /// A download that was cut, to go on with.
    partial: Option<(String, u64, Download)>,
    jobs: Vec<Job>,
    /// Something of this round has to be tried again: a download that did not
    /// arrive whole, or a checked package that the disk did not store.
    cut: bool,
    answer: Option<Answer>,
}

impl Work {
    #[inline(never)] // a row of the stack budget gate
    fn go_on(&mut self) {
        if self.place.is_some() {
            self.deep(Work::judge);
            self.deep(Work::check_stored);
            self.deep(Work::plan_and_start);
        }
        loop {
            self.mind_the_trial();
            self.answer = shared(Rows::take_answer);
            if self.answer.is_some() {
                self.deep(Work::obey);
                // Others ran meanwhile, and may have left another one.
                continue;
            }
            if shared(Rows::take_retry) {
                self.try_again();
            }
            let due = self.schedule.and_then(|schedule| schedule.due_ms());
            let now = clock::now_ms();
            let minute = self.trials.due_ms();
            if minute.is_some_and(|minute| minute <= now) {
                continue;
            }
            if due.is_some_and(|due| due <= now) {
                self.ask_and_fetch();
                continue;
            }
            let can_retry = self.schedule.is_some_and(|schedule| schedule.can_hurry());
            let asks = |row: &Row| row.is_asked(can_retry);
            let next = due.into_iter().chain(minute).min();
            if next.is_none() && !shared(|rows| rows.all().iter().any(asks)) {
                return;
            }
            // `sys_driver_answer` and `sys_driver_retry` end this sleep. Nothing
            // of theirs came since the look above: nobody else has run.
            turn::pause(
                match next {
                    Some(next) => pit::ticks() + (next - now) * pit::HZ / 1000 + 1,
                    None => u64::MAX,
                },
                Wake::Event,
            );
        }
    }

    /// The person wants what failed tried again: ask now, or as soon as the
    /// service allows, and download again what was refused.
    fn try_again(&mut self) {
        let now = clock::now_ms();
        let Some(schedule) = self.schedule.as_mut().filter(|s| s.can_hurry()) else {
            serial_println!("drivers: trying again cannot help");
            return;
        };
        schedule.hurry(now);
        let due = schedule.due_ms();
        self.not_again.clear();
        serial_println!("drivers: trying again");
        if let Some(due) = due {
            say_wait(due);
        }
    }

    /// Run `f` on the big stack, once nobody uses that or the network.
    #[inline(never)] // a row of the stack budget gate
    fn deep(&mut self, f: fn(&mut Work)) {
        let _operation = Operation::begin();
        while !netstack::wait_until_free() || !bigstack::try_acquire_busy() {
            turn::pause(pit::ticks() + 5, Wake::Event);
        }
        // SAFETY: the latch is held, and nobody else writes the order. The
        // pointer is good until the worker returned, because `self` stays
        // borrowed and unused here meanwhile.
        unsafe {
            *ORDER.0.get() = Some((self, f));
            bigstack::set_worker(worker);
        }
        let _ = bigstack::on_big_stack();
    }

    /// Change a row, and say it on the serial port and to the person. `false`
    /// when it already was like that.
    fn change(&self, at: usize, change: impl FnOnce(&mut Row)) -> bool {
        shared(|rows| {
            let changed = rows.change(at, change);
            if let Some(row) = changed {
                let [bus, device, function] = row.location;
                serial_println!(
                    "drivers: {bus:02x}:{device:02x}.{function} {:?} {:?} {} {}",
                    row.state,
                    row.reason,
                    row.name,
                    row.build
                );
                if let Some(step) = news(row) {
                    steplog::push(step);
                }
            }
            changed.is_some()
        })
    }

    /// Show the state of a build that is on the disk, or was declined.
    fn show(&self, at: usize, name: &str, build: u64) {
        let Some(entry) = self
            .place
            .as_ref()
            .and_then(|place| place.table.find(name, build))
        else {
            return;
        };
        self.change(at, |row| {
            row.state = match entry.state {
                store::State::Stored | store::State::Previous => State::Stored,
                store::State::Waiting => State::Waiting,
                store::State::Declined => State::Declined,
                store::State::SetAside => State::Refused,
            };
            // A checked package only waits when the disk did not store it.
            row.reason = match entry.state {
                store::State::Waiting => Reason::Disk,
                store::State::SetAside => Reason::SetAside,
                _ => Reason::None,
            };
            row.experimental = entry.experimental;
            row.name = entry.name.clone();
            row.build = entry.build;
            row.package = entry.package;
        });
    }

    /// Every package that passed its checks becomes the stored one. If the disk
    /// does not take it, it waits, and the next round or boot tries again.
    fn store_checked(&mut self) {
        let Some(place) = &mut self.place else {
            return;
        };
        if let Err(reason) = place.table.store_checked(&place.part) {
            serial_println!("drivers: a checked driver was not stored: {reason:?}");
            self.cut = true;
        }
        for at in 0..self.ids.len() {
            let waiting = shared(|rows| {
                let row = &rows.all()[at];
                (row.state == State::Waiting).then(|| (row.name.clone(), row.build))
            });
            if let Some((name, build)) = waiting {
                self.show(at, &name, build);
            }
        }
    }

    /// The packages of earlier boots pass the same checks again. One that does
    /// not is not used, but it stays until a good one replaces it.
    fn check_stored(&mut self) {
        let Some(place) = &mut self.place else {
            return;
        };
        let mut shown = Vec::new();
        // What waits is compared with what is installed, so that goes first.
        for state in [store::State::Stored, store::State::Waiting] {
            for at in 0..place.table.entries().len() {
                let entry = &place.table.entries()[at];
                if entry.state != state {
                    continue;
                }
                let (name, build) = (entry.name.clone(), entry.build);
                let (file, device) = (entry.file(), entry.device);
                let purpose = match state {
                    store::State::Stored => Purpose::Start,
                    _ => Purpose::Install,
                };
                let mut good: Option<store::Checked> = None;
                // The device may be gone, or in another place. A driver for a
                // whole class may serve several.
                let mut why = Reason::Device;
                for (row, &id) in self.ids.iter().enumerate() {
                    match place.check(file, id, purpose) {
                        Ok(checked) if (&checked.name, checked.build) == (&name, build) => {
                            self.trials.fits.push(store::Fit {
                                device: row,
                                name: name.clone(),
                                build,
                                exact: checked.exact,
                            });
                            good = Some(checked);
                            shown.push((row, name.clone(), build, Reason::None));
                        }
                        Ok(_) => why = Reason::Other,
                        Err(reason) => {
                            if id.to_bytes() == device {
                                shown.push((row, name.clone(), build, reason));
                            }
                            if reason != Reason::Device {
                                why = reason;
                            }
                        }
                    }
                }
                if good.is_none() {
                    serial_println!("drivers: the stored {name} {build} is not used: {why:?}");
                }
                place.table.mark(at, good.as_ref());
            }
        }
        self.store_checked();
        for (row, name, build, reason) in shown {
            match reason {
                Reason::None => self.show(row, &name, build),
                _ => {
                    self.change(row, |row| {
                        if !row.is_kept() {
                            (row.state, row.reason) = (State::Refused, reason);
                            (row.name, row.build) = (name, build);
                        }
                    });
                }
            }
        }
        // Neither has a file, only what was decided about it.
        let decided = |at: usize| {
            let table = &self.place.as_ref()?.table;
            let device = self.ids.get(at)?.to_bytes();
            let mut entries = table.entries().iter();
            let is_one = |state| matches!(state, store::State::Declined | store::State::SetAside);
            let entry = entries.find(|e| is_one(e.state) && e.device == device)?;
            Some((entry.name.clone(), entry.build))
        };
        for at in 0..self.ids.len() {
            if !shared(|rows| rows.all()[at].is_kept())
                && let Some((name, build)) = decided(at)
            {
                self.show(at, &name, build);
            }
        }
    }

    /// Do what the person said about a driver.
    fn obey(&mut self) {
        let Some(answer) = self.answer.take() else {
            return;
        };
        // A round that was going on may have put something else in the row since
        // the answer was accepted. Then that is what the person is asked now.
        let known = shared(|rows| {
            let row = rows.answered(&answer)?;
            Some((row.name.clone(), row.build, row.state, row.package))
        });
        let (Some((name, build, state, package)), Some(place)) = (known, &mut self.place) else {
            serial_println!("drivers: an answer came too late");
            return;
        };
        let (part, table) = (&place.part, &mut place.table);
        let done = match (state, answer.yes) {
            (State::Waiting, true) => match package {
                Some(shown) => table.approve(part, &name, build, &shown),
                None => return,
            },
            (State::Waiting, false) => table.decline(part, &name, build),
            (State::Declined, true) => table.reconsider(part, &name, build),
            _ => return,
        };
        if done.is_err() {
            // As it was, and it can be answered again.
            serial_println!("drivers: the disk did not take the answer about {name} {build}");
            self.each_with(&name, build, |row| row.reason = Reason::Disk);
            return;
        }
        if state == State::Declined {
            let now = search(self.agreed, self.schedule.is_some());
            self.each_with(&name, build, |row| (row.state, row.reason) = now);
            if let Some(schedule) = &mut self.schedule
                && schedule.is_over()
            {
                let wait_ms = u64::from(DEFAULT_S) * 1000;
                *schedule = Schedule::not_before(clock::now_ms() + wait_ms);
            }
            return;
        }
        // After a no, an older build may still be the stored one.
        let kept = self.place.as_ref().and_then(|place| {
            let mut entries = place.table.entries().iter();
            let entry =
                entries.find(|e| e.name == name && e.state == store::State::Stored && !e.bad)?;
            Some(entry.build)
        });
        for at in self.rows_with(&name, build) {
            self.show(at, &name, kept.unwrap_or(build));
        }
    }

    fn rows_with(&self, name: &str, build: u64) -> Vec<usize> {
        shared(|rows| {
            let rows = rows.all().iter().enumerate();
            rows.filter(|(_, row)| row.is(name, build))
                .map(|(at, _)| at)
                .collect()
        })
    }

    fn each_with(&self, name: &str, build: u64, change: impl Fn(&mut Row)) {
        for at in self.rows_with(name, build) {
            self.change(at, &change);
        }
    }

    /// One round: the question, and what the answer offers.
    fn ask_and_fetch(&mut self) {
        self.cut = false;
        self.deep(Work::ask);
        while !self.jobs.is_empty() {
            let written = |work: &Work| match &work.partial {
                Some((_, _, download)) => download.written(),
                None => 0,
            };
            let mut useless = 0;
            while useless < FETCHES {
                let before = written(self);
                self.deep(Work::fetch);
                self.mind_the_trial();
                if self.jobs.first().is_none_or(|job| job.size == 0) {
                    break;
                }
                if written(self) <= before {
                    useless += 1;
                }
                turn::pause(pit::ticks() + pit::HZ, Wake::Event);
            }
            // Whatever is left of it waits for the next round.
            let job = self.jobs.remove(0);
            if job.size != 0 {
                self.cut = true;
                if let Some(&at) = job.rows.first() {
                    steplog::push(Step::Cut(kind(self.ids[at])));
                }
                for &at in &job.rows {
                    self.change(at, |row| {
                        if !row.is_kept() {
                            (row.state, row.reason) = (State::Searching, Reason::NoAnswer);
                        }
                    });
                }
            }
        }
        // Nothing else asks for a package that did not arrive.
        if let Some(schedule) = &mut self.schedule
            && self.cut
            && schedule.is_over()
        {
            schedule.replied(Reply::Failed { retry_after: None }, clock::now_ms());
        }
        if let Some(due) = self.schedule.and_then(|schedule| schedule.due_ms()) {
            say_wait(due);
        }
    }

    fn ask(&mut self) {
        let asked = socket::with_stack(|stack| {
            if !stack.online() {
                return Err(Outcome::NoAddress);
            }
            session::with(|record| account::ask(stack, record.credential, &self.ids))
                .unwrap_or(Err(Outcome::Rejected))
        });
        let now = clock::now_ms();
        let asked = asked.unwrap_or(Err(Outcome::NoCard));
        if let Err(outcome) = &asked {
            steplog::push(Step::Failed(Task::Drivers, *outcome));
        }
        let reply = match asked {
            Ok((body, retry_after)) => match answer::parse(&body, &self.ids) {
                Ok(answer) => {
                    let mut preparing = 0;
                    for (row, status) in answer.devices.iter().enumerate() {
                        preparing += usize::from(matches!(status, Status::Preparing));
                        self.hear(row, status, answer.revocations);
                    }
                    if preparing > 0 {
                        steplog::push(Step::Preparing(preparing));
                        Reply::Preparing { retry_after }
                    } else {
                        Reply::Settled
                    }
                }
                Err(_) => {
                    let useless = Outcome::ServerError(200);
                    steplog::push(Step::Failed(Task::Drivers, useless));
                    self.no_answer(Reason::Service, Reply::Failed { retry_after })
                }
            },
            Err(Outcome::Rejected) => self.no_answer(Reason::SignIn, Reply::SignIn),
            Err(Outcome::ServerError(400 | 413)) => self.no_answer(Reason::Service, Reply::Refused),
            Err(Outcome::TooMany(wait_s)) => {
                let retry_after = Some(wait_s);
                self.no_answer(Reason::NoAnswer, Reply::TooMany { retry_after })
            }
            Err(Outcome::Unavailable(wait_s)) => {
                let retry_after = Some(wait_s);
                self.no_answer(Reason::NoAnswer, Reply::Failed { retry_after })
            }
            Err(Outcome::ServerError(_)) => {
                self.no_answer(Reason::Service, Reply::Failed { retry_after: None })
            }
            Err(_) => self.no_answer(Reason::NoAnswer, Reply::Failed { retry_after: None }),
        };
        if let Some(schedule) = &mut self.schedule {
            schedule.replied(reply, now);
        }
    }

    /// Every device that still waits for the service waits for `reason`.
    fn no_answer(&self, reason: Reason, reply: Reply) -> Reply {
        for at in 0..self.ids.len() {
            self.change(at, |row| {
                if matches!(row.state, State::Searching | State::Preparing) {
                    row.reason = reason;
                }
            });
        }
        reply
    }

    /// What the service says about one device.
    fn hear(&mut self, at: usize, status: &Status<'_>, revocations: Option<u64>) {
        let offer = match status {
            Status::Available(offer) => offer,
            Status::Preparing | Status::Unsupported(_) => {
                self.change(at, |row| {
                    if row.is_kept() {
                        return;
                    }
                    row.reason = Reason::None;
                    row.state = State::Preparing;
                    if let Status::Unsupported(why) = status {
                        row.state = State::Unsupported;
                        row.note = why.clone().unwrap_or_default();
                    }
                });
                return;
            }
        };
        // Without a key no package could be checked, so none is downloaded.
        let next = match &self.place {
            _ if account::DRIVER_KEYS.is_empty() => Next::Refuse(Reason::NoKey),
            None => Next::Refuse(Reason::NoPlace),
            Some(place) => {
                let mut refused = self.not_again.iter();
                match refused
                    .find(|(name, build, _)| (&**name, *build) == (offer.name, offer.build))
                {
                    Some(&(_, _, reason)) => Next::Refuse(reason),
                    None => place.table.decide(offer.name, offer.build, revocations),
                }
            }
        };
        match next {
            Next::Refuse(reason) => {
                self.refuse(at, offer.name, offer.build, reason);
            }
            Next::Here(state) => {
                if state == store::State::Waiting {
                    self.store_checked();
                }
                // Another device may have asked for it.
                let is_shown = shared(|rows| rows.all()[at].is(offer.name, offer.build));
                if !is_shown {
                    self.serve(at, offer.name, offer.build);
                }
            }
            Next::Download => {
                self.change(at, |row| {
                    if !row.is_kept() {
                        (row.state, row.reason) = (State::Downloading, Reason::None);
                        (row.name, row.build) = (offer.name.into(), offer.build);
                        row.percent = 0;
                    }
                });
                // Two devices with the same driver share one download.
                let mut jobs = self.jobs.iter_mut();
                if let Some(job) =
                    jobs.find(|job| job.name == offer.name && job.build == offer.build)
                {
                    job.rows.push(at);
                    return;
                }
                self.jobs.push(Job {
                    rows: Vec::from([at]),
                    name: offer.name.into(),
                    build: offer.build,
                    size: offer.size,
                    url: offer.url.into(),
                    whole: false,
                });
            }
        }
    }

    /// A device whose driver stays, although a newer one is refused, keeps
    /// showing it. `false` when nothing changed for the person.
    fn refuse(&self, at: usize, name: &str, build: u64, reason: Reason) -> bool {
        serial_println!("drivers: {name} {build} refused: {reason:?}");
        self.change(at, |row| {
            if !row.is_kept() {
                (row.state, row.reason) = (State::Refused, reason);
                (row.name, row.build) = (name.into(), build);
            }
        })
    }

    /// Is the build on the disk also for this device?
    fn serve(&mut self, at: usize, name: &str, build: u64) {
        let Some(place) = &self.place else {
            return;
        };
        let Some(entry) = place.table.find(name, build) else {
            return;
        };
        let purpose = match entry.state {
            store::State::Declined | store::State::SetAside => return self.show(at, name, build),
            store::State::Waiting => Purpose::Install,
            store::State::Stored | store::State::Previous => Purpose::Start,
        };
        match place.check(entry.file(), self.ids[at], purpose) {
            Ok(_) => self.show(at, name, build),
            Err(reason) => {
                self.refuse(at, name, build, reason);
            }
        }
    }

    /// One request for the first job. Afterwards its size is 0 if it is over,
    /// one way or the other.
    fn fetch(&mut self) {
        let Some(job) = self.jobs.first() else {
            return;
        };
        let (rows, name) = (job.rows.clone(), job.name.clone());
        let (build, size) = (job.build, job.size);
        let what = rows.first().map(|&at| kind(self.ids[at]));
        if let Some(what) = what {
            steplog::push(Step::Downloading(what, build));
        }
        let result = self.fetch_file(&rows, &name, build, size);
        let result = match result {
            Ok(None) => return, // cut
            Ok(Some(file)) => self.take(&rows, &name, build, file),
            Err(reason) => Err(reason),
        };
        self.partial = None;
        if let Err(reason) = result {
            let mut told = false;
            for at in rows {
                told |= self.refuse(at, &name, build, reason);
            }
            // A device that keeps an older driver shows that one, and the person
            // saw this one being downloaded.
            if let (false, Some(what)) = (told, what) {
                steplog::push(Step::Refused(what, reason));
            }
            if reason != Reason::SignIn {
                self.not_again.push((name, build, reason));
            }
        }
        if let Some(job) = self.jobs.first_mut() {
            job.size = 0;
        }
    }

    /// The file on the disk, or `None` when only a part of it arrived.
    fn fetch_file(
        &mut self,
        rows: &[usize],
        name: &str,
        build: u64,
        size: usize,
    ) -> Result<Option<File>, Reason> {
        let place = self.place.as_mut().ok_or(Reason::NoPlace)?;
        let same = |(old, old_build, download): &(String, u64, Download)| {
            old == name && *old_build == build && download.file().len == size
        };
        let mut download = match self.partial.take().filter(same) {
            Some((_, _, download)) => download,
            None => {
                let start = place.table.make_room(&place.part, size)?;
                Download::new(File { start, len: size }).ok_or(Reason::Size)?
            }
        };
        let job = self.jobs.first_mut().ok_or(Reason::Other)?;
        let (url, whole) = (&job.url, &mut job.whole);
        let range = download.range();
        let begun = clock::now_ms();
        let mut refused = None;
        let mut begun_well = false;
        let part = &place.part;
        let on = |event: PostEvent<'_>| {
            let bytes = match event {
                PostEvent::Head {
                    status,
                    content_range,
                    ..
                } => {
                    // A redirect ends it: a package only comes from here.
                    begun_well = download.begin(status, content_range);
                    if !begun_well {
                        return Ok(ReadFlow::Stop);
                    }
                    *whole |= range.is_some() && status == 200;
                    return Ok(ReadFlow::Continue);
                }
                PostEvent::Body(bytes) => bytes,
            };
            if let Err(reason) = download.put(part, bytes) {
                refused = Some(reason);
                return Err("a package was given up");
            }
            shared(|shown| {
                for &at in rows {
                    shown.progress(at, download.percent());
                }
            });
            let limit = if *whole { FETCH_WHOLE_MS } else { FETCH_MS };
            if clock::now_ms() > begun + limit {
                return Err("the rest of the package comes later");
            }
            Ok(ReadFlow::Continue)
        };
        let fetched = socket::with_stack(|stack| {
            if !stack.online() {
                return Err(Outcome::NoAddress);
            }
            session::with(|record| {
                // `put` refuses the first byte too many, which this cap must not
                // turn into a cut.
                let cap = size + store::PIECE;
                account::fetch(stack, record.credential, url, range.as_deref(), cap, on)
            })
            .unwrap_or(Err(Outcome::Rejected))
        });
        if let Some(reason) = refused {
            return Err(reason);
        }
        let reply = match fetched {
            Some(Ok(status)) => download::reply(status, begun_well),
            Some(Err(Outcome::Rejected)) => download::Reply::SignIn,
            Some(Err(_)) | None => download::Reply::Again,
        };
        match reply {
            download::Reply::Ended => {
                download.finish(part)?;
                Ok(Some(download.file()))
            }
            download::Reply::Again => {
                self.partial = Some((name.into(), build, download));
                Ok(None)
            }
            download::Reply::SignIn => Err(Reason::SignIn),
            download::Reply::Refused => Err(Reason::Service),
        }
    }

    /// Check a file that just arrived, and store a good one. Then it is checked
    /// for each of the devices it was offered for.
    fn take(&mut self, rows: &[usize], name: &str, build: u64, file: File) -> Result<(), Reason> {
        steplog::push(Step::Checking);
        for &at in rows {
            self.change(at, |row| {
                if !row.is_kept() {
                    row.state = State::Checking;
                }
            });
        }
        let place = self.place.as_mut().ok_or(Reason::NoPlace)?;
        // It is read back from the disk, which is what will be used.
        let mut good = None;
        for &at in rows {
            match place.check(file, self.ids[at], Purpose::Install) {
                Ok(checked) => {
                    good = Some((self.ids[at], checked));
                    break;
                }
                Err(Reason::Device) => {}
                Err(reason) => return Err(reason),
            }
        }
        let (device, checked) = good.ok_or(Reason::Device)?;
        if (checked.name.as_str(), checked.build) != (name, build) {
            return Err(Reason::Other);
        }
        place.table.add(&place.part, &checked, device, file)?;
        self.store_checked();
        // An older build that waited is gone, whatever device it was for.
        let mut for_it = rows.to_vec();
        for at in 0..self.ids.len() {
            let is_gone = shared(|rows| {
                let row = &rows.all()[at];
                row.state == State::Waiting && row.name == name && row.build != build
            });
            if is_gone {
                self.change(at, |row| {
                    (row.state, row.reason) = (State::Checking, Reason::None);
                });
                if !for_it.contains(&at) {
                    for_it.push(at);
                }
            }
        }
        for at in for_it {
            self.serve(at, name, build);
        }
        Ok(())
    }
}

/// What the worker does, and for whom.
type Order = (*mut Work, fn(&mut Work));
struct OrderCell(UnsafeCell<Option<Order>>);

// SAFETY: written by `Work::deep` and taken by the worker it runs, both with
// the big stack's latch held.
unsafe impl Sync for OrderCell {}

static ORDER: OrderCell = OrderCell(UnsafeCell::new(None));

fn worker() {
    bigstack::verify_bigstack_sp();
    // SAFETY: see `OrderCell`.
    let Some((work, f)) = (unsafe { (*ORDER.0.get()).take() }) else {
        return bigstack::set_failure();
    };
    // SAFETY: `Work::deep` has it borrowed for itself until this returns, and
    // does not touch it meanwhile.
    f(unsafe { &mut *work });
    bigstack::set_success();
}

/// The process that nobody started: the desktop, when there is one. It alone
/// reads the keyboard. What the kernel starts beside it has a parent
/// (`spawn::adopt`), so none of that passes for it.
pub(crate) fn is_desktop(pid: u32) -> bool {
    mmpolicy::drivers::is_desktop(pid, spawn::has_parent(pid), sched::is_alive(pid))
}

/// The Drivers program, whoever started it. It comes from the store, which no
/// program can write.
fn is_drivers(pid: u32) -> bool {
    Name::new(b"DRIVERS").is_some_and(|name| launch::runs(pid, &name))
}

/// The one that shows the list to the person and takes their answers: the
/// desktop started it.
fn asks_the_person(pid: u32) -> bool {
    is_drivers(pid) && spawn::parent(pid).is_some_and(is_desktop)
}

/// May `from` send a message to `to`? What the Drivers program takes for a key
/// of the person can approve a driver, so only the desktop talks to it.
pub(super) fn may_send(from: u32, to: u32) -> bool {
    !is_drivers(to) || is_desktop(from)
}

/// May `pid` put a window above the one of `owner`? Not over the question that
/// the person is answering.
pub(super) fn may_cover(pid: u32, owner: u32) -> bool {
    pid == owner || !asks_the_person(owner) || is_desktop(pid)
}

fn sys_driver_work(out: u64, len: u64) -> i64 {
    if !asks_the_person(sched::current_pid()) {
        return EPERM;
    }
    let records = (len / RECORD_BYTES as u64).min(MAX_RECORDS as u64) as usize;
    if records == 0 {
        return EINVAL;
    }
    let out = match userptr::validated_slice_mut(out, records * RECORD_BYTES) {
        Ok(out) => out,
        Err(errno) => return errno,
    };
    shared(|rows| {
        let mut written = 0;
        for (row, out) in rows.all().iter().zip(out.as_chunks_mut::<RECORD_BYTES>().0) {
            *out = row.record().encode();
            written += RECORD_BYTES;
        }
        written as i64
    })
}

fn sys_driver_answer(location: u64, revision: u64, yes: u64) -> i64 {
    if !asks_the_person(sched::current_pid()) {
        return EPERM;
    }
    if yes > 1 {
        return EINVAL;
    }
    let pid = PID.load(Relaxed);
    if pid == 0 {
        return EAGAIN;
    }
    // Exactly what was on the screen, and nothing that took its place.
    let taken = shared(|rows| rows.answer(location, revision, yes == 1));
    if !taken {
        return EAGAIN;
    }
    sched::wake(pid);
    0
}

/// The desktop shows the steps, and this is its button for when one failed.
fn sys_driver_retry() -> i64 {
    if !is_desktop(sched::current_pid()) {
        return EPERM;
    }
    let pid = PID.load(Relaxed);
    if pid == 0 {
        return EAGAIN;
    }
    shared(Rows::ask_retry);
    sched::wake(pid);
    0
}

/// Dispatch 82, 83 and 85. `None` means "not mine".
#[inline(never)]
pub(super) fn dispatch(nr: u64, args: [u64; 3]) -> Option<i64> {
    match nr {
        NR_DRIVER_WORK => Some(sys_driver_work(args[0], args[1])),
        NR_DRIVER_ANSWER => Some(sys_driver_answer(args[0], args[1], args[2])),
        NR_DRIVER_RETRY => Some(sys_driver_retry()),
        _ => None,
    }
}

const _: () = assert!(store::PIECE / SECTOR <= 256, "one transfer of the disk");
