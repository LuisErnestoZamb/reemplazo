//! Ring-3 threads: their kernel stacks, TLS bases, `join` and futexes
//! (issue #66).
//!
//! The unit that runs, sleeps and waits inside a system call is the thread.
//! Each has its own kernel stack, saved frame, FPU image and TLS base; the
//! process owns the address space and everything else. `sched` picks among the
//! threads of all processes, and nothing here switches by itself: `join` and
//! `futex_wait` sleep like any other system call (`turn::pause`).
//!
//! A process has as many threads as there is memory for. Each is one block of
//! frames, with its kernel stack and all that the kernel knows about it, asked
//! for against the reserve that bounds every program (`mmpolicy::budget`).
//!
//! Threads live in their process, so what protects them is what protects the
//! scheduler's table: interrupts off, on the one processor.

use core::ops::{Deref, DerefMut};
use core::ptr::{NonNull, addr_of_mut};
use core::sync::atomic::{AtomicBool, Ordering};

use mmpolicy::priority::{Share, Wake};
use mmpolicy::threads::{self, Node, Standing};

use super::process::{KERNEL_STACK_SIZE, Process};
use super::syscall::{EAGAIN, EINVAL, ENOSYS};
use super::{sched, turn, userptr};
use crate::idt::{FXSAVE_SIZE, Frame};
use crate::memory::{self, FRAME_SIZE, USER_BASE, USER_END};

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
/// `thread_detach(tid) -> 0` (93).
pub const NR_THREAD_DETACH: u64 = 93;

/// Reserved at the top of each kernel stack for a complete CPL3 frame.
pub(crate) const FRAME_SLOT_SIZE: u64 = 192;
const USER_CS: u64 = 0x1b;
const USER_SS: u64 = 0x23;
const RFLAGS_IF: u64 = 1 << 9;

const _: () = assert!(core::mem::size_of::<Frame>() <= FRAME_SLOT_SIZE as usize);
const _: () = assert!(FRAME_SLOT_SIZE < KERNEL_STACK_SIZE as u64);

static NO_MEMORY_REPORTED: AtomicBool = AtomicBool::new(false);
static SELF_JOIN_REPORTED: AtomicBool = AtomicBool::new(false);
static NO_PROGRESS_REPORTED: AtomicBool = AtomicBool::new(false);

const GUARD_WORDS: usize = 8;
const GUARD: u64 = 0x4b53_5441_434b_4755; // "KSTACKGU"

/// What one thread is in memory. The guard is at the low end, which an
/// overflow reaches first, and the thread at the other one.
#[repr(C, align(16))]
struct Block {
    guard: [u64; GUARD_WORDS],
    bytes: [u8; KERNEL_STACK_SIZE],
    fpu: [u8; FXSAVE_SIZE],
    thread: Node<Thread, OwnedThread>,
}

/// The frames of a [`Block`], in one piece.
pub(super) const BLOCK_FRAMES: u64 = (core::mem::size_of::<Block>() as u64).div_ceil(FRAME_SIZE);
// The last one has room left. If this fails, each thread takes a frame more.
const _: () = assert!(BLOCK_FRAMES == 5);
const _: () = assert!(core::mem::align_of::<Block>() as u64 <= FRAME_SIZE);

/// A kernel stack and the FPU image of whoever runs on it. Only raw pointers
/// reach them: the processor may be running on the stack.
pub(crate) struct Stack(NonNull<Block>);

/// A thread in its block, which goes with [`OwnedThread::end`] and not before.
/// It reads as the [`Thread`].
pub(crate) struct OwnedThread(NonNull<Block>);

impl Deref for OwnedThread {
    type Target = Node<Thread, OwnedThread>;

    fn deref(&self) -> &Self::Target {
        // SAFETY: `new` wrote this field, the block lives as long as
        // `self`, and only `self` lends this field of it. The stack and the FPU
        // image beside it are never borrowed.
        unsafe { &(*self.0.as_ptr()).thread }
    }
}

impl DerefMut for OwnedThread {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: as in `deref`.
        unsafe { &mut (*self.0.as_ptr()).thread }
    }
}

