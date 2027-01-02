//! Which driver stopped the system (the trial of a new build).
//!
//! A driver runs in the kernel, so one that hangs or faults takes the machine
//! with it, and only the next boot can do something about it. Therefore the
//! table says what is about to run before it does, and that is taken back after
//! the first minute or a clean shutdown. A boot that still finds it there knows
//! that the one before ended badly:
//!
//! - with a build on trial, that build failed. The second time in a row it is
//!   set aside for good, and the previous one takes its place;
//! - with only proven ones running, nobody can say which. The second time in a
//!   row this boot starts none, and all of them are on trial again.
//!
//! Unproven builds run after the proven ones, one at a time, so there is never
//! more than one to blame. Whoever starts them does it in this order: first
//! [`Table::judge`], once in a boot; then [`Table::plan`]; [`Table::begin`]
//! before each one; and [`Table::prove`] in the end.
//!
//! A build stored while the system runs does not wait for the next boot. It
//! goes through the same: [`Table::stored_since`] finds it, [`Table::plan`] says
//! for which devices, and [`queue_new`] puts it after what still waits. So
//! it too is on the disk as running before any of its code runs.

use alloc::collections::VecDeque;

use super::*;

/// How long a boot has to last until what runs in it is proven.
pub const FIRST_MINUTE_MS: u64 = 60_000;
/// Failures in a row that are enough.
const FAILURES: u8 = 2;

/// What is known about a build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Trial {
    /// It never ran for a minute, or failed since.
    Untried = 0,
    /// It is running for the first time, or was when the system ended.
    Running = 1,
    Proven = 2,
}

impl Trial {
    pub(super) fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Trial::Untried),
            1 => Some(Trial::Running),
            2 => Some(Trial::Proven),
            _ => None,
        }
    }
}

/// About the boot as a whole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Marks {
    /// Proven drivers run, and their first minute is not over.
    running: bool,
    /// Boots in a row that ended like that with nothing on trial.
    failures: u8,
}

impl Marks {
    pub(super) fn to_bytes(self) -> [u8; 2] {
        [u8::from(self.running), self.failures]
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let &[running @ (0 | 1), failures, ..] = bytes else {
            return None;
        };
        Some(Marks {
            running: running == 1,
            failures,
        })
    }
}

/// A build that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub name: String,
    pub build: u64,
    /// In a row, with this one.
    pub failures: u8,
    /// That was one too many.
    pub set_aside: bool,
}

/// What the table says about the boot before this one.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LastBoot {
    /// The build that was on trial when it ended badly.
    pub failed: Option<Failed>,
    /// It ended badly with nothing on trial: how many did, in a row.
    pub unexplained: u8,
    /// That was one too many: this boot may start no driver of the table.
    pub only_built_in: bool,
}

/// The checks of this boot found a build good for a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fit {
    /// The caller's number for the device.
    pub device: usize,
    pub name: String,
    pub build: u64,
    /// See [`Checked::exact`].
    pub exact: bool,
}

/// A build to start, and for what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub name: String,
    pub build: u64,
    pub proven: bool,
    pub devices: Vec<usize>,
}

/// Count a failure of a build that is there to be used.
fn blame(entries: &mut Vec<Entry>, name: &str, build: u64) -> Option<Failed> {
    let is_it = |entry: &&mut Entry| {
        entry.is(name, build) && matches!(entry.state, State::Stored | State::Previous)
    };
    let entry = entries.iter_mut().find(is_it)?;
    entry.trial = Trial::Untried;
    entry.failures = entry.failures.saturating_add(1);
    let failed = Failed {
        name: name.into(),
        build,
        failures: entry.failures,
        set_aside: entry.failures >= FAILURES,
    };
    if failed.set_aside {
        let was_stored = entry.state == State::Stored;
        entry.state = State::SetAside;
        (entry.start, entry.len) = (0, 0);
        // The same build, downloaded again, is no better.
        entries.retain(|entry| !entry.is(name, build) || entry.state == State::SetAside);
        let previous = |entry: &&mut Entry| entry.name == name && entry.state == State::Previous;
        if was_stored && let Some(entry) = entries.iter_mut().find(previous) {
            entry.state = State::Stored;
        }
    }
    Some(failed)
}

