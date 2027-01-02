//! Hito 6 — process creation, `waitpid`/`kill` and the hito-6 dispatch chain
//! (syscalls 22..=27: Spawn, Waitpid, Kill, IpcSend, IpcRecv, IpcClose).
//!
//! `Spawn(path, argv)` resolves `path` against the user volume's executable
//! registry; `SpawnPath` also takes a program of the store ([`super::apps`]) or
//! a file of the user volume. Both reuse the hito-1 ELF loader ([`super::load::load`], which parses
//! through `elf::parse`), writes the caller's `argv` into the child's own
//! stack and creates a fresh PCB with `sched::spawn_with_stack`. The
//! child starts `Ready`, so the caller decides when it runs by yielding —
//! there is no implicit context switch inside a syscall.
//!
//! `Waitpid(pid, opts)` is a bounded poll: it returns [`EBUSY`] (`-16`) while
//! the child is alive, and its caller loops with `Yield` until the
//! child terminates. Each exited child can be reaped only once. `Kill(0)` is
//! `Exit(0)` (`syscall_hook` routes it there) and never returns. Every termination releases the process's owned resources
//! before publishing its waitable status.
//!
//! The integrator only has to chain one call into `syscall.rs`'s default arm:
//!
//! ```text
//! .or_else(|| crate::userland::spawn::dispatch_spawn(
//!     n, [frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9]))
//! ```
//!
//! plus the two `mod` lines in `userland/mod.rs`. Everything here is
//! fail-closed: every user pointer goes through [`super::userptr`], paths go
//! through the volume's validator and handles are opaque. No `unwrap`, no
//! panicking arithmetic; the only heap is that of the child records, which are
//! as many as there is memory for (issue #93).

use core::alloc::Layout;
use core::cell::UnsafeCell;
use core::ptr::{addr_of_mut, null_mut};
use core::sync::atomic::{
    AtomicBool, AtomicI64, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering,
};

use super::apps;
use super::launch;
use super::load::LoadError;
use super::pipe::{self, Stdio};
use super::sched::{self, current_pid};
use super::syscall::{E2BIG, EAGAIN, EFAULT, EINVAL, ENOENT, ENOEXEC, ENOMEM, EPERM};
use super::userptr;
use super::vfs;
use crate::memory::{self, USER_END, UserMapError};
use mmpolicy::stack::{self, Stack};

// --- Stable syscall numbers (mirrored in `userlib`) ------------------------
/// `Spawn(path: *const u8, path_len: u64, argv: *const u8, argv_len: u64) -> pid`
pub const NR_SPAWN: u64 = 22;
/// `Waitpid(pid: u32, opts: u64) -> exit_code`
pub const NR_WAITPID: u64 = 23;
/// `Kill(pid: u32) -> i64` (`pid == 0` means self)
pub const NR_KILL: u64 = 24;

/// `SpawnPath(path: *const u8, path_len: u64, argv: *const u8, argv_len: u64) -> pid` (61).
/// ELF image path + NUL-separated argv only (no envp, no fd_map in first slice).
pub const NR_SPAWN_PATH: u64 = 61;

/// `SpawnStdio(path: *const u8, path_len: u64, argv: *const u8, argv_len: u64,
/// stdio: *const u8, stdio_len: u64) -> pid` (94): [`NR_SPAWN_PATH`] with what the
/// child has as 0, 1 and 2, and no other pipe end of the caller.
pub const NR_SPAWN_STDIO: u64 = 94;

/// `proc_args(out: *mut u8, out_len: u64) -> bytes written` (D-15: 50).
pub const NR_PROC_ARGS: u64 = 50;

/// `wait_any(out_pid: *mut u8, out_len: u64, opts: u64) -> exit code` (D-15: 59).
pub const NR_WAIT_ANY: u64 = 59;

/// `proc_args` record: magic, version, `argc`, `envc`, the high byte of `argc`,
/// then one little-endian `u16` byte offset per string, then the NUL-terminated
/// payload (`argv[0..argc]`, then `envp[0..envc]`). `envc` is 0 in this
/// slice because no spawn path carries an environment yet; the field and its
/// offset slot are reserved so the contract does not change when one does.
const ARGS_MAGIC: [u8; 4] = *b"ARGV";
const ARGS_VERSION: u8 = 1;
const ARGS_HEADER_LEN: usize = 8;

/// Poll again later: the named child is still alive.
///
/// The **value** predates the unified errno table and is deliberately *not*
/// the unified `EAGAIN` (`-11`, owned by `net.rs` for "no data ready").
/// `-16` is Linux's `EBUSY`, so the name says what the number is on Linux
/// while this doc says what it means here — the two markers can never be
/// confused by a caller. The number is frozen: changing it would silently
/// change every live `Waitpid` caller, so it stays `-16` until a migration
/// can update the producers and the consumers in one change.
pub const EBUSY: i64 = -16;
/// Non-blocking `Waitpid`: return `0` instead of [`EBUSY`].
pub const WNOHANG: u64 = 1;

