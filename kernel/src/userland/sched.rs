//! Round-robin scheduler — milestone 2: cooperative switches on
//! `Yield`/`Exit` **plus** a preemptive PIT tick gated by [`SCHED_ACTIVE`] /
//! [`PREEMPT_USER_ONLY`].
//!
//! The tick never performs the switch from inside the IRQ handler. It
//! accounts the quantum, latches [`NEED_RESCHED`] and *returns the frame to
//! resume*; `isr_common` switches `rsp` to that frame in its asm epilogue,
//! after the Rust handler has returned. That is the safe point: no nested IRQ,
//! no `sti` from an interrupt context.
//!
//! # Ownership contract (read before editing)
//!
//! `entry.S`, `idt.rs`, `interrupts.S`, `pit.rs`, GDT6/TSS, the `int 0x80`
//! stub and the `idt::Frame` layout belong to **m-privilege**, not us. We
//! use `idt::Frame` only as an opaque pointer type: `schedule()` stores and
//! returns frame pointers without reading a single field in milestone 1.
//! That is what makes this module compile before/while m-privilege changes
//! the layout to include `user_rsp`/`user_ss`.
//!
//! m-privilege's `isr_common` returns the frame pointer to restore in `rax`.
//! Our part of that handshake is [`schedule`]: save the incoming frame into
//! the current PCB, pick the next `Ready` process, install `TSS.RSP0`, load
//! CR3, and return the next PCB's frame. The syscall handler calls it for
//! `Yield`/`Exit`; the IRQ0 handler calls [`on_tick`], which **never
//! switches** (no recursion from IRQ context, PID0 is never preempted).
//!
//! # PCB Slot Recycling (Slice A)
//!
//! PCBs are recycled when a process is fully reaped. The PID encoding uses
//! a generation counter in the upper 24 bits to prevent stale references
//! from misdelivering. See `process.rs` for the encode/decode helpers.
//!
//! # File ownership contract
//!
//! This module owns `sched.rs`. Other modules that need to check if a PID
//! is alive must use `process_is_live()` which validates both slot and
//! generation.

// Milestone 2 lands these entry points in stages: `on_tick`/`schedule` are
// wired by m-privilege, `spawn`/`block`/`install_frame` by the ELF and
// syscall milestones. Keep the blueprint's whole surface visible under
// `-D warnings` instead of hiding it behind `cfg`.
#![allow(dead_code)]

use crate::idt::Frame as InterruptFrame;
use crate::memory::USER_STACK_SIZE;
use crate::userland::process::{
    KERNEL_STACK_SIZE, MAX_FDS, MAX_FREE_FRAMES, MAX_PROCS, Process, State, decode_pid, encode_pid,
};
use crate::userland::syscall::mm::{self, LoaderLayout};
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// PIT is 100 Hz ([`crate::pit::HZ`]); 10 ticks = 100 ms quantum.
const QUANTUM_TICKS: u32 = 2;

/// Reserved bytes at the top of a kernel stack for its initial/idle frame.
/// The reserve is 16-byte aligned and covers the complete 176-byte CPL3
/// `InterruptFrame`, including `user_rsp`/`user_ss`.
const FRAME_SLOT_SIZE: u64 = 192;
const _: () = assert!(core::mem::size_of::<InterruptFrame>() <= FRAME_SLOT_SIZE as usize);
const _: () = assert!(FRAME_SLOT_SIZE < KERNEL_STACK_SIZE as u64);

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

const STACK_GUARD_WORDS: usize = 8;
const STACK_GUARD_MAGIC: u64 = 0x4b53_5441_434b_4755; // "KSTACKGU"

/// 16-byte aligned backing store: `iretq` and SysV both want alignment.
#[repr(align(16))]
struct KernelStack {
    guard: [u64; STACK_GUARD_WORDS],
    bytes: [u8; KERNEL_STACK_SIZE],
}

impl KernelStack {
    const fn new() -> Self {
        Self {
            guard: [STACK_GUARD_MAGIC; STACK_GUARD_WORDS],
            bytes: [0; KERNEL_STACK_SIZE],
        }
    }
}

static mut KERNEL_STACKS: [KernelStack; MAX_PROCS] = [const { KernelStack::new() }; MAX_PROCS];

/// All scheduler state. PID0 is slot 0 and is `Running` after [`reset`].
struct Scheduler {
    procs: [Process; MAX_PROCS],
    /// Ring of pids; a slot stays in the ring while `Ready`/`Running`/
    /// `Blocked`/`Exited` and is skipped by the picker unless `Ready`.
    queue: [u32; MAX_PROCS],
    len: usize,
    head: usize,
    current_pid: u32,
    next_pid: u32,
}

impl Scheduler {
    const fn new() -> Self {
        Self {
            procs: [const { Process::empty() }; MAX_PROCS],
            queue: [0; MAX_PROCS],
            len: 0,
            head: 0,
            current_pid: 0,
            next_pid: 1,
        }
    }

    /// Look up a process by PID, verifying the generation matches.
    /// Returns None for unknown slot or stale generation.
    /// This is the fail-closed check: no generation match means no access.
    fn proc(&self, pid: u32) -> Option<&Process> {
        let (slot, generation) = decode_pid(pid);
        if slot >= MAX_PROCS as u32 {
            return None;
        }
        let p = self.procs.get(slot as usize)?;
        if p.generation != generation {
            return None;
        }
        Some(p)
    }