impl OwnedThread {
    /// It has no frame yet. `None` without memory.
    pub(crate) fn new(tid: u32, quantum: u32) -> Option<Self> {
        let stack = new_stack()?;
        let block = stack.0;
        let thread = Node::new(Thread::on(stack, tid, quantum));
        // SAFETY: the block that `new_stack` has just made, which nobody else
        // knows. `write` does not read what was there.
        unsafe { addr_of_mut!((*block.as_ptr()).thread).write(thread) };
        Some(Self(block))
    }

    /// The same stack for a new life, as the main thread. Nobody is on it.
    pub(crate) fn again(mut self, quantum: u32) -> Self {
        **self = Thread::on(Stack(self.0), 0, quantum);
        self
    }

    /// Give back its memory. It must not be in a list. Never in an interrupt
    /// handler.
    pub(crate) fn end(self) {
        Stack(self.0).end();
    }
}

/// The stack that the processor was still on when its owner ended. The next
/// one that is made or ends, or the next process that is reaped, frees it: by
/// then another stack runs. Interrupts are off for every access.
static mut RETIRED: Option<Stack> = None;

fn take_retired() -> Option<Stack> {
    // SAFETY: interrupts are off on the one processor and no reference to it
    // outlives this statement.
    unsafe { (*core::ptr::addr_of_mut!(RETIRED)).take() }
}

/// Free the stack of the last thread that ended on its own, unless the processor
/// is still on it. Interrupts are off.
pub(super) fn free_retired() {
    if let Some(stack) = take_retired() {
        stack.end();
    }
}

/// `None` without memory. The caller writes the thread of the block.
#[inline(never)] // a row of the stack budget gate
fn new_stack() -> Option<Stack> {
    free_retired();
    // A system call or the boot path, with interrupts off, never an interrupt
    // handler. Every frame is below 4 GiB, which all page tables map for ring 0
    // at its own address.
    let start = memory::alloc_contiguous_for_program(BLOCK_FRAMES)?;
    let block = NonNull::new(start as *mut Block)?;
    let stack = Stack(block);
    // SAFETY: new frames in one piece, as many as a block needs, that nobody
    // else knows yet; the image is aligned to 16 as the block is, and `fxsave`
    // runs in ring 0.
    unsafe {
        addr_of_mut!((*block.as_ptr()).guard).write([GUARD; GUARD_WORDS]);
        crate::idt::fxsave(stack.fpu());
    }
    Some(stack)
}

impl Stack {
    /// One past its last byte: `TSS.RSP0`.
    pub(crate) fn top(&self) -> u64 {
        // SAFETY: only the address of a field of the live block.
        let bytes = unsafe { core::ptr::addr_of!((*self.0.as_ptr()).bytes) };
        bytes as u64 + KERNEL_STACK_SIZE as u64
    }

    pub(crate) fn fpu(&self) -> *mut u8 {
        // SAFETY: only the address of a field of the live block.
        unsafe { addr_of_mut!((*self.0.as_ptr()).fpu).cast() }
    }

    /// Where a frame that enters at its top is.
    pub(crate) fn first_frame(&self) -> *mut Frame {
        (self.top() - FRAME_SLOT_SIZE) as *mut Frame
    }

    /// A software guard, not a substitute for the right size: the kernel's own
    /// mappings are 2 MiB large, so no page below can be left out.
    pub(crate) fn check_guard(&self, whose: u32) {
        for word in 0..GUARD_WORDS {
            // SAFETY: a word of the live block. Volatile: an overflow writes it
            // behind the compiler's back.
            let got =
                unsafe { core::ptr::addr_of!((*self.0.as_ptr()).guard[word]).read_volatile() };
            if got != GUARD {
                serial_println!("FATAL: sched: kernel stack canary pid={whose} word={word}");
                crate::halt();
            }
        }
    }

    /// Is the processor on it now?
    fn is_running(&self) -> bool {
        let now: u64;
        // SAFETY: reads a register.
        unsafe {
            core::arch::asm!("mov {}, rsp", out(reg) now, options(nomem, nostack, preserves_flags));
        }
        (self.top() - KERNEL_STACK_SIZE as u64..=self.top()).contains(&now)
    }