/// The name of the boot module `hello`, whatever program the image stages
/// there. In the first boot of `smoke-user` that is `user/net`, which starts
/// itself again: parent and child share one code base with separate PCBs/CR3s.
/// In the std boot it is `std-rt`, the child that `std-smoke` starts.
pub const CHILD_IMAGE: &[u8] = b"/CHILD.ELF";
/// UAL-9 multi-ELF init: the init ELF module name (captured as `init`).
pub const INIT_IMAGE: &[u8] = b"/INIT.ELF";

/// Where the child's argv header is written ([`stack::HEADER_BYTES`]): the very
/// top of its stack. Each process has a stack of its own size, but they all end
/// at the same address, so this one is the same for every program; `userlib`
/// has it too. The strings are right below, and the header says where.
///
/// The loader maps zeroed RW pages there, so a program that was never spawned
/// reads `argc == 0`.
pub const ARGV_BASE: u64 = USER_END - stack::HEADER_BYTES;
// The largest record of `proc_args` fits in one call.
const _: () = assert!(stack::MAX_RECORD as usize <= userptr::MAX_IO_LEN);
const _: () = assert!(stack::RECORD_HEADER_BYTES as usize == ARGS_HEADER_LEN);

/// One child record. `pid == 0` means free. It is found by its whole pid, so a
/// stale pid can never alias another parent's child.
struct Child {
    pid: AtomicU32,
    parent: AtomicU32,
    state: AtomicU8,
    code: AtomicI64,
    /// The process's page-table root, the end of its image and the base of its
    /// stack. They are kept here because its PCB may be in use again before it is
    /// reaped.
    root: AtomicU64,
    image_end: AtomicU64,
    stack_base: AtomicU64,
    /// It is a program of the store.
    from_store: AtomicBool,
}

impl Child {
    const fn new() -> Self {
        Self {
            pid: AtomicU32::new(0),
            parent: AtomicU32::new(u32::MAX),
            state: AtomicU8::new(0),
            code: AtomicI64::new(0),
            root: AtomicU64::new(0),
            image_end: AtomicU64::new(0),
            stack_base: AtomicU64::new(0),
            from_store: AtomicBool::new(false),
        }
    }
}

const CHILD_ALIVE: u8 = 1;
const CHILD_EXITED: u8 = 2;
const CHILD_REAPED: u8 = 3;

/// Child records in one piece of memory, and the next piece.
struct Children {
    records: [Child; proctable::FIRST_PLACES],
    next: AtomicPtr<Children>,
}

impl Children {
    const fn new() -> Self {
        Self {
            records: [const { Child::new() }; proctable::FIRST_PLACES],
            next: AtomicPtr::new(null_mut()),
        }
    }

    fn next(&self) -> Option<&'static Self> {
        // SAFETY: null, or a piece that `add_records` filled before it stored
        // the pointer, and that is never freed. It is only atomics, so shared
        // references are all that anybody has.
        unsafe { self.next.load(Ordering::Acquire).as_ref() }
    }
}

/// The first piece. More come when all of its records are taken, and stay for
/// the next time: a reference to a record is good for ever.
static CHILDREN: Children = Children::new();

fn pieces() -> impl Iterator<Item = &'static Children> {
    core::iter::successors(Some(&CHILDREN), |piece| piece.next())
}

fn children() -> impl Iterator<Item = &'static Child> {
    pieces().flat_map(|piece| &piece.records)
}

/// Another piece of free records, and the first of them. `None` without memory.
#[inline(never)] // a row of the stack budget gate
fn add_records() -> Option<&'static Child> {
    let last = pieces().last()?;
    let new = crate::heap::alloc_for_program(Layout::new::<Children>())?.cast::<Children>();
    let at = new.as_ptr();
    // SAFETY: a new allocation of this layout that nobody else knows. Both of its
    // fields are written here, before anybody can reach it, one record at a time:
    // a whole piece is too large for this stack.
    unsafe {
        let records = addr_of_mut!((*at).records).cast::<Child>();
        for index in 0..proctable::FIRST_PLACES {
            records.add(index).write(Child::new());
        }
        addr_of_mut!((*at).next).write(AtomicPtr::new(null_mut()));
    }
    // System calls and the boot path, one at a time: nobody else added one.
    last.next.store(at, Ordering::Release);
    last.next()?.records.first()
}

/// Reap the exited children whose parent is gone: nobody is left to wait for
/// them. It runs when any process ends, waits or starts another.
///
/// The current process is left for the next time: that is an orphan inside its
/// own [`terminate`], which still needs its slot and its stack to switch away.
/// One that never got a program has the kernel's address space, so whether its
/// own is loaded does not tell. The other ones are dead and not loaded, which
/// is all that [`reap`] needs.
///
/// `#[inline(never)]`: a row of the stack budget gate.
#[inline(never)]
fn reap_orphans() {
    for child in children() {
        if child.pid.load(Ordering::Relaxed) != 0
            && child.state.load(Ordering::Acquire) == CHILD_EXITED
            && !sched::process_is_live(child.parent.load(Ordering::Relaxed))
            && child.pid.load(Ordering::Relaxed) != current_pid()
            && !memory::is_loaded(child.root.load(Ordering::Relaxed))
        {
            let _ = reap(child);
        }
    }
}

