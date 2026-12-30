//! How the threads of a process end, and when one may wait for another (issue
//! #66). The kernel (`kernel/src/userland/sched.rs`, `thread.rs`) owns the
//! threads and their stacks, and asks these rules about them.
//!
//! - A thread in the middle of an operation has the disk or the network, and
//!   its stack is what releases them: it finishes first, and it is the only
//!   one that a process that ends waits for.
//! - Every other one ends where it is, whatever it waits for.
//! - The last one out ends the process.
//!
//! No process has a limit of threads: [`List`] has no size of its own. Each
//! thread is one piece of memory, asked for against the same reserve as all
//! that programs get ([`crate::budget`]).

use core::ops::{Deref, DerefMut};

/// What a [`List`] is made of: `T`, and the next one. `L` is who owns the memory
/// that the node is in: a `Box` or, in the kernel, a thread's kernel stack.
pub struct Node<T, L> {
    value: T,
    next: Option<L>,
}

impl<T, L> Node<T, L> {
    pub const fn new(value: T) -> Self {
        Self { value, next: None }
    }
}

impl<T, L> Deref for Node<T, L> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T, L> DerefMut for Node<T, L> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

/// The threads of a process, in the order in which they were made. To add one
/// needs no memory but the thread's own, so it cannot fail.
pub struct List<L> {
    first: Option<L>,
}

impl<L> List<L> {
    pub const EMPTY: Self = Self { first: None };
}

impl<T, L: DerefMut<Target = Node<T, L>>> List<L> {
    pub fn iter<'a>(&'a self) -> impl Iterator<Item = &'a T>
    where
        T: 'a,
    {
        let first = self.first.as_deref();
        core::iter::successors(first, |node| node.next.as_deref()).map(|node| &node.value)
    }

    pub fn iter_mut(&mut self) -> IterMut<'_, T, L> {
        IterMut {
            next: self.first.as_deref_mut(),
        }
    }

    /// `link` must not be in a list.
    pub fn push(&mut self, link: L) {
        let mut place = &mut self.first;
        while let Some(link) = place {
            place = &mut link.next;
        }
        *place = Some(link);
    }

    /// Take out the first one for which `which` holds.
    pub fn take(&mut self, which: impl Fn(&T) -> bool) -> Option<L> {
        let mut place = &mut self.first;
        while !which(place.as_deref()?) {
            place = &mut place.as_mut()?.next;
        }
        let mut link = place.take()?;
        *place = link.next.take();
        Some(link)
    }
}

/// See [`List::iter_mut`].
pub struct IterMut<'a, T, L> {
    next: Option<&'a mut Node<T, L>>,
}

impl<'a, T, L: DerefMut<Target = Node<T, L>>> Iterator for IterMut<'a, T, L> {
    type Item = &'a mut T;

    fn next(&mut self) -> Option<&'a mut T> {
        let node = self.next.take()?;
        self.next = node.next.as_deref_mut();
        Some(&mut node.value)
    }
}

/// What these rules look at in one thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    pub tid: u32,
    /// Operations in progress.
    pub operations: u32,
    /// It ended, and nobody has joined it.
    pub ended: bool,
    /// Only another thread of the process can end its sleep.
    pub needs_sibling: bool,
}

impl Standing {
    /// May it end where it is, when its process does?
    pub fn may_end(self) -> bool {
        self.operations == 0
    }
}

/// Does any thread but `me` still have something to run?
pub fn others_live(threads: impl IntoIterator<Item = Standing>, me: u32) -> bool {
    let mut threads = threads.into_iter();
    threads.any(|thread| thread.tid != me && !thread.ended)
}

/// Can any thread but `me` go on without `me`? If not, `me` must not sleep
/// until another one wakes it. One that sleeps for a while, or waits for a
/// device, can.
pub fn others_can_go_on(threads: impl IntoIterator<Item = Standing>, me: u32) -> bool {
    let mut threads = threads.into_iter();
    threads.any(|thread| thread.tid != me && !thread.ended && !thread.needs_sibling)
}

