//! D6 + UAL-8: preemptive ring-3 threads, TLS bases, and futex waiters.
//!
//! A process keeps its existing PCB and address space. Each runnable context
//! within that process owns a TCB with an independent user frame, kernel
//! stack, FPU image, TLS base, and process-local tid. The PIT switches only
//! saved CPL3 frames at the existing interrupt epilogue safe point; it never
//! abandons a ring-0 syscall while kernel borrows are live.
//!
//! All table access is serialized by IF=0 on the single boot CPU. Kernel
//! stacks are allocated only in syscall context. An exited stack first moves
//! to `RETIRED`, then a later thread syscall on another context deallocates
//! it: the current syscall epilogue still runs on the outgoing stack after
//! the replacement frame has been selected, so freeing it eagerly is invalid.

use core::alloc::Layout;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

use super::process::{FpuState, KERNEL_STACK_SIZE, MAX_PROCS, Process};
use super::sched;
use super::syscall::{EAGAIN, EINVAL, ENOSYS};
use super::userptr;
use crate::idt::Frame;
use crate::memory::{USER_BASE, USER_END};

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
/// A 100 ms thread quantum, independent of the containing process quantum.
const THREAD_QUANTUM_TICKS: u32 = 10;
const USER_CS: u64 = 0x1b;
const USER_SS: u64 = 0x23;
const RFLAGS_IF: u64 = 1 << 9;

const _: () = assert!(core::mem::size_of::<Frame>() <= THREAD_FRAME_SLOT_SIZE as usize);
const _: () = assert!(THREAD_FRAME_SLOT_SIZE < THREAD_KERNEL_STACK_SIZE as u64);
const _: () =
    assert!((MAX_THREADS * THREAD_KERNEL_STACK_SIZE) as u64 <= crate::heap::HEAP_BYTES / 4);

static TABLE_FULL_REPORTED: AtomicBool = AtomicBool::new(false);
static STACK_OOM_REPORTED: AtomicBool = AtomicBool::new(false);
static SELF_JOIN_REPORTED: AtomicBool = AtomicBool::new(false);
static NO_PROGRESS_REPORTED: AtomicBool = AtomicBool::new(false);

/// TCB lifecycle. `Empty` slots may be reused, but tids never are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ThreadState {
    Empty = 0,
    Ready = 1,
    Running = 2,
    FutexParked = 3,
    JoinParked = 4,
    Terminated = 5,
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

pub(crate) struct ThreadTable(pub(crate) [Tcb; MAX_THREADS]);

impl ThreadTable {
    pub(crate) const fn new() -> Self {
        Self([const { Tcb::empty() }; MAX_THREADS])
    }
}

static mut THREADS: ThreadTable = ThreadTable::new();
/// Detached allocations awaiting a syscall-context free. Every dynamic stack
/// is either in a TCB or here, so the table's 32 entries are a hard global cap.
static mut RETIRED: [u64; MAX_THREADS] = [0; MAX_THREADS];

fn table_mut() -> &'static mut ThreadTable {
    // SAFETY: every caller runs with IF=0 on the single core. No reference
    // escapes the scheduler/syscall critical section that created it.
    unsafe { &mut *core::ptr::addr_of_mut!(THREADS) }
}

fn retired_mut() -> &'static mut [u64; MAX_THREADS] {
    // SAFETY: as `table_mut`; IF=0 excludes every concurrent reader/writer.
    unsafe { &mut *core::ptr::addr_of_mut!(RETIRED) }
}

fn stack_layout() -> Result<Layout, i64> {
    Layout::from_size_align(THREAD_KERNEL_STACK_SIZE, 16).map_err(|_| EAGAIN)
}

#[inline(never)] // measured by xtask's stack gate
fn retire_stack(stack: u64) {
    if stack == 0 {
        return;
    }
    let retired = retired_mut();
    let Some(slot) = retired.iter_mut().find(|slot| **slot == 0) else {
        serial_println!("FATAL: thread: retired stack table exhausted");
        crate::halt();
    };
    *slot = stack;
}