/// A free record. `None`: there is no memory for one more.
#[inline(always)] // so that the stack budget gate sees who calls `add_records`
fn free_record() -> Option<&'static Child> {
    reap_orphans();
    children()
        .find(|c| c.pid.load(Ordering::Relaxed) == 0)
        .or_else(add_records)
}

fn find_child(parent: u32, pid: u32) -> Option<&'static Child> {
    children().find(|c| {
        c.pid.load(Ordering::Relaxed) == pid
            && c.parent.load(Ordering::Relaxed) == parent
            && c.pid.load(Ordering::Relaxed) != 0
    })
}

/// Find a record by child pid alone (used when a child terminates itself and
/// does not know which slot it occupies).
fn find_by_pid(pid: u32) -> Option<&'static Child> {
    if pid == 0 {
        return None;
    }
    children().find(|c| c.pid.load(Ordering::Relaxed) == pid)
}

/// Who started `pid`; `None` for a process that nobody did.
pub(super) fn parent(pid: u32) -> Option<u32> {
    let parent = find_by_pid(pid)?.parent.load(Ordering::Relaxed);
    (parent != u32::MAX).then_some(parent)
}

/// Check if a process has a parent (is a spawned child rather than the boot-proof).
/// This is used to distinguish between real Exit (for spawned children) and
/// the boot-proof exit path (for the initial process that starts the smoke tests).
pub(crate) fn has_parent(pid: u32) -> bool {
    parent(pid).is_some()
}

/// Transition one child record to its terminal state without overwriting an
/// earlier status. The code is published before the state, matching the
/// acquire load in `waitpid`.
fn publish_exit(pid: u32, code: i64) {
    let Some(child) = find_by_pid(pid) else {
        return;
    };
    if child.state.load(Ordering::Acquire) != CHILD_ALIVE {
        return;
    }
    child.code.store(code, Ordering::Relaxed);
    child.state.store(CHILD_EXITED, Ordering::Release);
}

/// Consume an exited record exactly once. `CHILD_REAPED` also keeps the
/// wait-any scan from finding a slot again after its pid has been cleared.
/// After successful reap, recycles the PCB slot for reuse and frees the memory
/// of the process.
///
/// This is where its memory can go: it is dead, so its address space is never
/// loaded again, and the one loaded now is another: that of the process whose
/// system call or end this is, or the kernel's on the boot path. Its own end is
/// too early, because the kernel still runs on that address space.
///
/// `#[inline(never)]`: a row of the stack budget gate.
#[inline(never)]
fn reap(child: &Child) -> Option<i64> {
    if child.pid.load(Ordering::Relaxed) == 0
        || child
            .state
            .compare_exchange(
                CHILD_EXITED,
                CHILD_REAPED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return None;
    }
    let code = child.code.load(Ordering::Relaxed);
    let pid = child.pid.load(Ordering::Relaxed);
    child.parent.store(u32::MAX, Ordering::Relaxed);
    child.pid.store(0, Ordering::Release);
    // Recycle the PCB slot after the child record has been consumed.
    // This allows PID reuse with generation checking to prevent stale handles.
    if pid != 0 {
        crate::userland::sched::reap_pcb(pid);
    }
    super::gfx_surface::release_dead();
    let root = child.root.swap(0, Ordering::Relaxed);
    let image_end = child.image_end.swap(0, Ordering::Relaxed);
    let stack_base = child.stack_base.swap(0, Ordering::Relaxed);
    if root != 0 {
        match memory::free_user_space(root, image_end, stack_base) {
            // The lane that opens and closes a program compares this count. What
            // it saved in a file is not memory that it kept.
            Some(released) if child.from_store.load(Ordering::Relaxed) => serial_println!(
                "apps: pid {pid} gave back {} frames, {} kept, {} free, heap {}",
                released.freed,
                released.kept,
                memory::free_count() + super::file_memory::held(),
                crate::heap::used()
            ),
            Some(released) if released.kept == 0 => {}
            _ => serial_println!("spawn: process {pid} did not give back all its memory"),
        }
    }
    Some(code)
}

/// Terminate a real scheduler process, release everything it owns, and only
/// then make its child record waitable. The PCB and the address space stay
/// until [`reap`].
///
/// A process that another one ends while threads of it are in the middle of an
/// operation finishes that first, because its stack is what releases the disk or the network. One that
/// leaves files to save does that itself, in the kernel
/// ([`launch::save_and_end`]): the one that ends it does not wait for the disk.
/// `true` in both cases as well, and its record becomes waitable later.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn terminate(pid: u32, code: i64) -> bool {
    if pid == 0 || !sched::is_alive(pid) {
        return false;
    }
    let own = pid == current_pid();
    if !own && sched::in_operation(pid) {
        sched::kill_later(pid, code);
        return true;
    }
    if !own && super::fs::has_unsaved(pid) && sched::divert(pid, launch::save_and_end) {
        return true;
    }
    // The disk makes it wait, which only a live process can.
    if super::fs::release_pid(pid) && own {
        super::storage::commit(None);
    }
    // Here, where the timer may come in, and not with the scheduler in the middle
    // of a change: a process may have most of the memory.
    super::syscall::mm::drain(pid);
    if !sched::exit(pid) {
        return false;
    }

    super::net::release_pid(pid);
    pipe::release_pid(pid);
    super::ipc::release_pid(pid);
    super::console::release_pid(pid);
    publish_exit(pid, code);
    // Its own children that ended before it have nobody to wait for them now.
    reap_orphans();
    true
}

