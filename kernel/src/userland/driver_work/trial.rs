//! Starts the drivers on the disk, those of earlier boots and those that were
//! just stored (issue #100), and finds out in the next boot which one
//! stopped this one (the trial rule in `driver-wire/src/store/trial.rs`). What is decided
//! and written is in `driver_wire::store`; this does it with the real drivers.
//!
//! It only helps at the next boot. A driver that hangs or faults still stops
//! the machine, and somebody has to turn it off and on.
//!
//! One that is stored while the system runs takes the same way as one of an
//! earlier boot, in `Work::start`: it is on the disk as running before its first
//! instruction. It waits while another one is on trial, so that there is never
//! more than one to blame.

use alloc::collections::VecDeque;

use driver_load::module::Module;
use driver_wire::package;
use driver_wire::store::{FIRST_MINUTE_MS, Fit, Start};
use filestore::Disk as _;

use super::*;
use crate::driver_host::{self, Refusal};

/// Where the table is that has something open, for [`clean_end`]: the first
/// sector and how many. None at all: nothing is open.
static OPEN_FIRST: AtomicU32 = AtomicU32::new(0);
static OPEN_SECTORS: AtomicU32 = AtomicU32::new(0);

/// The stored drivers of this boot.
#[derive(Default)]
pub(super) struct Trials {
    /// What the checks of this boot found.
    pub(super) fits: Vec<Fit>,
    /// The builds that this boot already found stored, and dealt with.
    known: Vec<(String, u64)>,
    /// Still to be started, in this order.
    queue: VecDeque<Start>,
    /// The one on trial, and its devices.
    running: Option<(String, u64, Vec<pci::Location>)>,
    /// When what runs now has run for a minute.
    minute_ms: Option<u64>,
    /// This boot starts none.
    only_built_in: bool,
    /// The disk did not take that one failed. It has it as running, so nothing
    /// is proven any more in this boot.
    unknown: bool,
}

impl Trials {
    pub(super) fn due_ms(&self) -> Option<u64> {
        self.minute_ms
    }
}

impl Work {
    /// What became of the boot before this one. On the big stack.
    pub(super) fn judge(&mut self) {
        let Some(place) = &mut self.place else {
            return;
        };
        let last = match place.table.judge(&place.part) {
            Ok(last) => last,
            Err(reason) => {
                serial_println!("drivers: only built-in ones start: {reason:?}");
                self.trials.only_built_in = true;
                return;
            }
        };
        if last.unexplained > 0 {
            serial_println!(
                "drivers: the last boot ended in its first minute, {} in a row",
                last.unexplained
            );
        }
        if last.only_built_in {
            serial_println!("drivers: only built-in ones start, the others are on trial again");
        }
        self.trials.only_built_in = last.only_built_in;
        if let Some(failed) = &last.failed {
            self.say_failed(failed);
        }
    }

    fn say_failed(&self, failed: &store::Failed) {
        let (name, build, failures) = (&failed.name, failed.build, failed.failures);
        let end = if failed.set_aside { ": set aside" } else { "" };
        serial_println!("drivers: {name} {build} failed, {failures} in a row{end}");
        let Some(place) = self.place.as_ref().filter(|_| failed.set_aside) else {
            return;
        };
        let entry = place.table.find(name, build);
        let mut ids = self.ids.iter();
        if let Some(&id) = ids.find(|id| entry.is_some_and(|e| e.device == id.to_bytes())) {
            steplog::push(Step::Refused(kind(id), Reason::SetAside));
        }
    }

    /// On the big stack, after `check_stored`.
    pub(super) fn plan_and_start(&mut self) {
        if let Some(place) = &self.place {
            self.trials.known = place.table.stored_since(&[]);
            if !self.trials.only_built_in {
                self.trials.queue = place.table.plan(&self.trials.fits).into();
            }
        }
        self.start_next();
    }

    /// Start what was stored since the last look, prove what has run for a
    /// minute, and start the next one.
    #[inline(never)] // apart from the frame of `go_on`, which waits
    pub(super) fn mind_the_trial(&mut self) {
        let known = &self.trials.known;
        let is_new = |place: &Place| !place.table.stored_since(known).is_empty();
        if self.place.as_ref().is_some_and(is_new) {
            self.deep(Work::start_new);
        }
        let due = self.trials.minute_ms;
        if due.is_some_and(|due| due <= clock::now_ms()) {
            self.deep(Work::minute_is_over);
        }
    }

