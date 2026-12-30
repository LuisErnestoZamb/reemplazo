//! The pipes of the system: a table without a fixed size (issue #92).
//!
//! A pipe is a ring of [`PIPE_CAP`] bytes and a place in the table, and both are
//! in blocks of [`BLOCK`] bytes that the kernel takes from the memory for
//! programs ([`Memory`]). So the free memory is the only limit to how many there
//! are, and what a closed pipe had is free again: its ring at once, and a part of
//! the table once no pipe is in it or after it.
//!
//! The ring keeps its size. A writer that fills it waits for the reader and loses
//! nothing, so a larger one would only take more memory from the others.
//!
//! The numbers of the pipes are small: a new one gets the lowest that is free.
//!
//! As in [`OwnerSet`], the atomics only avoid `static mut`: the kernel calls all
//! of this with interrupts off on its one processor.

use core::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};

use crate::OwnerSet;

/// Bytes that a pipe holds.
pub const PIPE_CAP: usize = 4096;
const _: () = assert!(PIPE_CAP.is_power_of_two());

/// Bytes of a block of [`Memory`].
pub const BLOCK: usize = 4096;
const _: () = assert!(size_of::<Ring>() <= BLOCK && size_of::<Chunk>() <= BLOCK);

/// A pipe descriptor has 31 bits for the pipe and the end.
const MAX_INDEX: usize = 1 << 30;

/// Pipes in one block of the table.
const PER_CHUNK: usize = (BLOCK - 2 * size_of::<u64>()) / size_of::<Pipe>();

/// Where the blocks come from. 0 is no block.
pub trait Memory {
    /// A block that nobody else uses, or `None` when programs get no more.
    fn take(&self) -> Option<u64>;
    /// The table does not use this block from here on.
    fn give_back(&self, block: u64);
    /// A block of [`take`](Self::take), as a part of the table. It is all zeros
    /// at first.
    fn chunk(&self, block: u64) -> &Chunk;
    /// A block of [`take`](Self::take), as the bytes of a pipe.
    fn ring(&self, block: u64) -> &Ring;
}

pub type Ring = [AtomicU8; PIPE_CAP];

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
    /// The block of its bytes; 0 while the place is free.
    ring: AtomicU64,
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
        let ring = memory.ring(self.ring.load(Ordering::Relaxed));
        let count = held.min(out.len());
        for (n, byte) in out[..count].iter_mut().enumerate() {
            *byte = ring[head.wrapping_add(n) % PIPE_CAP].load(Ordering::Relaxed);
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
        let count = PIPE_CAP.saturating_sub(held).min(bytes.len());
        if count == 0 {
            return Moved::Wait;
        }
        let ring = memory.ring(self.ring.load(Ordering::Relaxed));
        for (n, byte) in bytes[..count].iter().enumerate() {
            ring[tail.wrapping_add(n) % PIPE_CAP].store(*byte, Ordering::Relaxed);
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
            memory.give_back(ring);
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
        // First of all, so that a new block of the table is never left without a
        // pipe.
        let ring = memory.take()?;
        let Some((index, chunk, pipe)) = self.free_place(memory) else {
            memory.give_back(ring);
            return None;
        };
        pipe.head.store(0, Ordering::Relaxed);
        pipe.tail.store(0, Ordering::Relaxed);
        pipe.read_owners.reset(owner);
        pipe.write_owners.reset(owner);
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
        if !pipe.in_use() || !pipe.owners(end).remove(owner) {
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
                pipe.read_owners.remove(owner);
                pipe.write_owners.remove(owner);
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
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    const PARENT: u32 = 3;
    const CHILD: u32 = 4;

    /// Blocks as the kernel has them, up to a limit. A block that was given back
    /// is no longer found, so any later use of it fails the test.
    struct Blocks {
        left: Cell<usize>,
        last: Cell<u64>,
        chunks: RefCell<BTreeMap<u64, &'static Chunk>>,
        rings: RefCell<BTreeMap<u64, &'static Ring>>,
    }

    impl Blocks {
        fn new(limit: usize) -> Self {
            Self {
                left: Cell::new(limit),
                last: Cell::new(0),
                chunks: RefCell::default(),
                rings: RefCell::default(),
            }
        }
    }

    fn empty_chunk() -> Chunk {
        Chunk {
            pipes: [const {
                Pipe {
                    ring: AtomicU64::new(0),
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

    impl Memory for Blocks {
        fn take(&self) -> Option<u64> {
            self.left.set(self.left.get().checked_sub(1)?);
            let block = self.last.get() + 1;
            self.last.set(block);
            let ring = Box::new([const { AtomicU8::new(0) }; PIPE_CAP]);
            self.chunks
                .borrow_mut()
                .insert(block, Box::leak(Box::new(empty_chunk())));
            self.rings.borrow_mut().insert(block, Box::leak(ring));
            Some(block)
        }

        fn give_back(&self, block: u64) {
            assert!(self.chunks.borrow_mut().remove(&block).is_some());
            assert!(self.rings.borrow_mut().remove(&block).is_some());
            self.left.set(self.left.get() + 1);
        }

        fn chunk(&self, block: u64) -> &Chunk {
            self.chunks.borrow()[&block]
        }

        fn ring(&self, block: u64) -> &Ring {
            self.rings.borrow()[&block]
        }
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
        let full = Moved::Bytes(PIPE_CAP);
        assert_eq!(pipe.write(&memory, &[7; PIPE_CAP + 1]), full);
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
    fn the_table_shrinks_from_its_end() {
        let (memory, table) = (Blocks::new(usize::MAX), Table::new());
        for _ in 0..3 * PER_CHUNK {
            table.create(&memory, PARENT);
        }
        let taken = || usize::MAX - memory.left.get();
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
        assert!(pipe.owners(End::Write).add(CHILD));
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
        let sent: Vec<u8> = (0..5 * PIPE_CAP).map(|n| (n % 251) as u8).collect();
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
