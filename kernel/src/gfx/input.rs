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
