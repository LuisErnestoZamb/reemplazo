//! Process control blocks for the userland milestone.
//!
//! The table lives in `sched.rs` and is only ever mutated inside an IF=0
//! critical section. This module contains no global state and no `unsafe`: it
//! only defines the record type and its constructors. What runs is a thread
//! (`thread.rs`); the process has what its threads share. No PCB is ever read
//! by assembly.
//!
//! # PID encoding (Slice A: slot recycling with generation)
//!
//! The PID is encoded as a single u32: lower 8 bits = slot index, upper 24 bits =
//! generation counter. This matches the pattern used by handles in net.rs, ipc.rs,
//! and gfx_surface.rs. A stale PID from a previous lifetime will have a mismatching
//! generation and is refused with EINVAL (ESRCH not in ABI).
//!
//! **Generation masking:** The generation counter is masked to 24 bits at encode time.
//! The scheduler counts them by slot and uses no slot past 24 bits again (fail closed,
//! never an alias), which takes 16 million spawns in that slot. Slots are indexed by
//! slot number (lower 8 bits of PID), with generation stored alongside for ownership
//! validation.
//
// Several fields become live only in milestone 2 (ELF loader, syscalls,
// preemption). Keep them documented in place instead of hiding them behind
// `cfg` so the blueprint's shape stays visible.
#![allow(dead_code)]

use super::thread::{MAX_THREADS_PER_PROC, Thread};
use mmpolicy::priority::Level;
use mmpolicy::threads::Standing;

/// Hard cap on concurrent processes, the idle one included. What a process
/// needs is allocated with it (`slots.rs`), so memory is usually the limit.
pub const MAX_PROCS: usize = 64;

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

/// Bits of the slot index in a PID and in an IPC handle.
pub const PID_SLOT_BITS: u32 = 8;
const _: () = assert!(MAX_PROCS <= 1 << PID_SLOT_BITS);
const PID_GENERATION_BITS: u32 = 24;
/// Largest generation a PID can carry. A decoder that reads a generation from
/// a wider field must refuse anything above it: [`encode_pid`] would mask the
/// value into another, possibly live, PID.
pub const PID_GENERATION_MAX: u32 = (1 << PID_GENERATION_BITS) - 1;

/// Encode a PID: (slot, generation) -> u32. Slot is lower bits, generation upper.
/// The mask only keeps the generation out of the slot bits. A slot whose counter
/// is past [`PID_GENERATION_MAX`] is no longer matched by any PID.
#[inline]
pub const fn encode_pid(slot: u32, generation: u32) -> u32 {
    ((generation & PID_GENERATION_MAX) << PID_SLOT_BITS) | slot
}

/// Decode a PID: extract slot index (lower bits) and generation (upper bits).
#[inline]
pub fn decode_pid(pid: u32) -> (u32, u32) {
    let slot = pid & ((1u32 << PID_SLOT_BITS) - 1);
    let generation = pid >> PID_SLOT_BITS;
    (slot, generation)
}

/// Extract the slot index from a PID. Safe to use for indexing slot-based tables.
/// Returns None if slot is 0 (PID0's slot).
#[inline]
pub fn pid_slot(pid: u32) -> Option<usize> {
    let slot = pid & ((1u32 << PID_SLOT_BITS) - 1);
    if slot == 0 {
        None
    } else {
        Some(usize::try_from(slot).ok()?)
    }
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
    /// Encoded PID: lower 8 bits = slot index, upper 24 bits = generation.
    /// This allows slot recycling with generation checks to prevent stale
    /// references from misdelivering.
    pub pid: u32,
    /// Cached slot index (lower 8 bits of pid) for fast access.
    pub slot: u32,
    /// Generation counter (upper 24 bits of pid), bumped on each slot recycle.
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
    /// Top of the initial user stack, used when synthesizing the first
    /// CPL3 `iretq` frame.
    pub user_stack_top: u64,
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

    /// Its contexts, in no order. A thread that ended stays until it is
    /// joined or detached.
    pub(crate) threads: [Option<Thread>; MAX_THREADS_PER_PROC],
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
    pub const fn new(pid: u32, cr3_phys: u64, user_entry: u64, user_stack_top: u64) -> Self {
        let slot = pid & ((1u32 << PID_SLOT_BITS) - 1);
        let generation = pid >> PID_SLOT_BITS;
        Self {
            pid,
            slot,
            generation,
            state: State::Alive,
            cr3_phys,
            frames: [0; MAX_FREE_FRAMES],
            frame_count: 0,
            user_entry,
            user_stack_top,
            user_map_base: 0,
            brk_end: 0,
            fds: [-1; MAX_FDS],
            owns_console: false,
            last_errno: 0,
            exit_code: 0,
            threads: [const { None }; MAX_THREADS_PER_PROC],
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
        let threads = self.threads.iter().flatten();
        threads.filter(|thread| !thread.has_ended())
    }

    pub(crate) fn standings(&self) -> impl Iterator<Item = Standing> {
        self.threads.iter().flatten().map(Thread::standing)
    }

    pub(crate) fn in_operation(&self) -> bool {
        self.live_threads().any(|thread| thread.operations > 0)
    }

    /// The thread that runs, or ran last.
    pub(crate) fn active(&self) -> Option<&Thread> {
        let mut threads = self.threads.iter().flatten();
        threads.find(|thread| thread.tid == self.active_tid)
    }

    pub(crate) fn active_mut(&mut self) -> Option<&mut Thread> {
        let tid = self.active_tid;
        let mut threads = self.threads.iter_mut().flatten();
        threads.find(|thread| thread.tid == tid)
    }

    pub(crate) fn with_active<T: Default>(&mut self, f: impl FnOnce(&mut Thread) -> T) -> T {
        self.active_mut().map(f).unwrap_or_default()
    }

    /// End those of its threads for which `which` holds. Never in an interrupt
    /// handler.
    pub(crate) fn end_threads(&mut self, which: impl Fn(&Thread) -> bool) {
        for place in &mut self.threads {
            if place.as_ref().is_some_and(&which)
                && let Some(thread) = place.take()
            {
                thread.end();
            }
        }
    }

    /// Returns the encoded PID for this process.
    pub fn encoded_pid(&self) -> u32 {
        self.pid
    }
}
