//! What the person is told about each device, and the one answer they gave
//! that was not obeyed yet. An answer is about exactly what was on the screen:
//! it names the revision of the row, which is another one as soon as the row
//! is about something else, another package of the same build included. Beside
//! it, whether the person asked to try again what failed.

use alloc::string::String;
use alloc::vec::Vec;

use mmpolicy::drivers::{Reason, Record, State, location_word};

use crate::package::PackageId;
use crate::request::PciId;

#[derive(Debug)]
pub struct Row {
    pub location: [u8; 3],
    pub device: PciId,
    pub state: State,
    pub reason: Reason,
    pub experimental: bool,
    pub percent: u8,
    pub build: u64,
    pub name: String,
    /// The one on the disk, once it was checked.
    pub package: Option<PackageId>,
    pub note: String,
    revision: u64,
}

impl Row {
    /// It has a driver on this disk, or is about to: news from the service do
    /// not take that away.
    pub fn is_kept(&self) -> bool {
        matches!(self.state, State::Stored | State::Waiting)
    }

    /// It was refused for something that another try may not find again.
    pub fn may_go_better(&self) -> bool {
        self.state == State::Refused && !matches!(self.reason, Reason::NoKey | Reason::NoPlace)
    }

    /// The person is asked about it, or another try may go better and the
    /// service allows one (`can_retry`). The worker stays while a row is asked.
    pub fn is_asked(&self, can_retry: bool) -> bool {
        matches!(self.state, State::Waiting | State::Declined)
            || (can_retry && self.may_go_better())
    }

    /// It is about this driver.
    pub fn is(&self, name: &str, build: u64) -> bool {
        self.name == name && self.build == build
    }

    pub fn record(&self) -> Record<'_> {
        Record {
            location: self.location,
            state: self.state,
            reason: self.reason,
            experimental: self.experimental,
            percent: self.percent,
            build: self.build,
            revision: self.revision,
            name: &self.name,
            note: &self.note,
        }
    }
}

/// The person's answer to a question that the Drivers program showed.
#[derive(Debug, Clone, Copy)]
pub struct Answer {
    row: usize,
    revision: u64,
    pub yes: bool,
}

#[derive(Debug)]
pub struct Rows {
    rows: Vec<Row>,
    answer: Option<Answer>,
    retry: bool,
    /// The last revision given to any row. None is given twice.
    last: u64,
}

impl Rows {
    pub const fn new() -> Self {
        Rows {
            rows: Vec::new(),
            answer: None,
            retry: false,
            last: 0,
        }
    }

    pub fn push(&mut self, location: [u8; 3], device: PciId, state: State, reason: Reason) {
        self.last += 1;
        self.rows.push(Row {
            location,
            device,
            state,
            reason,
            experimental: false,
            percent: 0,
            build: 0,
            name: String::new(),
            package: None,
            note: String::new(),
            revision: self.last,
        });
    }

    pub fn all(&self) -> &[Row] {
        &self.rows
    }

    /// The row, if what the serial port says about it is not the same any more.
    pub fn change(&mut self, at: usize, change: impl FnOnce(&mut Row)) -> Option<&Row> {
        let row = self.rows.get_mut(at)?;
        let said = (row.state, row.reason, row.build);
        let old = (
            row.state,
            row.build,
            row.experimental,
            row.package,
            row.name.clone(),
        );
        change(row);
        if old
            != (
                row.state,
                row.build,
                row.experimental,
                row.package,
                row.name.clone(),
            )
        {
            self.last += 1;
            row.revision = self.last;
        }
        (said != (row.state, row.reason, row.build)).then_some(&*row)
    }

    pub fn progress(&mut self, at: usize, percent: u8) {
        if let Some(row) = self.rows.get_mut(at) {
            row.percent = percent;
        }
    }

    /// Keep an answer, one at a time. `false` if this is not what is being
    /// asked (any more).
    pub fn answer(&mut self, location: u64, revision: u64, yes: bool) -> bool {
        let row = self.rows.iter().position(|row| {
            location_word(row.location) == location
                && row.revision == revision
                && match row.state {
                    State::Waiting => true,
                    State::Declined => yes,
                    _ => false,
                }
        });
        let Some(row) = row.filter(|_| self.answer.is_none()) else {
            return false;
        };
        self.answer = Some(Answer { row, revision, yes });
        true
    }

    pub fn take_answer(&mut self) -> Option<Answer> {
        self.answer.take()
    }

    /// The person wants to try again. Asking twice before it is taken is once.
    pub fn ask_retry(&mut self) {
        self.retry = true;
    }

    pub fn take_retry(&mut self) -> bool {
        core::mem::take(&mut self.retry)
    }