/// The arguments of a system call that starts a program, as [`write_argv`] takes
/// them, for a child with a stack of `stack_size` bytes. `E2BIG`: they do not fit
/// in it ([`stack::argv_fits`]), and nothing is cut off. `EFAULT`: the last one
/// has no NUL.
fn user_argv<'a>(argv: u64, len: u64, stack_size: u64) -> Result<&'a [u8], i64> {
    // There is one at least, or `EFAULT` below. Before any byte is read.
    if len > 0 && !stack::argv_fits(stack_size, 1, len) {
        return Err(E2BIG);
    }
    let argv = userptr::validated_slice(argv, len as usize)?;
    if argv.last() != Some(&0) {
        return Err(EFAULT);
    }
    if !stack::argv_fits(stack_size, count_args(argv), len) {
        return Err(E2BIG);
    }
    Ok(argv)
}

fn count_args(argv: &[u8]) -> u64 {
    argv.iter().filter(|byte| **byte == 0).count() as u64
}

/// Write `argc`, the first two argv pointers, the parent pid and the flat
/// NUL-separated strings at the top of the child's stack, which starts below them
/// from now on. `argv` comes from [`user_argv`], for a stack of this size.
fn write_argv(
    space: &memory::UserPageTable,
    stack: &mut Stack,
    argv: &[u8],
    parent: u32,
) -> Result<(), i64> {
    let (strings, started) = stack.with_strings(argv.len() as u64);
    let second = argv
        .iter()
        .position(|b| *b == 0)
        .map(|nul| nul + 1)
        .filter(|at| *at < argv.len())
        .map_or(0, |at| strings + at as u64);
    let mut header = [0u8; stack::HEADER_BYTES as usize];
    let words = [count_args(argv), strings, second, u64::from(parent)];
    for (place, word) in header.as_chunks_mut::<8>().0.iter_mut().zip(words) {
        *place = word.to_le_bytes();
    }
    write_to_child(space, ARGV_BASE, &header)?;
    write_to_child(space, strings, argv)?;
    *stack = started;
    Ok(())
}

/// Copy `bytes` to the address `at` of a process that does not run yet.
fn write_to_child(space: &memory::UserPageTable, mut at: u64, mut bytes: &[u8]) -> Result<(), i64> {
    while !bytes.is_empty() {
        let page = at & !(memory::FRAME_SIZE - 1);
        let offset = (at - page) as usize;
        let room = memory::FRAME_SIZE as usize - offset;
        let (piece, rest) = bytes.split_at(bytes.len().min(room));
        let (frame, _) = memory::user_page_frame(space, page).ok_or(EFAULT)?;
        // SAFETY: `user_page_frame` proved this page is mapped in the freshly
        // built child table, so `frame` is a 4 KiB frame that only the child
        // owns, reachable through the kernel identity map; `offset + piece.len()`
        // is at most its size. `piece` is the caller's memory or the kernel's,
        // never that frame, and nobody else sees the child before its spawn is
        // published. Single core, IF=0.
        unsafe {
            let to = (frame.start_phys() as *mut u8).add(offset);
            core::ptr::copy_nonoverlapping(piece.as_ptr(), to, piece.len());
        }
        at += piece.len() as u64;
        bytes = rest;
    }
    Ok(())
}

/// What the spawn sequence did with the loaded process in the load scratch.
enum Spawned {
    /// The child PCB exists; the scratch is released, not destroyed.
    Pid(u32),
    /// `write_argv` failed: the child's frames must be freed.
    Fault,
    /// There was no memory for the PCB, or no PID: the child's frames must be freed.
    NoPcb,
}

/// What `spawn_path` answers for a program that could not be loaded.
fn load_errno(error: LoadError) -> i64 {
    match error {
        LoadError::NoFrames | LoadError::Map(UserMapError::NoFrames) => ENOMEM,
        // A valid program with more pages than one process may have.
        LoadError::Map(UserMapError::TableLimit) => E2BIG,
        LoadError::ScratchBusy => EAGAIN,
        LoadError::BadElf(_)
        | LoadError::Map(_)
        | LoadError::Overflow
        | LoadError::MissingMapping(_)
        | LoadError::StackOverlap => ENOEXEC,
    }
}