    /// What was stored while the system runs starts now, and not with the next
    /// boot. On the big stack.
    fn start_new(&mut self) {
        let Some(place) = &self.place else {
            return;
        };
        let new = place.table.stored_since(&self.trials.known);
        self.trials.known.extend(new.iter().cloned());
        if self.trials.only_built_in || self.trials.unknown {
            for (name, build) in &new {
                serial_println!("drivers: {name} {build} has to wait for the next boot");
            }
            return;
        }
        // For every device here, as at the start of a boot, and not only for
        // those that the service offered it for.
        for (name, build) in &new {
            let mut entries = place.table.entries().iter();
            let Some(entry) = entries.find(|e| e.is_usable() && e.is(name, *build)) else {
                continue;
            };
            for (device, &id) in self.ids.iter().enumerate() {
                if let Ok(checked) = place.check(entry.file(), id, Purpose::Start)
                    && entry.is(&checked.name, checked.build)
                {
                    self.trials.fits.push(Fit {
                        device,
                        name: checked.name,
                        build: checked.build,
                        exact: checked.exact,
                    });
                }
            }
        }
        for start in place.table.plan(&self.trials.fits) {
            if new
                .iter()
                .any(|(name, b)| (name, *b) == (&start.name, start.build))
            {
                let (name, build) = (&start.name, start.build);
                serial_println!("drivers: {name} {build} is new, and needs no restart");
                store::queue_new(&mut self.trials.queue, start);
            }
        }
        // The disk may have given up the one on trial for the new build. Then
        // nothing is to be proven of it any more, and nobody waits for it.
        if !place.table.on_trial() {
            self.trials.running = None;
        }
        if self.trials.running.is_none() && !self.trials.queue.is_empty() {
            self.start_next();
        }
    }

    fn minute_is_over(&mut self) {
        let Some(place) = &mut self.place else {
            return;
        };
        let running = self.trials.running.take();
        let stormed = |(_, _, at): &(_, _, Vec<_>)| {
            driver_host::in_trouble(|location| at.contains(&location))
        };
        if let Some((name, build, at)) = running.as_ref().filter(|running| stormed(running)) {
            for &location in at {
                driver_host::unload(location);
            }
            self.count_failure(name, *build);
        } else if let Err(reason) = place.table.prove(&place.part) {
            // It would be blamed for whatever ends this boot, so once more.
            serial_println!("drivers: the disk did not take that they work: {reason:?}");
            self.trials.running = running;
            self.trials.minute_ms = Some(clock::now_ms() + FIRST_MINUTE_MS);
            return;
        } else if let Some((name, build, _)) = running {
            serial_println!("drivers: {name} {build} is proven");
        } else {
            serial_println!("drivers: the first minute is over");
        }
        self.start_next();
    }

    /// The proven ones all at once, and then one that is not.
    fn start_next(&mut self) {
        while let Some(start) = self.trials.queue.pop_front() {
            self.start(&start);
            self.remember_open();
            if self.trials.running.is_some() || self.trials.unknown {
                break;
            }
        }
        let open = self.remember_open();
        self.trials.minute_ms = open.then(|| clock::now_ms() + FIRST_MINUTE_MS);
    }

    /// Is there something to prove? [`clean_end`] is told too.
    fn remember_open(&self) -> bool {
        let is_open = |place: &&Place| place.table.is_open() && !self.trials.unknown;
        let open = self.place.as_ref().filter(is_open);
        let (first, sectors) = open.map_or((0, 0), |p| (p.part.first, p.table.sectors()));
        OPEN_FIRST.store(first, Relaxed);
        OPEN_SECTORS.store(sectors, Relaxed);
        sectors != 0
    }

