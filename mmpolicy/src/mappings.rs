//! The anonymous mappings of one process and its views of shared surfaces: a table
//! without a fixed size (issues #94 and #90).
//!
//! A program that asks for memory in small pieces makes many mappings of one
//! length, each right above the guard of the one before. They all have the same
//! permissions, so such neighbours are one entry, a [`Run`]: where the first one
//! is, how long each one is, and how many there are. The page between two of
//! them ([`MAPPING_GUARD_BYTES`]) stays unmapped and belongs to no mapping, and
//! `munmap` still names one of them, which may cut a run in two.
//!
//! A surface is in the same table, so that both find free addresses in one place
//! and can have again what the other released. Its requested length is 0
//! ([`Mapping::is_surface`]), which no `mmap` or `munmap` can name: so a run is
//! all surfaces or all anonymous, and `munmap` never releases a surface.
//!
//! The runs are in order of address, in blocks of [`BLOCK`] bytes that the kernel
//! takes from the memory for programs ([`Memory`]). So the free memory is the
//! only limit to how many there are. A block without runs goes back at once.

use crate::{Errno, MAPPING_GUARD_BYTES, PAGE_SIZE};

/// Bytes of a block of [`Memory`].
pub const BLOCK: usize = 4096;
const _: () = assert!(size_of::<Block>() <= BLOCK);

/// Runs in one block.
pub const RUNS_PER_BLOCK: usize = (BLOCK - 2 * size_of::<u64>()) / size_of::<Run>();

/// Where the blocks come from. 0 is no block.
pub trait Memory {
    /// A block of zeros that nobody else uses, or `None` when programs get no
    /// more.
    fn take(&mut self) -> Option<u64>;
    /// The same for a release that cuts a run in two. The caller gives back a
    /// page of memory or more right after, so it may use what is kept from
    /// programs.
    fn take_to_release(&mut self) -> Option<u64>;
    /// The table does not use this block from here on.
    fn give_back(&mut self, block: u64);
    /// A block that was taken and not given back.
    fn block(&self, block: u64) -> &Block;
    fn block_mut(&mut self, block: u64) -> &mut Block;
}

/// Mappings of one length, each [`MAPPING_GUARD_BYTES`] above the one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    base: u64,
    /// Bytes that the program asked for, for each mapping (0: they are surfaces),
    /// and those that it got.
    requested_len: u64,
    mapped_len: u64,
    count: u64,
}

impl Run {
    const EMPTY: Self = Self {
        base: 0,
        requested_len: 0,
        mapped_len: 0,
        count: 0,
    };

    /// From one mapping to the next.
    fn stride(&self) -> Result<u64, Errno> {
        if self.mapped_len == 0 || !self.mapped_len.is_multiple_of(PAGE_SIZE) {
            return Err(Errno::Fault);
        }
        self.mapped_len
            .checked_add(MAPPING_GUARD_BYTES)
            .ok_or(Errno::Fault)
    }

    /// Where a mapping after the last one would be: above the guard.
    fn next_base(&self) -> Result<u64, Errno> {
        self.stride()?
            .checked_mul(self.count)
            .and_then(|len| self.base.checked_add(len))
            .ok_or(Errno::Fault)
    }

    /// Which of the mappings `address` is in, or in the guard above it.
    fn index_of(&self, address: u64) -> Result<Option<u64>, Errno> {
        let stride = self.stride()?;
        let index = address.checked_sub(self.base).map(|at| at / stride);
        Ok(index.filter(|index| *index < self.count))
    }

    fn mapping(&self, index: u64) -> Result<Mapping, Errno> {
        let base = self
            .stride()?
            .checked_mul(index)
            .and_then(|at| self.base.checked_add(at))
            .ok_or(Errno::Fault)?;
        Ok(Mapping {
            base,
            requested_len: self.requested_len,
            mapped_len: self.mapped_len,
        })
    }

    /// Does `next` go on where this one ends?
    fn joins(&self, next: &Self) -> Result<bool, Errno> {
        Ok(self.requested_len == next.requested_len
            && self.mapped_len == next.mapped_len
            && self.next_base()? == next.base)
    }
}

/// One mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    pub base: u64,
    /// 0 for a surface.
    pub requested_len: u64,
    pub mapped_len: u64,
}

impl Mapping {
    pub fn end(&self) -> Result<u64, Errno> {
        self.base.checked_add(self.mapped_len).ok_or(Errno::Fault)
    }

    /// Is it a view of a shared surface? Its frames are the surface's then.
    pub const fn is_surface(&self) -> bool {
        self.requested_len == 0
    }
}

/// A block of the table. All zeros is one without runs, and the last.
#[derive(Debug, Clone, PartialEq, Eq)]
#[repr(C)]
pub struct Block {
    /// The first `len` are in use, in order of address.
    runs: [Run; RUNS_PER_BLOCK],
    len: usize,
    /// The block with the higher addresses, or 0.
    next: u64,
}

