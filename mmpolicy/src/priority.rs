//! Who has the processor next (issue #67). The kernel's scheduler
//! (`kernel/src/userland/sched.rs`) keeps one [`Share`] per thread and asks
//! [`pick`]; time is in timer ticks of 10 ms, or in microseconds.
//!
//! - A program has a [`Level`], which only the kernel sets.
//! - Within it, a thread that something woke (a key, the network, the disk) is
//!   before one that computes. Being woken is good for little work: see
//!   [`CREDIT_US`]. So a program gains nothing by pretending to wait.
//! - Between equals, the one that has waited longest.
//! - Whoever has waited for [`AGE`] has a quantum in any case, one of them every
//!   [`AGE`]: nobody starves.
//! - The owner of a [`Lock`] has the level of whoever waits for it, until it
//!   releases that one: what its other locks were lent stays.

use core::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

/// Ticks that a thread keeps the processor when others want it.
pub const QUANTUM: u32 = 2;
/// Ticks.
pub const AGE: u64 = 10;
/// What a thread may run as woken before it counts as one that computes ...
pub const CREDIT_US: u64 = 20_000;
/// ... and what it gets back for each tick: an eighth of the processor.
pub const REFILL_US: u64 = 1_250;

/// From the most urgent one to the least.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// The desktop, and the program whose window the person sees.
    Front,
    /// The services, and the programs in hidden tabs.
    Normal,
    /// What the system does when nobody else wants the processor.
    Background,
}

impl Level {
    const ALL: [Self; 3] = [Self::Front, Self::Normal, Self::Background];
}

/// Why a thread that slept goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// It only waited for a time.
    Clock,
    /// Something that it waits for may be there.
    Event,
}

/// The smaller goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank(u8);

const FRONT_EVENT: Rank = Rank(0);
const NORMAL_EVENT: Rank = Rank(1);
const FRONT_CLOCK: Rank = Rank(2);
const FRONT_COMPUTES: Rank = Rank(3);
const NORMAL_CLOCK: Rank = Rank(4);
const NORMAL_COMPUTES: Rank = Rank(5);
const BACKGROUND: Rank = Rank(6);

/// Does a window of this size show the program that owns it? One that covers
/// less than half of the panel does not make its program any more urgent.
#[must_use]
pub fn shows(window: (u64, u64), panel: (u64, u64)) -> bool {
    let area = |(width, height): (u64, u64)| width.saturating_mul(height);
    area(window) >= area(panel).div_ceil(2)
}

/// The level that one thing lends to the thread that holds it. Only
/// [`Share::take_back`] ends it, with the share it was lent to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Loan(Option<Level>);

/// Who has something that one thread at a time uses, and what that thread was
/// lent for it. The kernel's `turn::Lock` is this one and the waiting.
pub struct Lock {
    owner: AtomicU64,
    /// A [`Loan`]: 0, or 1 and the place in [`Level::ALL`].
    lent: AtomicU8,
}

/// No thread has this number.
const FREE: u64 = u64::MAX;

/// What [`Lock::ask`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// It is the caller's now.
    Taken,
    /// It already was.
    Own,
    /// This thread has it.
    Of(u64),
}

impl Lock {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            owner: AtomicU64::new(FREE),
            lent: AtomicU8::new(0),
        }
    }

    #[must_use]
    pub fn is_taken(&self) -> bool {
        self.owner.load(Relaxed) != FREE
    }

    /// The thread `me` wants it. One processor, and nobody else runs meanwhile.
    pub fn ask(&self, me: u64) -> Answer {
        match self.owner.load(Relaxed) {
            FREE => {
                self.owner.store(me, Relaxed);
                Answer::Taken
            }
            owner if owner == me => Answer::Own,
            owner => Answer::Of(owner),
        }
    }

    /// Somebody of `level` waits for it, and `owner` is the share of the thread
    /// that has it.
    pub fn lend(&self, owner: &mut Share, level: Level) {
        let mut loan = self.loan();
        owner.lend(&mut loan, level);
        let place = loan.0.map_or(0, |level| level as u8 + 1);
        self.lent.store(place, Relaxed);
    }

    /// It is free. The answer is for [`Share::take_back`] of who had it.
    pub fn release(&self) -> Loan {
        let loan = self.loan();
        self.lent.store(0, Relaxed);
        self.owner.store(FREE, Relaxed);
        loan
    }

    fn loan(&self) -> Loan {
        let place = usize::from(self.lent.load(Relaxed)).checked_sub(1);
        Loan(place.and_then(|place| Level::ALL.get(place).copied()))
    }
}