    /// The row an answer is about, unless it changed since the answer came.
    pub fn answered(&self, answer: &Answer) -> Option<&Row> {
        let row = self.rows.get(answer.row)?;
        (row.revision == answer.revision).then_some(row)
    }
}

impl Default for Rows {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::AUDIO;

    const AT: [u8; 3] = [0, 4, 0];
    const WORD: u64 = 0x400;

    fn waiting(name: &str, build: u64, package: u8) -> impl FnOnce(&mut Row) {
        let name = name.into();
        move |row| {
            row.state = State::Waiting;
            row.name = name;
            row.build = build;
            row.package = Some([package; 64]);
        }
    }

    fn asking() -> (Rows, u64) {
        let mut rows = Rows::new();
        rows.push(AT, AUDIO, State::Searching, Reason::None);
        assert!(rows.change(0, waiting("hda", 7, 1)).is_some());
        let revision = rows.all()[0].record().revision;
        (rows, revision)
    }

    #[test]
    fn an_answer_is_only_about_what_was_shown() {
        // Another driver with the same build, another package of the same
        // driver and build, and another channel.
        let others: [fn(&mut Row); 3] = [
            |row| row.name = "nic".into(),
            |row| row.package = Some([2; 64]),
            |row| row.experimental = true,
        ];
        for other in others {
            let (mut rows, seen) = asking();
            rows.change(0, other);
            assert!(!rows.answer(WORD, seen, true), "it came too late");
            // It was accepted, and the row changed before it was obeyed.
            let (mut rows, seen) = asking();
            assert!(rows.answer(WORD, seen, true));
            rows.change(0, other);
            let answer = rows.take_answer().unwrap();
            assert!(rows.answered(&answer).is_none());
            // Back to the first one: still not what was answered.
            rows.change(0, waiting("hda", 7, 1));
            assert!(rows.answered(&answer).is_none());
        }
    }

    #[test]
    fn what_did_not_change_keeps_its_revision() {
        let (mut rows, seen) = asking();
        assert!(rows.change(0, waiting("hda", 7, 1)).is_none());
        // The disk failed: the same question is open.
        assert!(rows.change(0, |row| row.reason = Reason::Disk).is_some());
        rows.progress(0, 50);
        assert!(!rows.answer(WORD + 1, seen, true));
        assert!(rows.answer(WORD, seen, true));
        assert!(!rows.answer(WORD, seen, false), "one at a time");
        let answer = rows.take_answer().unwrap();
        assert!(answer.yes && rows.answered(&answer).unwrap().is("hda", 7));
    }

    #[test]
    fn a_wish_to_try_again_is_taken_once() {
        let (mut rows, seen) = asking();
        assert!(!rows.take_retry());
        rows.ask_retry();
        rows.ask_retry();
        assert!(rows.answer(WORD, seen, true), "the answer is apart");
        assert!(rows.take_retry());
        assert!(!rows.take_retry());
        assert!(rows.take_answer().is_some());
    }

    #[test]
    fn only_a_refusal_that_may_change_is_tried_again() {
        let (mut rows, _) = asking();
        assert!(!rows.all()[0].may_go_better());
        rows.change(0, |row| row.state = State::Refused);
        for (reason, may) in [
            (Reason::Signature, true),
            (Reason::Size, true),
            (Reason::NoKey, false),
            (Reason::NoPlace, false),
        ] {
            rows.change(0, |row| row.reason = reason);
            assert_eq!(rows.all()[0].may_go_better(), may, "{reason:?}");
        }
    }

    #[test]
    fn a_refusal_that_may_change_keeps_the_worker_only_when_retry_is_allowed() {
        let (mut rows, _) = asking();
        rows.change(0, |row| {
            row.state = State::Refused;
            row.reason = Reason::Signature;
        });
        assert!(rows.all()[0].is_asked(true));
        assert!(!rows.all()[0].is_asked(false));
        rows.change(0, |row| row.reason = Reason::NoKey);
        assert!(!rows.all()[0].is_asked(true));
        rows.change(0, |row| row.state = State::Waiting);
        assert!(rows.all()[0].is_asked(false));
    }

    #[test]
    fn a_yes_to_ask_again_does_not_approve() {
        let (mut rows, first) = asking();
        rows.change(0, |row| row.state = State::Declined);
        let declined = rows.all()[0].record().revision;
        assert_ne!(first, declined);
        assert!(!rows.answer(WORD, declined, false));
        assert!(rows.answer(WORD, declined, true));
        rows.take_answer();
        rows.change(0, |row| row.state = State::Waiting);
        assert!(!rows.answer(WORD, declined, true));
        assert!(!rows.answer(WORD, first, true));
        rows.change(0, |row| row.state = State::Stored);
        let stored = rows.all()[0].record().revision;
        assert!(!rows.answer(WORD, stored, true));
    }
}