/// Load an ELF image into the shared scratch and spawn it.
/// Single loader call site for every spawn (a boot module, a program of the
/// store, a file) so the per-PID chain remains enumerated by the mmpolicy pin.
#[inline(never)] // a row of the stack budget gate
fn start(
    raw: &[u8],
    argv: &[u8],
    stack_size: u64,
    record: &Child,
    parent: u32,
    stdio: Option<&Stdio>,
) -> Result<u32, i64> {
    // The loaded process lives in `load`'s static scratch, not on this
    // per-PID stack (the pre-scratch `NR_SPAWN` chain was the kernel's
    // deepest stack user). Fail-closed: a refused load leaves the scratch
    // untouched, so the outcome below always knows which cleanup to run.
    super::load::load(raw, stack_size).map_err(load_errno)?;
    let outcome = super::load::with_loaded(|proc| {
        if write_argv(&proc.space, &mut proc.stack, argv, parent).is_err() {
            return Spawned::Fault;
        }
        let cr3 = proc.space.root.start_phys();
        let entry = proc.entry;
        match sched::spawn_with_stack(entry, cr3, proc.stack) {
            Some(pid) => Spawned::Pid(pid),
            None => Spawned::NoPcb,
        }
    });
    match outcome {
        // The child's frames now belong to its record, and `reap` frees them.
        // Console ownership is deliberately not inherited: the
        // foreground parent keeps its token, while a child may only claim a
        // currently unowned one.
        Some(Spawned::Pid(pid)) => {
            super::load::release_loaded();
            commit_child(record, pid, parent, stdio);
            Ok(pid)
        }
        Some(Spawned::Fault) => {
            super::load::destroy_loaded();
            Err(EFAULT)
        }
        Some(Spawned::NoPcb) => {
            super::load::destroy_loaded();
            Err(sched::spawn_errno())
        }
        // Unreachable behind the successful `load` above; failing closed
        // costs nothing and keeps the scratch bookkeeping honest.
        None => {
            super::load::destroy_loaded();
            Err(EINVAL)
        }
    }
}

/// Map `raw` for `pid`, which is loading itself, and leave its memory in its
/// record: from here on [`reap`] frees it.
#[inline(never)] // a row of the stack budget gate
pub(super) fn load_into(
    pid: u32,
    raw: &[u8],
    argv: &[u8],
    stack_size: u64,
    parent: u32,
) -> Result<sched::Program, i64> {
    super::load::load(raw, stack_size).map_err(load_errno)?;
    let program = super::load::with_loaded(|process| {
        write_argv(&process.space, &mut process.stack, argv, parent).ok()?;
        Some(sched::Program {
            cr3: process.space.root.start_phys(),
            entry: process.entry,
            stack: process.stack,
        })
    });
    let record = children().find(|child| child.pid.load(Ordering::Relaxed) == pid);
    let (Some(Some(program)), Some(record)) = (program, record) else {
        super::load::destroy_loaded();
        return Err(EFAULT);
    };
    super::load::release_loaded();
    let end = memory::user_load_bounds(program.cr3, program.stack).map_or(0, |(_, end)| end);
    record.root.store(program.cr3, Ordering::Relaxed);
    record.image_end.store(end, Ordering::Relaxed);
    record
        .stack_base
        .store(program.stack.base, Ordering::Relaxed);
    Ok(program)
}

fn sys_spawn(path_ptr: u64, path_len: u64, argv_ptr: u64, argv_len: u64) -> i64 {
    if path_len == 0 || path_len > vfs::MAX_PATH as u64 {
        return EINVAL;
    }
    let Some(record) = free_record() else {
        return EINVAL; // no memory, as below
    };
    let path = match userptr::validated_slice(path_ptr, path_len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };
    if let Err(e) = vfs::validate_path(path).and_then(|()| super::access::check_spawn()) {
        return e;
    }
    // Only registered executable module names are spawnable (UAL-9
    // multi-ELF init substrate: hello + init). An unknown path is a lookup
    // failure, not a silent fallback to whatever module was staged.
    let raw = if path == CHILD_IMAGE {
        super::module::hello_bytes()
    } else if path == INIT_IMAGE {
        super::module::init_bytes()
    } else {
        return EINVAL;
    };
    let raw = match raw {
        Some(bytes) => bytes,
        None => return EINVAL, // this boot carries no such executable module
    };
    let stack_size = memory::stack_size_now();
    let argv = match user_argv(argv_ptr, argv_len, stack_size) {
        Ok(b) => b,
        Err(e) => return e,
    };
    match start(raw, argv, stack_size, record, current_pid(), None) {
        Ok(pid) => i64::from(pid),
        // This number keeps the answers it always had: `EPERM` when there is no
        // PID and `EINVAL` for an image that cannot be loaded.
        Err(EAGAIN) => EPERM,
        Err(ENOEXEC | E2BIG | ENOMEM) => EINVAL,
        Err(e) => e,
    }
}

/// Publish the spawned child's record and hand it the caller's pipe ends
/// (S3 inheritance, `pipe::inherit`), or only those of `stdio`. Runs before the parent can yield, so the
/// child — still `Ready` — always sees the ends it inherited.
fn commit_child(child: &Child, pid: u32, parent: u32, stdio: Option<&Stdio>) {
    match stdio {
        Some(stdio) => pipe::give(parent, pid, stdio),
        None => pipe::inherit(parent, pid),
    }
    child.pid.store(pid, Ordering::Relaxed);
    child.parent.store(parent, Ordering::Relaxed);
    child.code.store(0, Ordering::Relaxed);
    // A process that still has to load itself has none of its own yet.
    let (root, image_end, stack_base) = sched::address_space(pid)
        .filter(|&(_, image_end, _)| image_end != 0)
        .unwrap_or((0, 0, 0));
    child.root.store(root, Ordering::Relaxed);
    child.image_end.store(image_end, Ordering::Relaxed);
    child.stack_base.store(stack_base, Ordering::Relaxed);
    child.from_store.store(false, Ordering::Relaxed);
    child.state.store(CHILD_ALIVE, Ordering::Release);
}

