//! The scheduler: it picks among the threads of all processes (issue #66), by
//! the rules of `mmpolicy::priority` (issue #67): the desktop and the program
//! that the person sees first, and whoever was woken before whoever computes.
//!
//! The tick never performs the switch from inside the IRQ handler. It
//! accounts the quantum, latches [`NEED_RESCHED`] and *returns the frame to
//! resume*; `isr_common` switches `rsp` to that frame in its asm epilogue,
//! after the Rust handler has returned. That is the safe point: no nested IRQ,
//! no `sti` from an interrupt context. A thread inside a system call is only
//! switched where it asks for that (`turn.rs`).
//!
//! PCB slots are recycled when a process is fully reaped. The PID carries a
//! generation (`process.rs`), so a stale one finds nothing.
//!
//! The table is protected by interrupts being off, on the one processor: every
//! access goes through [`sched_mut`] under an [`IrqGuard`].

#![allow(dead_code)]

use crate::heap;
use crate::idt::Frame as InterruptFrame;
use crate::userland::process::{MAX_FREE_FRAMES, PIDS, Process, State, decode_pid, encode_pid};
use crate::userland::slots::Owned;
use crate::userland::syscall::mm::{self, LoaderLayout};
use crate::userland::syscall::{EAGAIN, ENOMEM};
use crate::userland::thread::{self, FRAME_SLOT_SIZE, OwnedThread, Thread, ThreadState};
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use mmpolicy::priority::{self, Choice, Claim, Level, Loan, Lock, Share, Wake};
use mmpolicy::stack::Stack;
use mmpolicy::threads;
use proctable::{FIRST_PLACES, Table};

/// How many ticks of 10 ms a thread that computes keeps the processor.
pub(super) const QUANTUM_TICKS: u32 = priority::QUANTUM;

/// Conventional flat 64-bit user selectors. **m-privilege owns the GDT** —
/// if its user selectors differ, change these two constants there or here;
/// they are used only when synthesizing a brand-new CPL3 frame.
const USER_CS: u64 = 0x1b; // flat user code selector (GDT entry 3, DPL3) — m-privilege owns the GDT
const USER_SS: u64 = 0x23;
/// The kernel's data selector (`entry.S`).
const KERNEL_SS: u64 = 0x10;
const RFLAGS_IF: u64 = 1 << 9;

/// Set by the owner once real user processes may be preempted. Off in
/// milestone 1, so [`on_tick`] only accounts ticks.
static SCHED_ACTIVE: AtomicBool = AtomicBool::new(false);
/// When true (the default), the tick never preempts PID0 (ring 0).
static PREEMPT_USER_ONLY: AtomicBool = AtomicBool::new(true);
/// Latched by [`on_tick`] when a quantum expires; consumed at the next safe
/// point via [`take_resched_frame`] so the switch is never done in the IRQ.
static NEED_RESCHED: AtomicBool = AtomicBool::new(false);
/// Number of successful context switches (proof + diagnostics).
static SWITCHES: AtomicU64 = AtomicU64::new(0);
/// PID0's original idle frame, copied out before the fault proof overwrites
/// the resume slot with `fault_proof_resume` (hito 2).
static mut SAVED_IDLE_FRAME: [u8; core::mem::size_of::<InterruptFrame>()] =
    [0; core::mem::size_of::<InterruptFrame>()];

/// Set by the boot mode a person uses, the desktop: when its
/// ring-3 process ends, the machine reboots instead of running the boot
/// proofs, whose last step halts by design. Off everywhere else, so
/// `smoke-user` and `smoke-git` keep their chains.
static REBOOT_ON_EXIT: AtomicBool = AtomicBool::new(false);

/// Make the end of the boot process's life reboot the machine.
pub(crate) fn reboot_on_exit() {
    REBOOT_ON_EXIT.store(true, Ordering::Release);
}

/// All scheduler state. PID0 is slot 0 and its thread runs after [`reset`].
struct Scheduler {
    /// By slot. It only grows in [`spawn_with_stack`], never in the tick.
    procs: Table<Owned>,
    current_pid: u32,
    /// How often a thread has left the processor.
    turns: u64,
    /// Since when the current thread has it, in `clock`'s counts.
    since: u64,
    /// The tick of the last choice for age.
    granted_at: u64,
    /// The program whose window the person sees, and the one that the desktop
    /// opened last, until any window is seen. 0: none.
    shown: u32,
    opening: u32,
}

/// A thread that can run: the slot of its process and its tid.
type Pick = (usize, u32);

impl Scheduler {
    const fn new() -> Self {
        Self {
            procs: Table::new(PIDS),
            current_pid: 0,
            turns: 0,
            since: 0,
            granted_at: 0,
            shown: 0,
            opening: 0,
        }
    }

    /// Look up a process by PID, verifying the generation matches.
    /// Returns None for unknown slot or stale generation.
    /// This is the fail-closed check: no generation match means no access.
    fn proc(&self, pid: u32) -> Option<&Process> {
        let (slot, generation) = decode_pid(pid);
        let p = self.procs.get(slot as usize)?;
        if p.generation != generation {
            return None;
        }
        Some(p)
    }

    fn proc_mut(&mut self, pid: u32) -> Option<&mut Process> {
        let (slot, generation) = decode_pid(pid);
        let p = self.procs.get_mut(slot as usize)?;
        if p.generation != generation {
            return None;
        }
        Some(p)
    }

    fn next_turn(&mut self) -> u64 {
        self.turns += 1;
        self.turns
    }

    fn alive(&self) -> impl Iterator<Item = &Process> {
        let processes = self.procs.iter().map(|owned| &**owned);
        processes.filter(|process| process.is_alive())
    }

    /// Those of all processes that are not running and have not ended.
    fn waiting(&self) -> impl Iterator<Item = &Thread> {
        let threads = self.alive().flat_map(|process| process.threads.iter());
        threads.filter(|thread| thread.state == ThreadState::Ready)
    }

    /// Its own level, or that of the desktop while the person looks at it.
    fn level(&self, process: &Process) -> Level {
        if process.pid != 0 && [self.shown, self.opening].contains(&process.pid) {
            Level::Front
        } else {
            process.level
        }
    }

    /// The threads that could go on now, without the current one.
    fn claims(&self) -> impl Iterator<Item = Claim<Pick>> {
        let now = crate::pit::ticks();
        self.alive().flat_map(move |process| {
            let level = self.level(process);
            let threads = process.threads.iter();
            threads
                .filter(move |thread| thread.state == ThreadState::Ready && thread.wake_tick <= now)
                .map(move |thread| Claim {
                    who: (process.slot as usize, thread.tid),
                    rank: thread.share.rank(level),
                    // Many threads do not give a process more turns.
                    turn: (process.turn, thread.turn),
                    waited: thread.share.waited(thread.wake_tick, now),
                })
        })
    }

    fn next_ready(&self) -> Option<Choice<Pick>> {
        priority::pick(crate::pit::ticks(), self.granted_at, self.claims())
    }

    /// The current thread's share, and the level of its process.
    fn current_share(&mut self) -> Option<(Level, &mut Share)> {
        let level = self.level(self.proc(self.current_pid)?);
        let thread = self.proc_mut(self.current_pid)?.active_mut()?;
        Some((level, &mut thread.share))
    }

    /// Charge the current thread with the time since it got the processor.
    fn account(&mut self) {
        let now = crate::clock::counter();
        let us = crate::clock::counts_to_us(now.saturating_sub(self.since));
        self.since = now;
        if let Some((_, share)) = self.current_share() {
            share.ran(us, crate::pit::ticks());
        }
    }

    /// Will a parked system call go on by itself?
    fn has_sleeper(&self) -> bool {
        self.waiting()
            .any(|thread| (1..u64::MAX).contains(&thread.wake_tick))
    }

    /// PID0.
    fn idle(&mut self) -> &mut Process {
        match self.procs.get_mut(0) {
            Some(process) => process,
            None => fatal("there is no idle process"),
        }
    }
}

/// Such a process gives its slot to the next one, also when nobody has reaped
/// it. PID0's is never given away.
fn is_over(process: &Owned) -> bool {
    !process.is_alive()
}

static mut SCHED: Scheduler = Scheduler::new();

