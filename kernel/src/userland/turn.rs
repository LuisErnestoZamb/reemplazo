//! A system call that waits lets the other programs run (issue #65).
//!
//! `int 0x80` runs with interrupts off on the thread's own kernel stack, so
//! the scheduler used to wait for the call to end. [`pause`] and [`give_way`]
//! park it halfway instead: they raise an interrupt that only the kernel can,
//! whose frame the scheduler saves and resumes like any other.
//!
//! Whoever holds something others need while it waits says so with an
//! [`Operation`]: a `kill` then lets it finish first ([`dying`]), because its
//! stack is where that gets released. Without one, the process may be ended
//! where it waits. A `&mut` to something shared must not be alive across a
//! wait unless a [`Lock`] or the owner's own flag keeps the others away.
//!
//! The other threads of the same process run meanwhile too (issue #66). They
//! can unmap a buffer or close a handle that this call has checked, so after a
//! wait both are checked again.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use mmpolicy::priority::{self, Answer, Wake};

use super::sched;
use crate::{clock, pit};

#[cfg(feature = "lane-account")]
pub(crate) mod proof;

/// The kernel's own interrupt. Its gate refuses ring 3.
pub(crate) const VECTOR: u64 = 129;

/// How long an operation that need not wait keeps the processor.
const SLICE_US: u64 = 5_000;
/// Since when the running operation has it.
static SLICE: AtomicU64 = AtomicU64::new(0);
static ALONE: AtomicBool = AtomicBool::new(false);

fn can_park() -> bool {
    !crate::power::interrupts_enabled() && !crate::tick_stack::active() && sched::can_park()
}

/// May the code that asks let others run here? Only inside an [`Operation`]:
/// the drivers are also used by code that does not expect it.
pub(crate) fn may_share() -> bool {
    !ALONE.load(Relaxed) && can_park() && sched::may_share()
}

/// Run `f` without letting anybody else run.
pub(crate) fn alone<R>(f: impl FnOnce() -> R) -> R {
    let before = ALONE.swap(true, Relaxed);
    let result = f();
    ALONE.store(before, Relaxed);
    result
}

/// Has somebody ended this process while it was busy? It should give up what
/// it waits for.
pub(crate) fn dying() -> bool {
    sched::kill_pending(sched::current_pid())
}

/// Sleep until tick `until`, or until [`sched::wake`]. `wake` says whether only
/// for the time or to look for something. In a system call, with interrupts off
/// and the timer armed.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn pause(until: u64, wake: Wake) {
    if !can_park() {
        if pit::ticks() < until {
            // SAFETY: the caller's contract is that of `idle_syscall`; where
            // interrupts are on it is not reached with them off.
            unsafe { crate::power::idle_syscall() };
        }
        return;
    }
    sched::sleep_until(until, wake);
    while !sched::is_due() {
        if !give_way() {
            // SAFETY: a system call, so interrupts are off and the timer is
            // armed. `sched`'s borrows ended with its calls above.
            unsafe { crate::power::idle_syscall() };
        }
    }
    sched::awake();
}

/// Sleep until the next tick, but only if there is somebody to run meanwhile.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn pause_for_others() -> bool {
    sched::sleep_until(pit::ticks() + 1, Wake::Event);
    let gave = give_way();
    sched::awake();
    gave
}

/// Let the next thread that can run have the processor. `false` when there is
/// none. It returns when it is this thread's turn again.
pub(crate) fn give_way() -> bool {
    if !sched::somebody_is_due() {
        crate::latency::scheduled(false);
        return false;
    }
    let frame = crate::idt::current_frame();
    let call = crate::latency::leave_call();
    // SAFETY: vector 129 has a stub and a gate since `idt::init`. The handler
    // saves every register in a frame on this stack, which stays allocated
    // while the thread is parked, and `iretq` comes back here with the
    // process's page table and `RSP0` loaded. Interrupts stay off for it.
    unsafe { core::arch::asm!("int 129") };
    crate::latency::resume_call(call);
    crate::idt::set_current_frame(frame);
    SLICE.store(clock::counter(), Relaxed);
    true
}