/// Free detached stacks only from syscall context (the heap's IRQ rule).
fn collect_retired() {
    let layout = match stack_layout() {
        Ok(layout) => layout,
        Err(_) => return,
    };
    for stack in retired_mut().iter_mut() {
        let base = *stack;
        if base == 0 {
            continue;
        }
        *stack = 0;
        // SAFETY: `base` came from one successful `alloc` with this exact
        // layout, was detached exactly once, and no current TCB refers to it.
        // The current thread can never be in RETIRED while executing here.
        unsafe { alloc::alloc::dealloc(base as *mut u8, layout) };
    }
}

pub(crate) fn reset() {
    for tcb in table_mut().0.iter_mut() {
        retire_stack(tcb.kernel_stack_base);
        *tcb = Tcb::empty();
    }
}

/// Detach every stack owned by a dying process before the PCB tombstone.
/// Actual deallocation remains deferred to a non-IRQ thread syscall.
// A frame of its own: xtask's stack gate measures the chains through it.
#[inline(never)]
pub(crate) fn release_pid(pid: u32) {
    for tcb in table_mut().0.iter_mut() {
        if tcb.pid != pid || tcb.state == ThreadState::Empty {
            continue;
        }
        retire_stack(tcb.kernel_stack_base);
        *tcb = Tcb::empty();
    }
}

fn find(table: &ThreadTable, pid: u32, tid: u32) -> Option<usize> {
    table
        .0
        .iter()
        .position(|tcb| tcb.pid == pid && tcb.tid == tid && tcb.state != ThreadState::Empty)
}

fn active_index(table: &ThreadTable, process: &Process) -> Option<usize> {
    process
        .threaded
        .then(|| find(table, process.pid, process.active_tid))
        .flatten()
}

#[inline(never)] // measured by xtask's stack gate
fn free_index(table: &ThreadTable) -> Option<usize> {
    table
        .0
        .iter()
        .position(|tcb| tcb.state == ThreadState::Empty)
}

#[inline(never)] // measured by xtask's stack gate
fn ensure_main(process: &mut Process, frame: *mut Frame) -> Option<usize> {
    if let Some(index) = active_index(table_mut(), process) {
        return Some(index);
    }
    if process.threaded {
        return None;
    }
    let index = free_index(table_mut())?;
    let main = Tcb {
        pid: process.pid,
        tid: 0,
        state: ThreadState::Running,
        saved_frame: frame,
        kernel_stack_top: process.kernel_stack_top,
        fs_base: process.fs_base,
        fpu: process.fpu,
        quantum_left: THREAD_QUANTUM_TICKS,
        ..Tcb::empty()
    };
    table_mut().0[index] = main;
    process.threaded = true;
    process.active_tid = 0;
    process.next_tid = 1;
    Some(index)
}

fn rollback_unused_main(process: &mut Process, created_main: bool) {
    if !created_main {
        return;
    }
    if let Some(index) = active_index(table_mut(), process) {
        table_mut().0[index] = Tcb::empty();
    }
    process.threaded = false;
    process.active_tid = 0;
    process.next_tid = 1;
}

pub(crate) fn has_ready(process: &Process) -> bool {
    !process.threaded
        || table_mut()
            .0
            .iter()
            .any(|tcb| tcb.pid == process.pid && tcb.state == ThreadState::Ready)
}

/// Whether some thread will become ready by itself, when its futex times out.
pub(crate) fn has_timed_wait() -> bool {
    table_mut()
        .0
        .iter()
        .any(|tcb| tcb.state == ThreadState::FutexParked && tcb.deadline_ns >= 0)
}

fn has_ready_sibling(table: &ThreadTable, process: &Process) -> bool {
    table.0.iter().any(|tcb| {
        tcb.pid == process.pid && tcb.tid != process.active_tid && tcb.state == ThreadState::Ready
    })
}

pub(crate) fn save_active_frame(process: &mut Process, frame: *mut Frame) {
    if let Some(index) = active_index(table_mut(), process) {
        table_mut().0[index].saved_frame = frame;
    }
}

pub(crate) fn save_active_fpu(process: &mut Process) {
    if let Some(index) = active_index(table_mut(), process) {
        table_mut().0[index].fpu = process.fpu;
    }
}

