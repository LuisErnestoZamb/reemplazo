//! Process control blocks for the userland milestone.
//!
//! Fixed capacity, static-backed, **no heap**: the array lives in
//! `sched.rs` and is only ever mutated inside an IF=0 critical section.
//! This module deliberately contains no global state and no `unsafe` — it
//! only defines the record type and its constructors, so m-privilege's
//! frame/TSS work and the scheduler's queue work stay independent.
//!
//! The field set follows the architect's blueprint (PID, state, CR3,
//! frames to free, kernel stack, saved context, brk, fds, console
//! ownership). Two extra fields are required by the scheduler itself:
//! `quantum_left` (RR accounting) and `user_stack_top` (the stack a fresh
//! CPL3 frame is synthesized with). Neither changes the ABI — no PCB is
//! ever read by assembly.
//!
//! # PID encoding (Slice A: slot recycling with generation)
//!
//! The PID is encoded as a single u32: lower 8 bits = slot index, upper 24 bits =
//! generation counter. This matches the pattern used by handles in net.rs, ipc.rs,
//! and gfx_surface.rs. A stale PID from a previous lifetime will have a mismatching
//! generation and is refused with EINVAL (ESRCH not in ABI).
//!
//! **Generation masking:** The generation counter is masked to 24 bits at encode time.
//! The scheduler's own counter is wider and does not wrap there: past 24 bits no PID
//! matches the slot any more, so its processes stop being found (fail closed, never
//! an alias). Each reuse adds two, so that takes about 8 million spawns in one slot,
//! far more than the system expects. Slots are indexed by slot number (lower 8
//! bits of PID), with generation stored alongside for ownership validation.
//
// Several fields become live only in milestone 2 (ELF loader, syscalls,
// preemption). Keep them documented in place instead of hiding them behind
// `cfg` so the blueprint's shape stays visible.
#![allow(dead_code)]

use core::ffi::c_void;

/// Hard cap on concurrent processes. Eight 16 KiB kernel stacks = 128 KiB of
/// static RAM (plus 64 canary bytes each) — bounded deliberately for the
/// 2.9 GB DDR2 target while leaving room for nested network/syscall frames.
pub const MAX_PROCS: usize = 8;

/// 16-byte-aligned `fxsave`/`fxrstor` image, stored per PCB.
///
/// Merom is x86-64-v1 but still executes SSE/XMM (the ISA ceiling is SSSE3),
/// so x87 + XMM + MXCSR must be saved/restored on every context switch.
/// `fxsave` requires a 16-byte-aligned 512-byte destination; wrapping the
/// array in an aligned `Copy` struct makes that property part of the type and
/// survives the static `[Process; MAX_PROCS]` backing store.
#[repr(align(16))]
#[derive(Clone, Copy)]
pub struct FpuState(pub [u8; crate::idt::FXSAVE_SIZE]);

/// Usable bytes in each per-process kernel stack, used as `TSS.RSP0` on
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

/// Number of PCB slots (8 slots, slot index fits in 3 bits but we use 8 for
/// headroom and alignment with MAX_PROCS).
pub const PID_SLOT_BITS: u32 = 8;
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
/// `Unused` is a free slot (never queued); `Blocked` is skipped by the RR
/// picker without removing the entry from the queue. `Exited` is a
/// tombstone — slots are recycled with a generation counter to prevent
/// stale PID references from misdelivering.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Unused,
    Ready,
    Running,
    Blocked,
    Exited,
}

