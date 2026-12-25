//! When a network card that sends nothing is broken, and when it only has no
//! cable.
//!
//! A frame waits in the card while the cable is out. When the cable comes back
//! that frame is old, but the card has only just got the chance to send it.

/// What to make of a frame that has not left for as long as a driver allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing can leave now.
    NoCable,
    /// Give the frame the same time once more.
    Again,
    Broken,
}

/// The overdue frames of one card.
#[derive(Debug, Default)]
pub struct Overdue {
    again: bool,
}

impl Overdue {
    pub const fn new() -> Self {
        Self { again: false }
    }

    /// A frame left.
    pub fn sent(&mut self) {
        self.again = false;
    }

    /// The oldest frame used up its time.
    pub fn expired(&mut self, has_link: bool) -> Verdict {
        if !has_link {
            self.again = false;
            return Verdict::NoCable;
        }
        if core::mem::replace(&mut self.again, true) {
            Verdict::Broken
        } else {
            Verdict::Again
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Overdue, Verdict::*};

    #[test]
    fn a_card_with_a_cable_that_sends_nothing_is_broken_the_second_time() {
        let mut overdue = Overdue::new();
        assert_eq!(
            [overdue.expired(true), overdue.expired(true)],
            [Again, Broken]
        );
    }

    #[test]
    fn a_frame_from_before_the_cable_came_back_gets_its_time() {
        let mut overdue = Overdue::new();
        for _ in 0..3 {
            assert_eq!(overdue.expired(false), NoCable);
        }
        assert_eq!(overdue.expired(true), Again);
        // Out and in again before it left.
        assert_eq!(overdue.expired(false), NoCable);
        assert_eq!(
            [overdue.expired(true), overdue.expired(true)],
            [Again, Broken]
        );
    }

    #[test]
    fn a_card_that_sends_again_starts_afresh() {
        let mut overdue = Overdue::new();
        assert_eq!(overdue.expired(true), Again);
        overdue.sent();
        assert_eq!(overdue.expired(true), Again);
    }
}