/// Put a build that was just stored after those that wait to be started. It
/// takes the place of an older one of its name, and the devices it is for.
pub fn queue_new(queue: &mut VecDeque<Start>, new: Start) {
    for start in queue.iter_mut() {
        start.devices.retain(|at| !new.devices.contains(at));
    }
    queue.retain(|start| start.name != new.name && !start.devices.is_empty());
    queue.push_back(new);
}

impl Table {
    /// The builds that could be started, and are not in `known`.
    pub fn stored_since(&self, known: &[(String, u64)]) -> Vec<(String, u64)> {
        let usable = self.entries.iter().filter(|entry| entry.is_usable());
        usable
            .filter(|entry| !known.iter().any(|(name, build)| entry.is(name, *build)))
            .map(|entry| (entry.name.clone(), entry.build))
            .collect()
    }

    /// Learn from how the last boot ended. Before anything is started, and once
    /// in a boot: what [`Table::begin`] writes in this one would look the same.
    /// After an error nothing may be started, because nobody would know who
    /// failed.
    pub fn judge(&mut self, disk: &impl Disk) -> Result<LastBoot, Reason> {
        let mut last = LastBoot::default();
        if !self.is_open() {
            return Ok(last);
        }
        let mut entries = self.entries.iter();
        let tried = entries.find(|entry| entry.trial == Trial::Running);
        let tried = tried.map(|entry| (entry.name.clone(), entry.build));
        self.change_all(disk, |entries, marks| {
            marks.running = false;
            if let Some((name, build)) = tried {
                marks.failures = 0;
                last.failed = blame(entries, &name, build);
                return;
            }
            marks.failures = marks.failures.saturating_add(1);
            last.unexplained = marks.failures;
            if marks.failures >= FAILURES {
                marks.failures = 0;
                last.only_built_in = true;
                let used = entries.iter_mut().filter(|e| e.state == State::Stored);
                used.for_each(|entry| entry.trial = Trial::Untried);
            }
        })?;
        Ok(last)
    }

    /// What to start, in this order: the proven ones, and then the others, each
    /// after the one before it was proven or is gone. Only builds that passed
    /// the checks of this boot, and each device for one of them: one made for
    /// its very ids wins over one for its class.
    pub fn plan(&self, fits: &[Fit]) -> Vec<Start> {
        let mut plan: Vec<Start> = (self.entries.iter().filter(|entry| entry.is_usable()))
            .map(|entry| Start {
                name: entry.name.clone(),
                build: entry.build,
                proven: entry.trial == Trial::Proven,
                devices: Vec::new(),
            })
            .collect();
        plan.sort_by_key(|start| !start.proven);
        let mut devices: Vec<usize> = fits.iter().map(|fit| fit.device).collect();
        devices.sort_unstable();
        devices.dedup();
        for device in devices {
            let fits_it = |start: &Start, exact: bool| {
                fits.iter().any(|fit| {
                    (fit.device, fit.build, fit.exact) == (device, start.build, exact)
                        && fit.name == start.name
                })
            };
            let best = [true, false]
                .into_iter()
                .find_map(|exact| plan.iter().position(|start| fits_it(start, exact)));
            if let Some(best) = best {
                plan[best].devices.push(device);
            }
        }
        plan.retain(|start| !start.devices.is_empty());
        plan
    }

