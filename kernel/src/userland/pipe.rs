//! Anonymous pipes (D-15 syscall **60**, `pipe_create`) — the `std::process`
//! stdio-piping primitive.
//!
//! **Additive by design**, exactly like `fs.rs`: the module owns its own
//! table and exposes one entry point, [`dispatch_pipe`], chained
//! **before** `fs` in `syscall.rs`. It claims `pipe_create` (60) plus the
//! `close`/`read`/`write` numbers (11..=13) **only** when the descriptor
//! carries [`PIPE_FD_TAG`]; every other descriptor falls through to the volume
//! table unchanged.
//!
//! # Contract
//!
//! `pipe_create(out: *mut u8, out_len: u64) -> 0` writes two little-endian
//! `u64` fds — **read end first, write end second** — into a 16-byte buffer.
//! The fds carry `PIPE_FD_TAG`, so they can never alias a console fd (`0..=2`)
//! or a volume fd (`0x4000_0000 | index`).
//!
//! | operation | empty/full ring | peer closed |
//! |---|---|---|
//! | `read` | `EAGAIN` while a writer is open; `0` (EOF) once every writer closed | — |
//! | `write` | `EAGAIN` when no byte fits; short counts are legal | `EPERM` (the ABI has no `EPIPE`) |
//! | `close` | — | double close is `EINVAL` |
//!
//! # Inheritance (S3) — the settled shape, and the flagged choice
//!
//! The acceptance here is a ring-3 child *whose output is piped*: parent creates
//! the pipe, spawns the child, child writes, parent reads. The spawn ABI is
//! `spawn_path(path, argv)` — **no fd-map argument** — and nothing
//! else settles whether fds pass as spawn args or by inheritance. **FLAG: this slice
//! takes the inheritance-by-ownership shape**, the minimal one that makes the
//! S3 flow work without touching the spawn ABI:
//!
//! * At `spawn`/`spawn_path` commit time the kernel adds the child as a
//!   **further owner** of every pipe end the caller holds (`inherit`, called
//!   from `spawn::commit_child`). The caller keeps its own handle.
//! * Descriptors are **process-independent**: the same `PIPE_FD_TAG | index |
//!   end` number names the same end in the child, so the parent can pass the
//!   write end's fd number in the child's `argv` and the child writes to it
//!   directly. No `dup2`, no stdout remap, no fd table. An end has as many
//!   owners as there are processes it was handed to, up to the memory for their
//!   blocks (`fdtable::owners`), so a grandchild gets the ends its parent owns.
//! * Ownership rules: `close` clears **only the caller's** slot, so the parent
//!   closing its copy cannot cut the child off and vice versa. A read sees EOF
//!   when the write end has **no** owners left; a write is `EPERM` once the
//!   read end has none. A terminated process's ends are closed by
//!   [`release_pid`], which the `spawn::terminate` path already calls, so a
//!   killed child can never leave a reader waiting forever — and a recycled
//!   PID slot never inherits a stale pipe (the owner set is cleared, and
//!   `fdtable` refuses to resurrect a closed end).
//!
//! # A map instead of the inheritance (94)
//!
//! `spawn_stdio` names what the child has as 0, 1 and 2, and [`give`] makes it
//! an owner of those ends and of no other. A value can also be a file that the
//! caller has open: the child then shares that open file, with its position
//! (`fs::hold`). The numbers 0, 1 and 2 are then
//! names of the pipe or the file for the child ([`fdtable::stdio`]): [`dispatch_pipe`]
//! takes them in `close`/`read`/`write` (11..=13), and [`console_call`] in the
//! console's own `write` (0) and `read` (4), so that a program prints into the
//! pipe without knowing. A process that was not started with a map has the
//! console there and sees no change. What came through a map is not handed on by
//! `spawn` and `spawn_path`, which would keep the pipe open behind the back of
//! whoever waits for its end.
//!
//! # Bounds and fail-closed rules
//!
//! * There is no limit of their number (issue #92): a pipe takes the frames
//!   of its ring and one for the owners of each end, and the table one for some
//!   sixty pipes, from the memory for programs (`mmpolicy::budget`). A ring has 4 to 64 KiB, in one piece: 1/256 of
//!   what is free when the pipe is made ([`pipes::capacity`]). If that cannot be
//!   had, `pipe_create` is `ENOMEM`; it does not try a smaller one. A pipe that is
//!   closed gives its memory back ([`fdtable::pipes`]).
//! * Every descriptor is owner-checked (PID **slot**, like `fs.rs`); a
//!   foreign, stale or fully-closed fd is `EINVAL`.
//! * No heap, no `unwrap`; every loop is bounded by the length of the call or
//!   by the pipes that exist.