/// Must `asker`, before the machine goes off, wait for the process `pid` to
/// save its files? Not for itself: it would wait for its own end, which comes
/// after. Its last thread asks this when others of its threads had to finish.
pub fn waits_for_end_of(asker: u32, pid: u32, ending: bool) -> bool {
    ending && pid != asker
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::boxed::Box;
    use alloc::vec::Vec;

    use super::*;
    use crate::budget::Reserve;

    /// A thread as the kernel keeps it: its node is in memory that it owns.
    struct Owned(Box<Node<Standing, Owned>>);

    impl Deref for Owned {
        type Target = Node<Standing, Owned>;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl DerefMut for Owned {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.0
        }
    }

    /// Frames of one thread, as in the kernel.
    const FRAMES: u64 = 5;

    /// The machine's memory and one process, as `thread_create` uses them.
    struct Machine {
        free: u64,
        reserve: Reserve,
        threads: List<Owned>,
        next_tid: u32,
    }

    impl Machine {
        fn new(free: u64) -> Self {
            Self {
                free,
                reserve: Reserve::at_boot(free),
                threads: List::EMPTY,
                next_tid: 0,
            }
        }

        fn create(&mut self) -> Option<u32> {
            if !self.reserve.admits(self.free, FRAMES) {
                return None;
            }
            self.free -= FRAMES;
            let tid = self.next_tid;
            self.next_tid += 1;
            self.threads.push(Owned(Box::new(Node::new(works(tid, 0)))));
            Some(tid)
        }

        fn end(&mut self, tid: u32) {
            let thread = self.threads.take(|thread| thread.tid == tid);
            assert_eq!(thread.expect("it is there").tid, tid);
            self.free += FRAMES;
        }

        fn tids(&self) -> Vec<u32> {
            self.threads.iter().map(|thread| thread.tid).collect()
        }
    }

    /// Issue #66: what ends the threads of a process is the memory, and what the
    /// kernel keeps for itself stays.
    #[test]
    fn a_process_has_as_many_threads_as_there_is_memory_for() {
        for free in [1 << 10, 1 << 16] {
            let mut machine = Machine::new(free);
            let can = machine.reserve.available(free) / FRAMES;
            assert!(can > 100);
            for tid in 0..can {
                assert_eq!(machine.create(), Some(tid as u32));
            }
            for _ in 0..3 {
                assert_eq!(machine.create(), None, "refused, and nothing changes");
            }
            assert_eq!(machine.free, free - can * FRAMES);
            assert!(machine.free >= machine.reserve.frames());
            assert_eq!(machine.threads.iter().count() as u64, can);

            // One that ends makes room for one, and all of them for as many.
            machine.end(can as u32 / 2);
            assert_eq!(machine.create(), Some(can as u32));
            assert_eq!(machine.create(), None);
            while let Some(&tid) = machine.tids().first() {
                machine.end(tid);
            }
            assert_eq!(machine.free, free);
            for _ in 0..can {
                assert!(machine.create().is_some());
            }
        }
    }

    #[test]
    fn threads_leave_the_list_from_any_place() {
        let mut machine = Machine::new(1 << 10);
        (0..6).for_each(|_| assert!(machine.create().is_some()));
        for (tid, left) in [
            (0, &[1, 2, 3, 4, 5][..]),
            (5, &[1, 2, 3, 4]),
            (3, &[1, 2, 4]),
        ] {
            machine.end(tid);
            assert_eq!(machine.tids(), left);
        }
        assert!(machine.threads.take(|thread| thread.tid == 3).is_none());
        assert_eq!(machine.create(), Some(6), "a tid is never used twice");
        for thread in machine.threads.iter_mut() {
            thread.operations = thread.tid;
        }
        let operations = machine.threads.iter().map(|thread| thread.operations);
        assert_eq!(operations.collect::<Vec<_>>(), [1, 2, 4, 6]);
        [2, 1, 6, 4].into_iter().for_each(|tid| machine.end(tid));
        assert!(machine.tids().is_empty() && machine.threads.iter_mut().next().is_none());
    }

    const MAIN: Standing = Standing {
        tid: 0,
        operations: 0,
        ended: false,
        needs_sibling: false,
    };

    fn joins(tid: u32) -> Standing {
        Standing {
            tid,
            needs_sibling: true,
            ..MAIN
        }
    }

    fn works(tid: u32, operations: u32) -> Standing {
        Standing {
            tid,
            operations,
            ..MAIN
        }
    }

    fn ended(tid: u32) -> Standing {
        Standing {
            tid,
            ended: true,
            ..MAIN
        }
    }

    /// The process as `sched` keeps it: a thread that is in the table has a
    /// stack, and one that is taken out gives it back.
    struct Process {
        threads: Vec<Standing>,
        stacks_freed: usize,
        over: bool,
    }

    impl Process {
        fn new(threads: &[Standing]) -> Self {
            Self {
                threads: threads.to_vec(),
                stacks_freed: 0,
                over: false,
            }
        }

        fn end(&mut self, which: impl Fn(Standing) -> bool) {
            let before = self.threads.len();
            self.threads.retain(|&thread| !which(thread));
            self.stacks_freed += before - self.threads.len();
        }

        /// `sched::leave_to_siblings`, then `spawn::terminate`.
        fn exit(&mut self, me: u32) {
            self.end(|thread| thread.tid != me && thread.may_end());
            if others_live(self.threads.iter().copied(), me) {
                self.end(Standing::may_end);
            } else {
                self.end(|_| true);
                self.over = true;
            }
        }

        /// The operations of `tid` are over, and the hook sees that the process
        /// was ended.
        fn finish(&mut self, tid: u32) {
            for thread in &mut self.threads {
                if thread.tid == tid {
                    thread.operations = 0;
                }
            }
            self.exit(tid);
        }
    }

    #[test]
    fn exit_ends_every_waiting_thread() {
        // A join, a futex, and one that ended and was never joined.
        let mut process = Process::new(&[MAIN, joins(1), joins(2), ended(3)]);
        process.exit(0);
        assert!(process.over);
        assert_eq!((process.threads.len(), process.stacks_freed), (0, 4));
    }

    #[test]
    fn any_thread_may_be_the_one_that_exits() {
        for me in 0..4 {
            let mut process = Process::new(&[joins(0), joins(1), joins(2), joins(3)]);
            process.exit(me);
            assert!(process.over);
            assert_eq!(process.stacks_freed, 4);
        }
    }

    #[test]
    fn an_operation_finishes_and_then_nothing_is_left() {
        for order in [[1, 3], [3, 1]] {
            let mut process = Process::new(&[MAIN, works(1, 1), joins(2), works(3, 2)]);
            process.exit(0);
            assert!(!process.over);
            assert_eq!((process.threads.len(), process.stacks_freed), (2, 2));
            process.finish(order[0]);
            assert!(!process.over, "one still has the disk");
            process.finish(order[1]);
            assert!(process.over);
            assert_eq!((process.threads.len(), process.stacks_freed), (0, 4));
        }
    }

    #[test]
    fn nobody_sleeps_until_a_sibling_that_sleeps_until_it() {
        assert!(!others_can_go_on([MAIN], 0));
        assert!(!others_can_go_on([MAIN, joins(1), ended(2)], 0));
        // One that waits for the clock or a device wakes by itself.
        assert!(others_can_go_on([MAIN, joins(1), works(2, 1)], 0));
        assert!(others_can_go_on([MAIN, joins(1), works(2, 0)], 0));
    }

    #[test]
    fn an_ended_thread_is_not_a_reason_to_go_on() {
        assert!(!others_live([MAIN, ended(1), ended(2)], 0));
        assert!(others_live([MAIN, ended(1), joins(2)], 0));
    }

    #[test]
    fn the_last_thread_out_does_not_wait_for_itself() {
        assert!(!waits_for_end_of(7, 7, true));
        assert!(waits_for_end_of(7, 8, true));
        assert!(!waits_for_end_of(7, 8, false));
    }
}