pub(crate) fn deactivate(process: &mut Process) {
    if let Some(index) = active_index(table_mut(), process) {
        let active = &mut table_mut().0[index];
        if active.state == ThreadState::Running {
            active.state = ThreadState::Ready;
        }
    }
}

/// Select a runnable context for an incoming process and synchronize the PCB's
/// active-frame/FPU cache. No hardware register is written here.
pub(crate) fn activate(process: &mut Process) -> bool {
    if !process.threaded {
        return true;
    }
    let table = table_mut();
    let current = active_index(table, process);
    let usable = current.filter(|index| {
        matches!(
            table.0[*index].state,
            ThreadState::Ready | ThreadState::Running
        )
    });
    let Some(index) = usable.or_else(|| {
        table
            .0
            .iter()
            .position(|tcb| tcb.pid == process.pid && tcb.state == ThreadState::Ready)
    }) else {
        return false;
    };
    let active = &mut table.0[index];
    active.state = ThreadState::Running;
    // It goes on with what it had left: processes change more often than
    // threads, and a full quantum each time would starve its siblings.
    if active.quantum_left == 0 {
        active.quantum_left = THREAD_QUANTUM_TICKS;
    }
    process.active_tid = active.tid;
    process.saved_context = active.saved_context();
    process.fpu = active.fpu;
    true
}

pub(crate) fn incoming_stack(process: &Process) -> u64 {
    active_index(table_mut(), process)
        .map(|index| table_mut().0[index].kernel_stack_top)
        .unwrap_or(process.kernel_stack_top)
}

pub(crate) fn incoming_fs(process: &Process) -> u64 {
    active_index(table_mut(), process)
        .map(|index| table_mut().0[index].fs_base)
        .unwrap_or(process.fs_base)
}

/// Switch between two saved CPL3 frames in one CR3. The caller holds the
/// scheduler's IF=0 guard; the interrupt epilogue performs the actual RSP
/// change only after this Rust call has returned.
#[inline(never)] // measured by xtask's stack gate
fn switch_to_ready(
    process: &mut Process,
    frame: *mut Frame,
    outgoing: ThreadState,
) -> Option<*mut Frame> {
    let table = table_mut();
    let current = active_index(table, process);
    let next = (0..MAX_THREADS)
        .map(|offset| current.map_or(offset, |index| (index + 1 + offset) % MAX_THREADS))
        .find(|index| {
            Some(*index) != current
                && table.0[*index].pid == process.pid
                && table.0[*index].state == ThreadState::Ready
        })?;
    if let Some(index) = current {
        let active = &mut table.0[index];
        active.saved_frame = frame;
        // SAFETY: the TCB's aligned 512-byte image belongs to this bounded
        // slot; IF=0 and ring 0 make the live FPU snapshot exclusive.
        unsafe { crate::idt::fxsave(active.fpu.0.as_mut_ptr()) };
        active.state = outgoing;
        active.quantum_left = THREAD_QUANTUM_TICKS;
    }
    let (tid, next_frame, next_fpu, next_stack, next_fs) = {
        let active = &mut table.0[next];
        active.state = ThreadState::Running;
        active.quantum_left = THREAD_QUANTUM_TICKS;
        (
            active.tid,
            active.saved_frame,
            active.fpu,
            active.kernel_stack_top,
            active.fs_base,
        )
    };
    if next_frame.is_null() || next_stack == 0 {
        serial_println!("FATAL: thread: runnable context has no frame/stack");
        crate::halt();
    }
    process.active_tid = tid;
    process.saved_context = next_frame.cast::<c_void>();
    process.fpu = next_fpu;
    crate::idt::set_tss_rsp0(next_stack);
    // SAFETY: `next_fpu` was seeded by a matching fxsave and remains owned by
    // the incoming TCB/PCB; IF=0, ring 0, single core.
    unsafe { crate::idt::fxrstor(process.fpu.0.as_ptr()) };
    crate::idt::set_fs_base(next_fs);
    crate::idt::clear_gs();
    Some(next_frame)
}

pub(crate) fn yield_thread(process: &mut Process, frame: *mut Frame) -> *mut Frame {
    if !process.threaded {
        return frame;
    }
    switch_to_ready(process, frame, ThreadState::Ready).unwrap_or(frame)
}

