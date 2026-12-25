//! How long the machine left somebody waiting (issue #65), measured with the
//! TSC because the timer's ticks stand still while interrupts are off.
//!
//! - `irq`: interrupts were off without a break.
//! - `sched`: a process was ready and the scheduler was not asked for one.
//! - `input`: nobody read the pointer and the keyboard.
//!
//! Each comes with what ran for most of it: a system call's number, `irq<n>`,
//! or `user` for a program that computed. Only a virtual machine measures: the
//! lanes read the `LAT_MAX` and `LAT_BREACH` lines, and a real one would pay
//! for numbers nobody reads.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use mmpolicy::latency::{INPUT_BOUND_US, IRQ_BOUND_US, SCHED_BOUND_US};

use crate::clock;

static ON: AtomicBool = AtomicBool::new(false);

/// `Cause`s: a system call's number, this plus a vector, or a program.
const VECTOR: u64 = 1 << 32;
const USER: u64 = 1 << 33;
/// A process that never leaves the kernel, so it makes no system call.
const KERNEL: u64 = 1 << 34;

/// Everything here is written with interrupts off, on the one processor.
struct Gap {
    name: &'static str,
    bound_us: u64,
    /// The counter when the gap began, 0 while there is none.
    since: AtomicU64,
    /// The longest stay in the kernel within the gap, and what it was.
    suspect: AtomicU64,
    suspect_cause: AtomicU64,
    worst_us: AtomicU64,
    worst_cause: AtomicU64,
    breaches: AtomicU64,
    /// Those not printed yet, by their number. The lanes let few pass, so
    /// which ones more than these were does not matter: the number is printed.
    unprinted: [Breach; 4],
}

/// `us` is 0 where there is none.
struct Breach {
    us: AtomicU64,
    cause: AtomicU64,
}

impl Gap {
    const fn new(name: &'static str, bound_us: u64) -> Self {
        Self {
            name,
            bound_us,
            since: AtomicU64::new(0),
            suspect: AtomicU64::new(0),
            suspect_cause: AtomicU64::new(0),
            worst_us: AtomicU64::new(0),
            worst_cause: AtomicU64::new(0),
            breaches: AtomicU64::new(0),
            unprinted: [const {
                Breach {
                    us: AtomicU64::new(0),
                    cause: AtomicU64::new(0),
                }
            }; 4],
        }
    }

    fn begin(&self, now: u64) {
        self.since.store(now, Relaxed);
        self.suspect.store(0, Relaxed);
    }

    /// `cause` stayed in the kernel from `start` to `now`.
    fn blame(&self, start: u64, now: u64, cause: u64) {
        let stay = now.saturating_sub(start.max(self.since.load(Relaxed)));
        if stay > self.suspect.load(Relaxed) {
            self.suspect.store(stay, Relaxed);
            self.suspect_cause.store(cause, Relaxed);
        }
    }

    fn end(&self, now: u64) {
        let since = self.since.swap(0, Relaxed);
        if since == 0 {
            return;
        }
        let length = now.saturating_sub(since);
        let cause = if self.suspect.load(Relaxed) >= length / 2 {
            self.suspect_cause.load(Relaxed)
        } else {
            USER
        };
        self.record(clock::counts_to_us(length), cause);
    }

    fn record(&self, us: u64, cause: u64) {
        if us > self.worst_us.load(Relaxed) {
            self.worst_us.store(us, Relaxed);
            self.worst_cause.store(cause, Relaxed);
        }
        if us > self.bound_us {
            let earlier = self.breaches.fetch_add(1, Relaxed);
            let breach = &self.unprinted[earlier as usize % self.unprinted.len()];
            breach.us.store(us, Relaxed);
            breach.cause.store(cause, Relaxed);
        }
    }
}

static IRQ: Gap = Gap::new("irq", IRQ_BOUND_US);
static SCHED: Gap = Gap::new("sched", SCHED_BOUND_US);
static INPUT: Gap = Gap::new("input", INPUT_BOUND_US);

/// When the next tick is overdue, and since when it could have come.
static DUE: AtomicU64 = AtomicU64::new(0);
static CHANCE: AtomicU64 = AtomicU64::new(0);
/// Interrupts are on since then, 0 while they are off.
static OPEN: AtomicU64 = AtomicU64::new(0);
/// The longest the host kept a tick back, in microseconds.
static HOST_LATE: AtomicU64 = AtomicU64::new(0);

/// The system call that is running, and since when; 0 while none is.
static CALL: AtomicU64 = AtomicU64::new(0);
static CALL_SINCE: AtomicU64 = AtomicU64::new(0);

struct Cause(u64);

impl core::fmt::Display for Cause {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            USER => f.write_str("user"),
            KERNEL => f.write_str("kernel"),
            vector if vector >= VECTOR => write!(f, "irq{}", vector - VECTOR),
            number => write!(f, "{number}"),
        }
    }
}

/// Before the first program runs.
pub(crate) fn init() {
    ON.store(crate::cpu::virtual_machine(), Relaxed);
}

fn on() -> bool {
    ON.load(Relaxed)
}

/// The gate took `vector`, for system call `number` if that is what it is.
/// `was_on`: the interrupted code had interrupts on.
pub(crate) fn enter(vector: u64, number: u64, was_on: bool) {
    if !on() {
        return;
    }
    let now = clock::counter();
    if was_on {
        masked(now);
    }
    if vector == 32 {
        tick(now);
    }
    if vector == 0x80 {
        CALL.store(number, Relaxed);
        CALL_SINCE.store(now, Relaxed);
    }
    if was_on {
        IRQ.begin(now);
        if vector != 0x80 {
            IRQ.suspect_cause.store(VECTOR + vector, Relaxed);
        }
    }
}