/// IF=0 while alive; `Drop` restores the caller's IF. Crucially, when the
/// guard is created from an IRQ handler IF is already 0, so `drop` does
/// **not** `sti` — we can never accidentally re-enable interrupts there.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn lock() -> Self {
        let flags: u64;
        // SAFETY: `pushfq`/`pop` reads RFLAGS without changing it; `cli`
        // masks maskable interrupts on this single core. No `nostack` —
        // `pushfq` touches the stack. No `preserves_flags`: `cli` changes IF.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        Self { flags }
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        if self.flags & RFLAGS_IF != 0 {
            // SAFETY: IF was set when we entered, so re-enabling restores
            // exactly the caller's interrupt state.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
    }
}

// SAFETY: all callers hold an `IrqGuard` (single core, IF=0) and never keep
// the reference past the guard's lifetime. The function is private to this
// module, so the invariant is local and checkable.
fn sched_mut() -> &'static mut Scheduler {
    // SAFETY: see above — unique access under IF=0.
    unsafe { &mut *core::ptr::addr_of_mut!(SCHED) }
}

/// The stack top the loader must use for a freshly spawned PID's first
/// `RSP0`: the synthetic frame, later syscall frames and every context switch
/// share this address.
pub fn stack_top_for_pid(pid: u32) -> Option<u64> {
    let _guard = IrqGuard::lock();
    let active = sched_mut().proc(pid)?.active()?;
    Some(active.stack.top())
}

/// The page table of a live process.
pub(crate) fn cr3_for_pid(pid: u32) -> Option<u64> {
    let _guard = IrqGuard::lock();
    sched_mut().proc(pid).map(|process| process.cr3_phys)
}

/// The stack in use must not have overflowed. `schedule` looks at the one it
/// leaves, so together every stack is looked at after each interrupt on it.
pub fn check_stack_guards() {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    if let Some(process) = s.proc(s.current_pid)
        && let Some(thread) = process.active()
    {
        thread.stack.check_guard(process.pid);
    }
}

/// Read current CR3 (PID0's page table) with `mov reg, cr3`.
fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading CR3 in ring 0 is always legal; no memory/stack effect.
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Copy the loader facts needed to derive the anonymous allocation window.
/// These coarse extrema never become pointer-validation VMAs: `mm` reconstructs
/// and owns the real PT_LOAD extents plus the stack and anonymous mappings.
fn loader_layout(p: &Process) -> Option<LoaderLayout> {
    if p.pid == 0 || p.user_stack == Stack::NONE {
        return None;
    }
    Some(LoaderLayout {
        brk_base: p.user_map_base,
        brk_end: p.brk_end,
        stack_base: p.user_stack.base,
        stack_end: p.user_stack.top,
    })
}

/// The page-table root of `pid`, the end of its loaded image and the base of its
/// stack, which is what [`crate::memory::free_user_space`] needs once the process
/// is gone.
pub(super) fn address_space(pid: u32) -> Option<(u64, u64, u64)> {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    s.proc(pid)
        .map(|p| (p.cr3_phys, p.brk_end, p.user_stack.base))
}

/// Publish the destination process's allocator-owned VMA list. PID0 and any
/// malformed layout clear the validator, so a stale previous list cannot leak
/// across a context switch.
fn publish_vm(p: &Process) {
    mm::publish_process(p.pid, p.cr3_phys, loader_layout(p));
}

/// Snapshot the current process's loader facts directly from its PCB. These
/// values are allocation-window inputs only; they never describe validation
/// coverage and cannot be replaced by the console's legacy fallback.
pub(super) fn current_bounds() -> Option<LoaderLayout> {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let pid = s.current_pid;
    loader_layout(s.proc(pid)?)
}

/// Install the kernel stack of `pid`'s active thread and its page table as the
/// current hardware context. Called inside `schedule` with IF=0.
#[inline(never)] // a row of the stack budget gate
fn install_context(s: &Scheduler, pid: u32) {
    let Some(p) = s.proc(pid) else {
        return;
    };
    let Some(thread) = p.active() else {
        return;
    };
    crate::idt::set_tss_rsp0(thread.stack.top());
    // Between two threads of a process the TLB stays as it is.
    if read_cr3() != p.cr3_phys {
        // SAFETY: loading CR3 in ring 0 is always legal. The value comes from
        // a PCB captured from our own page table (or the ELF loader).
        unsafe { core::arch::asm!("mov cr3, {}", in(reg) p.cr3_phys, options(nostack)) };
    }
    publish_vm(p);
}

/// Build the first CPL3 interrupt frame at the top of a fresh process's
/// kernel stack and return its address.
///
/// # Safety
/// `frame` must point at least 24 bytes above `rflags` into writable kernel
/// stack memory. The `rip`/`cs`/`rflags` offsets come from m-privilege's
/// `idt::Frame`; its `user_rsp`/`user_ss` fields are expected to be the two
/// u64s appended right after `rflags` (their natural `iretq` order). If
/// m-privilege picks a different layout, adjust the two `+ 8` / `+ 16`
/// offsets here — this is the single coupling point, and milestone 1 never
/// calls it (its test frames are opaque).
unsafe fn build_user_frame(frame: *mut c_void, entry: u64, user_stack: u64) {
    let rip_off = core::mem::offset_of!(InterruptFrame, rip);
    let cs_off = core::mem::offset_of!(InterruptFrame, cs);
    let flags_off = core::mem::offset_of!(InterruptFrame, rflags);
    let base = frame as *mut u8;
    // SAFETY: see # Safety; all writes are 8-byte-aligned within the stack.
    unsafe {
        core::ptr::write_unaligned(base.add(rip_off) as *mut u64, entry);
        core::ptr::write_unaligned(base.add(cs_off) as *mut u64, USER_CS | 3);
        // Enter ring 3 preemptible. TSS.RSP0, CR3, the complete user frame,
        // and both user stacks are installed before this iretq, so an IRQ can
        // safely save this CPL3 context and return a peer's frame. Leaving IF
        // clear here would make D-33's CPU-bound thread proof impossible: no
        // user entry stub executes `sti`, and int 0x80 preserves this RFLAGS.
        core::ptr::write_unaligned(base.add(flags_off) as *mut u64, RFLAGS_IF | 0x2);
        core::ptr::write_unaligned(base.add(flags_off + 8) as *mut u64, user_stack);
        core::ptr::write_unaligned(base.add(flags_off + 16) as *mut u64, USER_SS | 3);
    }
}

/// Reset to a clean single-context state: PID0 running, nobody else, current
/// CR3 captured. Also used by [`prove`] to leave no residue.
/// PID0 uses encoded PID 0 (slot 0, generation 0).
fn reset() {
    let _guard = IrqGuard::lock();
    let cr3 = read_cr3();
    let s = sched_mut();
    for process in s.procs.iter_mut() {
        process.end_threads(|_| true);
    }
    s.procs.clear();
    let Some(mut thread) = OwnedThread::new(0, QUANTUM_TICKS) else {
        fatal("no memory for the first kernel stack");
    };
    thread.state = ThreadState::Running;
    let idle = Owned::new(Process::new(encode_pid(0, 0), cr3, 0, Stack::NONE));
    // The first place of a table without any.
    let place = s.procs.free_place(is_over, heap::admits_for_program);
    let (Some(idle), Some((0, 0))) = (idle, place) else {
        fatal("no memory for the idle process");
    };
    s.procs.put(0, idle);
    s.idle().threads.push(thread);
    s.current_pid = 0;
    NEED_RESCHED.store(false, Ordering::Release);

    // Restore hardware state to PID0 as well (the proof may have written
    // RSP0/CR3 of a test process).
    install_context(s, 0);
    crate::idt::clear_fs_gs();
}

/// Initialize the scheduler and run the milestone-1 self-proof, which emits
/// `SCHED_OK`. This is the single line the integrator adds to `main.rs`
/// (`crate::userland::sched::init();`) — place it after `pit::init()` so
/// ticks are safe, and before `shell::run` so PID0 is the idle context.
pub fn init() {
    reset();
    prove();
    // The proof's processes are gone: nobody waits.
    crate::latency::boot_resumed();
    // Hito 2: the PIT tick is a real preemption source from here on.
    // `pit::on_tick` still filters ring-0 frames (PREEMPT_USER_ONLY), so the
    // 30-marker boot chain is untouched until a CPL3 frame is interrupted.
    set_active(true);
}

/// Create a process that can run, with a default user stack value. See
/// [`spawn_with_stack`] for the full form.
pub fn spawn(entry: u64, cr3_phys: u64) -> Option<u32> {
    spawn_with_stack(entry, cr3_phys, Stack::NONE)
}