use core::sync::atomic::AtomicU8;

use fdtable::owners::{OwnerBlock, OwnerMemory};
use fdtable::pipes::{self, Chunk, End, Memory, Moved, Pipe, Table};
use fdtable::stdio::{Closing, PIPE_FD_TAG, STDIO_COUNT, Std, StdTable};

use super::process::decode_pid;
use super::sched::current_pid;
use super::slots;
use super::syscall::{EINVAL, ENOMEM, EPERM};
use super::userptr;
use crate::memory::{self, Frame};

/// D-15: `pipe_create` is syscall **60**.
pub const NR_PIPE_CREATE: u64 = 60;

/// No byte is ready yet (or no space is left) but the peer is still open.
/// The number matches `net.rs`'s `EAGAIN` and the ABI's `-11`.
pub const EAGAIN: i64 = -11;

/// `pipe_create`'s output record: two little-endian `u64` fds.
pub const PIPE_FDS_LEN: usize = 16;

/// `spawn_stdio`'s map: three little-endian `u64`s, for 0, 1 and 2.
pub const STDIO_MAP_LEN: usize = 8 * STDIO_COUNT;

// Pipe fds are tagged so they can never be mistaken for a console fd or a
// volume fd (`fs::FD_TAG` is `0x4000_0000`).
const _: () = assert!(PIPE_FD_TAG == 0x8000_0000);

/// The memory of the pipes: frames of the budget for programs.
struct Frames;

impl OwnerMemory for Frames {
    fn take_owners(&self) -> Option<u64> {
        memory::alloc_zeroed_for_program().map(Frame::start_phys)
    }

    fn give_back_owners(&self, block: u64) {
        // The owner sets only have frames of this allocator, as the table has.
        if let Some(frame) = Frame::from_phys(block) {
            memory::free(frame);
        }
    }

    fn owner_block(&self, block: u64) -> &OwnerBlock {
        // SAFETY: the set asks only for a frame that `take_owners` gave it and
        // that it has not given back, so nobody else uses it; it is identity-
        // mapped, as large and aligned as `OwnerBlock` needs (asserted in
        // `fdtable::owners`), and zeroed at first. `OwnerBlock` is only atomics,
        // for which any bytes are a value. The set drops its references before
        // `give_back_owners`.
        unsafe { &*(block as *const OwnerBlock) }
    }
}

impl Memory for Frames {
    fn take(&self) -> Option<u64> {
        memory::alloc_zeroed_for_program().map(Frame::start_phys)
    }

    fn give_back(&self, block: u64) {
        // The table only has frames of this allocator.
        if let Some(frame) = Frame::from_phys(block) {
            memory::free(frame);
        }
    }

    fn chunk(&self, block: u64) -> &Chunk {
        // SAFETY: the table asks only for a frame that `take` gave it and that it
        // has not given back, so nobody else uses it; it is identity-mapped, as
        // large and aligned as `Chunk` needs (asserted in `fdtable::pipes` and
        // below), and zeroed at first. `Chunk` is only atomics, for which any
        // bytes are a value. The table drops its references before `give_back`.
        unsafe { &*(block as *const Chunk) }
    }

    fn available(&self) -> u64 {
        memory::available_for_programs()
    }

    fn take_ring(&self, capacity: usize) -> Option<u64> {
        // A system call, with interrupts off.
        let ring = memory::alloc_contiguous_for_program(ring_frames(capacity))?;
        // SAFETY: these frames are new, in one piece of at least `capacity` bytes,
        // and nobody else knows them yet. They are below 4 GiB, which every page
        // table maps for ring 0 at its own address.
        unsafe { core::ptr::write_bytes(ring as *mut u8, 0, capacity) };
        Some(ring)
    }

    fn give_back_ring(&self, ring: u64, capacity: usize) {
        for n in 0..ring_frames(capacity) {
            // The table only has rings of `take_ring`, with their capacity.
            if let Some(frame) = Frame::from_phys(ring + n * memory::FRAME_SIZE) {
                memory::free(frame);
            }
        }
    }

    fn ring(&self, ring: u64, capacity: usize) -> &[AtomicU8] {
        // SAFETY: the table asks only for a ring that `take_ring` gave it, with the
        // same `capacity`, and that it has not given back: that many bytes in one
        // piece, identity-mapped, zeroed at first, which nobody else uses. An
        // `AtomicU8` has no alignment and any byte is a value. The table drops its
        // references before `give_back_ring`.
        unsafe { core::slice::from_raw_parts(ring as *const AtomicU8, capacity) }
    }
}

