//! Which process has which of the kernel's plain sockets
//! (`kernel/src/userland/net.rs`), and the handles that programs name them by.
//!
//! Connecting waits for the peer, and the other threads of the process run
//! meanwhile (issue #66). So an entry is taken before the wait, it has no handle
//! until the wait is over, and each handle is good for one life of its entry: a
//! thread cannot get the entry that another one is connecting, nor reach, with
//! a handle that another one has closed, whatever came after.
//!
//! The kernel calls this with interrupts off on its one processor, so no method
//! is interrupted by another.

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};

/// Sockets are tagged so a console fd, a volume fd or a random integer can
/// never alias a network handle.
pub const TAG: u64 = 0x8000_0000;

const FREE: u8 = 0;
/// Its process waits for the peer, and has no handle yet.
const CONNECTING: u8 = 1;
const OPEN: u8 = 2;

struct Entry {
    state: AtomicU8,
    /// Whose it is, unless it is [`FREE`].
    pid: AtomicU32,
    /// Changes whenever this entry is given back.
    generation: AtomicU32,
}

/// Why [`Sockets::claim`] gave none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The kernel itself uses none of them.
    Kernel,
    /// The process has all of them open.
    HasAll,
    /// Every one has an owner now.
    Busy,
}

/// Entry `i` is about socket `i` of the pool.
pub struct Sockets<const N: usize>([Entry; N]);

impl<const N: usize> Default for Sockets<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Sockets<N> {
    pub const fn new() -> Self {
        Self(
            [const {
                Entry {
                    state: AtomicU8::new(FREE),
                    pid: AtomicU32::new(u32::MAX),
                    generation: AtomicU32::new(0),
                }
            }; N],
        )
    }

    /// Take a free entry for `pid`. [`Self::retire`] gives it back, also after a
    /// failed connect.
    pub fn claim(&self, pid: u32) -> Result<usize, Refused> {
        if pid == 0 {
            return Err(Refused::Kernel);
        }
        let open =
            |entry: &&Entry| entry.state.load(Relaxed) == OPEN && entry.pid.load(Relaxed) == pid;
        if self.0.iter().filter(open).count() == N {
            return Err(Refused::HasAll);
        }
        let mut entries = self.0.iter();
        let index = entries
            .position(|entry| entry.state.load(Relaxed) == FREE)
            .ok_or(Refused::Busy)?;
        self.0[index].pid.store(pid, Relaxed);
        self.0[index].state.store(CONNECTING, Relaxed);
        Ok(index)
    }

    /// The peer answered: from now on the handle that this returns is good.
    pub fn open(&self, index: usize) -> i64 {
        self.0[index].state.store(OPEN, Relaxed);
        self.handle(index)
    }

    /// Give the entry back. No handle to it is valid after this.
    pub fn retire(&self, index: usize) {
        self.0[index].state.store(FREE, Relaxed);
        self.0[index].generation.fetch_add(1, Relaxed);
    }

    pub fn generation(&self, index: usize) -> u32 {
        self.0[index].generation.load(Relaxed)
    }

    /// The index is in the low bits, and the upper 32 have the generation, so a
    /// closed numeric handle cannot name its replacement.
    pub fn handle(&self, index: usize) -> i64 {
        (TAG | (u64::from(self.generation(index)) << 32) | index as u64) as i64
    }

    /// The entry that `handle` names, if it is open and belongs to `pid`.
    pub fn find(&self, handle: i64, pid: u32) -> Option<usize> {
        let handle = handle as u64;
        if handle & TAG == 0 {
            return None;
        }
        let index = (handle & (TAG - 1)) as usize;
        let entry = self.0.get(index)?;
        let good = entry.state.load(Relaxed) == OPEN
            && entry.pid.load(Relaxed) == pid
            && entry.generation.load(Relaxed) == (handle >> 32) as u32;
        good.then_some(index)
    }

