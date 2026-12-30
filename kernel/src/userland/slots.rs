//! What the kernel keeps for each process, in one block of frames (issue #68).
//! They are asked for as the program's own are, so the free memory is the only
//! limit of how many processes there are (issue #93). A block exists from
//! `sched::spawn_with_stack` until the process is reaped, so a slot without a
//! process costs a few bytes in the tables, and a process that cannot have all
//! of it is not made.
//!
//! The table of the blocks is protected by interrupts being off, on the one
//! processor: system calls, faults and the boot path change it, and the timer
//! tick only reads the part that `sched` guards.

use core::ops::{Deref, DerefMut};
use core::ptr::{NonNull, addr_of, addr_of_mut};

use alloc::vec::Vec;

use fdtable::stdio::StdTable;
use mmpolicy::access::Roots;

use super::fs::OpenFile;
use super::ipc::Inbox;
use super::launch::Launch;
use super::process::{MAX_FDS, Process, decode_pid};
use super::syscall::d5b::AlignedMappings;
use super::syscall::mm::ProcessMm;
use crate::heap;
use crate::memory::{self, FRAME_SIZE, Frame};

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

/// The frames of a [`Block`], in one piece.
pub(super) const BLOCK_FRAMES: u64 = (size_of::<Block>() as u64).div_ceil(FRAME_SIZE);
const _: () = assert!(align_of::<Block>() as u64 <= FRAME_SIZE);

/// By slot. The owner of each block is its [`Owned`], in `sched`. It grows when
/// a process gets a slot past its end, and nothing refers into it then: whoever
/// reads it copies the pointer.
static mut BLOCKS: Vec<Option<NonNull<Block>>> = Vec::new();

fn blocks() -> &'static [Option<NonNull<Block>>] {
    // SAFETY: interrupts are off on the one processor (module documentation),
    // and the callers, all in this module, are done with it before `new` or
    // `drop` changes the table.
    unsafe { &*addr_of!(BLOCKS) }
}

fn block(slot: usize) -> Option<NonNull<Block>> {
    blocks().get(slot).copied().flatten()
}

/// One past the last slot that a process ever had.
pub(super) fn count() -> usize {
    blocks().len()
}

/// Make the table long enough for `slot`. `false`: there is no memory.
#[inline(never)] // seldom used: keep it out of the frame of `Owned::new`
fn reach(slot: usize) -> bool {
    // SAFETY: as in `blocks`, and this is the only reference to it.
    let blocks = unsafe { &mut *addr_of_mut!(BLOCKS) };
    while blocks.len() <= slot {
        if !proctable::room_for_one(blocks, heap::admits_for_program) {
            return false;
        }
        blocks.push(None);
    }
    true
}

fn set_block(slot: usize, block: Option<NonNull<Block>>) {
    // SAFETY: as in `reach`.
    let blocks = unsafe { &mut *addr_of_mut!(BLOCKS) };
    if let Some(place) = blocks.get_mut(slot) {
        *place = block;
    }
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
        if !reach(slot) {
            return None;
        }
        let start = memory::alloc_contiguous_for_program(BLOCK_FRAMES)?;
        let block = NonNull::new(start as *mut Block)?;
        let at = block.as_ptr();
        // SAFETY: new frames in one piece, as many as a block needs and aligned
        // for it, that nobody else knows. They are below 4 GiB, which every page
        // table maps for ring 0 at its own address. All zeros is a value of
        // `Inbox`, `OpenFile`, `AlignedMappings`, `Roots` and `StdTable`: they
        // are numbers, `bool`s and atomics, and it says closed, unused, empty
        // and the console. The other parts get theirs here, before anybody reads
        // them.
        unsafe {
            core::ptr::write_bytes(at, 0, 1);
            addr_of_mut!((*at).process).write(process);
            addr_of_mut!((*at).mm).write(ProcessMm::EMPTY);
            addr_of_mut!((*at).launch).write(Launch::NONE);
        }
        set_block(slot, Some(block));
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
        set_block(self.slot, None);
        // SAFETY: made by `new`. The table has just forgotten it, with
        // interrupts off, and who borrows a part does so for one
        // system call in which no process is reaped. Of its parts only `launch` has
        // memory of its own, when the process ended before it loaded itself, once
        // the threads have ended; `new` wrote it, and it is not used again.
        unsafe {
            addr_of_mut!((*self.block.as_ptr()).launch).drop_in_place();
        }
        let start = self.block.as_ptr() as u64;
        for index in 0..BLOCK_FRAMES {
            if let Some(frame) = Frame::from_phys(start + index * FRAME_SIZE) {
                memory::free(frame);
            }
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
