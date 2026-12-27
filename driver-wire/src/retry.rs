//! When the service may be asked again (§ 2): not before it says, and with
//! growing waits when it does not answer.

/// The wait when the service names none, and the first one after a failure.
pub const DEFAULT_S: u32 = 60;
/// Failures in a row do not wait longer than this.
pub const LONGEST_S: u32 = 3600;

/// The seconds of a `Retry-After` header. The other form, a date, counts as
/// none.
pub fn seconds(header: &[u8]) -> Option<u32> {
    if header.is_empty() || !header.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Too large a number is still "not for a long time".
    Some(header.iter().fold(0u32, |sum, b| {
        sum.saturating_mul(10).saturating_add(u32::from(b - b'0'))
    }))
}

/// How a request for drivers ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Answered, and at least one driver is being prepared.
    Preparing { retry_after: Option<u32> },
    /// Answered, with nothing left to wait for.
    Settled,
    /// 429.
    TooMany { retry_after: Option<u32> },
    /// 5xx, or no answer at all.
    Failed { retry_after: Option<u32> },
    /// 401: only a new sign-in helps.
    SignIn,
    /// 400 or 413: the same request would be refused again.
    Refused,
}

/// Whether to ask, and from when. Times are milliseconds of any clock that only
/// goes forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    due_ms: Option<u64>,
    /// Nobody may ask before this, the person included: the service said so.
    /// `None` when asking again cannot help.
    floor_ms: Option<u64>,
    failures: u32,
}

impl Schedule {
    /// Ask now.
    pub const fn new() -> Self {
        Schedule {
            due_ms: Some(0),
            floor_ms: Some(0),
            failures: 0,
        }
    }

    /// Ask, but not before `ms`: something was asked already.
    pub const fn not_before(ms: u64) -> Self {
        Schedule {
            due_ms: Some(ms),
            floor_ms: Some(ms),
            failures: 0,
        }
    }

    /// When it is time to ask, if ever.
    pub fn due_ms(&self) -> Option<u64> {
        self.due_ms
    }

    pub fn may_ask(&self, now_ms: u64) -> bool {
        self.due_ms.is_some_and(|due| now_ms >= due)
    }

    /// Nothing more to ask until something else changes: a sign-in, another
    /// list or another system version. That takes a new schedule.
    pub fn is_over(&self) -> bool {
        self.due_ms.is_none()
    }

    /// Would the person's wish to try again lead to another question?
    pub fn can_hurry(&self) -> bool {
        self.floor_ms.is_some()
    }

    /// The person wants it tried again now: skip the waits that this system
    /// chose, and none that the service asked for. `false` when it cannot help.
    pub fn hurry(&mut self, now_ms: u64) -> bool {
        if let Some(floor) = self.floor_ms {
            self.due_ms = Some(floor.max(now_ms));
        }
        self.can_hurry()
    }

    pub fn replied(&mut self, reply: Reply, now_ms: u64) {
        let after = |wait_s: u32| now_ms.saturating_add(u64::from(wait_s) * 1000);
        self.floor_ms = match reply {
            Reply::SignIn | Reply::Refused => None,
            Reply::Settled => Some(after(1)),
            Reply::Preparing { retry_after }
            | Reply::TooMany { retry_after }
            | Reply::Failed { retry_after } => Some(after(retry_after.unwrap_or(0).max(1))),
        };
        let wait_s = match reply {
            Reply::Settled | Reply::SignIn | Reply::Refused => {
                self.due_ms = None;
                return;
            }
            Reply::Preparing { retry_after } => {
                self.failures = 0;
                retry_after.unwrap_or(DEFAULT_S)
            }
            Reply::TooMany { retry_after } | Reply::Failed { retry_after } => {
                let doubled = DEFAULT_S.saturating_mul(1 << self.failures.min(16));
                self.failures = self.failures.saturating_add(1);
                doubled.min(LONGEST_S).max(retry_after.unwrap_or(0))
            }
        };
        // A zero would mean asking without a pause.
        self.due_ms = Some(after(wait_s.max(1)));
    }
}