    /// Does `pid` have entry `index`, connected or not?
    pub fn belongs_to(&self, index: usize, pid: u32) -> bool {
        self.0[index].state.load(Relaxed) != FREE && self.0[index].pid.load(Relaxed) == pid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u32 = 0x101;
    const OTHER: u32 = 0x102;

    #[test]
    fn two_threads_that_connect_at_once_get_different_sockets() {
        let sockets = Sockets::<4>::new();
        // Both claim before either of them has its answer.
        let first = sockets.claim(ME).unwrap();
        let second = sockets.claim(ME).unwrap();
        assert_ne!(first, second);
        // They end in the other order.
        let two = sockets.open(second);
        let one = sockets.open(first);
        assert_eq!(sockets.find(one, ME), Some(first));
        assert_eq!(sockets.find(two, ME), Some(second));
    }

    #[test]
    fn nobody_reaches_a_socket_before_it_is_connected() {
        let sockets = Sockets::<1>::new();
        let index = sockets.claim(ME).unwrap();
        // A sibling can guess the number, but not use it.
        let guess = sockets.handle(index);
        assert_eq!(sockets.find(guess, ME), None);
        assert_eq!(sockets.claim(ME), Err(Refused::Busy));
        assert_eq!(sockets.open(index), guess);
        assert_eq!(sockets.find(guess, ME), Some(index));
    }

    #[test]
    fn a_handle_that_a_sibling_closed_does_not_name_what_came_after() {
        let sockets = Sockets::<1>::new();
        let index = sockets.claim(ME).unwrap();
        let old = sockets.open(index);
        sockets.retire(index);
        assert_eq!(sockets.find(old, ME), None);
        // The same entry again, for the same process.
        assert_eq!(sockets.claim(ME), Ok(index));
        let new = sockets.open(index);
        assert_ne!(old, new);
        assert_eq!(sockets.find(old, ME), None);
        assert_eq!(sockets.find(new, ME), Some(index));
    }

    #[test]
    fn a_failed_connect_leaves_the_others_alone() {
        let sockets = Sockets::<2>::new();
        let kept = sockets.claim(ME).unwrap();
        let failed = sockets.claim(ME).unwrap();
        let handle = sockets.open(kept);
        sockets.retire(failed);
        assert_eq!(sockets.find(handle, ME), Some(kept));
        assert_eq!(sockets.claim(OTHER), Ok(failed));
    }

    #[test]
    fn the_end_of_a_process_finds_all_of_its_sockets_and_no_other() {
        let sockets = Sockets::<4>::new();
        let open = sockets.claim(ME).unwrap();
        sockets.open(open);
        let other = sockets.claim(OTHER).unwrap();
        let handle = sockets.open(other);
        let connecting = sockets.claim(ME).unwrap();
        for index in 0..4 {
            let mine = index == open || index == connecting;
            assert_eq!(sockets.belongs_to(index, ME), mine);
            if mine {
                sockets.retire(index);
            }
        }
        assert_eq!(sockets.find(handle, OTHER), Some(other));
        assert!((0..4).all(|index| !sockets.belongs_to(index, ME)));
    }

    #[test]
    fn a_foreign_or_made_up_handle_is_refused() {
        let sockets = Sockets::<2>::new();
        let index = sockets.claim(ME).unwrap();
        let handle = sockets.open(index);
        assert_eq!(sockets.find(handle, OTHER), None);
        for made_up in [0, 1, -1, TAG as i64 | 2, handle | 1 << 32] {
            assert_eq!(sockets.find(made_up, ME), None);
        }
        assert_eq!(sockets.claim(0), Err(Refused::Kernel));
    }

    #[test]
    fn a_process_with_all_of_them_is_told_so() {
        let sockets = Sockets::<2>::new();
        for _ in 0..2 {
            let index = sockets.claim(ME).unwrap();
            sockets.open(index);
        }
        assert_eq!(sockets.claim(ME), Err(Refused::HasAll));
        assert_eq!(sockets.claim(OTHER), Err(Refused::Busy));
    }
}
