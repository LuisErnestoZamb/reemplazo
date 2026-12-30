//! The list of frames that a process owns while it is being loaded.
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
    /// The last block, or 0.
    last: u64,
    /// Frames recorded in `last`; the blocks before it are full.
    in_last: usize,
}

impl FrameList {
    pub const EMPTY: Self = Self {
        last: 0,
        in_last: 0,
    };

    /// Record one frame. `false`, with nothing changed, when it needs one more
    /// block and there is no memory.
    #[must_use]
    pub fn push(&mut self, memory: &mut impl Memory, frame: u64) -> bool {
        if self.last == 0 || self.in_last == FRAMES_PER_BLOCK {
            let Some(block) = memory.alloc() else {
                return false;
            };
            memory.write(block, 0, self.last);
            self.last = block;
            self.in_last = 0;
        }
        memory.write(self.last, 1 + self.in_last, frame);
        self.in_last += 1;
        true
    }

    /// Free every recorded frame and the list itself, which is empty afterwards.
    pub fn free_all(&mut self, memory: &mut impl Memory) {
        self.empty(memory, true);
    }

    /// Free only the list: the recorded frames have another owner now.
    pub fn forget(&mut self, memory: &mut impl Memory) {
        self.empty(memory, false);
    }

    fn empty(&mut self, memory: &mut impl Memory, with_frames: bool) {
        let Self { mut last, in_last } = core::mem::replace(self, Self::EMPTY);
        let mut count = in_last;
        while last != 0 {
            if with_frames {
                for index in 1..=count {
                    let frame = memory.read(last, index);
                    memory.free(frame);
                }
            }
            let before = memory.read(last, 0);
            // Not read again after this.
            memory.free(last);
            last = before;
            count = FRAMES_PER_BLOCK;
        }
    }
}