/// The boot path waits for a person, with interrupts on: until the next tick,
/// the services started beside it have the processor. `false` when none of them
/// wants it. The caller must use nothing that a system call uses too, except
/// between [`crate::netstack::in_use`] being false and its next call here.
pub(crate) fn from_boot() -> bool {
    if sched::current_pid() != 0 || !crate::power::interrupts_enabled() {
        return false;
    }
    // SAFETY: ring 0, and interrupts are on: `sti` below restores that.
    unsafe { core::arch::asm!("cli", options(nostack)) };
    sched::sleep_until(pit::ticks() + 1, Wake::Clock);
    let gave = sched::somebody_is_due();
    if gave {
        let frame = crate::idt::current_frame();
        // SAFETY: as in `give_way`, with PID0's own process: its page table is
        // the boot's, and the frame is on the boot stack, which stays in use
        // until `enter_user`. `schedule` saves and restores the FPU state.
        unsafe { core::arch::asm!("int 129") };
        crate::idt::set_current_frame(frame);
        crate::latency::boot_resumed();
    }
    sched::awake();
    // SAFETY: as above; the scheduler's borrows ended with its calls.
    unsafe { core::arch::asm!("sti", options(nostack)) };
    gave
}

/// The end of a process that never was in ring 3: run the others, on this stack
/// until then. The caller has terminated it.
pub(crate) fn leave() -> ! {
    loop {
        if sched::somebody_is_due() {
            // SAFETY: as in `give_way`. The process is dead, so the scheduler
            // never resumes the frame this leaves.
            unsafe { core::arch::asm!("int 129") };
        }
        // SAFETY: interrupts are off since the scheduler resumed the process,
        // and the timer is armed. The slot's stack is not used again before
        // another process runs.
        unsafe { crate::power::idle_syscall() };
    }
}

/// A place in a long operation where others may run, if it had its slice.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn share() {
    let used = clock::counter().saturating_sub(SLICE.load(Relaxed));
    if used > clock::us_to_counts(SLICE_US) && may_share() {
        give_way();
    }
}

/// A place in long work that needs nobody else: after its slice the thread
/// sleeps until the next tick, so that the interrupts and the others get in.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn rest() {
    let used = clock::counter().saturating_sub(SLICE.load(Relaxed));
    if used > clock::us_to_counts(SLICE_US) && may_share() {
        pause(pit::ticks() + 1, Wake::Clock);
        SLICE.store(clock::counter(), Relaxed);
    }
}

/// The current thread holds something while it waits; see the module.
pub(crate) struct Operation(());

impl Operation {
    pub(crate) fn begin() -> Self {
        sched::enter_operation();
        SLICE.store(clock::counter(), Relaxed);
        Self(())
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        sched::leave_operation();
    }
}

/// The current thread, for [`wait_for`].
pub(crate) fn this_thread() -> u64 {
    sched::current_thread()
}

/// Sleep a tick because the thread `owner` has what this one needs. It hurries
/// as if it were this one (issue #67), until its operation is over.
pub(crate) fn wait_for(owner: u64) {
    sched::lend(owner, None);
    pause(pit::ticks() + 1, Wake::Event);
}

/// Something that one thread at a time uses, also while it waits. Who has it
/// and what it was lent is `mmpolicy`'s, with its tests; the waiting is here.
pub(crate) struct Lock(priority::Lock);

impl Lock {
    pub(crate) const fn new() -> Self {
        Self(priority::Lock::new())
    }

    pub(crate) fn is_taken(&self) -> bool {
        self.0.is_taken()
    }

    /// Wait for it. `None` where nobody can be let run to release it, or when
    /// it is this thread that has it.
    pub(crate) fn take(&self) -> Option<Locked<'_>> {
        let me = sched::current_thread();
        loop {
            match self.0.ask(me) {
                Answer::Taken => return Some(Locked(self)),
                Answer::Of(owner) if may_share() => {
                    sched::lend(owner, Some(&self.0));
                    pause(pit::ticks() + 1, Wake::Event);
                }
                Answer::Own | Answer::Of(_) => return None,
            }
        }
    }
}

pub(crate) struct Locked<'a>(&'a Lock);

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        sched::take_back(self.0.0.release());
    }
}