    fn start(&mut self, start: &Start) {
        let (name, build) = (&start.name, start.build);
        let skip = |why: &dyn core::fmt::Debug| {
            serial_println!("drivers: {name} {build} is not started: {why:?}");
        };
        let (Some(place), Some(&first)) = (&mut self.place, start.devices.first()) else {
            return;
        };
        // What runs is what is checked here, and not what the disk has later.
        let bytes = match read(place, name, build) {
            Ok(bytes) => bytes,
            Err(reason) => return skip(&reason),
        };
        let checked = place.with_context(self.ids[first], Purpose::Start, |context| {
            package::verify(&bytes, context)
        });
        let package = match checked {
            Ok(package) if (package.name, package.build) == (name, build) => package,
            Ok(_) => return skip(&Reason::Other),
            Err(why) => return skip(&why),
        };
        // `load` would refuse it too, but after two writes for nothing.
        if let Err(why) = Module::parse(package.module) {
            return skip(&why);
        }
        // From here on the next boot knows. Without that it does not start.
        if let Err(reason) = place.table.begin(&place.part, name, build) {
            return skip(&reason);
        }
        let what = if start.proven { "proven" } else { "on trial" };
        serial_println!("drivers: {name} {build} starts, {what}");
        let mut started = Vec::new();
        for &at in &start.devices {
            let device = &self.pci[at];
            // An older one that runs gives way, and the disk already has the new
            // one as running: if the old one hangs in its `stop`, the new one is
            // blamed. That happens once, because in the next boot there is no
            // old one to stop.
            if driver_host::unload(device.location) {
                serial_println!("drivers: the one before {name} {build} ended");
            }
            match driver_host::load(&package, device) {
                Ok(()) => started.push(device.location),
                Err(Refusal::Start(code)) => {
                    serial_println!("drivers: {name} {build} did not start: {code}");
                    for location in started {
                        driver_host::unload(location);
                    }
                    return self.count_failure(name, build);
                }
                Err(why) => skip(&why),
            }
        }
        if started.is_empty() {
            if let Err(reason) = place.table.not_begun(&place.part, name, build) {
                skip(&reason);
                self.trials.unknown = true;
            }
            return;
        }
        serial_println!("drivers: {name} {build} started");
        if !start.proven {
            self.trials.running = Some((name.clone(), build, started));
        }
    }

    fn count_failure(&mut self, name: &str, build: u64) {
        let Some(place) = &mut self.place else {
            return;
        };
        match place.table.failed(&place.part, name, build) {
            Ok(Some(failed)) => self.say_failed(&failed),
            Ok(None) => {}
            // It still says that it runs, so the next boot counts it.
            Err(reason) => {
                serial_println!(
                    "drivers: the failure of {name} {build} is not written: {reason:?}"
                );
                self.trials.unknown = true;
            }
        }
    }
}

/// The whole file of the stored build.
fn read(place: &Place, name: &str, build: u64) -> Result<Vec<u8>, Reason> {
    let mut entries = place.table.entries().iter();
    let is_it = |e: &&store::Entry| e.is(name, build) && e.state == store::State::Stored;
    let file = entries.find(is_it).ok_or(Reason::Other)?.file();
    let mut bytes = Vec::new();
    let whole = file.len.next_multiple_of(SECTOR);
    bytes.try_reserve_exact(whole).map_err(|_| Reason::NoRoom)?;
    bytes.resize(whole, 0);
    let mut sector = file.start;
    for piece in bytes.chunks_mut(store::PIECE) {
        if !place.part.read(sector, piece) {
            return Err(Reason::Disk);
        }
        sector += (piece.len() / SECTOR) as u32;
    }
    bytes.truncate(file.len);
    Ok(bytes)
}

/// The machine goes off or starts again because somebody said so, which proves
/// what runs. After `storage::settle`, with nobody else running: the process
/// above may be in the middle of something, so this reads the table again.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn clean_end() {
    let sectors = OPEN_SECTORS.load(Relaxed);
    if sectors == 0 {
        return;
    }
    if ata::is_busy() || driver_host::in_trouble(|_| true) {
        serial_println!("drivers: this end proves nothing");
        return;
    }
    let Some(disk) = storage::disk() else {
        return;
    };
    let first = OPEN_FIRST.load(Relaxed);
    let part = Part { disk, first };
    let table = Table::mount(&part, sectors);
    let proven = table.is_some_and(|mut table| table.prove(&part).is_ok());
    serial_println!("drivers: a clean end, proven: {proven}");
}