/// Allocate a PCB and synthesize its first frame on its own kernel stack.
/// Returns `None` when there is no memory or no PID ([`spawn_errno`]), and then
/// nothing is left of it — never panics. The caller must have prepared `cr3_phys` (the ELF-loader
/// milestone) and `user_stack`.
///
/// PCB slots are recycled when a process is fully reaped. The PID encoding
/// includes a generation counter to prevent stale references from misdelivering.
pub fn spawn_with_stack(entry: u64, cr3_phys: u64, user_stack: Stack) -> Option<u32> {
    let _guard = IrqGuard::lock();
    let s = sched_mut();

    // A free slot, or a new one at the end of the table.
    let (slot, generation) = s.procs.free_place(is_over, heap::admits_for_program)?;
    let encoded_pid = encode_pid(slot as u32, generation);
    // One that ended and nobody has reaped loses its place.
    drop(s.procs.take(slot));
    let process = Process::new(encoded_pid, cr3_phys, entry, user_stack);
    let mut process = Owned::new(process)?;
    let mut thread = OwnedThread::new(0, QUANTUM_TICKS)?;
    let frame = thread.stack.first_frame();
    // SAFETY: the slot reserved at the top of a new stack that nobody runs on;
    // it covers the complete InterruptFrame.
    unsafe { build_user_frame(frame.cast(), entry, user_stack.start) };
    thread.frame = frame;
    // Last in turn, as whoever has just run.
    thread.turn = s.next_turn();
    process.turn = thread.turn;
    process.threads.push(thread);
    // Derive the initial brk and the coarse mapping envelope from the pages
    // the ELF loader actually mapped. Synthetic scheduler-proof processes
    // have no user stack or mappings and therefore retain the fail-closed
    // zero bounds; real boot/spawn processes use the same loader walk.
    if let Some((map_base, brk_end)) = crate::memory::user_load_bounds(cr3_phys, user_stack) {
        process.user_map_base = map_base;
        process.brk_end = brk_end;
    }
    s.procs.put(slot, process);
    Some(encoded_pid)
}

/// Why [`spawn_with_stack`] has just answered `None`: `ENOMEM`, or `EAGAIN` when
/// no PID is left, which takes more processes than the memory holds or billions
/// of them one after another.
pub(super) fn spawn_errno() -> i64 {
    let _guard = IrqGuard::lock();
    if sched_mut().procs.is_used_up(is_over) {
        EAGAIN
    } else {
        ENOMEM
    }
}

/// What a process needs to enter ring 3 for the first time.
pub(super) struct Program {
    pub(super) cr3: u64,
    pub(super) entry: u64,
    pub(super) stack: Stack,
}

/// A process that starts in the kernel, at `work`, with interrupts off and
/// PID0's page table, and turns into a program with [`become_program`].
pub(crate) fn spawn_in_kernel(work: extern "C" fn() -> !) -> Option<u32> {
    let cr3 = {
        let _guard = IrqGuard::lock();
        sched_mut().idle().cr3_phys
    };
    let pid = spawn_with_stack(work as usize as u64, cr3, Stack::NONE)?;
    let _guard = IrqGuard::lock();
    start_in_kernel(sched_mut().proc_mut(pid)?, work);
    Some(pid)
}

/// Whatever the process `pid` was doing, it goes on at `work` instead, in the
/// kernel, with interrupts off and its own page table. Its other threads end.
/// `false` if it is the current one, inside an operation, or not alive.
pub(super) fn divert(pid: u32, work: extern "C" fn() -> !) -> bool {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let running = s.current_pid == pid;
    let Some(p) = s
        .proc_mut(pid)
        .filter(|p| !running && p.pid != 0 && p.is_alive() && !p.in_operation())
    else {
        return false;
    };
    let Some(thread) = p.threads.take(|_| true) else {
        return false;
    };
    p.end_threads(|_| true);
    p.threads.push(thread.again(QUANTUM_TICKS));
    p.active_tid = 0;
    p.kill_pending = true;
    start_in_kernel(p, work);
    true
}

/// The first thing `p` runs, once the scheduler picks it, is `work`.
fn start_in_kernel(p: &mut Process, work: extern "C" fn() -> !) {
    // Not the program's yet, or no longer.
    p.user_entry = 0;
    let Some(thread) = p.active_mut() else {
        fatal("a process without a thread cannot start");
    };
    let frame = thread.stack.first_frame();
    thread.frame = frame;
    // SAFETY: the slot is the top of the process's own stack, as large as a
    // frame, and nothing runs on that stack: the process is not the current
    // one, and whatever it left there is given up (`spawn_in_kernel` has just
    // made it; `divert` takes only one outside an operation, whose stack holds
    // nothing that others need). The stack pointer it starts with is below the
    // slot, which `become_program` uses again, and 8 past a multiple of 16, as
    // at the entry of any function.
    unsafe {
        core::ptr::write_bytes(frame.cast::<u8>(), 0, FRAME_SLOT_SIZE as usize);
        (*frame).rip = work as usize as u64;
        (*frame).cs = u64::from(crate::idt::CODE_SELECTOR);
        (*frame).rflags = 1 << 1; // the bit that is always set; interrupts off
        (*frame).user_rsp = frame as u64 - 8;
        (*frame).user_ss = KERNEL_SS;
    }
}

/// Enter ring 3 with what the current process, made by [`spawn_in_kernel`], has
/// loaded.
#[inline(never)] // a row of the stack budget gate
pub(super) fn become_program(program: Program) -> ! {
    let guard = IrqGuard::lock();
    let s = sched_mut();
    let pid = s.current_pid;
    let Some(p) = s.proc_mut(pid) else {
        fatal("a process that loads itself has no PCB");
    };
    p.cr3_phys = program.cr3;
    p.user_entry = program.entry;
    p.user_stack = program.stack;
    if let Some((base, end)) = crate::memory::user_load_bounds(program.cr3, program.stack) {
        p.user_map_base = base;
        p.brk_end = end;
    }
    let Some(thread) = p.active_mut() else {
        fatal("a process that loads itself has no thread");
    };
    thread.quantum_left = QUANTUM_TICKS;
    let frame: *mut c_void = thread.stack.first_frame().cast();
    let fpu = thread.stack.fpu();
    // SAFETY: the slot is above everything this process ever put on its stack
    // (`spawn_in_kernel`), and as large as a frame.
    // The program's registers start at zero.
    unsafe {
        core::ptr::write_bytes(frame.cast::<u8>(), 0, FRAME_SLOT_SIZE as usize);
        build_user_frame(frame, program.entry, program.stack.start);
    }
    install_context(s, pid);
    crate::idt::clear_fs_gs();
    core::mem::forget(guard); // `iretq` loads the program's own flags
    // SAFETY: the image was saved by `spawn_with_stack`. Then the frame just
    // built, for ring 3, as `isr_common` leaves one: 15 registers, the vector
    // and the error code, and what `iretq` takes. The page table and `RSP0` of
    // this process are loaded, and every borrow is over.
    unsafe {
        crate::idt::fxrstor(fpu);
        core::arch::asm!(
            "mov rsp, {frame}",
            "pop r15", "pop r14", "pop r13", "pop r12", "pop r11",
            "pop r10", "pop r9", "pop r8", "pop rdi", "pop rsi",
            "pop rbp", "pop rbx", "pop rdx", "pop rcx", "pop rax",
            "add rsp, 16",
            "iretq",
            frame = in(reg) frame,
            options(noreturn),
        )
    }
}

/// Publish a process tombstone. Every termination path goes through this
/// helper, so the drain of the dying process's mappings can never be skipped:
/// `mm::teardown_pid` runs first, then the tombstone is published. The
/// tombstone is what `sched::process_is_live` observes and therefore what the
/// surface registry's lazy prune keys on. The drain is unconditional and
/// idempotent, so an unmapped, unknown or out-of-range pid is safe.
#[inline(never)] // a row of the stack budget gate
fn publish_exited(s: &mut Scheduler, pid: u32) {
    // Not one of its threads runs again. The stack that this call may be on
    // stays until somebody else runs.
    if let Some(p) = s.proc_mut(pid) {
        p.end_threads(|_| true);
    }
    mm::teardown_pid(pid);
    if let Some(p) = s.proc_mut(pid) {
        p.state = State::Exited;
    }
}

