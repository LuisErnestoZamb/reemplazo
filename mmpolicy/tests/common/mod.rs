//! Sets of mappings whose table has its blocks in the test's own memory.
#![allow(dead_code)] // each test file uses its part

use mmpolicy::VmaSet;
use mmpolicy::mappings::{Block, Memory};

/// A machine with `free` blocks left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocks {
    taken: Vec<Option<Box<Block>>>,
    pub free: usize,
    /// Like `free`, for a release only.
    pub kept: usize,
}

impl Blocks {
    pub const fn new(free: usize) -> Self {
        Self {
            taken: Vec::new(),
            free,
            kept: 0,
        }
    }

    fn add(&mut self) -> u64 {
        self.taken.push(Some(Box::new(Block::EMPTY)));
        self.taken.len() as u64
    }
}

impl Memory for Blocks {
    fn take(&mut self) -> Option<u64> {
        self.free = self.free.checked_sub(1)?;
        Some(self.add())
    }

    fn take_to_release(&mut self) -> Option<u64> {
        if self.free == 0 {
            self.kept = self.kept.checked_sub(1)?;
            self.free += 1;
        }
        self.take()
    }

    fn give_back(&mut self, block: u64) {
        let block = self.taken[block as usize - 1].take();
        assert!(block.is_some(), "a block came back twice");
        self.free += 1;
    }

    fn block(&self, block: u64) -> &Block {
        self.taken[block as usize - 1]
            .as_ref()
            .expect("not given back")
    }

    fn block_mut(&mut self, block: u64) -> &mut Block {
        self.taken[block as usize - 1]
            .as_mut()
            .expect("not given back")
    }
}

pub type Set = VmaSet<Blocks>;

/// An empty set on a machine with plenty of memory.
pub fn new_set(window_start: u64, limit: u64) -> Set {
    VmaSet::new(window_start, limit, Blocks::new(1 << 20))
}
