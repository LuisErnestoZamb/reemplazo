//! The pipes of the system: a table without a fixed size (issue #92).
//!
//! A pipe is a ring of bytes and a place in the table, and both are in blocks of
//! [`BLOCK`] bytes that the kernel takes from the memory for programs
//! ([`Memory`]). So the free memory is the only limit to how many there
//! are, and what a closed pipe had is free again: its ring at once, and a part of
//! the table once no pipe is in it or after it.
//!
//! The size of a ring is chosen when its pipe is made, from the memory that is
//! free then ([`capacity`]), and stays. A writer that fills it waits for the
//! reader and loses nothing; with a larger one it waits less often.
//!
//! The numbers of the pipes are small: a new one gets the lowest that is free.
//!
//! As in [`OwnerSet`], the atomics only avoid `static mut`: the kernel calls all
//! of this with interrupts off on its one processor.

use core::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};

use crate::OwnerSet;
use crate::owners::{NO_OWNER, OwnerMemory};

/// The least that a pipe holds, also when little memory is free.
pub const MIN_CAPACITY: usize = 4096;
/// The most: what one `read` or `write` can move.
pub const MAX_CAPACITY: usize = 65_536;
/// One part in this many of what is free for programs. All of the ring is taken
/// at once, whether the pipe is used or not, so the part is small.
pub const PART: u64 = 256;

/// Bytes of a block of [`Memory`].
pub const BLOCK: usize = 4096;
const _: () = assert!(size_of::<Chunk>() <= BLOCK);
const _: () = assert!(MIN_CAPACITY.is_power_of_two() && MAX_CAPACITY.is_power_of_two());
const _: () = assert!(MIN_CAPACITY.is_multiple_of(BLOCK) && MIN_CAPACITY <= MAX_CAPACITY);

/// The bytes that a pipe holds which is made while `available` blocks are free
/// for programs: the largest power of two in one [`PART`] of them, but never less
/// than [`MIN_CAPACITY`] nor more than [`MAX_CAPACITY`].
pub const fn capacity(available: u64) -> usize {
    let bytes = available.saturating_mul(BLOCK as u64) / PART;
    if bytes <= MIN_CAPACITY as u64 {
        MIN_CAPACITY
    } else if bytes >= MAX_CAPACITY as u64 {
        MAX_CAPACITY
    } else {
        1 << bytes.ilog2()
    }
}

/// A pipe descriptor has 31 bits for the pipe and the end.
const MAX_INDEX: usize = 1 << 30;

/// Pipes in one block of the table.
const PER_CHUNK: usize = (BLOCK - 2 * size_of::<u64>()) / size_of::<Pipe>();

/// Where the blocks come from. 0 is no block.
pub trait Memory: OwnerMemory {
    /// A block that nobody else uses, or `None` when programs get no more.
    fn take(&self) -> Option<u64>;
    /// The table does not use this block from here on.
    fn give_back(&self, block: u64);
    /// A block of [`take`](Self::take), as a part of the table. It is all zeros
    /// at first.
    fn chunk(&self, block: u64) -> &Chunk;
    /// How many blocks programs may still get.
    fn available(&self) -> u64;
    /// `capacity` bytes in one piece that nobody else uses, or `None`. It is a
    /// multiple of [`BLOCK`].
    fn take_ring(&self, capacity: usize) -> Option<u64>;
    /// The table does not use this ring of `capacity` bytes from here on.
    fn give_back_ring(&self, ring: u64, capacity: usize);
    /// A ring of [`take_ring`](Self::take_ring) with the same `capacity`.
    fn ring(&self, ring: u64, capacity: usize) -> &[AtomicU8];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Read,
    Write,
}

/// What a read or a write did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// It moved this many bytes, at least one.
    Bytes(usize),
    /// None now: empty with a writer, or full with a reader.
    Wait,
    /// Nor later: empty without a writer, or no reader.
    Never,
}