/// The parent of a process that the kernel itself started. It is no process, so
/// nobody waits for such a child, and [`reap_orphans`] gives its place back.
const KERNEL: u32 = u32::MAX - 1;

/// Record a process the kernel itself started. It has a parent, [`KERNEL`]: its
/// end then resumes the other processes instead of ending the boot process's
/// chain. `false` without memory for the record.
pub(crate) fn adopt(pid: u32) -> bool {
    let Some(record) = free_record() else {
        return false;
    };
    commit_child(record, pid, KERNEL, None);
    true
}

fn sys_waitpid(pid: u32, opts: u64) -> i64 {
    // The shell asks all the time, so an orphan that ends goes away soon.
    reap_orphans();
    let parent = current_pid();
    if pid == 0 {
        // Wait for any child of this process (lowest live pid wins).
        for child in children() {
            if child.parent.load(Ordering::Relaxed) == parent
                && let Some(code) = reap(child)
            {
                return code;
            }
        }
        if opts & WNOHANG != 0 {
            return 0;
        }
        return EBUSY;
    }
    let Some(child) = find_child(parent, pid) else {
        return EINVAL;
    };
    match child.state.load(Ordering::Acquire) {
        CHILD_EXITED => reap(child).unwrap_or(EINVAL),
        _ if opts & WNOHANG != 0 => 0,
        _ => EBUSY,
    }
}

fn sys_kill(pid: u32) -> i64 {
    let me = current_pid();
    if pid == 0 || pid == me {
        if me == 0 {
            return EPERM; // PID0 is the ring-0 idle context, never killable
        }
        return if terminate(me, 0) { 0 } else { EPERM };
    }
    match find_child(me, pid) {
        Some(child) if child.state.load(Ordering::Acquire) == CHILD_ALIVE => {
            if terminate(pid, 0) {
                0
            } else {
                EPERM
            }
        }
        _ => EPERM,
    }
}

/// Read scratch for the one `SpawnPath` ELF (`vfs::FILE_CAP`), one per boot.
///
/// The release-derived stack gate measured `dispatch_spawn` at 4,232 B — a
/// `subq $4096` for this read plus the argv record — which put the `spawn`
/// (7,407 B) and `teardown-kill` (8,415 B) chains over STOP 6. `vfs` keeps a
/// slot's bytes as `AtomicU8`s, so it exposes no contiguous view, and
/// [`super::load::load`] parses one whole image, so the copy cannot be
/// chunked: the buffer just must not live on the per-PID stack.
///
/// Discipline mirrors `load::LOADED`: RFLAGS.IF is saved and masked for the
/// whole borrow (the boot path arms interrupts, so this is *established* by
/// the guard, not assumed), the closure cannot carry the borrow out, and the
/// `BUSY` latch turns a re-entrant use into a refusal instead of an alias.
/// A panic leaves `BUSY` set, which is benign: the kernel is dead.
struct ElfBufCell(UnsafeCell<[u8; vfs::FILE_CAP]>);

// SAFETY: the cell is reachable only through `with_elf_buf`, whose `&mut`
// borrow is tied to a live `IrqGuard` (IF masked, single boot core) and to
// the `BUSY` latch, so no two mutable borrows can overlap.
unsafe impl Sync for ElfBufCell {}

static ELF_BUF: ElfBufCell = ElfBufCell(UnsafeCell::new([0u8; vfs::FILE_CAP]));
static ELF_BUF_BUSY: AtomicBool = AtomicBool::new(false);

const RFLAGS_IF: u64 = 1 << 9;

/// Save IF and mask interrupts, restoring the caller's IF on drop. A guard
/// entered with IF already clear restores IF=0, so nesting (this closure calls
/// `load::load`, which takes its own guard) can never re-enable them early.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn lock() -> Self {
        let flags: u64;
        // SAFETY: `pushfq` reads RFLAGS without changing it and `cli` masks
        // maskable interrupts on this single core. No `nostack` — `pushfq`
        // touches the stack. No `preserves_flags`: `cli` changes IF.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        Self { flags }
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        if self.flags & RFLAGS_IF != 0 {
            // SAFETY: IF was set when the guard was created, so re-enabling
            // restores exactly the caller's interrupt state.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
    }
}

/// Run `f` with the shared ELF read buffer. `None` when the buffer is already
/// borrowed: unreachable on this single core (every syscall frame runs IF=0
/// and no interrupt handler spawns), so the refusal is the fail-closed
/// answer rather than an aliased `&mut`.
#[inline(never)] // a row of the stack budget gate
fn with_elf_buf<R>(f: impl FnOnce(&mut [u8; vfs::FILE_CAP]) -> R) -> Option<R> {
    let guard = IrqGuard::lock();
    if ELF_BUF_BUSY.swap(true, Ordering::Acquire) {
        return None;
    }
    // SAFETY: the latch proved no other borrow of `ELF_BUF` exists, IF is
    // masked for this window, and `f` returns `R` — never a borrow of the
    // buffer — so the reference cannot escape this scope.
    let out = f(unsafe { &mut *ELF_BUF.0.get() });
    ELF_BUF_BUSY.store(false, Ordering::Release);
    // The guard drops here, after the borrow ended: IF is never restored
    // while the buffer is reachable.
    drop(guard);
    Some(out)
}

