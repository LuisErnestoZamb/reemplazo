//! A list of frames: those of a process that is being loaded, or of a surface.
//!
//! It grows by blocks: each block is one more frame, so the list has no size of
//! its own, and what bounds it is the limit of whoever records pages in it. The
//! hardware stays outside: the kernel gives [`Memory`].

use crate::PAGE_SIZE;

/// Frames as the list uses them. A frame is its physical address, never 0.
pub trait Memory {
    /// A frame for a block. What it has does not matter.
    fn alloc(&mut self) -> Option<u64>;
    fn free(&mut self, frame: u64);
    /// Word `index` (below 512) of a block that this list got from `alloc`.
    fn read(&self, block: u64, index: usize) -> u64;
    fn write(&mut self, block: u64, index: usize, value: u64);
}

/// Frames in one block. Its first word is the address of the block before it.
pub const FRAMES_PER_BLOCK: usize = PAGE_SIZE as usize / 8 - 1;

/// See the module. Neither `Clone` nor `Copy`: two lists with the same blocks
/// would free them twice.
#[derive(Debug, PartialEq, Eq)]
pub struct FrameList {
    /// The last block, or 0. The blocks before it are full.
    last: u64,
    /// Frames recorded, in all the blocks.
    len: usize,
}

impl FrameList {
    pub const EMPTY: Self = Self { last: 0, len: 0 };

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Record one frame. `false`, with nothing changed, when it needs one more
    /// block and there is no memory.
    #[must_use]
    pub fn push(&mut self, memory: &mut impl Memory, frame: u64) -> bool {
        let at = self.len % FRAMES_PER_BLOCK;
        if at == 0 {
            let Some(block) = memory.alloc() else {
                return false;
            };
            memory.write(block, 0, self.last);
            self.last = block;
        }
        memory.write(self.last, 1 + at, frame);
        self.len += 1;
        true
    }

    /// Record `count` more frames that `take` gives. `false` when the memory ends
    /// before: the list has those that it got, and its owner frees them with it.
    #[must_use]
    pub fn fill<M: Memory>(
        &mut self,
        memory: &mut M,
        count: usize,
        mut take: impl FnMut(&mut M) -> Option<u64>,
    ) -> bool {
        for _ in 0..count {
            let Some(frame) = take(memory) else {
                return false;
            };
            if !self.push(memory, frame) {
                memory.free(frame);
                return false;
            }
        }
        true
    }

    /// Take out the last frame, which is the caller's now. A block without frames
    /// goes back at once.
    pub fn pop(&mut self, memory: &mut impl Memory) -> Option<u64> {
        let index = self.len.checked_sub(1)?;
        let at = index % FRAMES_PER_BLOCK;
        let frame = memory.read(self.last, 1 + at);
        if at == 0 {
            let before = memory.read(self.last, 0);
            // Not read again after this.
            memory.free(self.last);
            self.last = before;
        }
        self.len = index;
        Some(frame)
    }

    /// Frame `index`, in the order they were recorded. It passes over the blocks
    /// after the one that has it.
    pub fn get(&self, memory: &impl Memory, index: usize) -> Option<u64> {
        if index >= self.len {
            return None;
        }
        let after = (self.len - 1) / FRAMES_PER_BLOCK - index / FRAMES_PER_BLOCK;
        let block = (0..after).fold(self.last, |block, _| memory.read(block, 0));
        Some(memory.read(block, 1 + index % FRAMES_PER_BLOCK))
    }

    /// Every frame with its index, from the last to the first: each block is read
    /// once.
    pub fn backwards<'a, M: Memory>(
        &'a self,
        memory: &'a M,
    ) -> impl Iterator<Item = (usize, u64)> + 'a {
        let mut block = self.last;
        (0..self.len).rev().map(move |index| {
            let at = index % FRAMES_PER_BLOCK;
            let frame = memory.read(block, 1 + at);
            if at == 0 {
                block = memory.read(block, 0);
            }
            (index, frame)
        })
    }

    /// Free every recorded frame and the list itself, which is empty afterwards.
    pub fn free_all(&mut self, memory: &mut impl Memory) {
        while let Some(frame) = self.pop(memory) {
            memory.free(frame);
        }
    }

    /// Free only the list: the recorded frames have another owner now.
    pub fn forget(&mut self, memory: &mut impl Memory) {
        while self.pop(memory).is_some() {}
    }
}
