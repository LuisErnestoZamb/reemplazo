//! Process control blocks for the userland milestone.
//!
//! The table lives in `sched.rs` and is only ever mutated inside an IF=0
//! critical section. This module contains no global state and no `unsafe`: it
//! only defines the record type and its constructors. What runs is a thread
//! (`thread.rs`); the process has what its threads share. No PCB is ever read
//! by assembly.
//!
//! # PID encoding
//!
//! A PID is one number for the place of the process in the table and for the
//! generation, which tells it from those that had the place before. So a stale
//! PID finds nothing and is refused with EINVAL (ESRCH is not in the ABI). How
//! the bits are shared out follows from the memory ([`PIDS`]), and no program
//! knows it. A place whose generations are over is never used again (fail
//! closed, never an alias); the table gets another one instead.
//
// Several fields become live only in milestone 2 (ELF loader, syscalls,
// preemption). Keep them documented in place instead of hiding them behind
// `cfg` so the blueprint's shape stays visible.
#![allow(dead_code)]

use super::slots;
use super::thread::{self, OwnedThread, Thread};
use crate::memory::{self, FRAME_SIZE};
use mmpolicy::priority::Level;
use mmpolicy::stack::Stack;
use mmpolicy::threads::{List, Standing};
use proctable::Pids;

/// Usable bytes in each thread's kernel stack, used as `TSS.RSP0` on
/// switch-in. This is the single sizing authority for the backing store,
/// initial frames and every later scheduler/loader transition.
///
/// A 4 KiB allocation was measurably overrun by the ordinary syscall path;
/// 16 KiB leaves headroom for the nested smoltcp plus 2 KiB receive-staging
/// path without introducing an unbounded per-process allocation.
pub const KERNEL_STACK_SIZE: usize = 16 * 1024;

/// Open-file table size (reserved for the syscall milestone).
pub const MAX_FDS: usize = 16;

/// Physical frames recorded for release on `exit` (reserved for the ELF
/// loader / mm milestone).
pub const MAX_FREE_FRAMES: usize = 16;

/// What a process takes at least, and gets when it is made: its block and that
/// of its first thread. Its program comes on top.
const LEAST_BYTES: u64 = (slots::BLOCK_FRAMES + thread::BLOCK_FRAMES) * FRAME_SIZE;

/// The PIDs tell apart as many processes as all the memory that this kernel can
/// use would hold, and the idle one. So the memory is over before they are, and
/// no number of processes is written anywhere: with more memory, or smaller
/// processes, the bits move, and the build stops if 32 are too few.
pub const PIDS: Pids = Pids::for_places(memory::TRACKED_BYTES / LEAST_BYTES + 1);

/// The PID of a slot and a generation that the table gave.
#[inline]
pub const fn encode_pid(slot: u32, generation: u32) -> u32 {
    PIDS.encode(slot, generation)
}

/// The slot and the generation of a PID. Any number has them: whether there is
/// such a process is for the tables to say.
#[inline]
pub const fn decode_pid(pid: u32) -> (u32, u32) {
    PIDS.decode(pid)
}

/// PCB lifecycle.
///
/// `Exited` is a tombstone, until the process is reaped or its slot is needed.
/// Slots are recycled with a generation counter to prevent stale PID references
/// from misdelivering.
/// Which of its threads can run is theirs to say.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Alive,
    Exited,
}

/// One process. Never crosses an assembly boundary, so no `repr(C)` is
/// needed.
pub struct Process {
    /// Its slot and generation ([`encode_pid`]), so that a stale reference to a
    /// recycled slot finds nothing.
    pub pid: u32,
    /// Its place in the tables, from `pid`.
    pub slot: u32,
    /// Which process of that place it is, from `pid`.
    pub generation: u32,
    pub state: State,

    /// CR3 to load on switch-in. For PID0 this is the boot page table
    /// captured in `sched::init`; user processes carry their own.
    pub cr3_phys: u64,

    /// Physical frame numbers to free on exit; `frame_count` is the used
    /// prefix. Bounded so a hostile ELF cannot grow it past the PCB.
    pub frames: [u64; MAX_FREE_FRAMES],
    pub frame_count: usize,