/// `spawn_path(path, argv) -> pid`: a boot module, a program of the store or a
/// file of the user volume, and argv only (no envp). A program of the store is
/// only read after the answer; if that fails, the process ends with the errno
/// ([`launch`]). Each refusal has its own
/// errno, so that the desktop can say what is wrong; `EPERM` is only for a path
/// that leaves the volume or a file that the caller may not use.
///
/// `spawn_stdio` (`mapped`) is the same with a map, checked first: a refused map
/// makes no process.
fn sys_spawn_path(args: [u64; 6], mapped: bool) -> i64 {
    let [path, path_len, argv, argv_len, map, map_len] = args;
    let stdio = if mapped {
        match pipe::requested_stdio(map, map_len) {
            Ok(stdio) => Some(stdio),
            Err(errno) => return errno,
        }
    } else {
        None
    };
    let mut loads = 0;
    let spawned = loop {
        match spawn_path(path, path_len, argv, argv_len, stdio.as_ref()) {
            Ok(Some(pid)) => break Ok(pid),
            Ok(None) if loads < MAX_LOADS => loads += 1,
            Ok(None) => break Err(EAGAIN),
            Err(errno) => break Err(errno),
        }
    };
    if let (Err(_), Some(stdio)) = (&spawned, &stdio) {
        pipe::let_go(stdio);
    }
    spawned.map_or_else(|errno| errno, i64::from)
}

/// How often a spawn loads its program from the disk before it gives up: others
/// can only put it out of memory again by using the same file meanwhile.
const MAX_LOADS: u32 = 8;

/// `None`: the program's file was not in memory and is now, and nothing was started.
/// The disk let others run meanwhile, which may take the free record or unmap the
/// path and the arguments, so the caller starts over and all of it is read again.
fn spawn_path(
    path_ptr: u64,
    path_len: u64,
    argv_ptr: u64,
    argv_len: u64,
    stdio: Option<&Stdio>,
) -> Result<Option<u32>, i64> {
    if path_len == 0 || path_len > vfs::MAX_PATH as u64 {
        return Err(EINVAL);
    }
    let record = free_record().ok_or(ENOMEM)?;
    let path = userptr::validated_slice(path_ptr, path_len as usize)?;
    vfs::validate_path(path)?;
    super::access::check_spawn()?;
    let stack_size = memory::stack_size_now();
    let argv = user_argv(argv_ptr, argv_len, stack_size)?;
    let parent = current_pid();

    // Before the user volume: a file there never stands in for a program.
    if mmpolicy::apps::in_store(path) {
        let name = apps::find(path)?;
        let pid = launch::start(name, argv, stack_size, parent)?;
        commit_child(record, pid, parent, stdio);
        record.from_store.store(true, Ordering::Relaxed);
        if super::driver_work::is_desktop(parent) {
            sched::set_opening(pid);
        }
        return Ok(Some(pid));
    }

    // Boot-module names are also accepted so spawn_path is a superset of spawn.
    let raw_module = if path == CHILD_IMAGE {
        super::module::hello_bytes()
    } else if path == INIT_IMAGE {
        super::module::init_bytes()
    } else {
        None
    };
    if let Some(raw) = raw_module {
        return start(raw, argv, stack_size, record, parent, stdio).map(Some);
    }

    super::access::check(path)?;
    let file_slot = vfs::lookup(path).map_err(|_| ENOENT)?;
    if !vfs::is_resident(file_slot) {
        vfs::ensure(file_slot)?;
        return Ok(None);
    }
    // The scratch is only busy while another spawn uses it.
    let started = with_elf_buf(|raw| {
        let bytes_read = vfs::read(file_slot, 0, raw);
        let image = raw.get(..bytes_read).ok_or(EINVAL)?;
        start(image, argv, stack_size, record, parent, stdio)
    })
    .unwrap_or(Err(EAGAIN));
    // The program is in its own memory now; the file's bytes are not needed.
    super::fs::release_if_unopened(file_slot);
    started.map(Some)
}

/// How many arguments this process has, and where their strings are: the address
/// and the bytes.
///
/// The block that `write_argv` left in the process's own stack is the single
/// source of truth, so an argv edit made by the child is what it reads back. A
/// process that was never spawned reads a zeroed block: no arguments.
fn own_args() -> Result<(usize, u64, usize), i64> {
    let header = userptr::validated_slice(ARGV_BASE, 16)?;
    let (words, _) = header.as_chunks::<8>();
    let [argc, at] = [0, 1].map(|word| u64::from_le_bytes(words[word]));
    if argc == 0 {
        return Ok((0, ARGV_BASE, 0));
    }
    // The program may have changed both words: the strings end at the header, and
    // no more of them than a record has are looked at.
    let room = ARGV_BASE.checked_sub(at).ok_or(EINVAL)?;
    if argc > room || room > stack::MAX_RECORD {
        return Err(EINVAL);
    }
    let argc = argc as usize;
    let strings = userptr::validated_slice(at, room as usize)?;
    let mut ends = (1..).zip(strings).filter(|(_, byte)| **byte == 0);
    // `EINVAL`: `argc` promised a string that the block lacks.
    let (len, _) = ends.nth(argc - 1).ok_or(EINVAL)?;
    Ok((argc, at, len))
}