impl Default for Schedule {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_number_of_seconds_is_taken() {
        assert_eq!(seconds(b"60"), Some(60));
        assert_eq!(seconds(b"99999999999"), Some(u32::MAX));
        for header in [&b""[..], b"-1", b"+5", b"1.5", b"Fri, 31 Dec 1999"] {
            assert_eq!(seconds(header), None);
        }
    }

    #[test]
    fn preparing_is_asked_again_after_the_wait_and_never_before() {
        let mut schedule = Schedule::new();
        assert!(schedule.may_ask(0));
        let later = Schedule::not_before(70);
        assert!(!later.may_ask(69) && later.may_ask(70));
        assert_eq!(later.due_ms(), Some(70));
        for (retry_after, wait_ms) in [(Some(90), 90_000), (None, 60_000), (Some(0), 1000)] {
            schedule.replied(Reply::Preparing { retry_after }, 5000);
            assert!(!schedule.may_ask(5000 + wait_ms - 1));
            assert!(schedule.may_ask(5000 + wait_ms));
        }
        schedule.replied(
            Reply::Preparing {
                retry_after: Some(u32::MAX),
            },
            u64::MAX - 5,
        );
        assert!(!schedule.may_ask(u64::MAX - 1));
    }

    #[test]
    fn failures_wait_longer_each_time_up_to_an_hour() {
        let mut schedule = Schedule::new();
        let failed = Reply::Failed { retry_after: None };
        for wait in [60, 120, 240, 480, 960, 1920, 3600, 3600] {
            schedule.replied(failed, 0);
            assert!(!schedule.may_ask(wait * 1000 - 1), "{wait}");
            assert!(schedule.may_ask(wait * 1000), "{wait}");
        }
        // The service may ask for more, and an answer starts the count again.
        schedule.replied(
            Reply::TooMany {
                retry_after: Some(7200),
            },
            0,
        );
        assert!(!schedule.may_ask(7_199_999));
        schedule.replied(Reply::Preparing { retry_after: None }, 0);
        schedule.replied(failed, 0);
        assert!(schedule.may_ask(60_000));
        for _ in 0..100 {
            schedule.replied(failed, 0);
        }
        assert!(schedule.may_ask(3_600_000));
    }

    #[test]
    fn the_person_skips_our_waits_and_not_the_services() {
        let mut schedule = Schedule::new();
        let failed = Reply::Failed { retry_after: None };
        for _ in 0..5 {
            schedule.replied(failed, 0);
        }
        assert!(!schedule.may_ask(5000));
        assert!(schedule.hurry(5000) && schedule.may_ask(5000));
        // It still failed as often as it did.
        schedule.replied(failed, 5000);
        assert!(!schedule.may_ask(5000 + 1_920_000 - 1));

        for reply in [
            Reply::TooMany {
                retry_after: Some(90),
            },
            Reply::Failed {
                retry_after: Some(90),
            },
            Reply::Preparing {
                retry_after: Some(90),
            },
        ] {
            schedule.replied(reply, 0);
            assert!(schedule.hurry(10));
            assert_eq!(schedule.due_ms(), Some(90_000));
        }
        // What an earlier boot was told is not known.
        let mut first = Schedule::not_before(70);
        assert!(first.hurry(10) && !first.may_ask(69));

        schedule.replied(Reply::Settled, 0);
        assert!(schedule.is_over() && schedule.hurry(2000));
        assert!(schedule.may_ask(2000));
        for useless in [Reply::SignIn, Reply::Refused] {
            schedule.replied(useless, 0);
            assert!(!schedule.can_hurry() && !schedule.hurry(2000));
            assert!(schedule.is_over());
        }
    }

    #[test]
    fn some_replies_end_the_asking() {
        for reply in [Reply::Settled, Reply::SignIn, Reply::Refused] {
            let mut schedule = Schedule::new();
            schedule.replied(reply, 0);
            assert!(schedule.is_over() && !schedule.may_ask(u64::MAX));
        }
    }
}