    /// ELF `e_entry` (0 for PID0).
    pub user_entry: u64,
    /// The stack of its first thread: each process has its own size, chosen
    /// when it was loaded.
    pub user_stack: Stack,
    /// First PT_LOAD page mapped by the loader. The coarse heap/data VMA is
    /// `user_map_base..brk_end`; page-table validation rejects sparse holes.
    pub user_map_base: u64,
    /// Program break, initialized to the loader's highest PT_LOAD page end.
    pub brk_end: u64,

    /// Negative means free. Filled in by the syscall milestone.
    pub fds: [i32; MAX_FDS],
    /// The kernel shell uses this to avoid interfering with user processes.
    pub owns_console: bool,

    /// Last syscall errno, captured before `exit_current`. Negative on error,
    /// 0 means no error yet. Used for diagnostic traces when a child exits
    /// with a non-zero code to help identify which syscall failed.
    pub last_errno: i64,

    /// Exit code from the exit syscall, if the process exited via exit(NR_EXIT).
    /// Used for diagnostic prints. 0 means no exit recorded.
    pub exit_code: i64,

    /// Its contexts, the oldest first, as many as there is memory for. A thread
    /// that ended stays until it is joined or detached.
    pub(crate) threads: List<OwnedThread>,
    /// The one that runs, or ran last.
    pub active_tid: u32,
    /// Never used again within the process.
    pub next_tid: u32,
    /// When one of them last left the processor, in `sched`'s count of turns.
    pub turn: u64,

    /// It was ended while threads of it were in the middle of an operation: no
    /// program code of it runs any more, and the last one out ends it.
    pub kill_pending: bool,
    /// With this code, which is that of whoever ended it first.
    pub end_code: Option<i64>,
    /// How urgent it is when the person does not look at it. The kernel sets it
    /// and no system call does.
    pub level: Level,
}

impl Process {
    /// Alive, and without threads yet.
    pub const fn new(pid: u32, cr3_phys: u64, user_entry: u64, user_stack: Stack) -> Self {
        let (slot, generation) = decode_pid(pid);
        Self {
            pid,
            slot,
            generation,
            state: State::Alive,
            cr3_phys,
            frames: [0; MAX_FREE_FRAMES],
            frame_count: 0,
            user_entry,
            user_stack,
            user_map_base: 0,
            brk_end: 0,
            fds: [-1; MAX_FDS],
            owns_console: false,
            last_errno: 0,
            exit_code: 0,
            threads: List::EMPTY,
            active_tid: 0,
            next_tid: 1,
            turn: 0,
            kill_pending: false,
            end_code: None,
            level: Level::Normal,
        }
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.state == State::Alive
    }

    pub(crate) fn live_threads(&self) -> impl Iterator<Item = &Thread> {
        self.threads.iter().filter(|thread| !thread.has_ended())
    }

    pub(crate) fn standings(&self) -> impl Iterator<Item = Standing> {
        self.threads.iter().map(Thread::standing)
    }

    pub(crate) fn in_operation(&self) -> bool {
        self.live_threads().any(|thread| thread.operations > 0)
    }

    /// The thread that runs, or ran last.
    pub(crate) fn active(&self) -> Option<&Thread> {
        let mut threads = self.threads.iter();
        threads.find(|thread| thread.tid == self.active_tid)
    }

    pub(crate) fn active_mut(&mut self) -> Option<&mut Thread> {
        let tid = self.active_tid;
        let mut threads = self.threads.iter_mut();
        threads.find(|thread| thread.tid == tid)
    }

    pub(crate) fn with_active<T: Default>(&mut self, f: impl FnOnce(&mut Thread) -> T) -> T {
        self.active_mut().map(f).unwrap_or_default()
    }

    /// End those of its threads for which `which` holds. Never in an interrupt
    /// handler.
    pub(crate) fn end_threads(&mut self, which: impl Fn(&Thread) -> bool) {
        while let Some(thread) = self.threads.take(&which) {
            thread.end();
        }
    }

    /// Returns the encoded PID for this process.
    pub fn encoded_pid(&self) -> u32 {
        self.pid
    }
}