    /// The build is about to run. That is on the disk when this returns, and
    /// after an error it must not run.
    pub fn begin(&mut self, disk: &impl Disk, name: &str, build: u64) -> Result<(), Reason> {
        let is_it = |entry: &&Entry| entry.is(name, build) && entry.state == State::Stored;
        let entry = self.entries.iter().find(is_it).ok_or(Reason::Other)?;
        if entry.bad || entry.package.is_none() || self.on_trial() {
            return Err(Reason::Other);
        }
        if entry.trial == Trial::Proven {
            if self.marks.running {
                return Ok(());
            }
            return self.change_all(disk, |_, marks| marks.running = true);
        }
        self.set_trial(disk, name, build, Trial::Running)
    }

    /// It did not run after all, and not because of itself.
    pub fn not_begun(&mut self, disk: &impl Disk, name: &str, build: u64) -> Result<(), Reason> {
        let is_it = |e: &Entry| e.is(name, build) && e.trial == Trial::Running;
        if !self.entries.iter().any(is_it) {
            return Ok(());
        }
        self.set_trial(disk, name, build, Trial::Untried)
    }

    fn set_trial(
        &mut self,
        disk: &impl Disk,
        name: &str,
        build: u64,
        trial: Trial,
    ) -> Result<(), Reason> {
        self.change(disk, |entries| {
            for entry in entries.iter_mut() {
                if entry.is(name, build) && entry.state == State::Stored {
                    entry.trial = trial;
                }
            }
        })
    }

    /// The build failed, and the system goes on without it.
    pub fn failed(
        &mut self,
        disk: &impl Disk,
        name: &str,
        build: u64,
    ) -> Result<Option<Failed>, Reason> {
        let mut failed = None;
        self.change(disk, |entries| failed = blame(entries, name, build))?;
        Ok(failed)
    }

    /// The first minute is over, or the system ends because it was told to:
    /// what runs is good.
    pub fn prove(&mut self, disk: &impl Disk) -> Result<(), Reason> {
        if !self.is_open() {
            return Ok(());
        }
        self.change_all(disk, |entries, marks| {
            *marks = Marks::default();
            for entry in entries.iter_mut() {
                if entry.trial == Trial::Running {
                    (entry.trial, entry.failures) = (Trial::Proven, 0);
                }
            }
        })
    }

    /// A build is running for the first time.
    pub fn on_trial(&self) -> bool {
        let mut entries = self.entries.iter();
        entries.any(|entry| entry.trial == Trial::Running)
    }

    /// Something runs that is not proven for this boot yet.
    pub fn is_open(&self) -> bool {
        self.marks.running || self.on_trial()
    }