/// Mark a live process `Exited`. Its slot stays as a tombstone and is skipped
/// by the picker. Returns false for an unknown, unused, or already-exited pid.
///
/// `#[inline(never)]`: the release-derived stack gate (`xtask/src/stack_budget.rs`)
/// models the `teardown-fault` and `teardown-kill` chains *through* this
/// function (`fault_hook → spawn::terminate → sched::exit → teardown_pid`,
/// likewise from the kill path) and measures each frame from the
/// disassembly. A release build that inlines this body into `terminate`
/// erases the call edge and the symbol (observed when the display
/// bring-up's entry-evidence print landed — same shape as the
/// `exit_current` pin below), which makes the gate red rather than wrong:
/// a call target it cannot see cannot be measured. This is the pin that
/// keeps the modeled edges real — both call sites are cold teardown paths,
/// so the extra call is free.
#[inline(never)]
pub fn exit(pid: u32) -> bool {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let live = s.proc(pid).is_some_and(Process::is_alive);
    if !live {
        return false;
    }
    // This is the only termination site a `Kill` target ever reaches (it
    // never traps again, so neither `exit_current` nor `on_user_fault` would
    // run for it). The helper's drain uses mm's own nested IrqGuard and
    // touches only mm state, not SCHED.
    publish_exited(s, pid);
    true
}

/// Give back everything that the kernel kept for a process that was reaped.
/// Called by spawn::reap() after the child record has been consumed. The slot
/// is free then, for a process of the next generation.
///
/// # Fail-closed behavior
/// A PID from a stale reference (wrong generation) is refused without effect.
#[inline(never)] // a row of the stack budget gate
pub fn reap_pcb(pid: u32) {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    // proc() validates the generation, so a stale PID is safely rejected
    if s.proc(pid).is_some_and(|p| p.state == State::Exited) {
        drop(s.procs.take(decode_pid(pid).0 as usize));
    }
    // All of its memory, before anybody counts what is free.
    thread::free_retired();
}

/// Replace the frame at which a process goes on, for [`prove`].
fn install_frame(pid: u32, frame: *mut InterruptFrame) -> bool {
    let _guard = IrqGuard::lock();
    let thread = sched_mut().proc_mut(pid).and_then(Process::active_mut);
    thread.map(|thread| thread.frame = frame).is_some()
}

/// Install the thread `next` as the running context and return the interrupt
/// frame `isr_common` must resume.
///
/// This is the **whole** switch body, shared by [`schedule`] and
/// [`on_user_fault`] so a fault resume can never drift from an ordinary
/// switch: `TSS.RSP0` + CR3, the incoming x87/XMM/MXCSR image, the user
/// FS/GS bases and the frame snapshot taken while the `IrqGuard` still holds
/// IF=0. Caller must hold the guard.
///
/// `None` means the target's saved frame is missing (an invariant break for
/// a ready thread); the caller decides its own fallback.
#[inline(never)] // a row of the stack budget gate
fn resume_context(s: &mut Scheduler, next: Choice<Pick>) -> Option<*mut InterruptFrame> {
    let (slot, tid) = next.who;
    let process = s.procs.get_mut(slot)?;
    let pid = process.pid;
    process.active_tid = tid;
    let user = process.user_entry != 0;
    let thread = process.active_mut()?;
    if thread.frame.is_null() {
        return None;
    }
    thread.state = ThreadState::Running;
    if next.granted {
        thread.share.grant();
        s.granted_at = crate::pit::ticks();
    }
    let (frame, fpu) = (thread.frame, thread.stack.fpu());
    // iretq does not restore FS/GS. The thread is the TLS source of truth; a
    // kernel/PID0 resume always writes zero instead.
    let fs_base = if user { thread.fs_base } else { 0 };
    s.current_pid = pid;
    s.since = crate::clock::counter();
    install_context(s, pid);
    // SAFETY: the image was seeded by `fxsave` when the stack was made, and is
    // aligned and live with it; single core, IF=0, ring 0.
    unsafe { crate::idt::fxrstor(fpu) };
    crate::idt::set_fs_base(fs_base);
    crate::idt::clear_gs();

    SWITCHES.fetch_add(1, Ordering::Relaxed);
    NEED_RESCHED.store(false, Ordering::Release);
    Some(frame)
}

/// After the current thread ended with nobody ready: one that sleeps for a
/// while, or whose system call is parked, becomes ready on a later tick, so
/// wait for it. `None` when nobody will wake by itself.
///
/// The caller holds IF=0 and no scheduler borrow it uses afterwards.
fn wait_for_timed_peer() -> Option<Choice<Pick>> {
    while sched_mut().has_sleeper() {
        // SAFETY: the current thread is dead, so this runs in its int 0x80 or
        // CPL3-fault gate with IF=0, on its kernel stack, which stays allocated
        // until another thread runs. IRQ0 never switches away from a ring-0
        // frame.
        unsafe { crate::power::idle_syscall() };
        if let Some(next) = sched_mut().next_ready() {
            return Some(next);
        }
    }
    None
}

/// The core cooperative switch. Returns the frame pointer that
/// `isr_common` must restore:
///
/// 1. save `frame` into the current thread, which can run again unless it
///    ended;
/// 2. pick the next one, which may be this one again;
/// 3. install its `TSS.RSP0` + CR3 (via [`resume_context`]);
/// 4. return its saved frame. With no other thread that can run we return
///    the original frame, i.e. the current context simply continues.
#[inline(never)] // a row of the stack budget gate
pub fn schedule(frame: *mut InterruptFrame) -> *mut InterruptFrame {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let old_pid = s.current_pid;
    let turn = s.next_turn();
    s.account();

    // Without one the process ended and even its slot is free: `dead` below.
    if let Some(p) = s.proc_mut(old_pid) {
        p.turn = turn;
        if let Some(thread) = p.active_mut() {
            thread.stack.check_guard(old_pid);
            thread.frame = frame;
            thread.turn = turn;
            thread.share.leaves(crate::pit::ticks());
            if thread.state == ThreadState::Running {
                thread.state = ThreadState::Ready;
            }
            // SAFETY: the image is 16-byte aligned and lives with the stack;
            // single core, IF=0, ring 0 (fxsave writes only that buffer and
            // reads live FPU state).
            unsafe { crate::idt::fxsave(thread.stack.fpu()) };
        }
    }

    let mut next = s.next_ready();
    let old = s.proc(old_pid).map(|p| (p.slot as usize, p.active_tid));
    crate::latency::scheduled(next.is_some_and(|next| Some(next.who) != old));
    let dead = s
        .proc(old_pid)
        .is_none_or(|p| !p.active().is_some_and(|thread| !thread.has_ended()));
    if next.is_none() && dead {
        next = wait_for_timed_peer();
    }
    let s = sched_mut();
    let Some(next) = next else {
        // Nobody else to run: resume the current context, unless it is dead.
        if dead {
            if REBOOT_ON_EXIT.load(Ordering::Acquire) {
                leave_for_idle_resume();
            }
            fatal("the last runnable process exited");
        }
        if let Some(thread) = s.proc_mut(old_pid).and_then(Process::active_mut) {
            thread.state = ThreadState::Running;
        }
        return frame;
    };

    // `resume_context` reads the destination frame while the guard still holds
    // IF=0: after it drops, a PIT tick could overwrite it.
    resume_context(s, next).unwrap_or(frame)
}

/// First-resume frame of a freshly spawned process (used by the boot
/// path to `iretq` into ring 3 for the first time).
///
/// Also installs the process as the scheduler's current context. The ELF
/// loader owns the page table but not `current_pid`, so without this the
/// first `Exit`/tick/fault would be charged to PID0 (hito 1's idle context).
pub fn first_frame(pid: u32) -> Option<*mut InterruptFrame> {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    s.current_pid = pid;
    let thread = s.proc_mut(pid)?.active_mut()?;
    if thread.frame.is_null() {
        return None;
    }
    thread.state = ThreadState::Running;
    thread.quantum_left = QUANTUM_TICKS;
    let frame = thread.frame;
    if let Some(p) = s.proc(pid) {
        // `enter_user` loads CR3 directly rather than going through
        // `install_context`, so the first syscall needs this publication too.
        publish_vm(p);
    }
    Some(frame)
}

/// Syscall entry for `Yield`: same switch, current stays runnable.
// Not a frame of its own: xtask's stack gate measures the syscall dispatcher
// calling `schedule` directly.
#[inline(always)]
pub fn yield_current(frame: *mut InterruptFrame) -> *mut InterruptFrame {
    schedule(frame)
}

