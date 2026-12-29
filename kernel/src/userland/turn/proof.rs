//! What a lane sees of [`super::Lock`] while programs compute (`xtask
//! smoke-driver-load`, issue #67): who has a lock that somebody urgent wants
//! hurries, also after releasing another one, and no longer than that. Only the
//! lanes' kernel has this.
//!
//! Two processes of the kernel share two locks. The holder has the lowest level
//! and works a little in each of [`TURNS`] ticks, as a save that waits for the
//! disk does. The other one is as urgent as the desktop.

use core::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Release},
};

use mmpolicy::priority::{AGE, Level, Wake};

use super::{Lock, Operation, leave, pause};
use crate::userland::{sched, spawn};
use crate::{clock, pit};

/// TESTAPP's four programs, and its thread in the active tab.
const COMPUTE: usize = 5;
/// For so many looks in a row, this many ticks apart: none of them still loads.
const LOOKS: u32 = 20;
const LOOK_TICKS: u64 = 5;

const TURNS: u64 = 20;
const TURN_US: u64 = 5_000;
/// With its own level the holder gets a turn only for its age, because somebody
/// more urgent always computes: `TURNS * AGE` ticks at the very least. With the
/// lent one it needs a tick or two for each. This is half of the former.
const BOUND_TICKS: u64 = TURNS * AGE / 2;
const LIMIT_TICKS: u64 = 2_000;

/// The one that is waited for, and the one that nobody wants.
static WANTED: Lock = Lock::new();
static OTHER: Lock = Lock::new();
static HELD: AtomicBool = AtomicBool::new(false);
/// What the turns took, in ticks; 0 until then.
static TOOK: AtomicU64 = AtomicU64::new(0);

fn fail(why: &str) -> ! {
    serial_println!("FATAL: lock proof: {why}");
    crate::halt()
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let limit = pit::ticks() + LIMIT_TICKS;
    while !done() {
        if pit::ticks() > limit {
            fail(what);
        }
        pause(pit::ticks() + 1, Wake::Clock);
    }
}

fn expect(level: Level, what: &str) {
    if sched::current_level() != Some(level) {
        fail(what);
    }
}

/// In a process that started in the kernel. It waits, for as long as it takes,
/// until the lane has the programs computing.
pub(crate) fn run() {
    sched::set_level(sched::current_pid(), Level::Front);
    let mut looks = 0;
    while looks < LOOKS {
        pause(pit::ticks() + LOOK_TICKS, Wake::Clock);
        let all = sched::ready_threads() >= COMPUTE;
        looks = if all { looks + 1 } else { 0 };
    }
    let Some(pid) = sched::spawn_in_kernel(holder) else {
        fail("no place for the holder");
    };
    sched::set_level(pid, Level::Background);
    if !spawn::adopt(pid) {
        fail("no child record");
    }
    wait_until("nobody took the locks", || HELD.load(Acquire));
    {
        let _operation = Operation::begin();
        if WANTED.take().is_none() {
            fail("the lock was refused");
        }
    }
    let took = TOOK.load(Acquire);
    if took == 0 {
        fail("two had the lock at once");
    }
    if took > BOUND_TICKS {
        serial_println!("lock proof: {TURNS} turns took {took} ticks");
        fail("the holder did not hurry");
    }
    // Not on the panel, where the desktop is.
    let mut port = crate::serial::SerialPort::COM1;
    let _ = core::fmt::Write::write_fmt(
        &mut port,
        format_args!(
            "lock proof: the holder hurried: {TURNS} turns in {took} ticks, at most {BOUND_TICKS}\n"
        ),
    );
}

extern "C" fn holder() -> ! {
    crate::latency::no_call();
    {
        let _operation = Operation::begin();
        let (Some(wanted), Some(other)) = (WANTED.take(), OTHER.take()) else {
            fail("the locks were not free");
        };
        expect(Level::Background, "a level without a loan");
        HELD.store(true, Release);
        wait_until("nobody lent a level", || {
            sched::current_level() == Some(Level::Front)
        });
        // Nobody else runs between these two, so nobody lends it again.
        drop(other);
        expect(
            Level::Front,
            "releasing one lock took back the other's level",
        );
        let start = pit::ticks();
        for _ in 0..TURNS {
            let since = clock::counter();
            while clock::counter().saturating_sub(since) < clock::us_to_counts(TURN_US) {
                core::hint::spin_loop();
            }
            pause(pit::ticks() + 1, Wake::Clock);
        }
        TOOK.store((pit::ticks() - start).max(1), Release);
        drop(wanted);
        expect(Level::Background, "the level stayed after the last lock");
    }
    let _ = spawn::terminate(sched::current_pid(), 0);
    leave()
}