/// The gate is about to resume code that has interrupts on, if `on_after`.
pub(crate) fn leave(vector: u64, on_after: bool) {
    if !on() {
        return;
    }
    let now = clock::counter();
    let since = CALL_SINCE.load(Relaxed);
    if vector == 0x80 && since != 0 {
        let call = CALL.load(Relaxed);
        SCHED.blame(since, now, call);
        INPUT.blame(since, now, call);
        CALL_SINCE.store(0, Relaxed);
    }
    if on_after {
        OPEN.store(now, Relaxed);
        let cause = if vector == 0x80 {
            CALL.load(Relaxed)
        } else {
            VECTOR + vector
        };
        end_irq(now, cause);
    }
}

fn end_irq(now: u64, cause: u64) {
    let since = IRQ.since.swap(0, Relaxed);
    if since != 0 {
        IRQ.record(clock::counts_to_us(now.saturating_sub(since)), cause);
    }
}

/// The timer tick came. It is due every 10 ms, so when interrupts were on
/// after that and it still did not come, the host was late with it: nothing in
/// here could run sooner, and the time since then is not counted.
fn tick(now: u64) {
    /// The tick's own period and some jitter.
    const DUE_US: u64 = 12_000;
    DUE.store(now + clock::us_to_counts(DUE_US), Relaxed);
    let chance = CHANCE.swap(0, Relaxed);
    if chance == 0 {
        return;
    }
    let late = now.saturating_sub(chance);
    HOST_LATE.fetch_max(clock::counts_to_us(late), Relaxed);
    for since in [&SCHED.since, &INPUT.since, &CALL_SINCE] {
        if since.load(Relaxed) != 0 {
            since.fetch_add(late, Relaxed);
        }
    }
}

/// Interrupts go off at `now`. Was a tick overdue while they were on?
fn masked(now: u64) {
    let open = OPEN.swap(0, Relaxed);
    let due = DUE.load(Relaxed);
    if open != 0 && due != 0 && now > due && CHANCE.load(Relaxed) == 0 {
        CHANCE.store(open.max(due), Relaxed);
    }
}

/// A system call lets interrupts in, and [`closed`] says that it no longer
/// does.
pub(crate) fn open() {
    if on() {
        let now = clock::counter();
        end_irq(now, CALL.load(Relaxed));
        OPEN.store(now, Relaxed);
    }
}

pub(crate) fn closed() {
    if on() {
        let now = clock::counter();
        masked(now);
        IRQ.begin(now);
    }
}

/// The current process stays in the kernel. When it is parked its cause is kept
/// for it, like a system call's.
pub(crate) fn no_call() {
    CALL.store(KERNEL, Relaxed);
}

/// The running system call is about to be parked: what [`resume_call`] needs.
pub(crate) fn leave_call() -> u64 {
    let call = CALL.load(Relaxed);
    let since = CALL_SINCE.swap(0, Relaxed);
    if since != 0 {
        SCHED.blame(since, clock::counter(), call);
    }
    call
}

pub(crate) fn resume_call(call: u64) {
    if on() {
        CALL.store(call, Relaxed);
        CALL_SINCE.store(clock::counter(), Relaxed);
    }
}

/// The scheduler looked for somebody to run; `waited`: it found another
/// process, which was ready all along.
pub(crate) fn scheduled(waited: bool) {
    if !on() {
        return;
    }
    let now = clock::counter();
    let since = CALL_SINCE.load(Relaxed);
    if since != 0 {
        SCHED.blame(since, now, CALL.load(Relaxed));
    }
    if waited {
        SCHED.end(now);
    }
    SCHED.begin(now);
}

/// The boot path goes on, for as long as it likes: only the time that programs
/// leave each other waiting counts.
pub(crate) fn boot_resumed() {
    SCHED.since.store(0, Relaxed);
}

/// The pointer and the keyboard were read.
pub(crate) fn input() {
    if !on() {
        return;
    }
    let now = clock::counter();
    let since = CALL_SINCE.load(Relaxed);
    if since != 0 {
        INPUT.blame(since, now, CALL.load(Relaxed));
    }
    INPUT.end(now);
    INPUT.begin(now);
}

/// Print the breaches since the last call, and with `all` the worst of the
/// whole boot. In a system call, with nothing of this module's half done.
pub(crate) fn report(all: bool) {
    if !on() {
        return;
    }
    for gap in [&IRQ, &SCHED, &INPUT] {
        for breach in &gap.unprinted {
            let us = breach.us.swap(0, Relaxed);
            if us != 0 {
                line(format_args!(
                    "LAT_BREACH {}={us}us cause={} bound={}us times={}\n",
                    gap.name,
                    Cause(breach.cause.load(Relaxed)),
                    gap.bound_us,
                    gap.breaches.load(Relaxed)
                ));
            }
        }
    }
    if all {
        let worst = |gap: &Gap| {
            (
                gap.worst_us.load(Relaxed),
                Cause(gap.worst_cause.load(Relaxed)),
            )
        };
        let ((irq, a), (sched, b), (input, c)) = (worst(&IRQ), worst(&SCHED), worst(&INPUT));
        line(format_args!(
            "LAT_MAX irq={irq}us cause={a} sched={sched}us cause={b} input={input}us cause={c} host={}us\n",
            HOST_LATE.load(Relaxed)
        ));
    }
}

/// Only to the serial port: on the text screen it would scroll away the cells
/// that the desktop drew.
fn line(text: core::fmt::Arguments<'_>) {
    let mut port = crate::serial::SerialPort::COM1;
    let _ = core::fmt::Write::write_fmt(&mut port, text);
}