impl Default for Lock {
    fn default() -> Self {
        Self::new()
    }
}

/// What the scheduler remembers of one thread.
#[derive(Clone, Copy, Debug)]
pub struct Share {
    /// Since when it could run, unless it sleeps.
    ready: u64,
    woken: Option<Wake>,
    credit_us: u64,
    refilled: u64,
    /// It has its quantum because it waited for [`AGE`].
    granted: bool,
    /// How many [`Loan`]s of each level it has, in the order of [`Level::ALL`].
    lent: [u8; Level::ALL.len()],
    /// The one that lasts as long as its operation.
    operation: Loan,
}

impl Share {
    #[must_use]
    pub const fn new(now: u64) -> Self {
        Self {
            ready: now,
            woken: None,
            credit_us: CREDIT_US,
            refilled: now,
            granted: false,
            lent: [0; Level::ALL.len()],
            operation: Loan(None),
        }
    }

    /// It goes to sleep, and `wake` is why it will go on.
    pub fn sleeps(&mut self, wake: Wake) {
        self.woken = Some(wake);
        self.granted = false;
    }

    /// Its sleep was ended, for a reason.
    pub fn wakes(&mut self, now: u64) {
        self.woken = Some(Wake::Event);
        self.ready = self.ready.max(now);
    }

    /// It had the processor for `us`.
    pub fn ran(&mut self, us: u64, now: u64) {
        let back = now.saturating_sub(self.refilled).saturating_mul(REFILL_US);
        self.refilled = now;
        self.credit_us = self.credit_us.saturating_add(back).min(CREDIT_US);
        self.credit_us = self.credit_us.saturating_sub(us);
        if self.credit_us == 0 {
            self.woken = None;
        }
    }

    /// It leaves the processor, and could go on.
    pub fn leaves(&mut self, now: u64) {
        self.ready = now;
    }

    /// Its quantum is over.
    pub fn quantum_over(&mut self) {
        self.woken = None;
        self.granted = false;
    }

    /// [`Choice::granted`] about it.
    pub fn grant(&mut self) {
        self.granted = true;
    }

    /// Somebody of `level` waits for what `loan` is about, which it holds.
    fn lend(&mut self, loan: &mut Loan, level: Level) {
        let level = loan.0.map_or(level, |lent| lent.min(level));
        self.take_back(core::mem::replace(loan, Loan(Some(level))));
        self.lent[level as usize] += 1;
    }

    /// It released what `loan` was about.
    pub fn take_back(&mut self, loan: Loan) {
        if let Some(level) = loan.0 {
            self.lent[level as usize] = self.lent[level as usize].saturating_sub(1);
        }
    }

    /// Somebody of `level` waits for something that it gives back when its
    /// operation is over, and not before.
    pub fn lend_operation(&mut self, level: Level) {
        let mut loan = self.operation;
        self.lend(&mut loan, level);
        self.operation = loan;
    }

    /// Its operation is over.
    pub fn operation_over(&mut self) {
        let loan = core::mem::take(&mut self.operation);
        self.take_back(loan);
    }

    /// Its level when its program has `own`.
    #[must_use]
    pub fn level(&self, own: Level) -> Level {
        let mut levels = Level::ALL.into_iter();
        let lent = levels.find(|level| self.lent[*level as usize] > 0);
        lent.map_or(own, |lent| lent.min(own))
    }