/// PIT quantum accounting for the interrupted user context. This is called
/// only for a CPL3 frame by `pit::on_tick`'s ring-0 gate.
pub(crate) fn preempt(process: &mut Process, frame: *mut Frame) -> *mut Frame {
    if !process.threaded {
        return frame;
    }
    let Some(index) = active_index(table_mut(), process) else {
        return frame;
    };
    let quantum = {
        let active = &mut table_mut().0[index];
        if active.quantum_left > 0 {
            active.quantum_left -= 1;
        }
        active.quantum_left
    };
    if quantum != 0 {
        return frame;
    }
    switch_to_ready(process, frame, ThreadState::Ready).unwrap_or(frame)
}

/// Timeout maintenance runs on every PIT tick, including ticks whose frame is
/// ring 0. It never allocates and never switches a kernel execution context.
pub fn on_timer_tick() {
    let now = crate::clock::now_ns();
    for tcb in table_mut().0.iter_mut() {
        if tcb.state != ThreadState::FutexParked || tcb.deadline_ns < 0 || now < tcb.deadline_ns {
            continue;
        }
        tcb.state = ThreadState::Ready;
        tcb.deadline_ns = -1;
        tcb.futex_addr = 0;
        if !tcb.saved_frame.is_null() {
            // SAFETY: a parked TCB owns its saved CPL3 frame on its retained
            // kernel stack; no CPU is executing that stack on this single core.
            unsafe { (*tcb.saved_frame).rax = EAGAIN as u64 };
        }
    }
}

fn report_once(flag: &AtomicBool, message: &str) {
    if !flag.swap(true, Ordering::Relaxed) {
        serial_println!("{message}");
    }
}

fn valid_tls(base: u64) -> bool {
    base != 0 && base.is_multiple_of(16) && (USER_BASE..USER_END).contains(&base)
}

fn sys_create(entry: u64, arg: u64, stack_top: u64, tls: u64) -> i64 {
    if !(USER_BASE..USER_END).contains(&entry) || !valid_tls(tls) {
        return EINVAL;
    }
    if !stack_top.is_multiple_of(16)
        || !(USER_BASE + crate::memory::FRAME_SIZE..=USER_END).contains(&stack_top)
    {
        return EINVAL;
    }
    if let Err(errno) = userptr::validate_read(entry, 1) {
        return errno;
    }
    if let Err(errno) = userptr::validate_read(stack_top - crate::memory::FRAME_SIZE, 1) {
        return errno;
    }
    collect_retired();
    let Some(result) = sched::with_current_process(|process| {
        let had_threads = process.threaded;
        if ensure_main(process, core::ptr::null_mut()).is_none() {
            return EAGAIN;
        }
        let count = table_mut()
            .0
            .iter()
            .filter(|tcb| tcb.pid == process.pid && tcb.state != ThreadState::Empty)
            .count();
        if count >= MAX_THREADS_PER_PROC || process.next_tid == u32::MAX {
            report_once(
                &TABLE_FULL_REPORTED,
                "thread: per-process thread table exhausted",
            );
            rollback_unused_main(process, !had_threads);
            return EAGAIN;
        }
        let Some(index) = free_index(table_mut()) else {
            rollback_unused_main(process, !had_threads);
            return EAGAIN;
        };
        let layout = match stack_layout() {
            Ok(layout) => layout,
            Err(errno) => {
                rollback_unused_main(process, !had_threads);
                return errno;
            }
        };
        // SAFETY: syscall context, exact non-zero layout, result checked for
        // null before any access. The allocation is detached on every error.
        let base = unsafe { alloc::alloc::alloc(layout) };
        if base.is_null() {
            report_once(
                &STACK_OOM_REPORTED,
                "thread: kernel stack alloc failed (16 KiB)",
            );
            rollback_unused_main(process, !had_threads);
            return EAGAIN;
        }
        let top = base as u64 + THREAD_KERNEL_STACK_SIZE as u64;
        let frame = (top - THREAD_FRAME_SLOT_SIZE) as *mut Frame;
        // SAFETY: `frame` lies wholly inside the new aligned 16 KiB allocation;
        // Frame is 176 bytes and the reserved slot is 192 bytes. All fields are
        // initialized before the TCB can become runnable.
        unsafe {
            core::ptr::write_bytes(frame.cast::<u8>(), 0, core::mem::size_of::<Frame>());
            (*frame).rdi = arg;
            (*frame).rip = entry;
            (*frame).cs = USER_CS;
            (*frame).rflags = RFLAGS_IF | 0x2;
            (*frame).user_rsp = stack_top;
            (*frame).user_ss = USER_SS;
        }
        let tid = process.next_tid;
        table_mut().0[index] = Tcb {
            pid: process.pid,
            tid,
            state: ThreadState::Empty,
            saved_frame: frame,
            kernel_stack_base: base as u64,
            kernel_stack_top: top,
            fs_base: tls,
            quantum_left: THREAD_QUANTUM_TICKS,
            ..Tcb::empty()
        };
        // SAFETY: the new TCB's FPU image is aligned, writable and unavailable
        // to the scheduler until its state becomes Ready below.
        unsafe { crate::idt::fxsave(table_mut().0[index].fpu.0.as_mut_ptr()) };
        table_mut().0[index].state = ThreadState::Ready;
        process.next_tid = process.next_tid.saturating_add(1);
        i64::from(tid)
    }) else {
        return EINVAL;
    };
    result
}