/// Syscall entry for `Exit`: mark the current process dead, prove hito 2
/// (preemptive RR, `Yield`, user `#PF`) and hand control back to PID0.
///
/// The proofs run here because this is the one kernel point that is already
/// on the int 0x80 kernel stack with the staged user address space loaded:
/// no extra module or loader change is needed. The final fault proof uses a
/// real CPL3 `iretq` into an unmapped user RIP, so the #PF travels through
/// the real IDT path, and [`fault_proof_resume`] is the kernel resume point.
///
/// `#[inline(never)]`: the release-derived stack gate (`xtask/src/stack_budget.rs`)
/// models the `teardown-exit` chain *through* this function
/// (`syscall_hook → exit_current → teardown_pid`) and measures each frame from
/// the disassembly. A release build that inlines this one-call-site body into
/// `syscall_hook` erases the call edge and the symbol (observed when the spawn
/// scratch moved off the stack), which makes the gate red rather than wrong:
/// a call target it cannot see cannot be measured. This is the pin that keeps
/// the modeled edge real — the path is cold, so the extra call is free.
#[inline(never)]
pub fn exit_current(frame: *mut InterruptFrame) -> *mut InterruptFrame {
    let (pid, user_cr3, user_entry, user_stack, idle) = {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        let pid = s.current_pid;
        // The exiting process's CR3 is still the loaded one here, so the
        // helper's drain uses the live `invlpg` path before publishing the
        // tombstone and cannot leave stale translations behind.
        publish_exited(s, pid);
        // Release console ownership so the next process can claim it.
        super::console::release_pid(pid);
        let (cr3, entry, stack) = match s.proc(pid) {
            Some(p) => (p.cr3_phys, p.user_entry, p.user_stack),
            None => (0, 0, Stack::NONE),
        };
        // PID0's resume slot is reused by `enter_user` for the fault proof;
        // preserve the original frame and its rip first.
        (pid, cr3, entry, stack, idle_frame(s))
    };
    let _ = (pid, frame); // the exiting frame stays on its own kernel stack

    if REBOOT_ON_EXIT.load(Ordering::Acquire) {
        leave_for_idle_resume();
    }

    if idle.is_null() || user_cr3 == 0 || user_entry == 0 {
        fatal("exit: no idle frame or user context");
    }
    // SAFETY: `idle` is a live 176-byte frame in PID0's kernel stack and
    // SAVED_IDLE_FRAME is a private 176-byte static; no alias, IF=0.
    unsafe {
        core::ptr::copy_nonoverlapping(
            idle as *const u8,
            core::ptr::addr_of_mut!(SAVED_IDLE_FRAME) as *mut u8,
            core::mem::size_of::<InterruptFrame>(),
        )
    };

    let (a, _b, b_frame) = prove_rr(user_cr3, user_entry, user_stack);
    prove_yield(b_frame, a);
    finish_proofs();

    // A second `iretq` into CPL3 — this time at an unmapped user RIP — makes
    // the CPU raise #PF through the real IDT gate. Reusing the staged ELF's
    // CR3 needs no new module or loader path.
    let fault_pid = match spawn_with_stack(
        crate::userland::elf::USER_BASE + 0x0800_0000,
        user_cr3,
        user_stack,
    ) {
        Some(p) => p,
        None => fatal("fault proof: no PCB"),
    };
    let fault_frame = match first_frame(fault_pid) {
        Some(f) => f,
        None => fatal("fault proof: no frame"),
    };
    let Some(stack_top) = stack_top_for_pid(fault_pid) else {
        fatal("fault proof: no stack");
    };
    // SAFETY: the frame was synthesized by `spawn_with_stack`; `user_cr3`
    // and the kernel stack come from the staged ELF's own PCB. Interrupts
    // are masked by the int 0x80 gate and this call never returns.
    unsafe {
        enter_user(
            fault_frame,
            user_cr3,
            stack_top,
            fault_proof_resume as *const () as u64,
        )
    }
}

/// Round-robin proof: two synthetic CPL3 processes, `QUANTUM_TICKS` real
/// `on_tick` calls, one handoff. Returns `(first pid, second pid, second
/// frame)` for the yield proof that follows.
fn prove_rr(user_cr3: u64, user_entry: u64, user_stack: Stack) -> (u32, u32, *mut InterruptFrame) {
    let a = match spawn_with_stack(user_entry, user_cr3, user_stack) {
        Some(p) => p,
        None => fatal("rr proof: no PCB for A"),
    };
    let b = match spawn_with_stack(user_entry, user_cr3, user_stack) {
        Some(p) => p,
        None => fatal("rr proof: no PCB for B"),
    };
    let a_frame = match first_frame(a) {
        Some(f) => f,
        None => fatal("rr proof: no frame for A"),
    };
    let b_frame = match first_frame(b) {
        Some(f) => f,
        None => fatal("rr proof: no frame for B"),
    };
    {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        s.current_pid = a;
        for (pid, state) in [(a, ThreadState::Running), (b, ThreadState::Ready)] {
            if let Some(thread) = s.proc_mut(pid).and_then(Process::active_mut) {
                thread.state = state;
                thread.quantum_left = QUANTUM_TICKS;
            }
        }
    }

    let before = switch_count();
    // First tick goes through the *registered* IDT hook (mod.rs →
    // sched::on_tick), proving that indirection is live too; the remaining
    // ticks call the scheduler entry directly so the returned frame is not
    // discarded by the adapter.
    let mut got = crate::idt::call_tick_hook(a_frame);
    for _ in 1..QUANTUM_TICKS {
        got = on_tick(a_frame);
    }
    if got != b_frame || current_pid() != b {
        fatal("rr: quantum did not hand off the next process");
    }
    if switch_count().saturating_sub(before) < 1 {
        fatal("rr: no context switch");
    }
    serial_println!("SCHED_RR_OK");
    (a, b, b_frame)
}

/// Yield proof: dispatch the real `NR_YIELD` syscall through the ABI and
/// assert the scheduler really handed the CPU to the other ready process.
fn prove_yield(from_frame: *mut InterruptFrame, expected: u32) {
    let before = switch_count();
    let next = {
        // SAFETY: `from_frame` is a 192-byte synthetic frame on a PCB-owned
        // kernel stack; only the kernel touches it while IF=0 here.
        let f = unsafe { &mut *from_frame };
        f.rax = crate::userland::syscall::NR_YIELD;
        crate::userland::syscall::dispatch_resume(f)
    };
    if next == from_frame || current_pid() != expected {
        fatal("yield: no handoff to the next process");
    }
    if switch_count().saturating_sub(before) < 1 {
        fatal("yield: no context switch");
    }
    serial_println!("USER_YIELD_OK");
}

/// Retire every proof process and reinstall PID0 as the sole running
/// context (kernel CR3 + RSP0), before the fault `iretq`.
fn finish_proofs() {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    for slot in 1..s.procs.len() {
        if let Some(pid) = s.procs.get(slot).map(|process| process.pid) {
            publish_exited(s, pid);
        }
    }
    make_idle_current(s);
}

/// PID0 runs again: its page table and `RSP0` are loaded.
fn make_idle_current(s: &mut Scheduler) {
    s.current_pid = 0;
    s.idle()
        .with_active(|thread| thread.state = ThreadState::Running);
    NEED_RESCHED.store(false, Ordering::Release);
    install_context(s, 0);
    crate::idt::clear_fs_gs();
}

/// Where PID0 goes on; null when it has no such place.
fn idle_frame(s: &mut Scheduler) -> *mut c_void {
    let thread = s.idle().active();
    thread.map_or(core::ptr::null_mut(), |thread| thread.frame.cast())
}

/// Kernel resume point after the proof process takes its CPL3 #PF.
/// Rebuild PID0's original frame (saved in `exit_current`) and iretq into
/// `load::idle_resume`, which prints the final marker and halts.
extern "C" fn fault_proof_resume() -> ! {
    let frame = {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        make_idle_current(s);
        idle_frame(s)
    };
    if frame.is_null() {
        fatal("fault resume: no idle frame");
    }
    // Restore the copy captured before `enter_user` reused this slot. The
    // guard is already dropped, so nothing live sits in the frame region.
    // SAFETY: `frame` is PID0's 176-byte frame in its own kernel stack;
    // SAVED_IDLE_FRAME holds exactly that many bytes; single core, IF=0.
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(SAVED_IDLE_FRAME) as *const u8,
            frame as *mut u8,
            core::mem::size_of::<InterruptFrame>(),
        )
    };
    // SAFETY: the frame was restored from a copy of a `save_idle_frame`
    // frame; it lies inside PID0's 4 KiB kernel stack and iretq consumes it
    // exactly once (ring-0 frame: no RSP/SS pop).
    unsafe { resume_frame(frame.cast::<InterruptFrame>()) }
}

