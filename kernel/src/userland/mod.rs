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
// `userptr::set_vm`, but neither is wired in this worktree yet. Keep the
// cross-build clean with `-D warnings` until those merges land; remove this
// allow once both call sites exist.
#![allow(dead_code)]

pub mod console;
pub mod elf;
pub mod fs;
pub mod gfx_event;
pub mod gfx_surface;
pub mod gfx_window;
pub mod ipc;
pub mod load;
pub mod log;
pub mod module;
pub mod net;
pub mod pipe;
pub mod process;
pub mod sched;
pub mod socket;
pub mod spawn;
pub mod syscall;
pub mod thread;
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

/// Adapter: the IDT's syscall hook is `fn(*mut Frame) -> *mut Frame`,
/// while `syscall::dispatch` returns an `i64` result it also writes into
/// `frame.rax`. The same frame resumes in place (hito 1, cooperative).
fn syscall_hook(frame: *mut crate::idt::Frame) -> *mut crate::idt::Frame {
    // SAFETY: the IDT owns the frame for the duration of the interrupt;
    // the hook is called only from vector 0x80 with a live stack frame.
    unsafe {
        let f = &mut *frame;
        if f.rax == syscall::NR_EXIT {
            let code = f.rdi as i64;
            let pid = sched::current_pid();

            // Check if this process has a parent (is a spawned child).
            // If so, terminate cleanly and let Waitpid collect the exit code.
            // If not (boot-proof/no-parent), take the hito-1 proof path back to PID0.
            if spawn::has_parent(pid) {
                // Spawned child with a parent: real Exit syscall path.
                // Terminate cleanly, release resources, Waitpid returns the code.
                let _ = spawn::terminate(pid, code);
                // Return to scheduler to continue with next ready process.
                return sched::schedule(frame);
            }

            // Boot-proof/no-parent path: for the smoke tests, Exit -> idle.
            // This line and the chain back to PID0 are load-bearing for the
            // 27-marker smoke; do not touch.
            serial_println!("syscall: exit({code}) -> back to idle");
            serial_println!("USER_RETURN_OK"); // `smoke-user` marker: the
            // user process reached Exit through int 0x80 and the dispatch
            // handed control to the scheduler (hito 1, cooperative).
            let _ = spawn::terminate(pid, code);
            return sched::exit_current(frame);
        }
        // Hito 2: Yield/Exit may switch tasks inside the dispatch;
        // resume with the frame the scheduler chose (rax handshake in
        // interrupts.S isr_common).
        syscall::dispatch_resume(f)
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
    let _ = spawn::terminate(sched::current_pid(), 1);
    sched::on_user_fault(frame, kind)
}

/// Install the userland boundary hooks. Called once after `arm_interrupts`.
pub(crate) fn install_hooks() {
    sched::init();
    crate::idt::register_syscall_hook(syscall_hook);
    crate::idt::register_sched_hooks(tick_hook, fault_hook);
}