/// One pipe. All zeros is a free place.
#[derive(Debug)]
pub struct Pipe {
    /// Where its bytes are; 0 while the place is free.
    ring: AtomicU64,
    /// How many they are, a power of two. It changes only with `ring`.
    capacity: AtomicUsize,
    /// Bytes read and written since it was made. Their low bits are places in the
    /// ring, so full and empty are never the same.
    head: AtomicUsize,
    tail: AtomicUsize,
    read_owners: OwnerSet,
    write_owners: OwnerSet,
}

impl Pipe {
    pub fn owners(&self, end: End) -> &OwnerSet {
        match end {
            End::Read => &self.read_owners,
            End::Write => &self.write_owners,
        }
    }

    fn in_use(&self) -> bool {
        self.ring.load(Ordering::Relaxed) != 0
    }

    fn is_closed(&self) -> bool {
        self.read_owners.is_empty() && self.write_owners.is_empty()
    }

    /// How many bytes it holds.
    pub fn capacity(&self) -> usize {
        self.capacity.load(Ordering::Relaxed)
    }

    fn bytes<'a>(&self, memory: &'a impl Memory) -> &'a [AtomicU8] {
        memory.ring(self.ring.load(Ordering::Relaxed), self.capacity())
    }

    /// Take what there is, up to the length of `out`, which is not empty.
    pub fn read(&self, memory: &impl Memory, out: &mut [u8]) -> Moved {
        let head = self.head.load(Ordering::Relaxed);
        let held = self.tail.load(Ordering::Relaxed).wrapping_sub(head);
        if held == 0 {
            // The end only once every writer has closed: a zero before that would
            // cut the data.
            return if self.write_owners.is_empty() {
                Moved::Never
            } else {
                Moved::Wait
            };
        }
        let ring = self.bytes(memory);
        let count = held.min(out.len());
        for (n, byte) in out[..count].iter_mut().enumerate() {
            *byte = ring[head.wrapping_add(n) % ring.len()].load(Ordering::Relaxed);
        }
        self.head.store(head.wrapping_add(count), Ordering::Relaxed);
        Moved::Bytes(count)
    }

    /// Put in what fits of `bytes`, which is not empty.
    pub fn write(&self, memory: &impl Memory, bytes: &[u8]) -> Moved {
        if self.read_owners.is_empty() {
            return Moved::Never;
        }
        let tail = self.tail.load(Ordering::Relaxed);
        let held = tail.wrapping_sub(self.head.load(Ordering::Relaxed));
        let count = self.capacity().saturating_sub(held).min(bytes.len());
        if count == 0 {
            return Moved::Wait;
        }
        let ring = self.bytes(memory);
        for (n, byte) in bytes[..count].iter().enumerate() {
            ring[tail.wrapping_add(n) % ring.len()].store(*byte, Ordering::Relaxed);
        }
        self.tail.store(tail.wrapping_add(count), Ordering::Relaxed);
        Moved::Bytes(count)
    }
}

/// A block of the table. All zeros is one without pipes, and the last.
#[derive(Debug)]
#[repr(C)]
pub struct Chunk {
    pipes: [Pipe; PER_CHUNK],
    /// How many of them are in use.
    used: AtomicUsize,
    /// The next block of the table, or 0.
    next: AtomicU64,
}