/// Make PID0 current again and run `load::idle_resume` on PID0's own stack,
/// interrupts still masked: it unmasks them itself before it waits.
///
/// `save_idle_frame`'s frame cannot be used for this: in long mode `iretq`
/// always pops RSP and SS, and that frame holds zero in both (issue #29).
fn leave_for_idle_resume() -> ! {
    let stack = {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        make_idle_current(s);
        s.idle().active().map(|thread| thread.stack.top())
    };
    let Some(stack) = stack else {
        fatal("the idle process has no stack");
    };
    // SAFETY: `stack` is the 16-byte aligned top of PID0's 16 KiB kernel
    // stack, identity-mapped in the CR3 just loaded. Nothing live is on
    // it: the boot path runs on the boot stack, and PID0's idle frame there is
    // never resumed after this. The function never returns, so the abandoned
    // stack is not used again. `call` leaves RSP as SysV wants it at entry,
    // and every scheduler borrow has ended.
    unsafe {
        core::arch::asm!(
            "cli",
            "mov rsp, {stack}",
            "xor ebp, ebp",
            "call {resume}",
            "ud2",
            stack = in(reg) stack,
            resume = in(reg) super::load::resume_address(),
            options(noreturn),
        );
    }
}

/// Switch `rsp` to `frame` and `iretq`. CR3/RSP0 are already PID0's;
/// `enter_user` documents the same 136-byte skip to reach `rip`.
///
/// # Safety
/// `frame` must be a valid ring-0 `InterruptFrame` on a kernel stack that
/// remains mapped after the CR3 load. Called once, interrupts masked.
unsafe fn resume_frame(frame: *mut InterruptFrame) -> ! {
    // SAFETY: see above; iretq consumes the caller-provided frame once.
    unsafe {
        core::arch::asm!(
            "cli",
            "mov rsp, {frame}",
            "add rsp, 136",
            "iretq",
            frame = in(reg) frame,
            options(noreturn),
        );
    }
}

/// IRQ0 hook. **Exact signature required by m-privilege**: the frame
/// returned is the one `isr_common` resumes with.
///
/// Accounts the quantum, saves the interrupted frame and latches
/// [`NEED_RESCHED`] on expiry. The actual switch is consumed at the safe
/// point below — still this function's return value, but after the mutable
/// borrow of the scheduler has been dropped, so `isr_common` performs the
/// `rsp` swap in its epilogue once the Rust IRQ handler has returned. No IRQ
/// recursion, no `sti` from the guard, PID0 exempt when
/// [`PREEMPT_USER_ONLY`] is set.
pub fn on_tick(frame: *mut InterruptFrame) -> *mut InterruptFrame {
    let next = {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        let pid = s.current_pid;
        if pid == 0 || !SCHED_ACTIVE.load(Ordering::Acquire) {
            return frame;
        }
        // `PREEMPT_USER_ONLY` is true means PID0 is untouchable (already
        // covered by `pid == 0`). Exposed so the policy can be widened
        // without touching this function.
        let _ = PREEMPT_USER_ONLY.load(Ordering::Acquire);
        charge(s);
        frame
    };
    // Safe point: `take_resched_frame` runs the real switch once the
    // scheduler borrow and the IF=0 guard are gone. The returned frame is
    // installed by the asm epilogue, not by this IRQ handler.
    take_resched_frame(next).unwrap_or(next)
}

/// The current thread had one more tick. [`take_resched_frame`] switches when
/// that was the last of its quantum, or for somebody more urgent.
fn charge(s: &mut Scheduler) {
    let Some(thread) = s.proc_mut(s.current_pid).and_then(Process::active_mut) else {
        return;
    };
    thread.quantum_left = thread.quantum_left.saturating_sub(1);
    let over = thread.quantum_left == 0;
    if over {
        thread.quantum_left = QUANTUM_TICKS;
        thread.share.quantum_over();
    }
    let current = s.current_share().map(|(level, share)| (level, *share));
    let better = current
        .is_some_and(|(level, share)| s.claims().any(|other| share.yields_to(level, other.rank)));
    if over || better {
        NEED_RESCHED.store(true, Ordering::Release);
    }
}

/// A tick inside a system call. It never switches there, but the program had
/// this time too: otherwise one that spends most of it in system calls would
/// keep the processor for many times its quantum. [`take_resched_frame`]
/// switches when the call ends.
pub(crate) fn charge_tick() {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    if s.current_pid != 0 {
        charge(s);
    }
}

/// `f` on the process `pid`, or `T::default()` when there is none.
fn with_process<T: Default>(pid: u32, f: impl FnOnce(&mut Process) -> T) -> T {
    let _guard = IrqGuard::lock();
    sched_mut().proc_mut(pid).map(f).unwrap_or_default()
}

/// `f` on the current thread, or `T::default()` when there is none.
pub(super) fn with_current_thread<T: Default>(f: impl FnOnce(&mut Thread) -> T) -> T {
    with_process(current_pid(), |p| p.with_active(f))
}

/// The current thread, as a number that no other one ever has.
pub(super) fn current_thread() -> u64 {
    let pid = current_pid();
    (u64::from(pid) << 32) | with_process(pid, |p| u64::from(p.active_tid))
}

/// What `userland/turn.rs` asks: is this a program's system call, which can be
/// parked and resumed?
pub(super) fn can_park() -> bool {
    SCHED_ACTIVE.load(Ordering::Acquire)
        && current_pid() != 0
        && with_current_thread(|thread| thread.state == ThreadState::Running)
}

/// The current thread is not to be picked before tick `tick`, and goes on
/// because of `wake`. [`awake`] ends this.
pub(super) fn sleep_until(tick: u64, wake: Wake) {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    s.account();
    if let Some(thread) = s.proc_mut(s.current_pid).and_then(Process::active_mut) {
        thread.wake_tick = tick;
        thread.share.sleeps(wake);
    }
}

pub(super) fn awake() {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    // It may have slept without anybody else to run.
    s.since = crate::clock::counter();
    if let Some(thread) = s.proc_mut(s.current_pid).and_then(Process::active_mut) {
        thread.wake_tick = 0;
    }
}

/// How many threads could run now, besides the current one.
#[cfg(feature = "lane-account")]
pub(super) fn ready_threads() -> usize {
    let _guard = IrqGuard::lock();
    sched_mut().claims().count()
}

/// How urgent the current thread is now, with what it was lent.
pub(super) fn current_level() -> Option<Level> {
    let _guard = IrqGuard::lock();
    let share = sched_mut().current_share();
    share.map(|(level, share)| share.level(level))
}

/// The current thread waits for something that `owner` has
/// ([`current_thread`]), which until then is as urgent as it: until it releases
/// `lock`, or without one until its operation is over.
pub(super) fn lend(owner: u64, lock: Option<&Lock>) {
    let Some(level) = current_level() else {
        return;
    };
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let (pid, tid) = ((owner >> 32) as u32, owner as u32);
    if let Some(process) = s.proc_mut(pid)
        && let Some(thread) = process.threads.iter_mut().find(|t| t.tid == tid)
        // The end of the operation takes it back; nothing else would for sure.
        // Whoever has a lock while others run is in one too.
        && thread.operations > 0
    {
        match lock {
            Some(lock) => lock.lend(&mut thread.share, level),
            None => thread.share.lend_operation(level),
        }
    }
}

/// The current thread released a lock, which had lent it this. What it still has
/// may keep it as urgent.
pub(super) fn take_back(loan: Loan) {
    with_current_thread(|thread| thread.share.take_back(loan));
}

/// Set the level of a process that the kernel starts.
pub(crate) fn set_level(pid: u32, level: Level) {
    with_process(pid, |p| p.level = level);
}

pub(super) fn level(pid: u32) -> Option<Level> {
    let _guard = IrqGuard::lock();
    sched_mut().proc(pid).map(|p| p.level)
}