    fn proc_mut(&mut self, pid: u32) -> Option<&mut Process> {
        let (slot, generation) = decode_pid(pid);
        if slot >= MAX_PROCS as u32 {
            return None;
        }
        let p = self.procs.get_mut(slot as usize)?;
        if p.generation != generation {
            return None;
        }
        Some(p)
    }

    /// Position of `pid` in the live prefix of the ring.
    fn queue_index(&self, pid: u32) -> Option<usize> {
        self.queue.get(..self.len)?.iter().position(|&p| p == pid)
    }

    /// Drop ring entries that can never be picked again: a pid whose PCB is
    /// gone (stale generation), `Unused` (reaped) or `Exited` (tombstone).
    /// `Blocked` entries stay in the ring: `unblock` makes them `Ready`
    /// without re-enqueueing, so dropping one would strand the process.
    ///
    /// `head` is remapped onto the same logical entry, so the round-robin
    /// order across a compaction is unchanged. Called only before an append
    /// would overflow the fixed ring; the picker never compacts.
    fn compact_queue(&mut self) {
        let mut kept = 0usize;
        let mut head = 0usize;
        for read in 0..self.len {
            if read == self.head {
                // The first surviving entry at/after the old head is the new
                // head; if none survives, the modulo below wraps to 0.
                head = kept;
            }
            let pid = self.queue[read];
            let live = match self.proc(pid) {
                Some(p) => p.state != State::Exited && p.state != State::Unused,
                None => false,
            };
            if live {
                self.queue[kept] = pid;
                kept += 1;
            }
        }
        self.len = kept;
        self.head = if kept == 0 { 0 } else { head % kept };
    }

    /// Scan at most `len` entries starting at `from`, wrapping. `len == 0`
    /// is handled before any modulo, so no division by zero is possible.
    fn next_ready(&self, from: usize) -> Option<usize> {
        if self.len == 0 || self.len > MAX_PROCS {
            return None;
        }
        let now = crate::pit::ticks();
        for k in 0..self.len {
            let idx = (from + k) % self.len;
            let pid = self.queue[idx];
            if let Some(p) = self.proc(pid)
                && p.state == State::Ready
                && p.wake_tick <= now
                && super::thread::has_ready(p)
            {
                return Some(idx);
            }
        }
        None
    }

    /// Is a system call that was parked due to go on? It waited for the
    /// machine or for a person, so it does not wait for a quantum as well.
    fn sleeper_is_due(&self) -> bool {
        let now = crate::pit::ticks();
        self.procs
            .iter()
            .any(|p| p.state == State::Ready && (1..=now).contains(&p.wake_tick))
    }

    /// Will a parked system call go on by itself?
    fn has_sleeper(&self) -> bool {
        self.procs
            .iter()
            .any(|p| p.state == State::Ready && p.wake_tick != 0)
    }

