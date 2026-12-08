//! D6 + UAL-8: preemptive ring-3 threads, TLS bases, and futex waiters.
//!
//! A process keeps its existing PCB and address space. Each runnable context
//! within that process owns a TCB with an independent user frame, kernel
//! stack, FPU image, TLS base, and process-local tid. The PIT switches only
//! saved CPL3 frames at the existing interrupt epilogue safe point; it never
//! abandons a ring-0 syscall while kernel borrows are live.

use core::ffi::c_void;

use super::process::{FpuState, KERNEL_STACK_SIZE, MAX_PROCS};
use crate::idt::Frame;

/// `thread_create(entry, arg, stack_top, tls) -> tid` (52).
pub const NR_THREAD_CREATE: u64 = 52;
/// `thread_join(tid, code_out) -> 0` (53).
pub const NR_THREAD_JOIN: u64 = 53;
/// `thread_exit(code) -> !` (54).
pub const NR_THREAD_EXIT: u64 = 54;
/// `tls_set(base) -> 0` (55).
pub const NR_TLS_SET: u64 = 55;
/// `futex_wait(uaddr, expected, timeout_ns) -> 0 | EAGAIN` (56).
pub const NR_FUTEX_WAIT: u64 = 56;
/// `futex_wake(uaddr, count) -> number woken` (57).
pub const NR_FUTEX_WAKE: u64 = 57;

/// Main plus three spawned contexts, matching the D6 page-budget derivation.
pub const MAX_THREADS_PER_PROC: usize = 4;
/// The global bounded TCB table has no process-independent growth path.
pub const MAX_THREADS: usize = MAX_PROCS * MAX_THREADS_PER_PROC;
/// Each spawned context receives its own checked 16 KiB kernel allocation.
pub const THREAD_KERNEL_STACK_SIZE: usize = KERNEL_STACK_SIZE;
/// Reserved at the top of each kernel stack for a complete CPL3 frame.
pub(crate) const THREAD_FRAME_SLOT_SIZE: u64 = 192;

const _: () = assert!(core::mem::size_of::<Frame>() <= THREAD_FRAME_SLOT_SIZE as usize);
const _: () = assert!(THREAD_FRAME_SLOT_SIZE < THREAD_KERNEL_STACK_SIZE as u64);
const _: () = assert!(
    (MAX_THREADS_PER_PROC * THREAD_KERNEL_STACK_SIZE) as u64 <= crate::heap::HEAP_BYTES / 4
);

/// TCB lifecycle. `Empty` slots may be reused, but tids never are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ThreadState {
    Empty = 0,
    Ready = 1,
    Running = 2,
    FutexParked = 3,
    JoinParked = 4,
    Exited = 5,
}

/// One schedulable ring-3 context. `kernel_stack_base == 0` denotes the
/// process-owned main stack, which is never handed to the heap deallocator.
#[derive(Clone, Copy)]
pub struct Tcb {
    pub pid: u32,
    pub tid: u32,
    pub state: ThreadState,
    pub exit_code: i64,
    pub saved_frame: *mut Frame,
    pub kernel_stack_base: u64,
    pub kernel_stack_top: u64,
    pub fs_base: u64,
    pub fpu: FpuState,
    pub quantum_left: u32,
    pub futex_addr: u64,
    pub deadline_ns: i64,
    pub join_tid: u32,
    pub join_code_out: u64,
}

impl Tcb {
    pub const fn empty() -> Self {
        Self {
            pid: 0,
            tid: 0,
            state: ThreadState::Empty,
            exit_code: 0,
            saved_frame: core::ptr::null_mut(),
            kernel_stack_base: 0,
            kernel_stack_top: 0,
            fs_base: 0,
            fpu: FpuState([0; crate::idt::FXSAVE_SIZE]),
            quantum_left: 0,
            futex_addr: 0,
            deadline_ns: -1,
            join_tid: 0,
            join_code_out: 0,
        }
    }

    pub fn saved_context(&self) -> *mut c_void {
        self.saved_frame.cast::<c_void>()
    }
}

/// Storage is added with the scheduler integration in the next increment.
/// Keeping the table bounded and static makes its worst-case scan explicit.
pub(crate) struct ThreadTable(pub(crate) [Tcb; MAX_THREADS]);

impl ThreadTable {
    pub(crate) const fn new() -> Self {
        Self([const { Tcb::empty() }; MAX_THREADS])
    }
}