fn write_join_result(code_out: u64, code: i64) -> i64 {
    if let Err(errno) = userptr::validate_write(code_out, core::mem::size_of::<i64>()) {
        return errno;
    }
    // SAFETY: validation proved all eight bytes writable in the current CR3;
    // unaligned access avoids imposing a stronger contract than the ABI.
    unsafe { core::ptr::write_unaligned(code_out as *mut i64, code) };
    0
}

fn reap_index(table: &mut ThreadTable, index: usize) {
    retire_stack(table.0[index].kernel_stack_base);
    table.0[index] = Tcb::empty();
}

fn sys_join(tid: u32, code_out: u64, frame: *mut Frame) -> (i64, *mut Frame) {
    if let Err(errno) = userptr::validate_write(code_out, core::mem::size_of::<i64>()) {
        return (errno, frame);
    }
    collect_retired();
    sched::with_current_process(|process| {
        if ensure_main(process, frame).is_none() {
            return (EAGAIN, frame);
        }
        if process.active_tid == tid {
            report_once(&SELF_JOIN_REPORTED, "thread: join(self) refused");
            return (EINVAL, frame);
        }
        let Some(target) = find(table_mut(), process.pid, tid) else {
            return (EINVAL, frame);
        };
        if table_mut().0[target].state == ThreadState::Terminated {
            let code = table_mut().0[target].exit_code;
            let result = write_join_result(code_out, code);
            if result == 0 {
                reap_index(table_mut(), target);
            }
            return (result, frame);
        }
        if !has_ready_sibling(table_mut(), process) {
            report_once(
                &NO_PROGRESS_REPORTED,
                "thread: join would park forever (no runnable sibling)",
            );
            return (EINVAL, frame);
        }
        let Some(current) = active_index(table_mut(), process) else {
            return (EINVAL, frame);
        };
        let active = &mut table_mut().0[current];
        active.join_tid = tid;
        active.join_code_out = code_out;
        active.deadline_ns = -1;
        match switch_to_ready(process, frame, ThreadState::JoinParked) {
            Some(next) => (0, next),
            None => (EINVAL, frame),
        }
    })
    .unwrap_or((EINVAL, frame))
}

fn sys_tls_set(base: u64, frame: *mut Frame) -> i64 {
    if !valid_tls(base) {
        return EINVAL;
    }
    collect_retired();
    sched::with_current_process(|process| {
        let Some(current) = ensure_main(process, frame) else {
            return EAGAIN;
        };
        table_mut().0[current].fs_base = base;
        if process.active_tid == 0 {
            process.fs_base = base;
        }
        crate::idt::set_fs_base(base);
        0
    })
    .unwrap_or(EINVAL)
}

enum WaitStep {
    Return(i64, *mut Frame),
    Idle,
}

