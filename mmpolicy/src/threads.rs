//! How the threads of a process end, and when one may wait for another (issue
//! #66). The kernel (`kernel/src/userland/sched.rs`, `thread.rs`) owns the
//! threads and their stacks, and asks these rules about them.
//!
//! - A thread in the middle of an operation has the disk or the network, and
//!   its stack is what releases them: it finishes first, and it is the only
//!   one that a process that ends waits for.
//! - Every other one ends where it is, whatever it waits for.
//! - The last one out ends the process.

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

    use alloc::vec::Vec;

    use super::*;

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
