//! Userland boundary: syscall dispatch and untrusted user-pointer handling.
//!
//! The privilege transition itself (GDT6 + TSS, the `int 0x80` DPL3 gate,
//! the vector-128 stub and the IDT wiring) belongs to `m-privilege` and lives
//! in `entry.S` / `interrupts.S` / `idt.rs`. This module is deliberately
//! transport-agnostic: [`syscall::dispatch`] receives the already-saved
//! interrupt [`Frame`](crate::idt::Frame) and returns the syscall result.
//!
//! See `docs/syscall-abi.md` for the stable ABI.

// These are the kernel-side integration surface: `m-privilege` calls
// `syscall::dispatch` from the vector-128 arm and `m-scheduler` calls
// `userptr::publish`, but neither is wired in this worktree yet. Keep the
// cross-build clean with `-D warnings` until those merges land; remove this
// allow once both call sites exist.
#![allow(dead_code)]

pub mod access;
pub mod apps;
pub mod clip;
pub mod console;
pub(crate) mod driver_work;
pub mod elf;
mod file_memory;
pub mod fs;
pub mod gfx_event;
pub mod gfx_surface;
pub mod gfx_window;
pub mod ipc;
mod launch;
pub mod load;
pub mod log;
pub mod module;
pub mod net;
pub mod pipe;
pub mod process;
pub(crate) mod remote_files;
pub mod sched;
mod slots;
pub mod socket;
pub mod spawn;
pub mod storage;
pub mod syscall;
pub mod thread;
pub(crate) mod turn;
pub mod userptr;
pub mod vfs;
pub mod vgaservice;

/// ABI version for the kernel↔userland boundary (D-56, packet 48).
/// Must equal `mmpolicy::ABI_VERSION` and `userlib::ABI_VERSION`; the
/// `xtask` abi guard pins all four representations (kernel / userlib /
/// mmpolicy / docs). Bumped only by a ratified D-15 ledger amendment.
pub const ABI_VERSION: u32 = mmpolicy::ABI_VERSION;

/// Boot-time proof that the staged user ELF parses and maps (U1). `mirror`
/// enables the console pixel mirror before the handoff; desktop mode passes
/// `false` (packet 52 B2) so the compositor owns the whole panel.
pub(crate) fn boot_proof(mirror: bool) {
    load::boot_proof(mirror)
}

/// Shared NR_EXIT / last-thread termination path. Keeping one adapter means
/// a process that ends through `thread_exit` has exactly the historical
/// waitpid, marker, and boot-proof behavior of one that ends through `exit`.
#[inline(never)]
pub(crate) fn process_exit(frame: *mut crate::idt::Frame, code: i64) -> *mut crate::idt::Frame {
    let pid = sched::current_pid();
    if sched::leave_to_siblings(code) {
        return sched::schedule(frame);
    }
    let code = sched::end_code(code);
    if spawn::has_parent(pid) {
        let _ = spawn::terminate(pid, code);
        return sched::schedule(frame);
    }

    // After this one the machine goes off or starts again.
    storage::settle();
    // This line and the chain back to PID0 are load-bearing for the smoke.
    serial_println!("syscall: exit({code}) -> back to idle");
    serial_println!("USER_RETURN_OK");
    let _ = spawn::terminate(pid, code);
    sched::exit_current(frame)
}

/// Adapter: the IDT's syscall hook is `fn(*mut Frame) -> *mut Frame`,
/// while `syscall::dispatch` returns an `i64` result it also writes into
/// `frame.rax`. The same frame resumes in place (hito 1, cooperative).
fn syscall_hook(frame: *mut crate::idt::Frame) -> *mut crate::idt::Frame {
    // SAFETY: the IDT owns the frame for the duration of the interrupt;
    // the hook is called only from vector 0x80 with a live stack frame.
    unsafe {
        let f = &mut *frame;
        if f.rax == syscall::NR_EXIT {
            return process_exit(frame, f.rdi as i64);
        }
        // Killing oneself is an exit: returning here would resume a process
        // whose stack, files and mappings are already released.
        if f.rax == spawn::NR_KILL && [0, sched::current_pid()].contains(&(f.rdi as u32)) {
            return process_exit(frame, 0);
        }
        let me = sched::current_pid();
        // Yield/thread syscalls may switch tasks inside the dispatch.
        let next = syscall::dispatch_resume(f);
        // Killed in the middle of an operation, which is over now.
        if core::ptr::eq(next, frame) && sched::current_pid() == me && sched::kill_pending(me) {
            return process_exit(frame, 0);
        }
        if sched::current_pid() == 0 {
            return next;
        }
        sched::take_resched_frame(next).unwrap_or(next)
    }
}

/// Adapter for the PIT tick hook. `sched::on_tick` latches the
/// reschedule request without switching from IRQ context; `take_resched_frame`
/// consumes it at a safe point in a later milestone.
fn tick_hook(frame: *mut crate::idt::Frame) -> *mut crate::idt::Frame {
    sched::on_tick(frame);
    frame
}

/// A fault in CPL3 kills that process and returns to the scheduler; in
/// CPL0 the IDT keeps its `FATAL:`+halt behaviour (see `idt.rs`).
fn fault_hook(frame: *mut crate::idt::Frame, kind: &str) -> *mut crate::idt::Frame {
    // A fault has no user-supplied exit code; use the ABI's plain nonzero
    // failure status while keeping explicit Kill termination at status 0.
    if sched::leave_to_siblings(1) {
        return sched::schedule(frame);
    }
    let pid = sched::current_pid();
    if !spawn::has_parent(pid) {
        storage::settle(); // as in `process_exit`
    }
    let _ = spawn::terminate(pid, 1);
    sched::on_user_fault(frame, kind)
}

/// Install the userland boundary hooks. Called once after `arm_interrupts`.
pub(crate) fn install_hooks() {
    sched::init();
    crate::idt::register_syscall_hook(syscall_hook);
    crate::idt::register_sched_hooks(tick_hook, fault_hook);
}