    /// The builds that may not be installed again, for a [`Context`].
    pub fn set_aside(&self) -> Vec<Build<'_>> {
        let entries = self.entries.iter();
        entries
            .filter(|entry| entry.state == State::SetAside)
            .map(|entry| (entry.name.as_str(), entry.build))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ID, Ram, SECTORS, file, mounted, of, states};
    use super::*;
    use crate::request::AUDIO;
    use alloc::vec;

    /// Store a build at its own place on the disk.
    fn store(disk: &Ram, name: &str, build: u64) {
        let mut table = mounted(disk);
        let start = table.make_room(disk, 700).unwrap();
        let package = of(name, build);
        table.add(disk, &package, AUDIO, file(start)).unwrap();
        table.approve(disk, name, build, &ID).unwrap();
    }

    fn with(builds: &[(&str, u64)]) -> Ram {
        let disk = Ram::new(SECTORS);
        for &(name, build) in builds {
            store(&disk, name, build);
        }
        disk
    }

    /// Every stored build fits one device of its own.
    fn fits(table: &Table) -> Vec<Fit> {
        let entries = table.entries().iter().enumerate();
        entries
            .map(|(device, entry)| Fit {
                device,
                name: entry.name.clone(),
                build: entry.build,
                exact: true,
            })
            .collect()
    }

    fn names(plan: &[Start]) -> Vec<(&str, u64, bool)> {
        plan.iter()
            .map(|s| (s.name.as_str(), s.build, s.proven))
            .collect()
    }

    #[derive(Clone, Copy, PartialEq)]
    enum End {
        /// The minute passes, and everything gets its turn.
        Well,
        /// The machine stops once this one runs.
        In(&'static str, u64),
        /// It stops when the proven ones run, before any other.
        Early,
    }

    /// A boot as the kernel does it. Returns what it learned and what it ran.
    fn boot(disk: &Ram, end: End) -> (LastBoot, Vec<(String, u64)>) {
        let mut table = mounted(disk);
        let last = table.judge(disk).unwrap();
        let mut ran = Vec::new();
        if last.only_built_in {
            return (last, ran);
        }
        // What `judge` brought back was not checked before.
        let mut table = mounted(disk);
        for start in table.plan(&fits(&table)) {
            if !start.proven && end == End::Early {
                return (last, ran);
            }
            table.begin(disk, &start.name, start.build).unwrap();
            ran.push((start.name.clone(), start.build));
            if end == End::In(leak(&start.name), start.build) {
                return (last, ran);
            }
            if !start.proven {
                table.prove(disk).unwrap();
            }
        }
        if end == End::Well {
            table.prove(disk).unwrap();
        }
        (last, ran)
    }

    fn leak(name: &str) -> &'static str {
        String::from(name).leak()
    }

    fn entry(disk: &Ram, name: &str, build: u64) -> (State, Trial, u8) {
        let table = Table::mount(disk, SECTORS).unwrap();
        let entry = table.find(name, build).unwrap();
        (entry.state, entry.trial, entry.failures)
    }

    #[test]
    fn two_failures_in_a_row_bring_the_previous_build_back() {
        let disk = with(&[("hda", 7)]);
        boot(&disk, End::Well);
        assert_eq!(entry(&disk, "hda", 7), (State::Stored, Trial::Proven, 0));
        store(&disk, "hda", 8);
        let (last, ran) = boot(&disk, End::In("hda", 8));
        assert_eq!((last, ran), (LastBoot::default(), vec![("hda".into(), 8)]));
        assert_eq!(entry(&disk, "hda", 8), (State::Stored, Trial::Running, 0));

        let (last, ran) = boot(&disk, End::In("hda", 8));
        let failed = |failures, set_aside| {
            Some(Failed {
                name: "hda".into(),
                build: 8,
                failures,
                set_aside,
            })
        };
        assert_eq!(last.failed, failed(1, false));
        assert_eq!(ran, [("hda".into(), 8)]);

        let (last, ran) = boot(&disk, End::Well);
        assert_eq!(last.failed, failed(2, true));
        assert_eq!(ran, [("hda".into(), 7)]);
        assert_eq!(entry(&disk, "hda", 7), (State::Stored, Trial::Proven, 0));

        // It is never installed again, and a newer one is.
        let mut table = mounted(&disk);
        assert_eq!(table.set_aside(), [("hda", 8)]);
        assert_eq!(table.decide("hda", 8, None), Next::Refuse(Reason::SetAside));
        assert_eq!(table.decide("hda", 9, None), Next::Download);
        // Its place is free, and the list stays when others come and go.
        assert_eq!(table.make_room(&disk, 700), Ok(FIRST + 2));
        store(&disk, "hda", 9);
        assert_eq!(mounted(&disk).set_aside(), [("hda", 8)]);
        assert_eq!(boot(&disk, End::Well).1, [("hda".into(), 9)]);
    }

    #[test]
    fn a_good_boot_in_between_starts_the_count_again() {
        let disk = with(&[("hda", 7)]);
        for _ in 0..3 {
            boot(&disk, End::In("hda", 7));
            let (last, _) = boot(&disk, End::Well);
            assert_eq!(
                last.failed.map(|f| (f.failures, f.set_aside)),
                Some((1, false))
            );
            assert_eq!(entry(&disk, "hda", 7), (State::Stored, Trial::Proven, 0));
            // Back on trial, as if it were new.
            let mut table = mounted(&disk);
            table.set_trial(&disk, "hda", 7, Trial::Untried).unwrap();
        }
    }

    #[test]
    fn without_a_previous_build_there_is_none() {
        let disk = with(&[("hda", 7)]);
        boot(&disk, End::In("hda", 7));
        boot(&disk, End::In("hda", 7));
        let (last, ran) = boot(&disk, End::Well);
        assert!(last.failed.is_some_and(|failed| failed.set_aside));
        assert!(ran.is_empty());
        assert_eq!(states(&mounted(&disk)), [("hda", 7, State::SetAside)]);
        // Nothing ran, so there is nothing to learn from this one.
        assert_eq!(boot(&disk, End::Well).0, LastBoot::default());
    }

    #[test]
    fn proven_ones_start_first_and_the_others_one_at_a_time() {
        let disk = with(&[("a", 1), ("b", 1), ("c", 1)]);
        let mut table = mounted(&disk);
        table.set_trial(&disk, "c", 1, Trial::Proven).unwrap();
        let plan = table.plan(&fits(&table));
        assert_eq!(
            names(&plan),
            [("c", 1, true), ("a", 1, false), ("b", 1, false)]
        );
        table.begin(&disk, "c", 1).unwrap();
        assert!(table.is_open() && !table.on_trial());
        table.begin(&disk, "a", 1).unwrap();
        // Not a second one, nor a proven one that would share the blame.
        assert_eq!(table.begin(&disk, "b", 1), Err(Reason::Other));
        assert_eq!(table.begin(&disk, "c", 1), Err(Reason::Other));
        table.prove(&disk).unwrap();
        table.begin(&disk, "b", 1).unwrap();
        // The machine stops now: only the last one is to blame.
        let last = mounted(&disk).judge(&disk).unwrap();
        assert_eq!(last.failed.map(|failed| failed.name), Some("b".into()));
        assert_eq!(entry(&disk, "a", 1), (State::Stored, Trial::Proven, 0));
        assert_eq!(entry(&disk, "b", 1), (State::Stored, Trial::Untried, 1));
        assert_eq!(entry(&disk, "c", 1), (State::Stored, Trial::Proven, 0));
    }

    /// What the kernel does with a build that is stored while the system runs.
    fn arrives(
        disk: &Ram,
        table: &mut Table,
        known: &mut Vec<(String, u64)>,
        build: u64,
    ) -> Vec<Start> {
        let start = table.make_room(disk, 700).unwrap();
        let package = of("hda", build);
        table.add(disk, &package, AUDIO, file(start)).unwrap();
        table.store_checked(disk).unwrap();
        let new = table.stored_since(known);
        known.extend(new.iter().cloned());
        let fits = new.iter().map(|(name, build)| Fit {
            device: 0,
            name: name.clone(),
            build: *build,
            exact: true,
        });
        table.plan(&fits.collect::<Vec<_>>())
    }

    #[test]
    fn a_build_stored_while_the_system_runs_is_new_once() {
        let disk = with(&[("hda", 7)]);
        boot(&disk, End::Well);
        let mut table = mounted(&disk);
        let mut known = table.stored_since(&[]);
        assert_eq!(known, [("hda".into(), 7)]);
        assert!(table.stored_since(&known).is_empty());
        let plan = arrives(&disk, &mut table, &mut known, 8);
        assert_eq!(names(&plan), [("hda", 8, false)]);
        assert!(table.stored_since(&known).is_empty());
        // One that the checks found damaged is not started.
        let at = table.entries.iter().position(|e| e.build == 8).unwrap();
        table.mark(at, None);
        assert!(table.stored_since(&[]).is_empty());
    }

    /// It hangs when it starts, without a restart in between: the next boot knows
    /// which one it was, and the second time the one before it comes back.
    #[test]
    fn a_hot_start_that_hangs_is_blamed_in_the_next_boot() {
        let disk = with(&[("hda", 7)]);
        boot(&disk, End::Well);
        let mut table = mounted(&disk);
        let mut known = table.stored_since(&[]);
        // The proven one runs, and its first minute is not over.
        table.begin(&disk, "hda", 7).unwrap();
        arrives(&disk, &mut table, &mut known, 8);
        table.begin(&disk, "hda", 8).unwrap();
        assert_eq!(entry(&disk, "hda", 8), (State::Stored, Trial::Running, 0));
        let (last, ran) = boot(&disk, End::In("hda", 8));
        let failed = last.failed.unwrap();
        assert_eq!((failed.build, failed.failures), (8, 1));
        assert_eq!((last.unexplained, ran), (0, vec![("hda".into(), 8)]));
        let (last, ran) = boot(&disk, End::Well);
        assert!(last.failed.is_some_and(|failed| failed.set_aside));
        assert_eq!(ran, [("hda".into(), 7)]);
    }

    /// The one that it replaces is on trial. Without a proven one behind it, it
    /// stays as the way back, and the new one waits until its trial is over.
    #[test]
    fn a_new_build_waits_for_the_trial_that_the_disk_has() {
        let disk = Ram::new(SECTORS);
        let mut table = mounted(&disk);
        let mut known = Vec::new();
        arrives(&disk, &mut table, &mut known, 7);
        table.begin(&disk, "hda", 7).unwrap();
        arrives(&disk, &mut table, &mut known, 8);
        assert!(table.on_trial());
        assert_eq!(table.begin(&disk, "hda", 8), Err(Reason::Other));
        table.prove(&disk).unwrap();
        assert_eq!(entry(&disk, "hda", 7), (State::Previous, Trial::Proven, 0));
        table.begin(&disk, "hda", 8).unwrap();
        // With one, the disk forgets the one on trial, and nothing waits.
        arrives(&disk, &mut table, &mut known, 9);
        assert!(!table.on_trial());
        let left = [("hda", 7, State::Previous), ("hda", 9, State::Stored)];
        assert_eq!(states(&table), left);
        table.begin(&disk, "hda", 9).unwrap();
    }

    #[test]
    fn a_new_build_takes_the_place_of_what_waits() {
        let start = |name: &str, build, devices: &[usize]| Start {
            name: name.into(),
            build,
            proven: false,
            devices: devices.to_vec(),
        };
        let mut queue = VecDeque::from([
            start("hda", 7, &[0, 1]),
            start("class", 1, &[2, 3]),
            start("nic", 1, &[4]),
        ]);
        queue_new(&mut queue, start("hda", 8, &[0]));
        queue_new(&mut queue, start("exact", 1, &[3, 4]));
        let left = [
            start("class", 1, &[2]),
            start("hda", 8, &[0]),
            start("exact", 1, &[3, 4]),
        ];
        assert_eq!(queue, left);
    }

    #[test]
    fn two_failures_that_nobody_explains_put_all_on_trial_again() {
        let disk = with(&[("a", 1), ("b", 1)]);
        boot(&disk, End::Well);
        assert_eq!(boot(&disk, End::Early).0, LastBoot::default());
        let (last, ran) = boot(&disk, End::Early);
        assert_eq!((last.unexplained, last.only_built_in), (1, false));
        assert_eq!(ran.len(), 2);
        let (last, ran) = boot(&disk, End::Early);
        assert_eq!((last.unexplained, last.only_built_in), (2, true));
        assert!(ran.is_empty());
        // The boot after it tries them again, and finds the guilty one.
        let (last, ran) = boot(&disk, End::In("b", 1));
        assert_eq!(last, LastBoot::default());
        assert_eq!(ran, [("a".into(), 1), ("b".into(), 1)]);
        assert_eq!(entry(&disk, "a", 1), (State::Stored, Trial::Proven, 0));
        let (last, _) = boot(&disk, End::Well);
        assert_eq!(last.failed.map(|failed| failed.name), Some("b".into()));
    }

    /// Only failures in a row count, and one with a build on trial is that
    /// build's.
    #[test]
    fn an_unexplained_failure_is_forgotten_after_a_good_boot() {
        let disk = with(&[("a", 1)]);
        boot(&disk, End::Well);
        for _ in 0..3 {
            boot(&disk, End::Early);
            let (last, _) = boot(&disk, End::Well);
            assert_eq!((last.unexplained, last.only_built_in), (1, false));
        }
        boot(&disk, End::Early);
        store(&disk, "b", 1);
        boot(&disk, End::In("b", 1));
        let (last, _) = boot(&disk, End::Early);
        assert!(last.failed.is_some() && last.unexplained == 0);
        let (last, _) = boot(&disk, End::Well);
        assert_eq!((last.unexplained, last.only_built_in), (1, false));
    }

    #[test]
    fn a_failed_start_counts_and_one_that_did_not_begin_does_not() {
        let disk = with(&[("hda", 7), ("hda", 8)]);
        let mut table = mounted(&disk);
        table.begin(&disk, "hda", 8).unwrap();
        table.not_begun(&disk, "hda", 8).unwrap();
        assert!(!table.is_open());
        assert_eq!(entry(&disk, "hda", 8), (State::Stored, Trial::Untried, 0));
        for (failures, set_aside) in [(1, false), (2, true)] {
            table.begin(&disk, "hda", 8).unwrap();
            let failed = table.failed(&disk, "hda", 8).unwrap().unwrap();
            assert_eq!((failed.failures, failed.set_aside), (failures, set_aside));
            assert!(!table.is_open());
        }
        // The way back was never proven, so it is on trial too.
        assert_eq!(entry(&disk, "hda", 7), (State::Stored, Trial::Untried, 0));
    }

    #[test]
    fn a_new_build_does_not_push_out_the_one_that_works() {
        let disk = with(&[("hda", 7)]);
        boot(&disk, End::Well);
        store(&disk, "hda", 8);
        store(&disk, "hda", 9);
        let left = [("hda", 7, State::Previous), ("hda", 9, State::Stored)];
        assert_eq!(states(&mounted(&disk)), left);
        boot(&disk, End::Well);
        store(&disk, "hda", 10);
        let left = [("hda", 9, State::Previous), ("hda", 10, State::Stored)];
        assert_eq!(states(&mounted(&disk)), left);
    }

    #[test]
    fn only_a_checked_build_begins() {
        let disk = with(&[("hda", 7)]);
        let all = |table: &Table| fits(table);
        // Not checked in this boot, damaged, and not there.
        let mut table = Table::mount(&disk, SECTORS).unwrap();
        assert!(table.plan(&all(&table)).is_empty());
        assert!(table.begin(&disk, "hda", 7).is_err());
        table.mark(0, None);
        assert!(table.plan(&all(&table)).is_empty());
        assert!(table.begin(&disk, "hda", 7).is_err());
        let mut table = mounted(&disk);
        assert!(table.begin(&disk, "hda", 6).is_err());
        assert!(!table.is_open());
        // For no device here.
        assert!(table.plan(&[]).is_empty());
    }

    #[test]
    fn the_very_device_wins_over_its_class() {
        let disk = with(&[("class", 1), ("exact", 1)]);
        let mut table = mounted(&disk);
        let fit = |device, name: &str, exact| Fit {
            device,
            name: name.into(),
            build: 1,
            exact,
        };
        let fits = [
            fit(0, "class", false),
            fit(1, "class", false),
            fit(1, "exact", true),
        ];
        table.set_trial(&disk, "class", 1, Trial::Proven).unwrap();
        let plan = table.plan(&fits);
        assert_eq!(names(&plan), [("class", 1, true), ("exact", 1, false)]);
        assert_eq!(
            (&plan[0].devices[..], &plan[1].devices[..]),
            (&[0][..], &[1][..])
        );
    }

    /// Each change goes to the other copy, and a damaged one is as if it had
    /// not been written.
    #[test]
    fn the_copies_take_turns_and_a_damaged_one_gives_way() {
        let disk = with(&[("hda", 7)]);
        let mut table = mounted(&disk);
        let read = |copy: u32| {
            let at = copy as usize * TABLE_BYTES;
            disk.bytes.borrow()[at..at + TABLE_BYTES].to_vec()
        };
        for trial in [Trial::Proven, Trial::Untried, Trial::Proven, Trial::Untried] {
            let (old, kept) = (table.copy, read(table.copy));
            table.set_trial(&disk, "hda", 7, trial).unwrap();
            assert_eq!(table.copy, 1 - old);
            assert_eq!(read(old), kept);
            assert_eq!(entry(&disk, "hda", 7).1, trial);
        }
        let before = 1 - table.copy;
        table.begin(&disk, "hda", 7).unwrap();
        assert_eq!(table.copy, before);
        assert_eq!(entry(&disk, "hda", 7).1, Trial::Running);
        // Any byte of the trial: the count, the state, and the boot's marks.
        for at in [HEADER + 2, HEADER + 3, MARKS_AT, MARKS_AT + 1] {
            let at = table.copy as usize * TABLE_BYTES + at;
            disk.bytes.borrow_mut()[at] ^= 1;
            assert_eq!(entry(&disk, "hda", 7).1, Trial::Untried, "{at}");
            disk.bytes.borrow_mut()[at] ^= 1;
        }
        assert_eq!(entry(&disk, "hda", 7).1, Trial::Running);
    }

    /// The power goes off after every possible number of sectors of the write
    /// before a start: either it is on the disk, or the driver does not start.
    #[test]
    fn nothing_starts_that_the_disk_does_not_know_of() {
        let start = with(&[("hda", 7)]);
        for proven in [false, true] {
            if proven {
                mounted(&start)
                    .set_trial(&start, "hda", 7, Trial::Proven)
                    .unwrap();
            }
            let mut seen = [false; 2];
            for left in 0..=TABLE_SECTORS as usize + 1 {
                let disk = Ram::new(0);
                disk.bytes.replace(start.bytes.borrow().clone());
                disk.left.set(left);
                let began = mounted(&disk).begin(&disk, "hda", 7).is_ok();
                disk.left.set(usize::MAX);
                let known = Table::mount(&disk, SECTORS).unwrap().is_open();
                assert!(known || !began, "{left}");
                seen[usize::from(began)] = true;
            }
            assert_eq!(seen, [true; 2]);
        }
    }

    /// A boot whose disk does not write learns nothing, and says so.
    #[test]
    fn a_failure_is_not_lost_with_the_disk() {
        let disk = with(&[("hda", 7)]);
        boot(&disk, End::In("hda", 7));
        disk.left.set(0);
        assert_eq!(mounted(&disk).judge(&disk), Err(Reason::Disk));
        disk.left.set(usize::MAX);
        let last = mounted(&disk).judge(&disk).unwrap();
        assert_eq!(last.failed.map(|failed| failed.failures), Some(1));
    }

    #[test]
    fn a_table_from_before_the_trial_has_only_untried_builds() {
        let disk = with(&[("hda", 7)]);
        let table = mounted(&disk);
        assert_eq!(table.marks, Marks::default());
        let bytes = encode(1, &table.entries, table.marks);
        assert_eq!(bytes[HEADER + 2..HEADER + 4], [0, 0]);
        assert!(bytes[MARKS_AT..SUM_AT].iter().all(|&byte| byte == 0));
        assert_eq!(Trial::from_byte(3), None);
        assert_eq!(Marks::from_bytes(&[2, 0]), None);
    }
}
