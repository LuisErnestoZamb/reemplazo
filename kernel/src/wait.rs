//! Waiting for a device, bounded in real time.
//!
//! A count of polls lasts whatever the processor makes of it, and the timer's
//! ticks stand still while interrupts are off; the TSC does neither.

use crate::clock;
use crate::userland::turn;

/// A disk's whole command. A disk that was asleep takes seconds to turn.
const DISK_US: u64 = 10_000_000;

/// ```ignore
/// let mut wait = Wait::up_to(LIMIT_US);
/// loop {
///     if ready() { return true }
///     if !wait.again() { return false }
/// }
/// ```
pub(crate) struct Wait {
    end: u64,
    over: bool,
    /// For a disk: when to let the other programs run.
    patience: Option<u64>,
}

/// How long a disk may take before the others run meanwhile. Most commands are
/// faster, and coming back takes until the next tick.
const PATIENCE_US: u64 = 2_000;

/// Between two sectors of a transfer: a fast disk never waits, so the timer and
/// the other programs get their turn here.
pub(crate) fn between_sectors() {
    crate::power::window();
    turn::share();
}

impl Wait {
    pub(crate) fn up_to(us: u64) -> Self {
        Self {
            end: clock::counter().saturating_add(clock::us_to_counts(us)),
            over: false,
            patience: None,
        }
    }

    /// Wait for a disk, which can take seconds. The timer comes in meanwhile
    /// ([`crate::power::window`]): it never touches a disk. So do the other
    /// programs, if the caller is ready for that ([`turn::may_share`]).
    pub(crate) fn for_disk() -> Self {
        Self {
            patience: Some(clock::counter().saturating_add(clock::us_to_counts(PATIENCE_US))),
            ..Self::up_to(DISK_US)
        }
    }

    /// May the caller look once more? After the time is up it may, once: the
    /// machine itself may have stood still since the last look.
    ///
    /// Always inlined: the stack budget gate's chains go from the drivers
    /// straight to [`turn::pause_for_others`].
    #[inline(always)]
    pub(crate) fn again(&mut self) -> bool {
        if self.over {
            return false;
        }
        let now = clock::counter();
        self.over = now >= self.end;
        if let Some(patience) = self.patience {
            crate::power::window();
            if now >= patience && turn::may_share() {
                turn::pause_for_others();
            }
        }
        core::hint::spin_loop();
        true
    }
}