/// One process. Never crosses an assembly boundary, so no `repr(C)` is
/// needed; `saved_context` is opaque to us (its layout belongs to
/// m-privilege's `idt::Frame`).
#[derive(Clone, Copy)]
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

    /// `TSS.RSP0` written by `sched::schedule` on switch-in.
    pub kernel_stack_top: u64,

    /// Opaque pointer to the interrupt frame to restore on switch-in.
    /// Stored/returned without inspection in milestone 1 — that is what
    /// keeps us independent of m-privilege's evolving `Frame` layout.
    pub saved_context: *mut c_void,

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
    /// False when the PCB was last reset to Empty. The kernel shell
    /// uses this to avoid interfering with user processes.
    pub owns_console: bool,

    /// Last syscall errno, captured before `exit_current`. Negative on error,
    /// 0 means no error yet. Used for diagnostic traces when a child exits
    /// with a non-zero code to help identify which syscall failed.
    pub last_errno: i64,

    /// Exit code from the exit syscall, if the process exited via exit(NR_EXIT).
    /// Used for diagnostic prints. 0 means no exit recorded.
    pub exit_code: i64,

    /// PIT ticks left before RR preemption (milestone 2 only).
    pub quantum_left: u32,

    /// x87/XMM/MXCSR image, saved on switch-out and restored on switch-in.
    /// Initialized from a live `fxsave` at spawn/reset so `fxrstor` never
    /// sees an all-zero (unmasked-exception) image.
    pub fpu: FpuState,

    /// Main context's user TLS base. Spawned threads keep theirs in the TCB.
    pub fs_base: u64,
    /// Whether the bounded TCB table represents this process's contexts.
    pub threaded: bool,
    /// Currently selected process-local tid (main is tid 0).
    pub active_tid: u32,
    /// Next monotonically increasing process-local tid; never reused.
    pub next_tid: u32,

    /// Parked in a system call until this tick; 0 when it is not
    /// (`userland/turn.rs`).
    pub wake_tick: u64,
    /// Operations in progress that must end before the process may.
    pub operations: u32,
    /// It was killed in the middle of one.
    pub kill_pending: bool,
}

impl Process {
    /// Const zero-value for the static table. `-1` marks every fd free
    /// (0 would silently alias stdin).
    pub const fn empty() -> Self {
        Self {
            pid: 0,
            slot: 0,
            generation: 0,
            state: State::Unused,
            cr3_phys: 0,
            frames: [0; MAX_FREE_FRAMES],
            frame_count: 0,
            kernel_stack_top: 0,
            saved_context: core::ptr::null_mut(),
            user_entry: 0,
            user_stack_top: 0,
            user_map_base: 0,
            brk_end: 0,
            fds: [-1; MAX_FDS],
            owns_console: false,
            last_errno: 0,
            exit_code: 0,
            quantum_left: 0,
            fpu: FpuState([0; crate::idt::FXSAVE_SIZE]),
            fs_base: 0,
            threaded: false,
            active_tid: 0,
            next_tid: 1,
            wake_tick: 0,
            operations: 0,
            kill_pending: false,
        }
    }

    /// Allocate a slot as `Ready`. The scheduler owns the frame and the
    /// kernel stack; callers only supply the address of the synthesized
    /// frame via `sched::install_frame`.
    pub const fn new(
        pid: u32,
        cr3_phys: u64,
        kernel_stack_top: u64,
        user_entry: u64,
        user_stack_top: u64,
    ) -> Self {
        let slot = pid & ((1u32 << PID_SLOT_BITS) - 1);
        let generation = pid >> PID_SLOT_BITS;
        Self {
            pid,
            slot,
            generation,
            state: State::Ready,
            cr3_phys,
            frames: [0; MAX_FREE_FRAMES],
            frame_count: 0,
            kernel_stack_top,
            saved_context: core::ptr::null_mut(),
            user_entry,
            user_stack_top,
            user_map_base: 0,
            brk_end: 0,
            fds: [-1; MAX_FDS],
            owns_console: false,
            last_errno: 0,
            exit_code: 0,
            quantum_left: 0,
            fpu: FpuState([0; crate::idt::FXSAVE_SIZE]),
            fs_base: 0,
            threaded: false,
            active_tid: 0,
            next_tid: 1,
            wake_tick: 0,
            operations: 0,
            kill_pending: false,
        }
    }

    /// True if this slot holds a live process (anything but `Unused`).
    pub const fn is_allocated(&self) -> bool {
        !matches!(self.state, State::Unused)
    }

    /// Returns the encoded PID for this process.
    pub fn encoded_pid(&self) -> u32 {
        self.pid
    }
}
