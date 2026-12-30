//! What the kernel keeps for each process, in one block of the heap (issue
//! #68). It exists from `sched::spawn_with_stack` until the process is reaped,
//! so a process that does not exist costs one pointer, and one that cannot
//! have all of it is not made.
//!
//! The table of the blocks is protected by interrupts being off, on the one
//! processor: system calls, faults and the boot path change it, and the timer
//! tick only reads the part that `sched` guards.

use core::alloc::Layout;
use core::ops::{Deref, DerefMut};
use core::ptr::{NonNull, addr_of_mut};

use fdtable::stdio::StdTable;
use mmpolicy::access::Roots;

use super::fs::OpenFile;
use super::ipc::Inbox;
use super::launch::Launch;
use super::process::{MAX_FDS, MAX_PROCS, Process, decode_pid};
use super::syscall::d5b::AlignedMappings;
use super::syscall::mm::ProcessMm;

#[repr(C)]
struct Block {
    process: Process,
    mm: ProcessMm,
    launch: Launch,
    inbox: Inbox,
    files: [OpenFile; MAX_FDS],
    aligned: AlignedMappings,
    roots: Roots,
    stdio: StdTable,
}

/// By slot. The owner of each block is its [`Owned`], in `sched`.
static mut BLOCKS: [Option<NonNull<Block>>; MAX_PROCS] = [None; MAX_PROCS];

fn block(slot: usize) -> Option<NonNull<Block>> {
    // SAFETY: a copy of one word, with interrupts off (module documentation).
    unsafe { (*addr_of_mut!(BLOCKS)).get(slot).copied().flatten() }
}

/// The scheduler's hold on a block. It reads as the [`Process`] in it; the
/// other parts are borrowed on their own, by the functions below.
pub(super) struct Owned {
    slot: usize,
    block: NonNull<Block>,
}

impl Owned {
    /// `None` without memory. The slot of `process` must be free.
    #[inline(never)] // its frame holds a `Process`: keep it out of the callers'
    pub(super) fn new(process: Process) -> Option<Self> {
        let slot = process.slot as usize;
        let block: NonNull<Block> = crate::heap::alloc_for_program(Layout::new::<Block>())?.cast();
        let at = block.as_ptr();
        // SAFETY: a new allocation of this layout that nobody else knows. All
        // zeros is a value of `Inbox`, `OpenFile`, `AlignedMappings`,
        // `Roots` and `StdTable`: they are numbers, `bool`s and atomics, and it
        // says closed, unused, empty and the console. The other parts get theirs here, before anybody
        // reads them.
        unsafe {
            core::ptr::write_bytes(at, 0, 1);
            addr_of_mut!((*at).process).write(process);
            addr_of_mut!((*at).mm).write(ProcessMm::EMPTY);
            addr_of_mut!((*at).launch).write(Launch::NONE);
            (*addr_of_mut!(BLOCKS))[slot] = Some(block);
        }
        Some(Self { slot, block })
    }
}

impl Deref for Owned {
    type Target = Process;

    fn deref(&self) -> &Process {
        // SAFETY: the block lives as long as `self`, and only `self` lends this
        // part of it.
        unsafe { &(*self.block.as_ptr()).process }
    }
}

impl DerefMut for Owned {
    fn deref_mut(&mut self) -> &mut Process {
        // SAFETY: as in `deref`.
        unsafe { &mut (*self.block.as_ptr()).process }
    }
}

impl Drop for Owned {
    /// Its threads must have ended. Never in an interrupt handler (the heap's
    /// rule).
    fn drop(&mut self) {
        // SAFETY: allocated by `new` with this layout. The table forgets it
        // first, with interrupts off, and who borrows a part does so for one
        // system call in which no process is reaped. Of its parts only `launch` has
        // memory of its own, when the process ended before it loaded itself, once
        // the threads have ended; `new` wrote it, and it is not used again.
        unsafe {
            (*addr_of_mut!(BLOCKS))[self.slot] = None;
            addr_of_mut!((*self.block.as_ptr()).launch).drop_in_place();
            alloc::alloc::dealloc(self.block.as_ptr().cast(), Layout::new::<Block>());
        }
    }
}

/// `f` on the memory bookkeeping of the process in `slot`.
#[inline(always)] // so that the chains of `mm` stay as the stack gate reads them
pub(super) fn with_mm<R>(slot: usize, f: impl FnOnce(Option<&mut ProcessMm>) -> R) -> R {
    // SAFETY: `mm` calls this with interrupts off and not within `f`, so this
    // is the only borrow of that part, and the block stays: `f` reaps nobody.
    f(block(slot).map(|block| unsafe { &mut *addr_of_mut!((*block.as_ptr()).mm) }))
}

#[inline(always)]
pub(super) fn with_aligned<R>(slot: usize, f: impl FnOnce(Option<&mut AlignedMappings>) -> R) -> R {
    // SAFETY: as in `with_mm`, for `d5b`.
    f(block(slot).map(|block| unsafe { &mut *addr_of_mut!((*block.as_ptr()).aligned) }))
}

/// `f` on what `launch` keeps for `pid`, if it is that process.
pub(super) fn with_launch<R>(pid: u32, f: impl FnOnce(&mut Launch) -> R) -> Option<R> {
    let block = block(decode_pid(pid).0 as usize)?.as_ptr();
    // SAFETY: as in `with_mm`, for `launch`; the PID is one number, read on its
    // own.
    unsafe {
        let mine = addr_of_mut!((*block).process.pid).read() == pid;
        mine.then(|| f(&mut *addr_of_mut!((*block).launch)))
    }
}

/// `f` on the files that `pid` may use, if it is that process.
pub(super) fn with_roots<R>(pid: u32, f: impl FnOnce(&mut Roots) -> R) -> Option<R> {
    let block = block(decode_pid(pid).0 as usize)?.as_ptr();
    // SAFETY: as in `with_launch`, for `access`.
    unsafe {
        let mine = addr_of_mut!((*block).process.pid).read() == pid;
        mine.then(|| f(&mut *addr_of_mut!((*block).roots)))
    }
}

/// The inbox of the process in `slot`. Use it before anybody else runs: that
/// may end and reap the process.
pub(super) fn inbox(slot: usize) -> Option<&'static Inbox> {
    // SAFETY: the block is live and the inbox is only atomics. The caller keeps
    // to the rule above, which also bounds the lifetime.
    block(slot).map(|block| unsafe { &(*block.as_ptr()).inbox })
}

/// The standard descriptors of the process in `slot`. The rule of [`inbox`].
pub(super) fn stdio(slot: usize) -> Option<&'static StdTable> {
    // SAFETY: as in `inbox`.
    block(slot).map(|block| unsafe { &(*block.as_ptr()).stdio })
}

/// The open files of the process in `slot`. The rule of [`inbox`], except for a
/// process's own while its thread is in an operation: it is not reaped before.
pub(super) fn files(slot: usize) -> Option<&'static [OpenFile; MAX_FDS]> {
    // SAFETY: as in `inbox`.
    block(slot).map(|block| unsafe { &(*block.as_ptr()).files })
}