    #[must_use]
    pub fn rank(&self, own: Level) -> Rank {
        let rank = match (self.level(own), self.woken) {
            (Level::Front, Some(Wake::Event)) => FRONT_EVENT,
            (Level::Front, Some(Wake::Clock)) => FRONT_CLOCK,
            (Level::Front, None) => FRONT_COMPUTES,
            (Level::Normal, Some(Wake::Event)) => NORMAL_EVENT,
            (Level::Normal, Some(Wake::Clock)) => NORMAL_CLOCK,
            (Level::Normal, None) => NORMAL_COMPUTES,
            (Level::Background, _) => BACKGROUND,
        };
        if self.granted {
            rank.min(FRONT_COMPUTES)
        } else {
            rank
        }
    }

    /// How long it has waited, if it slept until `until` (0: it did not).
    #[must_use]
    pub fn waited(&self, until: u64, now: u64) -> u64 {
        now.saturating_sub(self.ready.max(until))
    }

    /// Should it leave the processor before its quantum ends for somebody of
    /// rank `other`? A granted one only for a key.
    #[must_use]
    pub fn yields_to(&self, own: Level, other: Rank) -> bool {
        if self.granted {
            other == FRONT_EVENT
        } else {
            other < self.rank(own)
        }
    }
}

/// A thread that can run now.
#[derive(Clone, Copy, Debug)]
pub struct Claim<K> {
    pub who: K,
    pub rank: Rank,
    /// When its program last left the processor, and when it did.
    pub turn: (u64, u64),
    /// [`Share::waited`].
    pub waited: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice<K> {
    pub who: K,
    pub rank: Rank,
    /// It is chosen for its age: [`Share::grant`], and remember the tick.
    pub granted: bool,
}

/// The next one. `granted_at` is the tick of the last choice for age, which a
/// key does not wait for: that work is little, by [`CREDIT_US`].
pub fn pick<K: Copy>(
    now: u64,
    granted_at: u64,
    claims: impl Iterator<Item = Claim<K>>,
) -> Option<Choice<K>> {
    let mut first: Option<Claim<K>> = None;
    let mut oldest: Option<Claim<K>> = None;
    for claim in claims {
        if first.is_none_or(|first| (claim.rank, claim.turn) < (first.rank, first.turn)) {
            first = Some(claim);
        }
        if claim.waited >= AGE && oldest.is_none_or(|oldest| claim.waited > oldest.waited) {
            oldest = Some(claim);
        }
    }
    let first = first?;
    let aged = oldest
        .filter(|oldest| oldest.rank > first.rank && first.rank != FRONT_EVENT)
        .filter(|_| now.saturating_sub(granted_at) >= AGE);
    let chosen = aged.unwrap_or(first);
    Some(Choice {
        who: chosen.who,
        rank: chosen.rank,
        granted: aged.is_some(),
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    use super::*;

    /// What a thread of the model does with the processor.
    #[derive(Clone, Copy, PartialEq)]
    enum Work {
        Computes,
        /// Sleeps until the next tick, runs for this many microseconds, again
        /// and again, and says that it waits for this.
        Polls(u64, Wake),
        /// Sleeps for good; the test wakes it.
        Waits,
        /// Computes for this many microseconds with the lock, then releases it.
        Holds(u64),
        /// Wants the lock.
        Wants,
    }

    struct Task {
        level: Level,
        work: Work,
        share: Share,
        until: u64,
        turn: u64,
        quantum: u32,
        ran_us: u64,
        /// When it got the lock.
        got: Option<u64>,
    }

    /// One processor, in steps of 1 ms, as the kernel uses this module.
    struct Machine {
        tasks: Vec<Task>,
        ms: u64,
        turns: u64,
        granted_at: u64,
        current: Option<usize>,
        lock: Lock,
    }

    const FOREVER: u64 = u64::MAX;

    impl Machine {
        fn new(tasks: &[(Level, Work)]) -> Self {
            let lock = Lock::new();
            for (who, (_, work)) in tasks.iter().enumerate() {
                if matches!(work, Work::Holds(_)) {
                    assert_eq!(lock.ask(who as u64), Answer::Taken);
                }
            }
            let tasks = tasks.iter().enumerate().map(|(turn, &(level, work))| Task {
                level,
                work,
                share: Share::new(0),
                until: if work == Work::Waits { FOREVER } else { 0 },
                turn: turn as u64,
                quantum: QUANTUM,
                ran_us: 0,
                got: None,
            });
            Self {
                tasks: tasks.collect(),
                ms: 0,
                turns: 100,
                granted_at: 0,
                current: None,
                lock,
            }
        }

        fn claims(&self) -> impl Iterator<Item = Claim<usize>> {
            let now = self.ms / 10;
            let ready = self.tasks.iter().enumerate();
            let ready = ready.filter(move |(_, task)| task.until <= now);
            ready.map(move |(who, task)| Claim {
                who,
                rank: task.share.rank(task.level),
                turn: (task.turn, 0),
                waited: task.share.waited(task.until, now),
            })
        }

        fn choose(&self) -> Option<Choice<usize>> {
            pick(self.ms / 10, self.granted_at, self.claims())
        }

        fn schedule(&mut self) {
            let now = self.ms / 10;
            self.turns += 1;
            if let Some(old) = self.current.take() {
                self.tasks[old].turn = self.turns;
                self.tasks[old].share.leaves(now);
            }
            if let Some(choice) = self.choose() {
                if choice.granted {
                    self.granted_at = now;
                    self.tasks[choice.who].share.grant();
                }
                self.tasks[choice.who].until = 0;
                self.current = Some(choice.who);
            }
        }

        fn wake(&mut self, who: usize) {
            self.tasks[who].until = 0;
            self.tasks[who].share.wakes(self.ms / 10);
        }

        /// One millisecond.
        fn step(&mut self) {
            let now = self.ms / 10;
            if self.ms.is_multiple_of(10)
                && let Some(current) = self.current
            {
                let task = &mut self.tasks[current];
                task.quantum -= 1;
                let over = task.quantum == 0;
                if over {
                    task.quantum = QUANTUM;
                    task.share.quantum_over();
                }
                let (level, share) = (task.level, task.share);
                let better = self
                    .claims()
                    .any(|other| other.who != current && share.yields_to(level, other.rank));
                if over || better {
                    self.schedule();
                }
            }
            if self.current.is_none() {
                self.schedule();
            }
            self.ms += 1;
            let Some(current) = self.current else {
                return;
            };
            let answer = match self.tasks[current].work {
                Work::Wants => Some(self.lock.ask(current as u64)),
                _ => None,
            };
            let task = &mut self.tasks[current];
            let level = task.share.level(task.level);
            let us = match task.work {
                Work::Polls(us, _) => us.min(1000),
                Work::Wants if answer != Some(Answer::Taken) => 10,
                _ => 1000,
            };
            task.ran_us += us;
            task.share.ran(us, now);
            match task.work {
                Work::Computes => {}
                Work::Polls(_, wake) => {
                    task.until = now + 1;
                    task.share.sleeps(wake);
                    self.schedule();
                }
                Work::Waits => {
                    task.until = FOREVER;
                    task.share.sleeps(Wake::Event);
                    self.schedule();
                }
                Work::Holds(left) if left > us => task.work = Work::Holds(left - us),
                Work::Holds(_) => {
                    task.work = Work::Computes;
                    task.share.take_back(self.lock.release());
                }
                Work::Wants => match answer {
                    Some(Answer::Of(owner)) => {
                        task.until = now + 1;
                        task.share.sleeps(Wake::Event);
                        self.lock.lend(&mut self.tasks[owner as usize].share, level);
                        self.schedule();
                    }
                    _ => {
                        task.work = Work::Waits;
                        task.got = Some(self.ms);
                    }
                },
            }
        }

        fn run(&mut self, ms: u64) {
            for _ in 0..ms {
                self.step();
            }
        }
    }

    use Level::{Background, Front, Normal};
    use Work::{Computes, Holds, Polls, Waits, Wants};

    #[test]
    fn a_key_reaches_the_desktop_within_a_tick_while_everybody_computes() {
        let mut tasks = vec![(Front, Waits), (Front, Computes), (Background, Computes)];
        tasks.extend([(Normal, Computes); 40]);
        let mut machine = Machine::new(&tasks);
        for at in 0..200 {
            machine.run(37 + at % 11);
            let before = machine.tasks[0].ran_us;
            machine.wake(0);
            machine.run(12);
            assert!(machine.tasks[0].ran_us > before, "key {at} waited");
        }
    }

    #[test]
    fn everybody_advances() {
        let mut tasks = vec![(Front, Computes), (Front, Polls(9_000, Wake::Event))];
        tasks.push((Background, Computes));
        tasks.extend([(Normal, Computes); 5]);
        tasks.extend([(Normal, Polls(1_000, Wake::Event)); 2]);
        let mut machine = Machine::new(&tasks);
        machine.run(20_000);
        for (who, task) in machine.tasks.iter().enumerate() {
            assert!(
                task.ran_us >= 100_000,
                "{who} ran {} us in 20 s",
                task.ran_us
            );
        }
    }

    #[test]
    fn the_visible_program_has_most_of_the_processor() {
        let mut machine = Machine::new(&[(Front, Computes), (Normal, Computes)]);
        machine.run(10_000);
        let share = machine.tasks[0].ran_us / 100_000;
        assert!((70..95).contains(&share), "{share}%");
        // Between equals it is shared.
        let mut machine = Machine::new(&[(Normal, Computes), (Normal, Computes)]);
        machine.run(10_000);
        let share = machine.tasks[0].ran_us / 100_000;
        assert!((45..=55).contains(&share), "{share}%");
    }

    /// A hidden program that sleeps a moment before each tick, so as to be
    /// woken all the time, does not hold up the visible one.
    #[test]
    fn pretending_to_wait_gains_little() {
        let waits = Polls(1_000, Wake::Event);
        let mut machine = Machine::new(&[(Front, Computes), (Normal, waits), (Normal, waits)]);
        machine.run(10_000);
        let share = machine.tasks[0].ran_us / 100_000;
        assert!(share >= 65, "{share}%");
        let mut share = Share::new(0);
        share.sleeps(Wake::Event);
        assert_eq!(share.rank(Normal), NORMAL_EVENT);
        share.ran(CREDIT_US, 0);
        assert_eq!(share.rank(Normal), NORMAL_COMPUTES);
        share.sleeps(Wake::Event);
        share.ran(REFILL_US + 1, 1);
        assert_eq!(share.rank(Normal), NORMAL_COMPUTES, "it had no credit left");
        share.sleeps(Wake::Event);
        share.ran(1_000, 100);
        assert_eq!(share.rank(Normal), NORMAL_EVENT);
    }

    /// The classic inversion: a low one has the lock, a high one wants it, and
    /// those between compute.
    #[test]
    fn whoever_waits_for_a_lock_lends_its_level() {
        let took = |others: usize| {
            let mut tasks = vec![(Background, Holds(50_000)), (Front, Wants)];
            tasks.extend(vec![(Normal, Computes); others]);
            let mut machine = Machine::new(&tasks);
            machine.run(3_000);
            assert_eq!(machine.tasks[0].share.level(Background), Background);
            machine.tasks[1].got.expect("it never got the lock")
        };
        // 50 ms of work, and what little the others can still take.
        for others in [0, 1, 5, 40] {
            let ms = took(others);
            assert!(ms <= 120, "with {others} others: {ms} ms");
        }
    }

    /// A lock that the thread `me` has.
    fn taken(me: u64) -> Lock {
        let lock = Lock::new();
        assert_eq!(lock.ask(me), Answer::Taken);
        lock
    }

    #[test]
    fn a_lock_has_one_owner_until_it_releases_it() {
        let lock = taken(7);
        assert_eq!((lock.ask(7), lock.ask(8)), (Answer::Own, Answer::Of(7)));
        assert_eq!(lock.release(), Loan(None));
        assert!(!lock.is_taken());
        assert_eq!(lock.ask(8), Answer::Taken);
    }

    #[test]
    fn levels_are_lent_only_upwards_and_given_back() {
        let (mut share, lock) = (Share::new(0), taken(1));
        lock.lend(&mut share, Background);
        assert_eq!(share.level(Normal), Normal);
        lock.lend(&mut share, Front);
        lock.lend(&mut share, Normal);
        assert_eq!(share.level(Background), Front);
        assert_eq!(share.rank(Background), FRONT_COMPUTES);
        share.take_back(lock.release());
        assert_eq!(share.level(Background), Background);
        // Whoever has it next begins without a loan.
        assert_eq!(lock.ask(2), Answer::Taken);
        assert_eq!(lock.release(), Loan(None));
    }

    /// Saving a file has two: the files, and the disk for each sector.
    #[test]
    fn a_level_stays_until_the_last_lock_that_was_lent_is_released() {
        for first in [0, 1] {
            let mut share = Share::new(0);
            let locks = [taken(1), taken(1)];
            for lock in &locks {
                // Whoever waits asks again at each tick.
                lock.lend(&mut share, Front);
                lock.lend(&mut share, Front);
            }
            share.take_back(locks[first].release());
            assert_eq!(share.level(Background), Front);
            share.take_back(locks[1 - first].release());
            assert_eq!(share.level(Background), Background);
        }
    }

    #[test]
    fn a_released_lock_takes_only_what_it_was_lent() {
        let mut share = Share::new(0);
        let (files, disk) = (taken(1), taken(1));
        files.lend(&mut share, Front);
        // Nobody waited for this one.
        share.take_back(disk.release());
        assert_eq!(share.level(Background), Front);
        assert_eq!(disk.ask(1), Answer::Taken);
        disk.lend(&mut share, Normal);
        share.take_back(files.release());
        assert_eq!(share.level(Background), Normal);
        share.take_back(disk.release());
        assert_eq!(share.level(Background), Background);
    }

    /// The network has no lock to release: its loan ends with the operation.
    #[test]
    fn the_end_of_an_operation_takes_back_only_its_own_loan() {
        let (mut share, lock) = (Share::new(0), taken(1));
        lock.lend(&mut share, Normal);
        share.lend_operation(Normal);
        share.lend_operation(Front);
        share.take_back(lock.release());
        assert_eq!(share.level(Background), Front);
        assert_eq!(lock.ask(1), Answer::Taken);
        lock.lend(&mut share, Normal);
        share.operation_over();
        assert_eq!(share.level(Background), Normal);
        share.operation_over();
        share.take_back(lock.release());
        assert_eq!(share.level(Background), Background);
    }

    #[test]
    fn waking_goes_before_computing_and_the_front_before_the_rest() {
        assert!(FRONT_EVENT < NORMAL_EVENT && NORMAL_EVENT < FRONT_COMPUTES);
        assert!(FRONT_COMPUTES < NORMAL_CLOCK && NORMAL_COMPUTES < BACKGROUND);
        let mut share = Share::new(0);
        assert!(share.yields_to(Normal, FRONT_COMPUTES));
        assert!(!share.yields_to(Normal, NORMAL_COMPUTES));
        share.grant();
        assert!(!share.yields_to(Background, NORMAL_EVENT));
        assert!(share.yields_to(Background, FRONT_EVENT));
        share.quantum_over();
        assert_eq!(share.rank(Background), BACKGROUND);
    }

    #[test]
    fn only_a_window_over_half_the_panel_shows_its_program() {
        assert!(shows((1280, 760), (1280, 800)));
        assert!(!shows((320, 200), (1280, 800)));
        assert!(!shows((0, 0), (1280, 800)));
        assert!(shows((u64::MAX, u64::MAX), (u64::MAX, u64::MAX)));
    }
}