/// The person sees the window of `pid` now, or of no program (0).
pub(super) fn set_shown(pid: u32) {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    s.shown = pid;
    if pid != 0 {
        s.opening = 0;
    }
}

/// The person opened `pid`, and waits for its window.
pub(super) fn set_opening(pid: u32) {
    let _guard = IrqGuard::lock();
    sched_mut().opening = pid;
}

/// Has the current thread's sleep ended?
pub(super) fn is_due() -> bool {
    with_current_thread(|thread| thread.wake_tick <= crate::pit::ticks())
}

/// End the sleeps of `pid`: what one of its threads waits for may be there, and
/// each looks again at what it waits for. Also from the tick.
pub(super) fn wake(pid: u32) {
    with_process(pid, |p| {
        p.threads.iter_mut().for_each(Thread::wake);
    });
}

/// Can anybody but the current thread run now?
pub(super) fn somebody_is_due() -> bool {
    let _guard = IrqGuard::lock();
    sched_mut().next_ready().is_some()
}

pub(super) fn enter_operation() {
    with_current_thread(|thread| thread.operations += 1);
}

pub(super) fn leave_operation() {
    with_current_thread(|thread| {
        thread.operations = thread.operations.saturating_sub(1);
        if thread.operations == 0 {
            thread.share.operation_over();
        }
    });
}

/// Is the current thread in the middle of an operation?
pub(super) fn may_share() -> bool {
    with_current_thread(|thread| thread.operations > 0)
}

/// Is any thread of `pid`?
pub(super) fn in_operation(pid: u32) -> bool {
    with_process(pid, |p| p.in_operation())
}

/// End `pid`, some of whose threads are in the middle of an operation, when
/// those are out. They hurry; the others end now.
pub(super) fn kill_later(pid: u32, code: i64) {
    with_process(pid, |p| {
        p.kill_pending = true;
        p.end_code.get_or_insert(code);
        p.end_threads(|thread| thread.standing().may_end());
        p.threads.iter_mut().for_each(Thread::wake);
    });
}

/// The current process ends with `code`, by its current thread, and its other
/// threads with it. `true` if some of them are in the middle of an operation:
/// then only this thread has ended, and the last one of them ends the process.
pub(super) fn leave_to_siblings(code: i64) -> bool {
    let pid = current_pid();
    let left = with_process(pid, |p| {
        let me = p.active_tid;
        p.end_code.get_or_insert(code);
        p.end_threads(|thread| thread.tid != me && thread.standing().may_end());
        threads::others_live(p.standings(), me)
    });
    if left {
        kill_later(pid, code);
    }
    left
}

/// What the current process ends with: the code of whoever ended it first.
pub(super) fn end_code(code: i64) -> i64 {
    with_process(current_pid(), |p| p.end_code).unwrap_or(code)
}

pub(super) fn kill_pending(pid: u32) -> bool {
    with_process(pid, |p| p.kill_pending)
}

/// Has a process, other than the current one, been ended that is still on its
/// way out, and for which `f` holds?
pub(super) fn is_ending(f: impl Fn(u32) -> bool) -> bool {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let me = s.current_pid;
    s.alive()
        .any(|p| threads::waits_for_end_of(me, p.pid, p.kill_pending) && f(p.pid))
}

/// Is `pid` a process that has not ended?
pub(super) fn is_alive(pid: u32) -> bool {
    with_process(pid, |p| p.is_alive())
}

/// Milestone-2 safe point: when the tick latched a reschedule, perform the
/// deferred switch **outside** IRQ context and return the replacement
/// frame. Returns `None` when no switch is due. m-privilege can call this
/// at the syscall/iret boundary without changing milestone-1 code.
pub fn take_resched_frame(frame: *mut InterruptFrame) -> Option<*mut InterruptFrame> {
    if NEED_RESCHED.load(Ordering::Acquire) {
        Some(schedule(frame))
    } else {
        None
    }
}

/// Enable/disable tick preemption (milestone 2) and its PID0 exemption.
pub fn set_active(active: bool) {
    SCHED_ACTIVE.store(active, Ordering::Release);
}

pub fn set_preempt_user_only(only: bool) {
    PREEMPT_USER_ONLY.store(only, Ordering::Release);
}

pub fn need_resched() -> bool {
    NEED_RESCHED.load(Ordering::Acquire)
}

/// Run one bounded thread operation against the current PCB with IF=0.
/// No reference escapes the closure; the int 0x80 gate prevents a process
/// switch until the operation has selected its explicit replacement frame.
// A frame of its own: xtask's stack gate measures the chains through it.
#[inline(never)]
pub(crate) fn with_current_process<R>(f: impl FnOnce(&mut Process) -> R) -> Option<R> {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let pid = s.current_pid;
    let process = s.proc_mut(pid)?;
    Some(f(process))
}

pub fn current_pid() -> u32 {
    let _guard = IrqGuard::lock();
    sched_mut().current_pid
}

/// Record the last syscall errno in the current process's PCB, if a negative
/// errno was returned (indicating an error). This is a diagnostic aid for
/// understanding why a process exits with a non-zero code.
pub fn record_errno(errno: i64) {
    if errno < 0 {
        let _guard = IrqGuard::lock();
        let pid = sched_mut().current_pid;
        if let Some(p) = sched_mut().proc_mut(pid) {
            p.last_errno = errno;
        }
    }
}

/// Does `pid` still name a live process? Every termination path that can own
/// mappings drains them before publishing `Exited`, so the surface registry can
/// use this predicate for its lazy dead-owner prune without racing that drain.
pub(crate) fn process_is_live(pid: u32) -> bool {
    let _guard = IrqGuard::lock();
    sched_mut().proc(pid).is_some_and(Process::is_alive)
}

pub fn switch_count() -> u64 {
    SWITCHES.load(Ordering::Relaxed)
}

/// Milestone-1 gate: RR must switch context at least twice between two
/// fake PCBs. Emits `SCHED_OK`, then [`reset`]s so PID0 is the sole running
/// context again (the shell remains the idle loop — `SHELL_OK` /
/// `KEYBOARD_OK` are untouched).
pub fn prove() {
    reset();
    let before = SWITCHES.load(Ordering::Relaxed);

    let pid_a = match spawn(0x1000, read_cr3()) {
        Some(pid) => pid,
        None => fatal("spawn A refused"),
    };
    let pid_b = match spawn(0x2000, read_cr3()) {
        Some(pid) => pid,
        None => fatal("spawn B refused"),
    };
    // Opaque frame regions, carved from the processes' own kernel stacks. No
    // `idt::Frame` field is read.
    let frame = |pid| match stack_top_for_pid(pid) {
        Some(top) => (top - 32) as *mut InterruptFrame,
        None => fatal("a process has no stack"),
    };
    let (frame_idle, frame_a, frame_b) = (frame(0), frame(pid_a), frame(pid_b));
    if !install_frame(pid_a, frame_a) || !install_frame(pid_b, frame_b) {
        fatal("install_frame refused");
    }

    // PID0 → A → B → PID0: three switches, more than the required two.
    let r1 = schedule(frame_idle);
    let r2 = schedule(frame_a);
    let r3 = schedule(frame_b);
    if r1 != frame_a || r2 != frame_b || r3 != frame_idle {
        fatal("RR returned the wrong frame");
    }
    if SWITCHES.load(Ordering::Relaxed).saturating_sub(before) < 2 {
        fatal("fewer than two context switches");
    }
    if current_pid() != 0 {
        fatal("PID0 did not resume as idle");
    }

    reset();
    prove_the_table_grows();
    reset();
    serial_println!("SCHED_OK"); // machine-checked by `cargo xtask smoke`
}

/// More processes at once than the table has places when it is new, each of them
/// found by its PID, and then again as many in the same places, with other PIDs.
fn prove_the_table_grows() {
    // With PID0 one more than the first places.
    const COUNT: usize = FIRST_PLACES;
    let mut last = [0; COUNT];
    for _ in 0..2 {
        for (index, last) in last.iter_mut().enumerate() {
            let Some(pid) = spawn(0x3000, read_cr3()) else {
                fatal("table proof: spawn refused");
            };
            if decode_pid(pid).0 as usize != index + 1 || pid == *last {
                fatal("table proof: the wrong PID");
            }
            *last = pid;
        }
        if !last.iter().all(|&pid| process_is_live(pid)) {
            fatal("table proof: a process was lost");
        }
        for &pid in &last {
            if !exit(pid) {
                fatal("table proof: exit refused");
            }
            reap_pcb(pid);
        }
        if last.iter().any(|&pid| process_is_live(pid)) {
            fatal("table proof: a stale PID finds a process");
        }
    }
}