fn ring_frames(capacity: usize) -> u64 {
    (capacity as u64).div_ceil(memory::FRAME_SIZE)
}

const _: () = assert!(pipes::BLOCK as u64 == memory::FRAME_SIZE);
// One `read` can take all that a pipe holds.
const _: () = assert!(pipes::MAX_CAPACITY <= userptr::MAX_IO_LEN);
const _: () = assert!(align_of::<Chunk>() <= pipes::BLOCK);

static PIPES: Table = Table::new();

fn encode_fd(index: usize, end: End) -> u64 {
    PIPE_FD_TAG | ((index as u64) << 1) | u64::from(end == End::Write)
}

/// The number of the pipe and the end that a descriptor names. `None` for a
/// number that is no pipe descriptor, no matter how the tag bit is set.
fn decode_fd(fd: u64) -> Option<(usize, End)> {
    let body = fd
        .checked_sub(PIPE_FD_TAG)
        .filter(|body| *body < PIPE_FD_TAG)?;
    let end = if body & 1 == 0 { End::Read } else { End::Write };
    Some(((body >> 1) as usize, end))
}

fn caller_slot() -> u32 {
    decode_pid(current_pid()).0
}

/// Resolve a pipe fd to its entry and end, or `None` if it is not a live
/// descriptor of the calling process (stale, foreign, closed or not ours).
fn find(fd: u64) -> Option<(&'static Pipe, End)> {
    find_for(caller_slot(), fd)
}

/// [`find`] for the process in `slot`.
fn find_for(slot: u32, fd: u64) -> Option<(&'static Pipe, End)> {
    let (index, end) = decode_fd(fd)?;
    let pipe = PIPES.get(&Frames, index)?;
    pipe.owners(end).holds(&Frames, slot).then_some((pipe, end))
}

/// `pipe_create(out: *mut u8, out_len: u64) -> 0`.
pub fn sys_pipe_create(out: u64, out_len: u64) -> i64 {
    if out_len != PIPE_FDS_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(out, PIPE_FDS_LEN) {
        return e;
    }
    let Some(index) = PIPES.create(&Frames, caller_slot()) else {
        return ENOMEM;
    };
    let read_fd = encode_fd(index, End::Read).to_le_bytes();
    let write_fd = encode_fd(index, End::Write).to_le_bytes();
    // SAFETY: `userptr::validate(out, 16)` proved the whole range lies in one
    // registered user VMA inside the user window. Single core with IF=0 in the
    // `int 0x80` gate, so CPL3 cannot run concurrently; no reference survives
    // this call.
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, PIPE_FDS_LEN) };
    dst[..8].copy_from_slice(&read_fd);
    dst[8..].copy_from_slice(&write_fd);
    0
}

/// Hand every pipe end `parent` owns to the freshly spawned `child` (S3
/// inheritance, see the module docs). Called from `spawn::commit_child` after
/// the PCB exists and before the child can run (it starts `Ready`).
///
/// The parent keeps its own handle; the child becomes one more owner. There
/// is no limit of owners (`fdtable::owners`), but an end whose owners need a new
/// block when no memory is left is skipped: the child does not have that end, and
/// the spawn does not report it.
pub fn inherit(parent: u32, child: u32) {
    let parent_slot = decode_pid(parent).0;
    let child_slot = decode_pid(child).0;
    if child_slot == parent_slot {
        return;
    }
    let given = table(parent_slot);
    for (index, pipe) in PIPES.iter(&Frames) {
        for end in [End::Read, End::Write] {
            let fd = Std::Pipe(encode_fd(index, end));
            let came_by_map = given.is_some_and(|table| table.has(fd));
            if pipe.owners(end).contains(&Frames, parent_slot) && !came_by_map {
                pipe.owners(end).add(&Frames, child_slot);
            }
        }
    }
}

/// What a new process gets as 0, 1 and 2.
pub type Stdio = [Std; STDIO_COUNT];

fn table(slot: u32) -> Option<&'static StdTable> {
    slots::stdio(slot as usize)
}