    /// Find a free slot for spawning. Returns the slot index if available.
    /// Recycled slots (previously Exited then recycled to Unused) and
    /// never-used slots are both valid.
    fn find_free_slot(&self) -> Option<usize> {
        for (i, p) in self.procs.iter().enumerate() {
            if (p.state == State::Unused || p.state == State::Exited) && i > 0 {
                return Some(i);
            }
        }
        None
    }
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

/// First usable byte of a process's kernel stack. The 64-byte low-water
/// canary immediately below it detects downward overflow before it can
/// silently scribble over the preceding process's stack.
fn kernel_stack_base(slot: usize) -> u64 {
    // SAFETY: `slot` is always a pid from our own bounded table; reading the
    // address of a static array element creates no reference to its bytes.
    unsafe { core::ptr::addr_of!(KERNEL_STACKS[slot].bytes) as u64 }
}

/// Top (one-past-end) of a process's 16 KiB kernel stack.
fn kernel_stack_top(slot: usize) -> u64 {
    kernel_stack_base(slot) + KERNEL_STACK_SIZE as u64
}

/// The stack top the loader must use for a freshly spawned PID's first
/// `RSP0`. No second physical-frame stack allocation exists: the synthetic
/// frame, later syscall frames and every context switch share this address.
///
/// # PID encoding
/// The PID is encoded as (generation << 8) | slot. This function extracts
/// the slot to index the static kernel stack array.
pub fn stack_top_for_pid(pid: u32) -> Option<u64> {
    let (slot, _generation) = decode_pid(pid);
    let slot = usize::try_from(slot).ok()?;
    (slot < MAX_PROCS).then(|| kernel_stack_top(slot))
}

/// The page table of a live process.
pub(crate) fn cr3_for_pid(pid: u32) -> Option<u64> {
    let _guard = IrqGuard::lock();
    sched_mut().proc(pid).map(|process| process.cr3_phys)
}

/// Every stack's low-water canary must survive each interrupt. This is a
/// software guard, not a substitute for adequate sizing: the boot page tables
/// use 2 MiB identity mappings, so a per-4-KiB unmapped guard page is not yet
/// available below these statically reserved stacks.
pub fn check_stack_guards() {
    // SAFETY: interrupt dispatch holds IF=0 on the single core, so no
    // scheduler writer can race these reads. The volatile loads still see
    // corruption caused by an overflowing stack, never an optimized-away copy.
    let stacks = unsafe { &*core::ptr::addr_of!(KERNEL_STACKS) };
    for (slot, stack) in stacks.iter().enumerate() {
        for (word, canary) in stack.guard.iter().enumerate() {
            // SAFETY: each pointer names a live canary inside the static stack
            // array, within its compile-time bounds.
            let got = unsafe { core::ptr::read_volatile(canary) };
            if got != STACK_GUARD_MAGIC {
                serial_println!("FATAL: sched: kernel stack canary pid={slot} word={word}");
                crate::halt();
            }
        }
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
    if p.pid == 0 {
        return None;
    }
    let stack_lo = p.user_stack_top.checked_sub(USER_STACK_SIZE)?;
    Some(LoaderLayout {
        brk_base: p.user_map_base,
        brk_end: p.brk_end,
        stack_base: stack_lo,
        stack_end: p.user_stack_top,
    })
}

/// The page-table root of `pid` and the end of its loaded image, which is what
/// [`crate::memory::free_user_space`] needs once the process is gone.
pub(super) fn address_space(pid: u32) -> Option<(u64, u64)> {
    let _guard = IrqGuard::lock();
    sched_mut().proc(pid).map(|p| (p.cr3_phys, p.brk_end))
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

/// Install `pid`'s kernel stack / page table as the current hardware
/// context. Called inside `schedule` with IF=0.
#[inline(never)] // a row of the stack budget gate
fn install_context(s: &Scheduler, pid: u32) {
    let Some(p) = s.proc(pid) else {
        return;
    };
    // Use the TSS owner's direct writer on every switch. Skipping this update
    // based on a second, independently parsed GDT description left `RSP0`
    // pointing at another PID's stack and required the old parking workaround.
    crate::idt::set_tss_rsp0(super::thread::incoming_stack(p));
    // SAFETY: loading CR3 in ring 0 is always legal. The value comes from
    // a PCB captured from our own page table (or the ELF loader).
    unsafe { core::arch::asm!("mov cr3, {}", in(reg) p.cr3_phys, options(nostack)) };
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

/// Reset to a clean single-context state: PID0 `Running`, empty queue,
/// current CR3 captured. Also used by [`prove`] to leave no residue.
/// PID0 uses encoded PID 0 (slot 0, generation 0).
fn reset() {
    let _guard = IrqGuard::lock();
    super::thread::reset();
    let cr3 = read_cr3();
    let s = sched_mut();
    // Initialize all processes to empty (Unused state)
    s.procs = [const { Process::empty() }; MAX_PROCS];
    // Set up PID0: slot 0, generation 0 -> encoded PID 0
    let top = kernel_stack_top(0);
    s.procs[0] = Process::new(0, cr3, top, 0, 0);
    s.procs[0].state = State::Running;
    s.procs[0].slot = 0;
    s.procs[0].generation = 0;
    s.procs[0].pid = encode_pid(0, 0);
    s.procs[0].saved_context = core::ptr::null_mut();
    // Seed PID0's FPU image from the live hardware state so every later
    // `fxrstor` has a valid (masked-exception) image.
    // SAFETY: `fpu.0` is 16-byte aligned and 512 writable bytes inside a
    // static PCB; single core, IF=0 (guard held), ring 0.
    unsafe { crate::idt::fxsave(s.procs[0].fpu.0.as_mut_ptr()) };
    s.queue = [0; MAX_PROCS];
    s.len = 1;
    s.head = 0;
    s.current_pid = 0;
    s.next_pid = 1;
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

/// Create a `Ready` process with a default user stack value. See
/// [`spawn_with_stack`] for the full form.
pub fn spawn(entry: u64, cr3_phys: u64) -> Option<u32> {
    spawn_with_stack(entry, cr3_phys, 0)
}

/// Allocate a PCB and synthesize its first frame on its own kernel stack.
/// Returns `None` when the table is full or pids are exhausted — never
/// panics. The caller must have prepared `cr3_phys` (the ELF-loader
/// milestone) and `user_stack_top`.
///
/// PCB slots are recycled when a process is fully reaped. The PID encoding
/// includes a generation counter to prevent stale references from misdelivering.
pub fn spawn_with_stack(entry: u64, cr3_phys: u64, user_stack_top: u64) -> Option<u32> {
    let _guard = IrqGuard::lock();
    let s = sched_mut();

    // Find a free slot for spawning (excluding PID0).
    // The queue is not compacted on reap (RR indices stay stable); it is
    // compacted only when it is full, right before an append (see below).
    let slot = s.find_free_slot()?;

    // Get the current generation for this slot, increment for new allocation
    let existing = &s.procs[slot];
    // Check for usable slot: Unused (never used or recycled) or Exited (reaped)
    // For never-used slots (generation == 0): keep generation 0, PID = slot
    // For recycled/reaped slots: increment generation to prevent stale PID issues
    let new_generation = if existing.state == State::Unused && existing.generation == 0 {
        // First use of this slot, generation stays 0
        0
    } else if existing.state == State::Unused && existing.generation > 0 {
        // Recycled slot (previously used, then recycled via reap_pcb)
        existing.generation.wrapping_add(1)
    } else if existing.state == State::Exited {
        // Exited slot being reused (no PCB recycle yet) - bump generation
        existing.generation.wrapping_add(1)
    } else {
        // Slot is in use or in unexpected state
        return None;
    };

    let encoded_pid = encode_pid(slot as u32, new_generation);
    if slot == 0 {
        // Slot 0 is PID0, should not be allocated to a user process
        return None;
    }

    let top = kernel_stack_top(slot);
    // Keep the whole initial frame inside the reserved slot. Placing it only
    // 16 B below the stack top once left `user_rsp`/`user_ss` above the old
    // allocation, so `iretq` read garbage and #GP'd.
    let frame = (top - FRAME_SLOT_SIZE) as *mut c_void;
    // SAFETY: `top` is the 16-byte-aligned end of this PID's 16 KiB static
    // stack and FRAME_SLOT_SIZE covers the complete InterruptFrame, so every
    // written field stays inside this process's own usable stack bytes.
    unsafe { build_user_frame(frame, entry, user_stack_top) };
    let mut p = Process::new(encoded_pid, cr3_phys, top, entry, user_stack_top);
    p.slot = slot as u32;
    p.generation = new_generation;
    // Derive the initial brk and the coarse mapping envelope from the pages
    // the ELF loader actually mapped. Synthetic scheduler-proof processes
    // have no user stack or mappings and therefore retain the fail-closed
    // zero bounds; real boot/spawn processes use the same loader walk.
    if let Some((map_base, brk_end)) = crate::memory::user_load_bounds(cr3_phys, user_stack_top) {
        p.user_map_base = map_base;
        p.brk_end = brk_end;
    }
    p.saved_context = frame;
    p.quantum_left = QUANTUM_TICKS;
    // Give the fresh PCB a valid FPU image (the outgoing kernel state) so
    // its first `fxrstor` cannot load an all-zero MXCSR with exceptions
    // unmasked.
    // SAFETY: `p.fpu.0` is 16-byte aligned and 512 writable bytes inside a
    // static PCB; single core, IF=0 (guard held), ring 0.
    unsafe { crate::idt::fxsave(p.fpu.0.as_mut_ptr()) };
    // The ring is fixed at MAX_PROCS and is never compacted on reap (RR
    // indices are preserved), so repeated spawn/reap churn fills it with
    // dead entries. Compact them before appending; if the ring is still
    // full of live entries, refuse the spawn instead of indexing past it.
    // `get_mut` is the only writer, so an out-of-bounds append is
    // structurally impossible and a full ring is an error, never a panic.
    if s.len >= MAX_PROCS {
        s.compact_queue();
    }
    let Some(entry) = s.queue.get_mut(s.len) else {
        serial_println!("sched: spawn refused: pid ring full");
        return None;
    };
    s.procs[slot] = p;
    *entry = encoded_pid;
    s.len += 1;
    Some(encoded_pid)
}

/// What a process needs to enter ring 3 for the first time.
pub(super) struct Program {
    pub(super) cr3: u64,
    pub(super) entry: u64,
    pub(super) stack_top: u64,
}

/// A process that starts in the kernel, at `work`, with interrupts off and
/// PID0's page table, and turns into a program with [`become_program`].
pub(super) fn spawn_in_kernel(work: extern "C" fn() -> !) -> Option<u32> {
    let cr3 = {
        let _guard = IrqGuard::lock();
        sched_mut().procs[0].cr3_phys
    };
    let pid = spawn_with_stack(work as usize as u64, cr3, 0)?;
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
    let Some(p) = s.proc_mut(pid).filter(|p| {
        !running && p.pid != 0 && p.is_allocated() && p.state != State::Exited && p.operations == 0
    }) else {
        return false;
    };
    super::thread::release_pid(pid);
    p.threaded = false;
    p.active_tid = 0;
    p.next_tid = 1;
    p.fs_base = 0;
    p.wake_tick = 0;
    p.kill_pending = true;
    start_in_kernel(p, work);
    p.state = State::Ready;
    true
}

/// The first thing `p` runs, once the scheduler picks it, is `work`.
fn start_in_kernel(p: &mut Process, work: extern "C" fn() -> !) {
    // Not the program's yet, or no longer.
    p.user_entry = 0;
    let frame = (p.kernel_stack_top - FRAME_SLOT_SIZE) as *mut InterruptFrame;
    p.saved_context = frame.cast::<c_void>();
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
    p.user_stack_top = program.stack_top;
    if let Some((base, end)) = crate::memory::user_load_bounds(program.cr3, program.stack_top) {
        p.user_map_base = base;
        p.brk_end = end;
    }
    p.quantum_left = QUANTUM_TICKS;
    let frame = (p.kernel_stack_top - FRAME_SLOT_SIZE) as *mut c_void;
    p.saved_context = frame;
    let fpu = p.fpu.0.as_ptr();
    // SAFETY: the slot is above everything this process ever put on its stack
    // (`spawn_in_kernel`), and as large as a frame.
    // The program's registers start at zero.
    unsafe {
        core::ptr::write_bytes(frame.cast::<u8>(), 0, FRAME_SLOT_SIZE as usize);
        build_user_frame(frame, program.entry, program.stack_top);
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
/// idempotent, so an unmapped or out-of-range pid is safe. The PCB table is
/// dense: only an allocated slot may be tombstoned, while an unused slot stays
/// free even when its index names a valid pid.
fn publish_exited(s: &mut Scheduler, pid: u32) {
    // Thread stacks detach before the process mapping drain. Their actual
    // heap frees are deferred to syscall context (never this possible IRQ path).
    super::thread::release_pid(pid);
    mm::teardown_pid(pid);
    if let Some(p) = s.proc_mut(pid)
        && p.is_allocated()
    {
        p.threaded = false;
        p.active_tid = 0;
        p.next_tid = 1;
        p.fs_base = 0;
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
    let live = s
        .proc(pid)
        .is_some_and(|p| p.is_allocated() && p.state != State::Exited);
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

/// Recycle a PCB slot after the process has been fully reaped.
/// Called by spawn::reap() after the child record has been consumed.
/// This allows the slot to be reused by a future spawn.
///
/// # Fail-closed behavior
/// A PID from a stale reference (wrong generation) is refused without effect.
pub fn reap_pcb(pid: u32) {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    // proc() validates the generation, so a stale PID is safely rejected
    if let Some(p) = s.proc_mut(pid)
        && p.state == State::Exited
    {
        // Reset to Unused state, ready for recycling with new generation
        p.fds = [-1; MAX_FDS];
        p.frame_count = 0;
        p.frames = [0; MAX_FREE_FRAMES];
        p.saved_context = core::ptr::null_mut();
        p.user_map_base = 0;
        p.brk_end = 0;
        p.owns_console = false;
        p.quantum_left = 0;
        p.fs_base = 0;
        p.threaded = false;
        p.active_tid = 0;
        p.next_tid = 1;
        p.wake_tick = 0;
        p.operations = 0;
        p.kill_pending = false;
        // Increment generation for next allocation from this slot
        let new_generation = p.generation.wrapping_add(1);
        p.generation = new_generation;
        p.state = State::Unused;
        // Note: the queue entry is not removed here — RR queue indices stay
        // stable; `compact_queue` drops dead entries the next time the ring
        // is full. The picker skips non-Ready states meanwhile.
    }
}

/// Cooperative block/unblock (reserved for wait/sleep syscalls).
pub fn block(pid: u32) -> bool {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    match s.proc_mut(pid) {
        Some(p) if matches!(p.state, State::Running | State::Ready) => {
            p.state = State::Blocked;
            true
        }
        _ => false,
    }
}

pub fn unblock(pid: u32) -> bool {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    match s.proc_mut(pid) {
        Some(p) if p.state == State::Blocked => {
            p.state = State::Ready;
            true
        }
        _ => false,
    }
}

/// Replace a process's saved frame from outside — used by the ELF loader
/// once it has built a CPL3 frame with m-privilege's real layout.
pub fn install_frame(pid: u32, frame: *mut c_void) -> bool {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    match s.proc_mut(pid) {
        Some(p) if p.is_allocated() => {
            p.saved_context = frame;
            true
        }
        _ => false,
    }
}

/// Install the ring-3 process at `next_idx` as the running context and
/// return the interrupt frame `isr_common` must resume.
///
/// This is the **whole** switch body, shared by [`schedule`] and
/// [`on_user_fault`] so a fault resume can never drift from an ordinary
/// switch: `TSS.RSP0` + CR3, the incoming x87/XMM/MXCSR image, the user
/// FS/GS clear, the per-target bookkeeping and the frame snapshot taken
/// while the `IrqGuard` still holds IF=0. Caller must hold the guard.
///
/// `None` means the target's saved frame is missing (an invariant break for
/// a `Ready` process); the caller decides its own fallback.
#[inline(never)] // a row of the stack budget gate
fn resume_context(s: &mut Scheduler, next_idx: usize) -> Option<*mut InterruptFrame> {
    let next_pid = *s.queue.get(next_idx)?;
    {
        let process = s.proc_mut(next_pid)?;
        if !super::thread::activate(process) {
            return None;
        }
        process.state = State::Running;
    }
    s.head = if s.len == 0 {
        0
    } else {
        (next_idx + 1) % s.len
    };
    s.current_pid = next_pid;
    install_context(s, next_pid);
    // Restore the selected thread's x87/XMM/MXCSR image.
    // SAFETY: activate synchronized this aligned image from a TCB seeded by a
    // matching fxsave; single core, IF=0, ring 0.
    if let Some(p) = s.proc(next_pid) {
        unsafe { crate::idt::fxrstor(p.fpu.0.as_ptr()) };
    }
    // iretq does not restore FS/GS. The selected TCB is the TLS source of
    // truth; a kernel/PID0 resume always writes zero instead.
    let fs_base = s
        .proc(next_pid)
        .filter(|p| p.user_entry != 0)
        .map(super::thread::incoming_fs)
        .unwrap_or(0);
    crate::idt::set_fs_base(fs_base);
    crate::idt::clear_gs();

    SWITCHES.fetch_add(1, Ordering::Relaxed);
    NEED_RESCHED.store(false, Ordering::Release);

    match s.proc(next_pid) {
        Some(p) if !p.saved_context.is_null() => Some(p.saved_context.cast::<InterruptFrame>()),
        _ => None,
    }
}

/// After the current process died with nobody ready: a peer whose threads all
/// sleep on a timeout, or whose system call is parked, becomes ready on a later
/// tick, so wait for it. `None` when nobody will wake by itself.
///
/// The caller holds IF=0 and no scheduler borrow it uses afterwards.
fn wait_for_timed_peer() -> Option<usize> {
    while super::thread::has_timed_wait() || sched_mut().has_sleeper() {
        // SAFETY: the current process is dead, so this runs in its int 0x80 or
        // CPL3-fault gate with IF=0, on its kernel stack, which stays allocated
        // until another process runs. IRQ0 only marks threads ready: it never
        // switches away from a ring-0 frame.
        unsafe { crate::power::idle_syscall() };
        if let Some(index) = sched_mut().next_ready(0) {
            return Some(index);
        }
    }
    None
}

/// The core cooperative switch. Returns the frame pointer that
/// `isr_common` (m-privilege) must restore:
///
/// 1. save `frame` into the current PCB (and demote `Running` → `Ready`);
/// 2. pick the next `Ready` pid in RR order (skipping PID0's idle slot
///    only if it is the sole candidate — PID0 is a normal ready context
///    when the shell resumes);
/// 3. install its `TSS.RSP0` + CR3 (via [`resume_context`]);
/// 4. return its saved frame. With no other runnable process we return
///    the original frame, i.e. the current context simply continues.
#[inline(never)] // a row of the stack budget gate
pub fn schedule(frame: *mut InterruptFrame) -> *mut InterruptFrame {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let old_pid = s.current_pid;

    // Without one the process ended and even its slot is free: `dead` below.
    if let Some(p) = s.proc_mut(old_pid) {
        p.saved_context = frame.cast::<c_void>();
        super::thread::save_active_frame(p, frame);
        if p.state == State::Running {
            p.state = State::Ready;
        }
        // Save x87/XMM/MXCSR into the outgoing PCB and selected TCB.
        // SAFETY: `fpu.0` is a 16-byte-aligned 512-byte buffer in the
        // static PCB array; single core, IF=0, ring 0 (fxsave writes
        // only that buffer and reads live FPU state).
        unsafe { crate::idt::fxsave(p.fpu.0.as_mut_ptr()) };
        super::thread::save_active_fpu(p);
        super::thread::deactivate(p);
    }

    // The demoted current process is `Ready` too, so start the scan at the
    // slot *after* it — otherwise RR would immediately re-pick itself.
    if let Some(cur_idx) = s.queue_index(old_pid) {
        s.head = (cur_idx + 1) % s.len.max(1);
    }

    let mut next_idx = s.next_ready(s.head).or_else(|| s.next_ready(0));
    crate::latency::scheduled(next_idx.is_some_and(|index| s.queue[index] != old_pid));
    let dead = s.proc(old_pid).is_none_or(|p| p.state == State::Exited);
    if next_idx.is_none() && dead {
        next_idx = wait_for_timed_peer();
    }
    let s = sched_mut();
    let Some(next_idx) = next_idx else {
        // Nobody else to run: resume the current context, unless it is dead.
        if dead {
            if REBOOT_ON_EXIT.load(Ordering::Acquire) {
                leave_for_idle_resume();
            }
            fatal("the last runnable process exited");
        }
        if let Some(p) = s.proc_mut(old_pid) {
            p.state = State::Running;
        }
        return frame;
    };

    // Snapshot the destination frame while the guard still holds IF=0.
    // Re-reading `p.saved_context` after the guard drops let a PIT tick
    // overwrite it with an IRQ frame, corrupting the resumed GPRs (hito 5
    // race: socket handle overwritten with "zo: mock" bytes). `resume_context`
    // does that snapshot before returning.
    resume_context(s, next_idx).unwrap_or(frame)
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
    let frame = s
        .proc(pid)
        .filter(|p| !p.saved_context.is_null())?
        .saved_context;
    s.current_pid = pid;
    if let Some(p) = s.proc_mut(pid) {
        p.state = State::Running;
        p.quantum_left = QUANTUM_TICKS;
    }
    if let Some(p) = s.proc(pid) {
        // `enter_user` loads CR3 directly rather than going through
        // `install_context`, so the first syscall needs this publication too.
        publish_vm(p);
    }
    Some(frame.cast::<InterruptFrame>())
}

/// Syscall entry for `Yield`: same switch, current stays runnable.
// Not a frame of its own: xtask's stack gate measures the syscall dispatcher
// calling `schedule` directly.
#[inline(always)]
pub fn yield_current(frame: *mut InterruptFrame) -> *mut InterruptFrame {
    let next = {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        let pid = s.current_pid;
        match s.proc_mut(pid) {
            Some(process) => super::thread::yield_thread(process, frame),
            None => frame,
        }
    };
    schedule(next)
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
            Some(p) => (p.cr3_phys, p.user_entry, p.user_stack_top),
            None => (0, 0, 0),
        };
        // PID0's resume slot is reused by `enter_user` for the fault proof;
        // preserve the original frame and its rip first.
        (pid, cr3, entry, stack, s.procs[0].saved_context)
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
    // Decode the PID to get the slot for kernel stack indexing.
    // The PID is encoded as (generation << 8) | slot.
    let slot = match usize::try_from(decode_pid(fault_pid).0) {
        Ok(i) if i < MAX_PROCS => i,
        _ => fatal("fault proof: bad pid"),
    };
    {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        s.current_pid = fault_pid;
        if let Some(p) = s.proc_mut(fault_pid) {
            p.state = State::Running;
            p.quantum_left = QUANTUM_TICKS;
        }
    }
    // SAFETY: the frame was synthesized by `spawn_with_stack`; `user_cr3`
    // and the kernel stack come from the staged ELF's own PCB. Interrupts
    // are masked by the int 0x80 gate and this call never returns.
    unsafe {
        enter_user(
            fault_frame,
            user_cr3,
            kernel_stack_top(slot),
            fault_proof_resume as *const () as u64,
        )
    }
}

/// Round-robin proof: two synthetic CPL3 processes, `QUANTUM_TICKS` real
/// `on_tick` calls, one handoff. Returns `(first pid, second pid, second
/// frame)` for the yield proof that follows.
fn prove_rr(user_cr3: u64, user_entry: u64, user_stack: u64) -> (u32, u32, *mut InterruptFrame) {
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
        if let Some(p) = s.proc_mut(a) {
            p.state = State::Running;
            p.quantum_left = QUANTUM_TICKS;
        }
        if let Some(p) = s.proc_mut(b) {
            p.state = State::Ready;
            p.quantum_left = QUANTUM_TICKS;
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
    let mut pids = [0u32; MAX_PROCS];
    let mut count = 0usize;
    for p in &s.procs {
        if p.pid != 0 && p.is_allocated() {
            pids[count] = p.pid;
            count += 1;
        }
    }
    for pid in pids.into_iter().take(count) {
        publish_exited(s, pid);
    }
    s.current_pid = 0;
    if let Some(p) = s.proc_mut(0) {
        p.state = State::Running;
    }
    NEED_RESCHED.store(false, Ordering::Release);
    install_context(s, 0);
    crate::idt::clear_fs_gs();
}

/// Kernel resume point after the proof process takes its CPL3 #PF.
/// Rebuild PID0's original frame (saved in `exit_current`) and iretq into
/// `load::idle_resume`, which prints the final marker and halts.
extern "C" fn fault_proof_resume() -> ! {
    let frame = {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        s.current_pid = 0;
        if let Some(p) = s.proc_mut(0) {
            p.state = State::Running;
        }
        NEED_RESCHED.store(false, Ordering::Release);
        install_context(s, 0);
        crate::idt::clear_fs_gs(); // kernel CR3 + RSP0 back
        s.procs[0].saved_context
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
        s.current_pid = 0;
        if let Some(p) = s.proc_mut(0) {
            p.state = State::Running;
        }
        NEED_RESCHED.store(false, Ordering::Release);
        install_context(s, 0); // kernel CR3 + RSP0 back
        crate::idt::clear_fs_gs();
        s.procs[0].kernel_stack_top
    };
    // SAFETY: `stack` is the 16-byte aligned top of slot 0's static 16 KiB
    // kernel stack, identity-mapped in the CR3 just loaded. Nothing live is on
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
        let Some(p) = s.proc_mut(pid) else {
            return frame;
        };
        // `PREEMPT_USER_ONLY` is true means PID0 is untouchable (already
        // covered by `pid == 0`). Exposed so the policy can be widened
        // without touching this function.
        let _ = PREEMPT_USER_ONLY.load(Ordering::Acquire);
        p.saved_context = frame.cast::<c_void>();
        super::thread::save_active_frame(p, frame);
        if p.quantum_left > 0 {
            p.quantum_left -= 1;
        }
        if p.quantum_left == 0 {
            p.quantum_left = QUANTUM_TICKS;
            NEED_RESCHED.store(true, Ordering::Release);
        }
        if s.sleeper_is_due() {
            NEED_RESCHED.store(true, Ordering::Release);
        }
        let Some(p) = s.proc_mut(pid) else {
            return frame;
        };
        // D-33: a ring-3 thread quantum expires at the same safe returned-frame
        // point as process preemption. A ring-0 syscall is never abandoned.
        super::thread::preempt(p, frame)
    };
    // Safe point: `take_resched_frame` runs the real process switch once the
    // scheduler borrow and the IF=0 guard are gone. The returned frame is
    // installed by the asm epilogue, not by this IRQ handler.
    take_resched_frame(next).unwrap_or(next)
}

/// A tick inside a system call. It never switches there, but the program had
/// this time too: otherwise one that spends most of it in system calls would
/// keep the processor for many times its quantum. [`take_resched_frame`]
/// switches when the call ends.
pub(crate) fn charge_tick() {
    let _guard = IrqGuard::lock();
    let s = sched_mut();
    let due = s.sleeper_is_due();
    let pid = s.current_pid;
    let Some(p) = s.proc_mut(pid).filter(|p| p.pid != 0) else {
        return;
    };
    p.quantum_left = p.quantum_left.saturating_sub(1);
    if p.quantum_left == 0 {
        p.quantum_left = QUANTUM_TICKS;
    } else if !due {
        return;
    }
    NEED_RESCHED.store(true, Ordering::Release);
}

/// `f` on the process `pid`, or `T::default()` when there is none.
fn with_process<T: Default>(pid: u32, f: impl FnOnce(&mut Process) -> T) -> T {
    let _guard = IrqGuard::lock();
    sched_mut().proc_mut(pid).map(f).unwrap_or_default()
}

/// What `userland/turn.rs` asks: is this a program's system call, which can be
/// parked and resumed?
pub(super) fn can_park() -> bool {
    SCHED_ACTIVE.load(Ordering::Acquire)
        && with_process(current_pid(), |p| p.pid != 0 && p.state == State::Running)
}

/// Not to be picked before tick `tick`; 0: any time.
pub(super) fn sleep_until(tick: u64) {
    with_process(current_pid(), |p| p.wake_tick = tick);
}

/// Has the current process's sleep ended?
pub(super) fn is_due() -> bool {
    with_process(current_pid(), |p| p.wake_tick <= crate::pit::ticks())
}

/// End the sleep of `pid`: what it waits for may be there. Also from the tick.
pub(super) fn wake(pid: u32) {
    // Not 0, so that the next tick still sees a sleeper that is due.
    with_process(pid, |p| p.wake_tick = p.wake_tick.min(1));
}

/// Can anybody but the current process run now?
pub(super) fn somebody_is_due() -> bool {
    let _guard = IrqGuard::lock();
    sched_mut().next_ready(0).is_some()
}

pub(super) fn enter_operation(pid: u32) {
    with_process(pid, |p| p.operations += 1);
}

pub(super) fn leave_operation(pid: u32) {
    with_process(pid, |p| p.operations = p.operations.saturating_sub(1));
}

pub(super) fn in_operation(pid: u32) -> bool {
    with_process(pid, |p| p.operations > 0)
}

/// End `pid` when its operation is over, which it hurries.
pub(super) fn kill_later(pid: u32) {
    with_process(pid, |p| p.kill_pending = true);
    wake(pid);
}

pub(super) fn kill_pending(pid: u32) -> bool {
    with_process(pid, |p| p.kill_pending)
}

/// Has a process been ended that is still on its way out, and for which `f`
/// holds?
pub(super) fn is_ending(f: impl Fn(u32) -> bool) -> bool {
    let _guard = IrqGuard::lock();
    let ending = |p: &Process| p.is_allocated() && p.state != State::Exited && p.kill_pending;
    sched_mut().procs.iter().any(|p| ending(p) && f(p.pid))
}

/// Is `pid` a process that has not ended?
pub(super) fn is_alive(pid: u32) -> bool {
    with_process(pid, |p| p.is_allocated() && p.state != State::Exited)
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
    sched_mut()
        .proc(pid)
        .is_some_and(|process| process.is_allocated() && process.state != State::Exited)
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

    // Two opaque frame regions, carved from the test processes' own kernel
    // stacks. No `idt::Frame` field is read — layout-independent by design.
    let frame_idle = (kernel_stack_top(0) - 32) as *mut c_void;
    let frame_a = (kernel_stack_top(1) - 32) as *mut c_void;
    let frame_b = (kernel_stack_top(2) - 32) as *mut c_void;

    let pid_a = match spawn(0x1000, read_cr3()) {
        Some(pid) => pid,
        None => fatal("spawn A refused"),
    };
    let pid_b = match spawn(0x2000, read_cr3()) {
        Some(pid) => pid,
        None => fatal("spawn B refused"),
    };
    if !install_frame(pid_a, frame_a) || !install_frame(pid_b, frame_b) {
        fatal("install_frame refused");
    }
    {
        let _guard = IrqGuard::lock();
        let s = sched_mut();
        if let Some(p) = s.proc_mut(0) {
            p.saved_context = frame_idle;
        }
    }

    // PID0 → A → B → PID0: three switches, more than the required two.
    let r1 = schedule(frame_idle.cast::<InterruptFrame>());
    let r2 = schedule(frame_a.cast::<InterruptFrame>());
    let r3 = schedule(frame_b.cast::<InterruptFrame>());
    if r1 != frame_a.cast::<InterruptFrame>()
        || r2 != frame_b.cast::<InterruptFrame>()
        || r3 != frame_idle.cast::<InterruptFrame>()
    {
        fatal("RR returned the wrong frame");
    }
    if SWITCHES.load(Ordering::Relaxed).saturating_sub(before) < 2 {
        fatal("fewer than two context switches");
    }
    if current_pid() != 0 {
        fatal("PID0 did not resume as idle");
    }

    reset();
    prove_queue_capacity();
    reset();
    serial_println!("SCHED_OK"); // machine-checked by `cargo xtask smoke`
}

/// Capacity pin (F-top-1): the pid ring is fixed at `MAX_PROCS` and is never
/// compacted on reap (RR indices stay stable), so a shell that opens and
/// closes tabs accumulates dead entries until an append would index past the
/// array. Seven spawn/exit/reap cycles fill the ring; the eighth spawn must
/// compact the dead entries and succeed. Before compaction this exact
/// sequence panicked on `queue[MAX_PROCS]` and halted the machine.
fn prove_queue_capacity() {
    for _ in 0..(MAX_PROCS - 1) {
        let Some(pid) = spawn(0x3000, read_cr3()) else {
            fatal("queue proof: spawn refused below capacity");
        };
        if !exit(pid) {
            fatal("queue proof: exit refused");
        }
        reap_pcb(pid);
    }
    let Some(pid) = spawn(0x4000, read_cr3()) else {
        fatal("queue proof: spawn refused at capacity");
    };
    if !exit(pid) {
        fatal("queue proof: exit refused");
    }
    reap_pcb(pid);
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
            p.saved_context = core::ptr::null_mut();
        }
        // `fault_hook` already terminated the process (tombstone, console and
        // waitable record); keep this branch for any direct caller and make
        // the double termination idempotent. The loader frames above are
        // freed by this function only, so they are never skipped.
        if s.proc(pid)
            .is_some_and(|p| p.is_allocated() && p.state != State::Exited)
        {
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
            let start = s
                .queue_index(pid)
                .map_or(0, |index| (index + 1) % s.len.max(1));
            let mut candidate = s.next_ready(start).or_else(|| s.next_ready(0));
            if candidate.is_none() && super::spawn::has_parent(pid) {
                candidate = wait_for_timed_peer();
            }
            let s = sched_mut();
            match mmpolicy::fault_resume(super::spawn::has_parent(pid), candidate.is_some()) {
                mmpolicy::FaultResume::Ready => {
                    candidate.and_then(|index| resume_context(s, index))
                }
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
    let frame = s.procs[0].kernel_stack_top.saturating_sub(FRAME_SLOT_SIZE) as *mut InterruptFrame;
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
    s.procs[0].saved_context = frame.cast::<c_void>();
    crate::idt::set_tss_rsp0(s.procs[0].kernel_stack_top);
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
    let fs_base = with_current_process(|process| super::thread::incoming_fs(process)).unwrap_or(0);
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
