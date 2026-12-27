//! A program of the store loads itself (issue #65).
//!
//! `spawn_path` only makes its process and answers at once: the desktop that
//! asks goes on while a slow disk reads the program. The process starts in the
//! kernel, in [`load_myself`], on its own stack and with the kernel's page
//! table; it reads its file, maps it, and enters ring 3 for good. If it cannot,
//! it ends with the errno as its exit code, as `spawn_path` answered before.
//!
//! [`save_and_end`] is the other end: a program that is ended goes back into
//! the kernel for good, to save its files.

use mmpolicy::apps::{MAX_PATH, Name};

use super::spawn::{self, ARGV_STRINGS_CAP};
use super::syscall::EFAULT;
use super::{access, apps, sched, slots, turn};

/// What a process has to load.
#[derive(Clone, Copy)]
struct Order {
    name: Name,
    argv: [u8; ARGV_STRINGS_CAP],
    argv_len: usize,
    parent: u32,
}

/// What a process of the store has here, as a part of its block (`slots.rs`).
pub(super) struct Launch {
    /// The program that it is, or is about to be.
    name: Option<Name>,
    order: Option<Order>,
}

impl Launch {
    pub(super) const NONE: Self = Self {
        name: None,
        order: None,
    };
}

/// Is `pid` the program `name`, as the store has it?
pub(super) fn runs(pid: u32, name: &Name) -> bool {
    slots::with_launch(pid, |launch| launch.name.as_ref() == Some(name)).unwrap_or(false)
}

/// Make a process that loads the program `name`. `None` when the table is full or
/// there is no memory.
/// `argv` was checked ([`spawn::argv_fits`]).
pub(super) fn start(name: Name, argv: &[u8], parent: u32) -> Option<u32> {
    let pid = sched::spawn_in_kernel(load_myself)?;
    let mut copy = [0; ARGV_STRINGS_CAP];
    copy[..argv.len()].copy_from_slice(argv);
    slots::with_launch(pid, |launch| {
        // From now on, and not once it is loaded: others run meanwhile, and
        // what they may do to a program depends on which one it is.
        launch.name = Some(name);
        launch.order = Some(Order {
            name,
            argv: copy,
            argv_len: argv.len(),
            parent,
        });
    });
    Some(pid)
}

/// The first thing such a process runs, with interrupts off.
#[inline(never)] // a row of the stack budget gate
extern "C" fn load_myself() -> ! {
    let pid = sched::current_pid();
    match program(pid) {
        Ok(program) => sched::become_program(program),
        Err(errno) => {
            // Killed meanwhile: the exit code of any killed process.
            let code = if turn::dying() { 0 } else { errno };
            let _ = spawn::terminate(pid, code);
            turn::leave()
        }
    }
}

/// The end of a program that somebody else ended with files to save
/// ([`sched::divert`]): it saves them, and then nothing of it is left.
#[inline(never)] // a row of the stack budget gate
pub(super) extern "C" fn save_and_end() -> ! {
    // The exit code of any killed process.
    let _ = spawn::terminate(sched::current_pid(), 0);
    turn::leave()
}

#[inline(never)] // a row of the stack budget gate
fn program(pid: u32) -> Result<sched::Program, i64> {
    let order = slots::with_launch(pid, |launch| launch.order.take());
    let order = order.flatten().ok_or(EFAULT)?;
    let clock = apps::Stopwatch::start();
    // The disk makes this wait, and others run meanwhile.
    let operation = turn::Operation::begin();
    let file = apps::open(&order.name)?;
    let read = clock.elapsed();
    access::wait_for_roots(pid, order.parent);
    if turn::dying() {
        return Err(0);
    }
    drop(operation);
    // From here to ring 3 nobody else runs.
    let argv = &order.argv[..order.argv_len];
    let program = spawn::load_into(pid, file.bytes(), argv, order.parent)?;
    let mut path = [0; MAX_PATH];
    let path = order.name.path(&mut path).as_bytes();
    apps::report_load(path, file.bytes().len(), read, clock);
    Ok(program)
}