impl Chunk {
    /// Free the place of a pipe that nobody owns, and its ring.
    fn free(&self, memory: &impl Memory, pipe: &Pipe) {
        let ring = pipe.ring.swap(0, Ordering::Relaxed);
        if ring != 0 {
            memory.give_back_ring(ring, pipe.capacity());
            self.used.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[derive(Debug, Default)]
pub struct Table {
    /// The first block, or 0.
    first: AtomicU64,
}

impl Table {
    pub const fn new() -> Self {
        Self {
            first: AtomicU64::new(0),
        }
    }

    /// Make a pipe with both ends of `owner`, and give its number. `None`: there is
    /// no memory for it, and nothing changed.
    pub fn create(&self, memory: &impl Memory, owner: u32) -> Option<usize> {
        // First of all: without it there is no need for a block of the table.
        let capacity = capacity(memory.available());
        let ring = memory.take_ring(capacity)?;
        let Some((index, chunk, pipe)) = self.free_place(memory) else {
            memory.give_back_ring(ring, capacity);
            return None;
        };
        let owned = pipe.read_owners.reset(memory, owner) && pipe.write_owners.reset(memory, owner);
        if !owned {
            pipe.read_owners.reset(memory, NO_OWNER);
            pipe.write_owners.reset(memory, NO_OWNER);
            memory.give_back_ring(ring, capacity);
            // The place may be in a block that was taken for it.
            self.trim(memory);
            return None;
        }
        pipe.head.store(0, Ordering::Relaxed);
        pipe.tail.store(0, Ordering::Relaxed);
        pipe.capacity.store(capacity, Ordering::Relaxed);
        pipe.ring.store(ring, Ordering::Relaxed);
        chunk.used.fetch_add(1, Ordering::Relaxed);
        Some(index)
    }

    /// The lowest free place, in a new block when all are taken.
    fn free_place<'a>(&'a self, memory: &'a impl Memory) -> Option<(usize, &'a Chunk, &'a Pipe)> {
        let mut link = &self.first;
        for base in (0..MAX_INDEX - PER_CHUNK).step_by(PER_CHUNK) {
            let mut block = link.load(Ordering::Relaxed);
            if block == 0 {
                block = memory.take()?;
                link.store(block, Ordering::Relaxed);
            }
            let chunk = memory.chunk(block);
            if chunk.used.load(Ordering::Relaxed) < PER_CHUNK {
                let place = chunk.pipes.iter().position(|pipe| !pipe.in_use())?;
                return Some((base + place, chunk, &chunk.pipes[place]));
            }
            link = &chunk.next;
        }
        None
    }

    /// The blocks of the table, in order.
    fn chunks<'a>(&'a self, memory: &'a impl Memory) -> impl Iterator<Item = &'a Chunk> {
        let chunk = move |link: &AtomicU64| match link.load(Ordering::Relaxed) {
            0 => None,
            block => Some(memory.chunk(block)),
        };
        core::iter::successors(chunk(&self.first), move |last| chunk(&last.next))
    }

    /// The pipe with this number, if there is one.
    pub fn get<'a>(&'a self, memory: &'a impl Memory, index: usize) -> Option<&'a Pipe> {
        let chunk = self.chunks(memory).nth(index / PER_CHUNK)?;
        Some(&chunk.pipes[index % PER_CHUNK]).filter(|pipe| pipe.in_use())
    }

    /// Every pipe with its number.
    pub fn iter<'a>(&'a self, memory: &'a impl Memory) -> impl Iterator<Item = (usize, &'a Pipe)> {
        let pipes = self.chunks(memory).flat_map(|chunk| &chunk.pipes);
        pipes.enumerate().filter(|(_, pipe)| pipe.in_use())
    }

    /// `owner` closes its copy of one end. `false`: it has none.
    pub fn close(&self, memory: &impl Memory, index: usize, end: End, owner: u32) -> bool {
        let Some(chunk) = self.chunks(memory).nth(index / PER_CHUNK) else {
            return false;
        };
        let pipe = &chunk.pipes[index % PER_CHUNK];
        if !pipe.in_use() || !pipe.owners(end).remove(memory, owner) {
            return false;
        }
        if pipe.is_closed() {
            chunk.free(memory, pipe);
            self.trim(memory);
        }
        true
    }

    /// Close every end that `owner` has.
    pub fn release(&self, memory: &impl Memory, owner: u32) {
        for chunk in self.chunks(memory) {
            for pipe in chunk.pipes.iter().filter(|pipe| pipe.in_use()) {
                pipe.read_owners.remove(memory, owner);
                pipe.write_owners.remove(memory, owner);
                if pipe.is_closed() {
                    chunk.free(memory, pipe);
                }
            }
        }
        self.trim(memory);
    }

    /// Give back the blocks after the last one with a pipe.
    fn trim(&self, memory: &impl Memory) {
        let mut end = &self.first;
        for chunk in self.chunks(memory) {
            if chunk.used.load(Ordering::Relaxed) != 0 {
                end = &chunk.next;
            }
        }
        let mut block = end.swap(0, Ordering::Relaxed);
        while block != 0 {
            let next = memory.chunk(block).next.load(Ordering::Relaxed);
            memory.give_back(block);
            block = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owners::OwnerBlock;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    const PARENT: u32 = 3;
    const CHILD: u32 = 4;

    /// The most blocks with which every pipe is of the least capacity.
    const FEW: usize = 511;
    /// The fewest with which a pipe is of the largest: 16 MiB.
    const MANY: usize = 4096;

    /// Blocks as the kernel has them, up to a limit. A block that was given back
    /// is no longer found, so any later use of it fails the test.
    struct Blocks {
        left: Cell<usize>,
        /// Blocks that owners may still get, apart from `left`.
        owners_left: Cell<usize>,
        /// The longest piece there is.
        piece: Cell<usize>,
        last: Cell<u64>,
        chunks: RefCell<BTreeMap<u64, &'static Chunk>>,
        owners: RefCell<BTreeMap<u64, &'static OwnerBlock>>,
        rings: RefCell<BTreeMap<u64, &'static [AtomicU8]>>,
    }

    impl Blocks {
        fn new(limit: usize) -> Self {
            Self {
                left: Cell::new(limit),
                owners_left: Cell::new(usize::MAX),
                piece: Cell::new(usize::MAX),
                last: Cell::new(0),
                chunks: RefCell::default(),
                owners: RefCell::default(),
                rings: RefCell::default(),
            }
        }

        fn number(&self, blocks: usize) -> Option<u64> {
            self.left.set(self.left.get().checked_sub(blocks)?);
            self.last.set(self.last.get() + 1);
            Some(self.last.get())
        }
    }

    fn empty_chunk() -> Chunk {
        Chunk {
            pipes: [const {
                Pipe {
                    ring: AtomicU64::new(0),
                    capacity: AtomicUsize::new(0),
                    head: AtomicUsize::new(0),
                    tail: AtomicUsize::new(0),
                    read_owners: OwnerSet::new(),
                    write_owners: OwnerSet::new(),
                }
            }; PER_CHUNK],
            used: AtomicUsize::new(0),
            next: AtomicU64::new(0),
        }
    }

    impl OwnerMemory for Blocks {
        // The owners have their own tests (`owners`), with a limit of their own:
        // here they do not take from the blocks that the pipes are counted in.
        fn take_owners(&self) -> Option<u64> {
            self.owners_left.set(self.owners_left.get().checked_sub(1)?);
            let block = self.number(0)?;
            self.owners
                .borrow_mut()
                .insert(block, Box::leak(Box::new(OwnerBlock::new())));
            Some(block)
        }

        fn give_back_owners(&self, block: u64) {
            assert!(self.owners.borrow_mut().remove(&block).is_some());
            self.owners_left.set(self.owners_left.get() + 1);
        }

        fn owner_block(&self, block: u64) -> &OwnerBlock {
            self.owners.borrow()[&block]
        }
    }

    impl Memory for Blocks {
        fn take(&self) -> Option<u64> {
            let block = self.number(1)?;
            self.chunks
                .borrow_mut()
                .insert(block, Box::leak(Box::new(empty_chunk())));
            Some(block)
        }

        fn give_back(&self, block: u64) {
            assert!(self.chunks.borrow_mut().remove(&block).is_some());
            self.left.set(self.left.get() + 1);
        }

        fn chunk(&self, block: u64) -> &Chunk {
            self.chunks.borrow()[&block]
        }

        fn available(&self) -> u64 {
            self.left.get() as u64
        }

        fn take_ring(&self, capacity: usize) -> Option<u64> {
            assert!(capacity.is_multiple_of(BLOCK));
            if capacity / BLOCK > self.piece.get() {
                return None;
            }
            let ring = self.number(capacity / BLOCK)?;
            let bytes = (0..capacity).map(|_| AtomicU8::new(0)).collect::<Vec<_>>();
            self.rings.borrow_mut().insert(ring, bytes.leak());
            Some(ring)
        }

        fn give_back_ring(&self, ring: u64, capacity: usize) {
            let bytes = self.rings.borrow_mut().remove(&ring);
            assert_eq!(bytes.map(<[_]>::len), Some(capacity));
            self.left.set(self.left.get() + capacity / BLOCK);
        }

        fn ring(&self, ring: u64, capacity: usize) -> &[AtomicU8] {
            let bytes = self.rings.borrow()[&ring];
            assert_eq!(bytes.len(), capacity);
            bytes
        }
    }

    #[test]
    fn the_capacity_follows_the_free_memory() {
        // Up to 2 MiB free, the least; from 16 MiB, the most.
        for (available, bytes) in [
            (0, 4096),
            (1, 4096),
            (FEW as u64, 4096),
            (FEW as u64 + 1, 8192),
            (1023, 8192),
            (1024, 16_384),
            (MANY as u64 - 1, 32_768),
            (MANY as u64, 65_536),
            (1 << 20, 65_536),
            (u64::MAX, 65_536),
        ] {
            assert_eq!(capacity(available), bytes, "{available} blocks");
        }
        let mut last = 0;
        for available in 0..2 * MANY as u64 {
            let bytes = capacity(available);
            assert!(bytes.is_power_of_two() && bytes >= last);
            assert!((4096..=65_536).contains(&bytes));
            assert!(bytes == 4096 || bytes as u64 <= available * BLOCK as u64 / PART);
            last = bytes;
        }
    }

    #[test]
    fn a_large_pipe_moves_64_kib_at_once_and_is_then_full() {
        let (memory, table) = (Blocks::new(MANY), Table::new());
        assert_eq!(table.create(&memory, PARENT), Some(0));
        assert_eq!(memory.left.get(), MANY - 16 - 1, "its ring and the table");
        let pipe = table.get(&memory, 0).unwrap();
        assert_eq!(pipe.capacity(), 65_536);
        let sent: Vec<u8> = (0..65_536).map(|n| (n % 251) as u8).collect();
        // The second time the bytes go around the end of the ring.
        for start in [0, 1000] {
            pipe.head.store(start, Ordering::Relaxed);
            pipe.tail.store(start, Ordering::Relaxed);
            assert_eq!(pipe.write(&memory, &sent), Moved::Bytes(65_536));
            assert_eq!(pipe.write(&memory, b"x"), Moved::Wait);
            let mut got = vec![0; 65_537];
            assert_eq!(pipe.read(&memory, &mut got), Moved::Bytes(65_536));
            assert!(got[..65_536] == sent);
            assert_eq!(pipe.read(&memory, &mut got), Moved::Wait);
        }
        table.release(&memory, PARENT);
        assert_eq!(memory.left.get(), MANY, "all of it is back");
    }

    #[test]
    fn a_pipe_keeps_its_capacity_when_the_memory_changes() {
        let (memory, table) = (Blocks::new(MANY), Table::new());
        table.create(&memory, PARENT);
        // Less is free now, so the next one is smaller.
        table.create(&memory, PARENT);
        memory.left.set(FEW);
        table.create(&memory, PARENT);
        let held = |index| {
            let pipe = table.get(&memory, index).unwrap();
            assert_eq!(
                pipe.write(&memory, &[7; 65_537]),
                Moved::Bytes(pipe.capacity())
            );
            pipe.capacity()
        };
        assert_eq!([0, 1, 2].map(held), [65_536, 32_768, 4096]);
        table.release(&memory, PARENT);
        assert_eq!(memory.left.get(), FEW + 16 + 8 + 1, "each its own size");
    }

    #[test]
    fn without_one_piece_for_the_ring_there_is_no_pipe() {
        let (memory, table) = (Blocks::new(MANY), Table::new());
        memory.piece.set(15);
        assert_eq!(table.create(&memory, PARENT), None);
        assert_eq!(memory.left.get(), MANY, "nothing was taken");
        assert_eq!(table.iter(&memory).count(), 0);
        memory.piece.set(16);
        assert_eq!(table.create(&memory, PARENT), Some(0));
    }

    #[test]
    fn many_pipes_at_once_and_each_has_its_own_bytes() {
        let (memory, table) = (Blocks::new(usize::MAX), Table::new());
        let count = 3 * PER_CHUNK + 7;
        for number in 0..count {
            assert_eq!(table.create(&memory, PARENT), Some(number));
            let pipe = table.get(&memory, number).unwrap();
            let bytes = (number as u32).to_le_bytes();
            assert_eq!(pipe.write(&memory, &bytes), Moved::Bytes(4));
        }
        assert_eq!(table.iter(&memory).count(), count);
        assert!(table.get(&memory, count).is_none());
        assert!(table.get(&memory, usize::MAX).is_none());
        for (number, pipe) in table.iter(&memory) {
            let mut bytes = [0; 8];
            assert_eq!(pipe.read(&memory, &mut bytes), Moved::Bytes(4));
            assert_eq!(bytes[..4], (number as u32).to_le_bytes());
        }
        table.release(&memory, PARENT);
        assert_eq!(memory.left.get(), usize::MAX, "all of it is back");
    }

    #[test]
    fn without_memory_the_pipes_that_exist_go_on() {
        // One block for the table and one for each ring.
        let (memory, table) = (Blocks::new(21), Table::new());
        for number in 0..20 {
            assert_eq!(table.create(&memory, PARENT), Some(number));
        }
        assert_eq!(table.create(&memory, PARENT), None);
        assert_eq!(table.iter(&memory).count(), 20);

        let pipe = table.get(&memory, 11).unwrap();
        assert_eq!(pipe.read(&memory, &mut [0]), Moved::Wait);
        let full = Moved::Bytes(MIN_CAPACITY);
        assert_eq!(pipe.write(&memory, &[7; MIN_CAPACITY + 1]), full);
        assert_eq!(pipe.write(&memory, b"x"), Moved::Wait);
        assert!(table.close(&memory, 11, End::Read, PARENT));
        assert_eq!(pipe.write(&memory, b"x"), Moved::Never);

        // What one gives back another can have, with the lowest number.
        assert_eq!(table.create(&memory, CHILD), None);
        assert!(table.close(&memory, 11, End::Write, PARENT));
        assert!(table.close(&memory, 5, End::Write, PARENT));
        assert!(table.close(&memory, 5, End::Read, PARENT));
        assert_eq!(table.create(&memory, CHILD), Some(5));
        assert_eq!(table.create(&memory, CHILD), Some(11));
        let again = table.get(&memory, 11).unwrap();
        assert_eq!(again.read(&memory, &mut [0]), Moved::Wait, "it is empty");
        assert_eq!(table.create(&memory, CHILD), None);
    }

    #[test]
    fn a_failure_leaves_no_block_behind() {
        // A ring, and nothing for the table.
        let (memory, table) = (Blocks::new(1), Table::new());
        assert_eq!(table.create(&memory, PARENT), None);
        assert_eq!(memory.left.get(), 1);
        // The table is full, and there is one block for two.
        let memory = Blocks::new(PER_CHUNK + 2);
        for _ in 0..PER_CHUNK {
            assert!(table.create(&memory, PARENT).is_some());
        }
        assert_eq!(table.create(&memory, PARENT), None);
        assert_eq!(memory.left.get(), 1);
    }

    #[test]
    fn without_memory_for_the_owners_nothing_is_left_behind() {
        // None for either end, and then one for the read end only.
        for owners in [0, 1] {
            let (memory, table) = (Blocks::new(FEW), Table::new());
            memory.owners_left.set(owners);
            assert_eq!(table.create(&memory, PARENT), None);
            assert_eq!(memory.left.get(), FEW, "the ring and the table's block");
            assert_eq!(memory.owners_left.get(), owners);
            // With a pipe in the table, its block stays and a new one does not.
            memory.owners_left.set(2 * PER_CHUNK + owners);
            for number in 0..PER_CHUNK {
                assert_eq!(table.create(&memory, PARENT), Some(number));
            }
            let left = memory.left.get();
            assert_eq!(table.create(&memory, PARENT), None);
            assert_eq!(memory.left.get(), left);
            assert_eq!(table.iter(&memory).count(), PER_CHUNK);
            memory.owners_left.set(2);
            assert_eq!(table.create(&memory, PARENT), Some(PER_CHUNK));
        }
    }

    #[test]
    fn the_table_shrinks_from_its_end() {
        let (memory, table) = (Blocks::new(FEW), Table::new());
        for _ in 0..3 * PER_CHUNK {
            table.create(&memory, PARENT);
        }
        let taken = || FEW - memory.left.get();
        let close = |index| {
            assert!(table.close(&memory, index, End::Read, PARENT));
            assert!(table.close(&memory, index, End::Write, PARENT));
        };
        assert_eq!(taken(), 3 * PER_CHUNK + 3);
        // The middle one stays, for the numbers after it.
        (PER_CHUNK..2 * PER_CHUNK).for_each(close);
        assert_eq!(taken(), 2 * PER_CHUNK + 3);
        assert!(table.get(&memory, PER_CHUNK).is_none());
        assert!(table.get(&memory, 2 * PER_CHUNK).is_some());
        (2 * PER_CHUNK..3 * PER_CHUNK).for_each(close);
        assert_eq!(taken(), PER_CHUNK + 1);
        (0..PER_CHUNK).for_each(close);
        assert_eq!(taken(), 0);
    }

    #[test]
    fn a_pipe_lives_until_its_last_owner_closes() {
        let (memory, table) = (Blocks::new(2), Table::new());
        assert_eq!(table.create(&memory, PARENT), Some(0));
        let pipe = table.get(&memory, 0).unwrap();
        assert!(pipe.owners(End::Write).add(&memory, CHILD));
        assert!(!table.close(&memory, 0, End::Read, CHILD), "not its end");
        assert!(!table.close(&memory, 1, End::Read, PARENT), "no such pipe");
        assert!(table.close(&memory, 0, End::Write, PARENT));
        assert!(!table.close(&memory, 0, End::Write, PARENT), "twice");

        // The child is ended: what it wrote comes before the end.
        assert_eq!(pipe.write(&memory, b"last"), Moved::Bytes(4));
        table.release(&memory, CHILD);
        let mut bytes = [0; 3];
        assert_eq!(pipe.read(&memory, &mut bytes), Moved::Bytes(3));
        assert_eq!(pipe.read(&memory, &mut bytes), Moved::Bytes(1));
        assert_eq!(pipe.read(&memory, &mut bytes), Moved::Never);
        table.release(&memory, PARENT);
        assert_eq!(memory.left.get(), 2);
        assert!(table.get(&memory, 0).is_none());
    }

    #[test]
    fn bytes_keep_their_order_around_the_ring() {
        let (memory, table) = (Blocks::new(2), Table::new());
        table.create(&memory, PARENT);
        let pipe = table.get(&memory, 0).unwrap();
        let sent: Vec<u8> = (0..5 * MIN_CAPACITY).map(|n| (n % 251) as u8).collect();
        let (mut got, mut left) = (Vec::new(), &sent[..]);
        while got.len() < sent.len() {
            if let Some(piece) = left.get(..left.len().min(3000)).filter(|p| !p.is_empty())
                && let Moved::Bytes(count) = pipe.write(&memory, piece)
            {
                left = &left[count..];
            }
            let mut bytes = [0; 1700];
            if let Moved::Bytes(count) = pipe.read(&memory, &mut bytes) {
                got.extend_from_slice(&bytes[..count]);
            }
        }
        assert!(got == sent);
    }
}