fn sys_proc_args(out: u64, out_len: u64) -> i64 {
    if out_len == 0 || out_len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate_write(out, out_len as usize) {
        return e;
    }
    let (argc, strings, len) = match own_args() {
        Ok(args) => args,
        Err(e) => return e,
    };
    let table_len = ARGS_HEADER_LEN + 2 * argc;
    let total = table_len + len;
    if total > out_len as usize {
        return EINVAL; // never a partial record
    }
    // SAFETY: `own_args` proved that the `len` bytes of the strings are readable
    // memory of this process, and `validate_write` that `out..out + out_len` is
    // writable; `table_len + len <= out_len`. The process may have given a part of
    // its own block as `out`, so the two may overlap, which `copy` allows. No
    // reference to either is alive. Single core, IF=0.
    unsafe {
        core::ptr::copy(strings as *const u8, (out as *mut u8).add(table_len), len);
    }
    let record = match userptr::validated_slice_mut(out, total) {
        Ok(record) => record,
        Err(e) => return e,
    };
    let (table, strings) = record.split_at_mut(table_len);
    let (header, offsets) = table.split_at_mut(ARGS_HEADER_LEN);
    let [low, high] = (argc as u16).to_le_bytes();
    header[..4].copy_from_slice(&ARGS_MAGIC);
    // `envc` is 0: no spawn path carries an environment yet.
    header[4..].copy_from_slice(&[ARGS_VERSION, low, 0, high]);
    let mut at = table_len;
    let strings = strings.split_inclusive(|byte| *byte == 0);
    for (offset, string) in offsets.as_chunks_mut::<2>().0.iter_mut().zip(strings) {
        *offset = (at as u16).to_le_bytes();
        at += string.len();
    }
    total as i64
}

/// `wait_any`: reap the lowest-pid exited child of the caller and publish the
/// pid it belongs to. `Child::wait`'s `waitpid(-1)` needs that pid, which
/// `waitpid(0)` cannot report, so the two coexist rather than replacing each
/// other. Nothing is reaped when no child is ready: `0` under `WNOHANG`,
/// `EBUSY` otherwise.
fn sys_wait_any(out: u64, out_len: u64, opts: u64) -> i64 {
    if out_len < 4 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate_write(out, 4) {
        return e;
    }
    reap_orphans();
    let parent = current_pid();
    for child in children() {
        if child.parent.load(Ordering::Relaxed) != parent {
            continue;
        }
        let pid = child.pid.load(Ordering::Relaxed);
        if pid == 0 {
            continue;
        }
        if let Some(code) = reap(child) {
            // SAFETY: `validate_write` proved `out..out+4` is a writable user
            // mapping; the store is unaligned by construction and single-core
            // IF=0 dispatch keeps the mapping stable. No reference escapes.
            unsafe { core::ptr::write_unaligned(out as *mut u32, pid) };
            return code;
        }
    }
    if opts & WNOHANG != 0 {
        return 0;
    }
    EBUSY
}

/// Dispatch the six hito-6 syscall numbers (22..=27) and the later process
/// calls (50, 59, 61, 81, 94). `None` means "not mine",
/// so the existing `ENOSYS` fallthrough stays byte-identical for every other
/// number. IPC numbers are delegated to [`super::ipc`] here, and `pipe_create`
/// (60) lives in [`super::pipe::dispatch_pipe`] — its own arm in `syscall.rs`
/// beside the pipe-fd `close`/`read`/`write` it must claim before `fs`.
///
/// `#[inline(never)]`: the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) models the `spawn` and `teardown-kill` chains
/// *through* this function (`dispatch_inner → dispatch_spawn → load`) and
/// measures each frame from the disassembly. A release build that inlines this
/// body into `dispatch_inner` erases the call edge and the symbol (observed
/// after the pipe dispatch collapse), which makes the gate red rather than
/// wrong: a call target it cannot see cannot be measured. This is the pin that
/// keeps the modeled edge real; the spawn path is not hot.
#[inline(never)]
pub fn dispatch_spawn(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_SPAWN => sys_spawn(args[0], args[1], args[2], args[3]),
        NR_SPAWN_PATH | NR_SPAWN_STDIO => sys_spawn_path(args, nr == NR_SPAWN_STDIO),
        apps::NR_APP_LIST => apps::sys_app_list(args[0], args[1]),
        NR_WAITPID => sys_waitpid(args[0] as u32, args[1]),
        NR_KILL => sys_kill(args[0] as u32),
        NR_PROC_ARGS => sys_proc_args(args[0], args[1]),
        NR_WAIT_ANY => sys_wait_any(args[0], args[1], args[2]),
        _ => return super::ipc::dispatch_ipc(nr, args),
    };
    Some(ret)
}