fn sys_futex_wait(
    uaddr: u64,
    expected: u32,
    timeout_ns: u64,
    frame: *mut Frame,
) -> (i64, *mut Frame) {
    if let Err(errno) = userptr::validate_read(uaddr, core::mem::size_of::<u32>()) {
        return (errno, frame);
    }
    collect_retired();
    let now = crate::clock::now_ns();
    let timeout = timeout_ns.min(i64::MAX as u64) as i64;
    let deadline = if timeout_ns == 0 {
        -1
    } else {
        now.saturating_add(timeout)
    };
    loop {
        // SAFETY: the four bytes were validated in this CR3. The interrupt gate
        // and ring-0 preemption gate keep this mapping stable across the wait.
        let value = unsafe { core::ptr::read_volatile(uaddr as *const u32) };
        if value != expected {
            return (0, frame);
        }
        if deadline >= 0 && crate::clock::now_ns() >= deadline {
            return (EAGAIN, frame);
        }
        let step = sched::with_current_process(|process| {
            if ensure_main(process, frame).is_none() {
                return WaitStep::Return(EAGAIN, frame);
            }
            if !has_ready_sibling(table_mut(), process) {
                if deadline < 0 {
                    report_once(
                        &NO_PROGRESS_REPORTED,
                        "thread: futex wait would park forever (no sibling)",
                    );
                    return WaitStep::Return(EINVAL, frame);
                }
                return WaitStep::Idle;
            }
            let Some(current) = active_index(table_mut(), process) else {
                return WaitStep::Return(EINVAL, frame);
            };
            let active = &mut table_mut().0[current];
            active.futex_addr = uaddr;
            active.deadline_ns = deadline;
            active.join_tid = 0;
            active.join_code_out = 0;
            match switch_to_ready(process, frame, ThreadState::FutexParked) {
                Some(next) => WaitStep::Return(0, next),
                None if deadline < 0 => WaitStep::Return(EINVAL, frame),
                None => WaitStep::Idle,
            }
        });
        match step {
            Some(WaitStep::Return(result, next)) => return (result, next),
            Some(WaitStep::Idle) | None => {
                // No sibling in this process can run, but another process may
                // be ready: hand the CPU over at the syscall boundary instead
                // of holding the machine in this wait until the deadline. The
                // wait returns 0 (a spurious wake, which futex waiters must
                // tolerate because they re-check the word) and resumes at its
                // saved frame when the scheduler picks it again.
                let next = sched::yield_current(frame);
                if !core::ptr::eq(next, frame) {
                    return (0, next);
                }
                // SAFETY: no scheduler or TCB borrow is live here. This is the
                // bounded, finite-deadline fallback when nothing else can run;
                // IRQ0 advances the same monotonic clock and restores IF=0.
                unsafe { crate::power::idle_syscall() };
            }
        }
    }
}

fn sys_futex_wake(uaddr: u64, count: u32) -> i64 {
    if count == 0 {
        return EINVAL;
    }
    if let Err(errno) = userptr::validate_read(uaddr, core::mem::size_of::<u32>()) {
        return errno;
    }
    collect_retired();
    sched::with_current_process(|process| {
        let mut woken = 0i64;
        for tcb in table_mut().0.iter_mut() {
            if woken >= i64::from(count) {
                break;
            }
            if tcb.pid == process.pid
                && tcb.state == ThreadState::FutexParked
                && tcb.futex_addr == uaddr
            {
                tcb.state = ThreadState::Ready;
                tcb.deadline_ns = -1;
                tcb.futex_addr = 0;
                if !tcb.saved_frame.is_null() {
                    // SAFETY: the waiter is not executing; its retained frame
                    // remains valid until it is resumed or its process dies.
                    unsafe { (*tcb.saved_frame).rax = 0 };
                }
                woken += 1;
            }
        }
        woken
    })
    .unwrap_or(EINVAL)
}

pub(crate) enum ExitOutcome {
    Process,
    Resume(*mut Frame),
}