impl Block {
    pub const EMPTY: Self = Self {
        runs: [Run::EMPTY; RUNS_PER_BLOCK],
        len: 0,
        next: 0,
    };

    fn runs(&self) -> &[Run] {
        &self.runs[..self.len.min(RUNS_PER_BLOCK)]
    }

    /// The caller has looked that there is room.
    fn insert(&mut self, at: usize, run: Run) {
        self.runs.copy_within(at..self.len, at + 1);
        self.runs[at] = run;
        self.len += 1;
    }

    fn remove(&mut self, at: usize) {
        self.runs.copy_within(at + 1..self.len, at);
        self.len -= 1;
    }
}

/// A place in the table: a block, and which of its runs.
type Place = (u64, usize);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Table {
    /// The block with the lowest addresses, or 0. No block in the list is empty.
    first: u64,
}

impl Table {
    pub(crate) const EMPTY: Self = Self { first: 0 };

    fn blocks<'a, M: Memory>(&self, memory: &'a M) -> impl Iterator<Item = (u64, &'a Block)> {
        let block = |at: u64| (at != 0).then(|| (at, memory.block(at)));
        core::iter::successors(block(self.first), move |(_, last)| block(last.next))
    }

    fn run(memory: &impl Memory, (block, at): Place) -> Option<Run> {
        memory.block(block).runs().get(at).copied()
    }

    /// The last run that starts at `address` or below.
    fn at_or_below(&self, memory: &impl Memory, address: u64) -> Option<Place> {
        let below = |run: &Run| run.base <= address;
        let (at, block) = self
            .blocks(memory)
            .take_while(|(_, block)| block.runs().first().is_some_and(below))
            .last()?;
        Some((at, block.runs().partition_point(below) - 1))
    }

    /// The run after `place`, or the first of all.
    fn after(&self, memory: &impl Memory, place: Option<Place>) -> Option<Place> {
        let (block, next) = match place {
            Some((block, at)) if at + 1 < memory.block(block).len => (block, at + 1),
            Some((block, _)) => (memory.block(block).next, 0),
            None => (self.first, 0),
        };
        (block != 0).then_some((block, next))
    }

    /// The mapping that `address` is in, or in the guard above it.
    pub(crate) fn find(
        &self,
        memory: &impl Memory,
        address: u64,
    ) -> Result<Option<Mapping>, Errno> {
        let Some(run) = self
            .at_or_below(memory, address)
            .and_then(|place| Self::run(memory, place))
        else {
            return Ok(None);
        };
        run.index_of(address)?
            .map(|index| run.mapping(index))
            .transpose()
    }

    /// The lowest place for `len` bytes at a multiple of `align`, at `from` or
    /// above, with a guard below it and below the next mapping. It may be past the
    /// end of the window, which the caller knows.
    pub(crate) fn lowest_gap(
        &self,
        memory: &impl Memory,
        from: u64,
        len: u64,
        align: u64,
    ) -> Result<u64, Errno> {
        let aligned = |at: u64| at.checked_next_multiple_of(align).ok_or(Errno::NoMemory);
        let mut start = aligned(from.checked_add(MAPPING_GUARD_BYTES).ok_or(Errno::Fault)?)?;
        for (_, block) in self.blocks(memory) {
            for run in block.runs() {
                let end_guard = start
                    .checked_add(len)
                    .and_then(|end| end.checked_add(MAPPING_GUARD_BYTES))
                    .ok_or(Errno::NoMemory)?;
                if end_guard <= run.base {
                    return Ok(start);
                }
                start = start.max(aligned(run.next_base()?)?);
            }
        }
        Ok(start)
    }

    /// Add a mapping at a free place, as [`Self::lowest_gap`] gives it. After an
    /// error the table is as it was.
    pub(crate) fn insert<M: Memory>(
        &mut self,
        memory: &mut M,
        mapping: Mapping,
    ) -> Result<(), Errno> {
        let mut new = Run {
            base: mapping.base,
            requested_len: mapping.requested_len,
            mapped_len: mapping.mapped_len,
            count: 1,
        };
        let below = self.at_or_below(memory, new.base);
        let above = self.after(memory, below);
        let mut joined_above = None;
        if let Some(place) = above
            && let Some(run) = Self::run(memory, place)
            && new.joins(&run)?
        {
            new.count += run.count;
            joined_above = Some(place);
        }
        if let Some((block, at)) = below
            && let Some(run) = Self::run(memory, (block, at))
            && run.joins(&new)?
        {
            // Before the upper run goes, which may move this one.
            memory.block_mut(block).runs[at].count += new.count;
            if let Some(place) = joined_above {
                self.remove_run(memory, place);
            }
            return Ok(());
        }
        if let Some((block, at)) = joined_above {
            memory.block_mut(block).runs[at] = new;
            return Ok(());
        }
        self.insert_run(memory, below, new, M::take)
    }

    /// Put `run` right after `below`, or before all.
    #[inline(never)] // a row of the stack budget gate
    fn insert_run<M: Memory>(
        &mut self,
        memory: &mut M,
        below: Option<Place>,
        run: Run,
        take: fn(&mut M) -> Option<u64>,
    ) -> Result<(), Errno> {
        if self.first == 0 {
            self.first = take(memory).ok_or(Errno::NoMemory)?;
        }
        let (block, at) = below.map_or((self.first, 0), |(block, at)| (block, at + 1));
        if memory.block(block).len < RUNS_PER_BLOCK {
            memory.block_mut(block).insert(at, run);
            return Ok(());
        }
        // Full: the upper half goes to a new block. At the end nothing does, so
        // that mappings made one above the other fill their blocks.
        let new = take(memory).ok_or(Errno::NoMemory)?;
        let kept = if at == RUNS_PER_BLOCK {
            at
        } else {
            RUNS_PER_BLOCK / 2
        };
        for from in kept..RUNS_PER_BLOCK {
            let moved = memory.block(block).runs[from];
            memory.block_mut(new).insert(from - kept, moved);
        }
        memory.block_mut(new).next = memory.block(block).next;
        let full = memory.block_mut(block);
        full.len = kept;
        full.next = new;
        let (block, at) = if at < kept {
            (block, at)
        } else {
            (new, at - kept)
        };
        memory.block_mut(block).insert(at, run);
        Ok(())
    }

    fn remove_run(&mut self, memory: &mut impl Memory, (block, at): Place) {
        memory.block_mut(block).remove(at);
        let (len, next) = (memory.block(block).len, memory.block(block).next);
        if len == 0 {
            let before = self
                .blocks(memory)
                .find(|(_, before)| before.next == block)
                .map(|(before, _)| before);
            match before {
                Some(before) => memory.block_mut(before).next = next,
                None => self.first = next,
            }
            memory.give_back(block);
        } else if next != 0 && len + memory.block(next).len <= RUNS_PER_BLOCK / 2 {
            // Two blocks that are nearly empty become one.
            for from in 0..memory.block(next).len {
                let moved = memory.block(next).runs[from];
                memory.block_mut(block).insert(len + from, moved);
            }
            memory.block_mut(block).next = memory.block(next).next;
            memory.give_back(next);
        }
    }

    /// Take out the mapping at exactly `base`. `NoMemory`: it is in the middle of
    /// a run, and there is no memory for the second half. After an error the table
    /// is as it was.
    #[inline(never)] // a row of the stack budget gate
    pub(crate) fn remove<M: Memory>(&mut self, memory: &mut M, base: u64) -> Result<(), Errno> {
        let place = self.at_or_below(memory, base).ok_or(Errno::Fault)?;
        let run = Self::run(memory, place).ok_or(Errno::Fault)?;
        let index = run.index_of(base)?.ok_or(Errno::Fault)?;
        if run.mapping(index)?.base != base {
            return Err(Errno::Fault);
        }
        let above = run.count - index - 1;
        if run.count == 1 {
            self.remove_run(memory, place);
            return Ok(());
        }
        if index == 0 {
            let upper = Run {
                base: run.mapping(1)?.base,
                count: above,
                ..run
            };
            memory.block_mut(place.0).runs[place.1] = upper;
            return Ok(());
        }
        if above != 0 {
            let upper = Run {
                base: run.mapping(index + 1)?.base,
                count: above,
                ..run
            };
            // Shorten the lower part first: this may move it to another block.
            memory.block_mut(place.0).runs[place.1].count = index;
            let inserted = self.insert_run(memory, Some(place), upper, M::take_to_release);
            if inserted.is_err() {
                memory.block_mut(place.0).runs[place.1].count = run.count;
            }
            return inserted;
        }
        memory.block_mut(place.0).runs[place.1].count = index;
        Ok(())
    }

    /// The mapping with the lowest address.
    pub(crate) fn lowest(&self, memory: &impl Memory) -> Result<Option<Mapping>, Errno> {
        self.after(memory, None)
            .and_then(|place| Self::run(memory, place))
            .map(|run| run.mapping(0))
            .transpose()
    }

    /// Forget all the mappings and give back every block.
    pub(crate) fn clear(&mut self, memory: &mut impl Memory) {
        while self.first != 0 {
            let block = core::mem::take(&mut self.first);
            self.first = memory.block(block).next;
            memory.give_back(block);
        }
    }

    /// Runs and blocks in use, for the tests.
    #[cfg(not(target_os = "none"))]
    pub(crate) fn size(&self, memory: &impl Memory) -> (usize, usize) {
        self.blocks(memory)
            .fold((0, 0), |(runs, blocks), (_, block)| {
                (runs + block.len, blocks + 1)
            })
    }

    /// Corrupt the length of the lowest run, for the tests.
    #[cfg(not(target_os = "none"))]
    pub(crate) fn corrupt_lowest(&self, memory: &mut impl Memory, mapped_len: u64) {
        if self.first != 0 {
            memory.block_mut(self.first).runs[0].mapped_len = mapped_len;
        }
    }
}