/// Read the map of `spawn_stdio` and check it for the calling process, before
/// anything is made. `EINVAL`: not 24 bytes, or a value that is neither a
/// request nor an open pipe or file descriptor of the caller. `EPERM`: the wrong
/// end, a file that is not open for that, or a directory. `ENOMEM`: no memory is
/// left for an owner of a pipe in it, or for the child's descriptor of a file.
///
/// The files in the answer are held for the child: [`give`] or [`let_go`] comes
/// next.
#[inline(never)] // keep it out of the frame of `dispatch_spawn`
pub fn requested_stdio(map: u64, map_len: u64) -> Result<Stdio, i64> {
    if map_len != STDIO_MAP_LEN as u64 {
        return Err(EINVAL);
    }
    let mut pipes = false;
    let bytes = userptr::validated_slice(map, STDIO_MAP_LEN)?;
    let own = table(caller_slot());
    let mut stdio = [Std::Closed; STDIO_COUNT];
    let values = bytes.as_chunks::<8>().0;
    for (place, (std, value)) in stdio.iter_mut().zip(values).enumerate() {
        let mine = own.map_or(Std::Console, |table| table.get(place));
        *std = Std::requested(u64::from_le_bytes(*value), mine).ok_or(EINVAL)?;
        match *std {
            Std::Pipe(fd) => {
                let (_, end) = find(fd).ok_or(EINVAL)?;
                if end != end_of(place) {
                    return Err(EPERM);
                }
                pipes = true;
            }
            Std::File(fd) => super::fs::check_stream(fd, end_of(place) == End::Read)?,
            Std::Console | Std::Null | Std::Closed => {}
        }
    }
    // An owner needs a block, which the child takes in `give`. Without one, the
    // spawn is refused here rather than given a closed end.
    if pipes && memory::available_for_programs() == 0 {
        return Err(ENOMEM);
    }
    hold_files(stdio)
}

/// Each file in `asked`, as a descriptor that is held for the child. So the file
/// stays the one that was asked for while the disk lets others run, and [`give`]
/// needs no memory. Places with the same file share one descriptor.
fn hold_files(asked: Stdio) -> Result<Stdio, i64> {
    let mut stdio = asked;
    for (place, std) in asked.iter().enumerate() {
        let Std::File(fd) = *std else {
            continue;
        };
        stdio[place] = match asked[..place].iter().position(|other| other == std) {
            Some(same) => stdio[same],
            None => match super::fs::hold(fd) {
                Ok(held) => Std::File(held),
                Err(errno) => {
                    let_go(&stdio[..place]);
                    return Err(errno);
                }
            },
        };
    }
    Ok(stdio)
}

/// Close the files of [`requested_stdio`] that no child got.
#[inline(never)] // a row of the stack budget gate
pub fn let_go(stdio: &[Std]) {
    for (place, std) in stdio.iter().enumerate() {
        // Once each: the disk may let others run, and they may get its number.
        if let Std::File(fd) = *std
            && !stdio[..place].contains(std)
        {
            super::fs::let_go(fd);
        }
    }
}

/// The calling process closed this descriptor under its own number.
pub fn forget_standard(std: Std) {
    if let Some(table) = table(caller_slot()) {
        table.forget(std);
    }
}

/// The end that a standard descriptor uses.
fn end_of(place: usize) -> End {
    if place == 0 { End::Read } else { End::Write }
}

/// Make `child` an owner of the ends and files in `stdio`, and of nothing else. In
/// the place of [`inherit`], and like it before the child can run.
///
/// The disk may have let others run since [`requested_stdio`]. An end that the
/// parent lost meanwhile stays closed for the child. A file was held for it.
pub fn give(parent: u32, child: u32, stdio: &Stdio) {
    let parent_slot = decode_pid(parent).0;
    let child_slot = decode_pid(child).0;
    let Some(table) = table(child_slot) else {
        return;
    };
    for (place, &std) in stdio.iter().enumerate() {
        let given = match std {
            Std::Pipe(fd) => find_for(parent_slot, fd).is_some_and(|(pipe, end)| {
                let owners = pipe.owners(end);
                owners.contains(&Frames, child_slot) || owners.add(&Frames, child_slot)
            }),
            Std::File(fd) => table.has(std) || super::fs::give(fd, parent, child),
            Std::Console | Std::Null | Std::Closed => true,
        };
        table.set(place, if given { std } else { Std::Closed });
    }
}