/// Terminate one context. `Process` asks the shared NR_EXIT path to publish
/// the process tombstone when this was its last live context.
pub(crate) fn exit_current(frame: *mut Frame, code: i64) -> ExitOutcome {
    let Some(outcome) = sched::with_current_process(|process| {
        if ensure_main(process, frame).is_none() {
            return ExitOutcome::Process;
        }
        let live = table_mut()
            .0
            .iter()
            .filter(|tcb| {
                tcb.pid == process.pid
                    && matches!(
                        tcb.state,
                        ThreadState::Ready
                            | ThreadState::Running
                            | ThreadState::FutexParked
                            | ThreadState::JoinParked
                    )
            })
            .count();
        if live <= 1 {
            return ExitOutcome::Process;
        }
        let exiting_tid = process.active_tid;
        let Some(current) = active_index(table_mut(), process) else {
            return ExitOutcome::Process;
        };
        table_mut().0[current].exit_code = code;
        table_mut().0[current].state = ThreadState::Terminated;
        table_mut().0[current].deadline_ns = -1;

        // Complete every join continuation while the shared CR3 is live. The
        // first valid waiter reaps; later waiters observe join-once as EINVAL.
        let mut target_present = true;
        for index in 0..MAX_THREADS {
            let is_waiter = {
                let tcb = &table_mut().0[index];
                tcb.pid == process.pid
                    && tcb.state == ThreadState::JoinParked
                    && tcb.join_tid == exiting_tid
            };
            if !is_waiter {
                continue;
            }
            let (code_out, saved) = {
                let waiter = &table_mut().0[index];
                (waiter.join_code_out, waiter.saved_frame)
            };
            let result = if target_present {
                let result = write_join_result(code_out, code);
                if result == 0 {
                    reap_index(table_mut(), current);
                    target_present = false;
                }
                result
            } else {
                EINVAL
            };
            table_mut().0[index].state = ThreadState::Ready;
            table_mut().0[index].join_tid = 0;
            table_mut().0[index].join_code_out = 0;
            if !saved.is_null() {
                // SAFETY: this join-parked frame is retained and not executing.
                unsafe { (*saved).rax = result as u64 };
            }
        }

        // If the exiting context was the only possible waker, refuse every
        // remaining indefinite park instead of stranding a live process with
        // no runnable context and no external wake source.
        if !has_ready_sibling(table_mut(), process) {
            for tcb in table_mut().0.iter_mut() {
                if tcb.pid == process.pid
                    && matches!(
                        tcb.state,
                        ThreadState::FutexParked | ThreadState::JoinParked
                    )
                {
                    tcb.state = ThreadState::Ready;
                    tcb.deadline_ns = -1;
                    if !tcb.saved_frame.is_null() {
                        // SAFETY: the parked frame is retained and not executing.
                        unsafe { (*tcb.saved_frame).rax = EINVAL as u64 };
                    }
                }
            }
        }
        match switch_to_ready(process, frame, ThreadState::Terminated) {
            Some(next) => ExitOutcome::Resume(next),
            None => ExitOutcome::Process,
        }
    }) else {
        return ExitOutcome::Process;
    };
    outcome
}

/// Inline dispatch: join/wait/exit can return a different saved user frame,
/// which the ordinary Option<i64> fallthrough chain cannot represent.
// A frame of its own: xtask's stack gate measures the chains through it.
#[inline(never)]
pub fn dispatch_thread(nr: u64, args: [u64; 6], frame: *mut Frame) -> (i64, *mut Frame) {
    match nr {
        NR_THREAD_CREATE => (sys_create(args[0], args[1], args[2], args[3]), frame),
        NR_THREAD_JOIN => sys_join(args[0] as u32, args[1], frame),
        NR_THREAD_EXIT => match exit_current(frame, args[0] as i64) {
            ExitOutcome::Resume(next) => (0, next),
            ExitOutcome::Process => (0, super::process_exit(frame, args[0] as i64)),
        },
        NR_TLS_SET => (sys_tls_set(args[0], frame), frame),
        NR_FUTEX_WAIT => sys_futex_wait(args[0], args[1] as u32, args[2], frame),
        NR_FUTEX_WAKE => (sys_futex_wake(args[0], args[1] as u32), frame),
        _ => (ENOSYS, frame),
    }
}