/// A CPL3 #PF/#GP kills the offending process.
///
/// **A spawned child's fault resumes its parent (the shell), never PID0.**
/// `fault_hook` (`userland/mod.rs`) has already run `spawn::terminate(pid, 1)`
/// before this call, so the tombstone is published, the console is released
/// and the child is waitable with code 1; the only thing this function still
/// owns is the resume target.
///
/// F1 (the packet's critic amendment): the resume scan is gated on
/// `spawn::has_parent(pid)`. A faulting **shell** (no parent) keeps the old
/// PID0 idle-frame last resort — the 5 s reboot in `load::idle_resume` —
/// because resuming some unrelated `Ready` app there would leave a live UI
/// with no shell and no diagnostics (a §4.1 orphan). A faulting spawned
/// child resumes the next `Ready` process with the **full** switch body
/// ([`resume_context`]: RSP0 + CR3 + the incoming FPU image + FS/GS clear),
/// so the shell never inherits the crash child's page table or FPU state.
///
/// The faulting frame is abandoned on the killed process's own kernel stack
/// (`idt` passes it in from `CURRENT_FRAME`); it is never resumed and never
/// re-entered. Frames recorded in the PCB are freed here (the loader's frames
/// are disjoint from mmap frames). The page table is **not** freed here: it is
/// still the loaded one. `spawn::reap` frees a child's address space.
pub fn on_user_fault(frame: *mut InterruptFrame, kind: &str) -> *mut InterruptFrame {
    let (killed, resumed) = {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        let pid = s.current_pid;
        if let Some(p) = s.proc_mut(pid) {
            let count = p.frame_count.min(MAX_FREE_FRAMES);
            for i in 0..count {
                if let Some(f) = crate::memory::Frame::from_phys(p.frames[i]) {
                    crate::memory::free(f);
                }
            }
            p.frames = [0; MAX_FREE_FRAMES];
            p.frame_count = 0;
        }
        // `fault_hook` already terminated the process (tombstone, console and
        // waitable record); keep this branch for any direct caller and make
        // the double termination idempotent. The loader frames above are
        // freed by this function only, so they are never skipped.
        if s.proc(pid).is_some_and(Process::is_alive) {
            // The helper drains the mmap frames while the faulting process's
            // CR3 is still loaded, invalidating every cleared mapping before
            // the tombstone.
            publish_exited(s, pid);
            // Release console ownership so the next process can claim it.
            super::console::release_pid(pid);
        }
        // F1: only a spawned child hands control back to its parent, and only
        // when a `Ready` candidate exists. The decision is pure policy in
        // `mmpolicy::fault_resume`, so its `(false, true) -> Idle` row (never
        // resume an orphan app) is host-tested; the scan starts after the dead
        // slot and can only pick `Ready` states, so the tombstoned PCB is
        // never resumed.
        let resumed = {
            let mut candidate = s.next_ready();
            if candidate.is_none() && super::spawn::has_parent(pid) {
                candidate = wait_for_timed_peer();
            }
            let s = sched_mut();
            match mmpolicy::fault_resume(super::spawn::has_parent(pid), candidate.is_some()) {
                mmpolicy::FaultResume::Ready => candidate.and_then(|next| resume_context(s, next)),
                mmpolicy::FaultResume::Idle => None,
            }
        };
        (pid, resumed)
    };
    let _ = frame; // stays on the dead task's stack; never resumed
    serial_println!("sched: killed pid {killed} ({kind})");
    serial_println!("USER_FAULT_OK"); // the PID0 fallback and every resumed
    // child fault print this: `smoke-user`'s final marker is the *no-parent*
    // proof child, which takes the PID0 path below and stays byte-identical.
    if let Some(next) = resumed {
        return next;
    }
    // A machine somebody is using has no serial port to read the halt below
    // from: leave the reason on the disk log and reboot.
    if REBOOT_ON_EXIT.load(Ordering::Acquire) {
        crate::logdisk::log(0xAA, kind.as_bytes());
        leave_for_idle_resume();
    }
    // Issue #29: no parent and no other Ready process — there is no user
    // process left to resume. PID0's `save_idle_frame` is almost entirely
    // zeroed (only rip/cs are populated), and resuming through it entered
    // `fault_proof_resume` with RSP=0 and triple-faulted the VM, which the
    // old smoke chain masked by stopping at USER_FAULT_OK. Refuse honestly
    // with a named marker and a fail-closed halt instead of returning a
    // zeroed frame.
    serial_println!(
        "sched: user fault with no resumable parent — refusing PID0's zeroed idle frame"
    );
    // Bare marker line: smoke-user's keyboard phase exact-matches the last
    // marker, so any suffix on this line would never match (issue #29).
    serial_println!("USER_FAULT_NOPARENT");
    crate::halt()
}

/// Save a ring-0 frame for PID0 so a user `exit` can `iretq` back to
/// the point right after the jump. `rip` is the kernel resume address;
/// RSP0 is PID0's own kernel stack (the current one).
pub fn save_idle_frame(rip: u64) {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let Some(thread) = s.idle().active_mut() else {
        fatal("the idle process has no stack");
    };
    let frame = thread.stack.first_frame();
    // SAFETY: the frame lies inside PID0's 16 KiB kernel stack; all fields
    // are written within its actual layout. Slots beyond `rip`/`cs` are
    // zeroed so iretq ignores them (CS RPL=0 -> no RSP/SS pop).
    unsafe {
        core::ptr::write_bytes(frame as *mut u8, 0, core::mem::size_of::<InterruptFrame>());
        let base = frame as *mut u8;
        core::ptr::write_unaligned(
            base.add(core::mem::offset_of!(InterruptFrame, rip)) as *mut u64,
            rip,
        );
        core::ptr::write_unaligned(
            base.add(core::mem::offset_of!(InterruptFrame, cs)) as *mut u64,
            0x08,
        );
    }
    thread.frame = frame;
    crate::idt::set_tss_rsp0(thread.stack.top());
}

/// Enter a freshly spawned user process for the first time (milestone 1).
///
/// The synthetic frame was built by `spawn_with_stack` on the process's
/// own kernel stack. We switch to that stack, load its CR3, point TSS.RSP0
/// at it (so a later `int 0x80` lands there), and execute `iretq` — the
/// CPU pops RIP/CS/RFLAGS and, because CS.RPL=3, RSP/SS from the frame.
/// This never returns: the process runs until `Exit`/`Yield`/a fault.
///
/// # Safety
/// `frame` must be a valid `InterruptFrame` synthesized by
/// `build_user_frame`, on a kernel stack that stays mapped in the new
/// CR3's identity half. `rsp0` must be that stack's top. Called once,
/// from the boot path. A tick before the `cli` below sees a ring-0 frame and
/// does not switch.
pub unsafe fn enter_user(
    frame: *mut InterruptFrame,
    cr3_phys: u64,
    rsp0: u64,
    resume_rip: u64,
) -> ! {
    // PID0 resumes at the caller-provided address (computed in load.rs
    // right after the call site). `Location::address()` is unstable on
    // this pinned toolchain, so the caller passes it explicitly.
    save_idle_frame(resume_rip);
    crate::idt::set_tss_rsp0(rsp0);
    let fs_base = with_current_thread(|thread| thread.fs_base);
    crate::idt::set_fs_base(fs_base);
    crate::idt::clear_gs();
    // SAFETY: single-core boot, IF masked by the first instruction; the frame and
    // the identity map are owned by this process and stay valid across
    // the switch. `iretq` consumes the frame exactly once.
    unsafe {
        core::arch::asm!(
            "cli",
            "mov cr3, {cr3}",
            "mov rsp, {frame}",
            // The frame pointer points at saved r15 (offset 0). iretq
            // expects RIP at rsp: skip 15 saved GPRs (120 B) + the dummy
            // vector/error words (16 B) = 136 bytes. Skipping only 16
            // made iretq read r13 as RIP -> #GP before reaching ring 3.
            "add rsp, 136",
            "iretq",
            cr3 = in(reg) cr3_phys,
            frame = in(reg) frame,
            options(noreturn),
        );
    }
}

fn fatal(why: &str) -> ! {
    serial_println!("FATAL: sched: {why}");
    crate::halt()
}