/// `close`, `read` or `write` (11..=13) on 0, 1 or 2. `None`: it is the
/// console, whose calls are others.
#[inline(never)] // a row of the stack budget gate
fn standard_call(nr: u64, place: usize, buf: u64, len: u64) -> Option<i64> {
    let table = table(caller_slot())?;
    if nr == super::fs::NR_CLOSE {
        return match table.close(place) {
            Closing::Console => None,
            Closing::Stale => Some(EINVAL),
            Closing::Done => Some(0),
            Closing::Release(Std::File(fd)) => Some(super::fs::sys_close(fd)),
            Closing::Release(Std::Pipe(fd)) => Some(sys_close(fd)),
            Closing::Release(_) => Some(EINVAL), // the table gives no other
        };
    }
    let reads = nr == super::fs::NR_READ;
    let ret = match table.get(place) {
        Std::Console => return None,
        Std::Closed => EINVAL,
        Std::Pipe(fd) if reads => sys_read(fd, buf, len),
        Std::Pipe(fd) => sys_write(fd, buf, len),
        Std::File(fd) if reads => super::fs::sys_read(fd, buf, len),
        Std::File(fd) => super::fs::sys_write(fd, buf, len),
        Std::Null if reads != (end_of(place) == End::Read) => EPERM,
        Std::Null => null_call(reads, buf, len),
    };
    Some(ret)
}

/// The end of the input, or all of the output taken.
fn null_call(reads: bool, buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if reads {
        return userptr::validate_write(buf, len as usize).map_or_else(|e| e, |()| 0);
    }
    userptr::validate_read(buf, len as usize).map_or_else(|e| e, |()| len as i64)
}

/// The console's `write` (0) and `read` (4) of a process that has something
/// else as `fd`. `None`: it has the console.
#[inline(never)] // keep it out of the frames of the console's calls
pub fn console_call(reads: bool, fd: u64, buf: u64, len: u64) -> Option<i64> {
    let nr = if reads {
        super::fs::NR_READ
    } else {
        super::fs::NR_WRITE
    };
    standard_call(nr, fd as usize, buf, len)
}

/// One chain arm for the S3 process/stdio family: `pipe_create` (60) and the
/// pipe-fd `close`/`read`/`write` (11..=13), also by the names 0, 1 and 2. `None` means "not a pipe", so the
/// next arm in `syscall.rs` (`fs`) sees every other descriptor unchanged.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_pipe(nr: u64, args: [u64; 6]) -> Option<i64> {
    if nr == NR_PIPE_CREATE {
        return Some(sys_pipe_create(args[0], args[1]));
    }
    let fd = args[0];
    if fd < STDIO_COUNT as u64
        && matches!(
            nr,
            super::fs::NR_CLOSE | super::fs::NR_READ | super::fs::NR_WRITE
        )
    {
        return standard_call(nr, fd as usize, args[1], args[2]);
    }
    if fd < PIPE_FD_TAG {
        return None;
    }
    let ret = match nr {
        super::fs::NR_CLOSE => sys_close(fd),
        super::fs::NR_READ => sys_read(fd, args[1], args[2]),
        super::fs::NR_WRITE => sys_write(fd, args[1], args[2]),
        _ => return None,
    };
    Some(ret)
}

fn sys_close(fd: u64) -> i64 {
    let slot = caller_slot();
    if !decode_fd(fd).is_some_and(|(index, end)| PIPES.close(&Frames, index, end, slot)) {
        return EINVAL;
    }
    forget_standard(Std::Pipe(fd));
    0
}

fn sys_read(fd: u64, buf: u64, len: u64) -> i64 {
    let Some((pipe, end)) = find(fd) else {
        return EINVAL;
    };
    if end != End::Read {
        return EPERM;
    }
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if len == 0 {
        return 0;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }
    // SAFETY: `userptr::validate(buf, len)` proved the whole destination range
    // is inside one registered, writable user VMA. Single core with IF=0 in
    // the syscall gate, so no CPL3 aliasing writer exists.
    let out = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, len as usize) };
    match pipe.read(&Frames, out) {
        Moved::Bytes(count) => count as i64,
        Moved::Wait => EAGAIN,
        Moved::Never => 0,
    }
}

fn sys_write(fd: u64, buf: u64, len: u64) -> i64 {
    let Some((pipe, end)) = find(fd) else {
        return EINVAL;
    };
    if end != End::Write {
        return EPERM;
    }
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if len == 0 {
        return 0;
    }
    let src = match userptr::validated_slice(buf, len as usize) {
        Ok(src) => src,
        Err(e) => return e,
    };
    match pipe.write(&Frames, src) {
        Moved::Bytes(count) => count as i64,
        Moved::Wait => EAGAIN,
        Moved::Never => EPERM, // no reader can ever drain it (no EPIPE in the ABI)
    }
}

/// Close every pipe end a terminated process still owns. Mirrors
/// `fs::release_pid`; called from `spawn::terminate` beside it. Removing a
/// dead PID's slot is what lets a reader see EOF when its child is killed, and
/// it gives back the memory of the pipes that nobody else has.
pub fn release_pid(pid: u32) {
    PIPES.release(&Frames, decode_pid(pid).0);
}