    /// Its owner ended. Never in an interrupt handler.
    #[inline(never)] // a row of the stack budget gate
    fn end(self) {
        self.check_guard(u32::MAX);
        if self.is_running() {
            let before = take_retired();
            // SAFETY: as in `take_retired`. What was there is not this stack,
            // which has one owner, so nobody runs on it.
            unsafe { *core::ptr::addr_of_mut!(RETIRED) = Some(self) };
            if let Some(before) = before {
                before.end();
            }
            return;
        }
        // `new_stack` got these frames, and `self`, their owner, is gone after
        // this. The processor is not on them, and a saved frame there belongs to
        // a thread that no longer exists.
        let start = self.0.as_ptr() as u64;
        for index in 0..BLOCK_FRAMES {
            if let Some(frame) = memory::Frame::from_phys(start + index * FRAME_SIZE) {
                memory::free(frame);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ThreadState {
    Ready,
    Running,
    /// With this code, until somebody joins or detaches it.
    Ended(i64),
}

/// One schedulable context of a process.
pub(crate) struct Thread {
    pub(crate) tid: u32,
    pub(crate) state: ThreadState,
    /// Where it goes on.
    pub(crate) frame: *mut Frame,
    pub(crate) stack: Stack,
    pub(crate) fs_base: u64,
    /// Ticks until somebody else's turn.
    pub(crate) quantum_left: u32,
    /// When it last left the processor, in `sched`'s count of turns.
    pub(crate) turn: u64,
    /// Asleep in a system call until this tick; 0 when it is not.
    pub(crate) wake_tick: u64,
    /// Operations in progress that must end before it may (`turn.rs`).
    pub(crate) operations: u32,
    /// How urgent it is, within its process.
    pub(crate) share: Share,
    /// The tick of its last `yield`.
    pub(crate) last_yield: u64,
    /// The word it sleeps on, 0 for none.
    futex: u64,
    /// Only another thread of the process can end its sleep.
    needs_sibling: bool,
    /// The thread it waits for in `join`.
    joins: Option<u32>,
    /// Nobody will join it: its place is free as soon as it ends.
    detached: bool,
}

impl Thread {
    fn on(stack: Stack, tid: u32, quantum: u32) -> Self {
        Self {
            tid,
            state: ThreadState::Ready,
            frame: core::ptr::null_mut(),
            stack,
            fs_base: 0,
            quantum_left: quantum,
            turn: 0,
            wake_tick: 0,
            operations: 0,
            share: Share::new(crate::pit::ticks()),
            last_yield: 0,
            futex: 0,
            needs_sibling: false,
            joins: None,
            detached: false,
        }
    }

    pub(crate) fn has_ended(&self) -> bool {
        matches!(self.state, ThreadState::Ended(_))
    }

    pub(crate) fn standing(&self) -> Standing {
        Standing {
            tid: self.tid,
            operations: self.operations,
            ended: self.has_ended(),
            needs_sibling: self.needs_sibling,
        }
    }

    fn exit_code(&self) -> i64 {
        match self.state {
            ThreadState::Ended(code) => code,
            _ => 0,
        }
    }

    /// End its sleep. Not 0, so that the next tick still sees that it is due.
    pub(crate) fn wake(&mut self) {
        if self.wake_tick > 1 {
            self.wake_tick = 1;
            self.share.wakes(crate::pit::ticks());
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
    sched::with_current_process(|process| {
        let tid = process.next_tid;
        // A tid is never used twice, so after four billion there is none.
        let thread = (tid != u32::MAX).then(|| OwnedThread::new(tid, sched::QUANTUM_TICKS));
        let Some(mut thread) = thread.flatten() else {
            report_once(&NO_MEMORY_REPORTED, "thread: no memory for another one");
            return EAGAIN;
        };
        let frame = thread.stack.first_frame();
        // SAFETY: the reserved slot at the top of a stack that nobody runs on,
        // larger than a frame. Every field gets a value before the thread can
        // be picked.
        unsafe {
            core::ptr::write_bytes(frame.cast::<u8>(), 0, core::mem::size_of::<Frame>());
            (*frame).rdi = arg;
            (*frame).rip = entry;
            (*frame).cs = USER_CS;
            (*frame).rflags = RFLAGS_IF | 0x2;
            (*frame).user_rsp = stack_top;
            (*frame).user_ss = USER_SS;
        }
        thread.frame = frame;
        thread.fs_base = tls;
        // Never run, so before its siblings.
        process.threads.push(thread);
        process.next_tid += 1;
        i64::from(tid)
    })
    .unwrap_or(EINVAL)
}

fn sibling_can_go_on(process: &Process, me: u32) -> bool {
    threads::others_can_go_on(process.standings(), me)
}

enum Join {
    Wait,
    Code(i64),
    Refuse,
}

#[inline(never)] // a row of the stack budget gate
fn sys_join(tid: u32, code_out: u64) -> i64 {
    loop {
        // Again after each wait: a sibling may have unmapped it.
        if let Err(errno) = userptr::validate_write(code_out, core::mem::size_of::<i64>()) {
            return errno;
        }
        let step = sched::with_current_process(|process| {
            let me = process.active_tid;
            if tid == me {
                report_once(&SELF_JOIN_REPORTED, "thread: join(self) refused");
                return Join::Refuse;
            }
            let is_target = |thread: &Thread| thread.tid == tid && !thread.detached;
            if !process.threads.iter().any(is_target) {
                return Join::Refuse;
            }
            let ended = |thread: &Thread| is_target(thread) && thread.has_ended();
            if let Some(thread) = process.threads.take(ended) {
                let code = thread.exit_code();
                thread.end();
                return Join::Code(code);
            }
            if !sibling_can_go_on(process, me) {
                report_once(
                    &NO_PROGRESS_REPORTED,
                    "thread: join would park forever (no runnable sibling)",
                );
                return Join::Refuse;
            }
            process.with_active(|thread| {
                thread.needs_sibling = true;
                thread.joins = Some(tid);
            });
            Join::Wait
        });
        match step {
            Some(Join::Code(code)) => {
                // SAFETY: validated above in this address space, with nobody
                // else run since. Unaligned: the ABI asks for no alignment.
                unsafe { core::ptr::write_unaligned(code_out as *mut i64, code) };
                return 0;
            }
            Some(Join::Wait) => {
                turn::pause(u64::MAX, Wake::Event);
                sched::with_current_thread(|thread| {
                    thread.needs_sibling = false;
                    thread.joins = None;
                });
            }
            Some(Join::Refuse) | None => return EINVAL,
        }
    }
}

/// Nobody will join `tid`: its place is free once it ends, or now if it has.
/// Again on one that still runs it changes nothing and is 0, and once the
/// thread is gone it is `EINVAL`. Tids are never used twice, so that is how the
/// program learns that a user stack, which is its own memory, is free.
fn sys_detach(tid: u32) -> i64 {
    sched::with_current_process(|process| {
        let joins = |thread: &Thread| thread.joins == Some(tid);
        if process.threads.iter().any(joins) {
            return EINVAL;
        }
        let mut threads = process.threads.iter_mut();
        let Some(thread) = threads.find(|thread| thread.tid == tid) else {
            return EINVAL;
        };
        thread.detached = true;
        process.end_threads(|thread| thread.tid == tid && thread.has_ended());
        0
    })
    .unwrap_or(EINVAL)
}

fn sys_tls_set(base: u64) -> i64 {
    if !valid_tls(base) {
        return EINVAL;
    }
    sched::with_current_thread(|thread| thread.fs_base = base);
    crate::idt::set_fs_base(base);
    0
}

fn sys_futex_wait(uaddr: u64, expected: u32, timeout_ns: u64) -> i64 {
    if let Err(errno) = userptr::validate_read(uaddr, core::mem::size_of::<u32>()) {
        return errno;
    }
    // SAFETY: validated just now, and nobody else runs in between.
    if unsafe { core::ptr::read_volatile(uaddr as *const u32) } != expected {
        return 0;
    }
    let deadline = (timeout_ns != 0).then(|| {
        let timeout = timeout_ns.min(i64::MAX as u64) as i64;
        crate::clock::now_ns().saturating_add(timeout)
    });
    sched::with_current_thread(|thread| thread.futex = uaddr);
    let result = futex_sleep(deadline);
    sched::with_current_thread(|thread| {
        thread.futex = 0;
        thread.needs_sibling = false;
    });
    result
}

/// Until [`sys_futex_wake`] clears this thread's word, or `deadline`.
#[inline(never)] // a row of the stack budget gate
fn futex_sleep(deadline: Option<i64>) -> i64 {
    const TICK_NS: i64 = 1_000_000_000 / crate::pit::HZ as i64;
    while sched::with_current_thread(|thread| thread.futex != 0) {
        let until = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_sub(crate::clock::now_ns());
                if left <= 0 {
                    return EAGAIN;
                }
                crate::pit::ticks().saturating_add(left as u64 / TICK_NS as u64 + 1)
            }
            None => {
                let can = |process: &mut Process| sibling_can_go_on(process, process.active_tid);
                if !sched::with_current_process(can).unwrap_or(false) {
                    report_once(
                        &NO_PROGRESS_REPORTED,
                        "thread: futex wait would park forever (no sibling)",
                    );
                    return EINVAL;
                }
                sched::with_current_thread(|thread| thread.needs_sibling = true);
                u64::MAX
            }
        };
        turn::pause(until, Wake::Event);
    }
    0
}

fn sys_futex_wake(uaddr: u64, count: u32) -> i64 {
    if count == 0 {
        return EINVAL;
    }
    if let Err(errno) = userptr::validate_read(uaddr, core::mem::size_of::<u32>()) {
        return errno;
    }
    sched::with_current_process(|process| {
        let waiting = process.threads.iter_mut();
        let mut woken = 0;
        for thread in waiting
            .filter(|thread| thread.futex == uaddr)
            .take(count as usize)
        {
            thread.futex = 0;
            thread.needs_sibling = false;
            thread.wake();
            woken += 1;
        }
        woken
    })
    .unwrap_or(EINVAL)
}

/// End the current thread. The last one ends the process, like `exit`.
fn sys_exit(frame: *mut Frame, code: i64) -> *mut Frame {
    let others = sched::with_current_process(|process| {
        let me = process.active_tid;
        if !threads::others_live(process.standings(), me) {
            return false;
        }
        let detached = process.with_active(|thread| {
            thread.state = ThreadState::Ended(code);
            thread.detached
        });
        if detached {
            // The processor is still on its kernel stack, which `Stack::end`
            // keeps until another one runs.
            process.end_threads(|thread| thread.tid == me);
        }
        // One of them may wait for this one, or have lost who could wake it.
        // Until it has looked, it may go on: another must not give up because
        // of it. If it sleeps again it says so again.
        for thread in process.threads.iter_mut() {
            if core::mem::take(&mut thread.needs_sibling) {
                thread.wake();
            }
        }
        true
    });
    if others == Some(true) {
        sched::schedule(frame)
    } else {
        super::process_exit(frame, code)
    }
}

// A frame of its own: xtask's stack gate measures the chains through it.
#[inline(never)]
pub fn dispatch_thread(nr: u64, args: [u64; 6], frame: *mut Frame) -> (i64, *mut Frame) {
    let ret = match nr {
        NR_THREAD_CREATE => sys_create(args[0], args[1], args[2], args[3]),
        NR_THREAD_JOIN => sys_join(args[0] as u32, args[1]),
        NR_THREAD_EXIT => return (0, sys_exit(frame, args[0] as i64)),
        NR_TLS_SET => sys_tls_set(args[0]),
        NR_FUTEX_WAIT => sys_futex_wait(args[0], args[1] as u32, args[2]),
        NR_FUTEX_WAKE => sys_futex_wake(args[0], args[1] as u32),
        NR_THREAD_DETACH => sys_detach(args[0] as u32),
        _ => ENOSYS,
    };
    (ret, frame)
}
