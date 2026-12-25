//! Fixed-capacity event union shared by real keyboard and mouse polls.

use crate::keyboard::Key;
use crate::mouse::MouseEvent;

pub const EVENT_QUEUE_CAP: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Mouse(MouseEvent),
}

/// A bounded FIFO. `push` refuses a new event when full rather than silently
/// replacing an older button/key transition that the UI has not observed.
pub struct EventQueue {
    entries: [Option<Event>; EVENT_QUEUE_CAP],
    head: usize,
    len: usize,
    dropped: u32,
}

impl EventQueue {
    pub const fn new() -> Self {
        Self {
            entries: [None; EVENT_QUEUE_CAP],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }

    pub fn push(&mut self, event: Event) -> bool {
        if self.len == EVENT_QUEUE_CAP {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        let tail = (self.head + self.len) % EVENT_QUEUE_CAP;
        self.entries[tail] = Some(event);
        self.len += 1;
        true
    }

    pub fn is_full(&self) -> bool {
        self.len == EVENT_QUEUE_CAP
    }

    /// Add a movement to the newest event, if that is a movement too. Only the
    /// caller knows that neither of them changes a button. `false`: nothing
    /// was done, because the two do not add up. A reader that keeps the
    /// pointer inside the screen after each event must end where it would have
    /// with two events, so each axis has to go on in the same direction.
    pub fn extend_motion(&mut self, more: MouseEvent) -> bool {
        let Some(newest) = self.len.checked_sub(1) else {
            return false;
        };
        let Some(Event::Mouse(last)) = &mut self.entries[(self.head + newest) % EVENT_QUEUE_CAP]
        else {
            return false;
        };
        let add = |a: i16, b: i16| {
            let same_way = (a >= 0 && b >= 0) || (a <= 0 && b <= 0);
            same_way.then(|| a.checked_add(b)).flatten()
        };
        let (Some(dx), Some(dy)) = (add(last.dx, more.dx), add(last.dy, more.dy)) else {
            return false;
        };
        (last.dx, last.dy) = (dx, dy);
        true
    }

    pub fn pop(&mut self) -> Option<Event> {
        if self.len == 0 {
            return None;
        }
        let event = self.entries[self.head].take();
        self.head = (self.head + 1) % EVENT_QUEUE_CAP;
        self.len -= 1;
        event
    }

    pub const fn dropped(&self) -> u32 {
        self.dropped
    }
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::new()
    }
}
