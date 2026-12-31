//! Who owns one end of a pipe, with no fixed number of owners (issue #78, S3).
//!
//! An end is owned by the process that made the pipe and by every process it
//! was handed to, directly or through a child. The owners are kept in blocks of
//! the same kind as the pipe table's ([`BLOCK`] bytes, taken from the same
//! [`OwnerMemory`]), so the free memory is the only limit: a block is taken
//! when the last one is full, and given back when its last owner leaves.
//!
//! The rules are those of the old two-slot set, except for the number: an empty
//! set is never resurrected (a closed end stays closed, so a recycled process
//! slot cannot reopen a pipe whose readers already saw EOF), [`NO_OWNER`] is
//! never an owner, and a process is in a set at most once.
//!
//! The methods take `&self` and use `Relaxed` atomics: the kernel runs them
//! with `RFLAGS.IF` clear on a single core (the `int 0x80` gate), so there is
//! no concurrent writer, and the set is a latch for the ownership invariant,
//! never a lock.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::pipes::BLOCK;

/// The empty owner slot: no process has this number.
pub const NO_OWNER: u32 = u32::MAX;

/// Owners in one block: what is left of [`BLOCK`] after the count and the link.
pub const OWNERS_PER_BLOCK: usize = (BLOCK - 2 * size_of::<u64>()) / size_of::<u32>();

/// Where the blocks of owners come from. A block is `take`n zeroed, and the
/// set gives it back when it is empty.
pub trait OwnerMemory {
    /// A block that nobody else uses, or `None` when programs get no more.
    fn take_owners(&self) -> Option<u64>;
    /// The set does not use this block from here on.
    fn give_back_owners(&self, block: u64);
    /// A block of [`take_owners`](Self::take_owners), as a block of owners.
    fn owner_block(&self, block: u64) -> &OwnerBlock;
}

/// A block of owners: its first `used` entries of `owners` are live, and the
/// rest are not read. All zeros is an empty block with no next one.
#[derive(Debug)]
#[repr(C)]
pub struct OwnerBlock {
    owners: [AtomicU32; OWNERS_PER_BLOCK],
    used: AtomicUsize,
    next: AtomicU64,
}

const _: () = assert!(size_of::<OwnerBlock>() <= BLOCK);

impl OwnerBlock {
    /// An empty block, for a memory that makes its blocks in Rust.
    pub const fn new() -> Self {
        Self {
            owners: [const { AtomicU32::new(0) }; OWNERS_PER_BLOCK],
            used: AtomicUsize::new(0),
            next: AtomicU64::new(0),
        }
    }

    fn live(&self) -> &[AtomicU32] {
        &self.owners[..self.used.load(Ordering::Relaxed)]
    }

    fn position(&self, owner: u32) -> Option<usize> {
        self.live()
            .iter()
            .position(|slot| slot.load(Ordering::Relaxed) == owner)
    }
}

impl Default for OwnerBlock {
    fn default() -> Self {
        Self::new()
    }
}

/// The owners of one end: a chain of blocks, and how many owners it has.
#[derive(Debug, Default)]
pub struct OwnerSet {
    /// The first block, or 0 while nobody owns the end.
    first: AtomicU64,
    /// Owners in all blocks together; 0 is a closed end.
    count: AtomicUsize,
}

impl OwnerSet {
    /// A closed end (no owner).
    pub const fn new() -> Self {
        Self {
            first: AtomicU64::new(0),
            count: AtomicUsize::new(0),
        }
    }

    /// No owner at all: the end is closed (EOF for a writer-less read end,
    /// `EPERM` for a read-less write).
    pub fn is_empty(&self) -> bool {
        self.count.load(Ordering::Relaxed) == 0
    }

    /// Is `owner` one of the end's owners?
    pub fn contains(&self, memory: &impl OwnerMemory, owner: u32) -> bool {
        owner != NO_OWNER && self.find(memory, owner)
    }

    /// May `owner` use the end? A closed end is never usable.
    pub fn holds(&self, memory: &impl OwnerMemory, owner: u32) -> bool {
        !self.is_empty() && self.contains(memory, owner)
    }

    /// Replace the set with exactly `owner`, or close it for `NO_OWNER`.
    /// `false` when there is no memory for the block of it, and the set is then
    /// closed.
    pub fn reset(&self, memory: &impl OwnerMemory, owner: u32) -> bool {
        self.clear(memory);
        owner == NO_OWNER || self.insert(memory, owner)
    }

    /// Add `owner` as one more owner, at the end of the chain.
    ///
    /// Refuses, leaving the set as it was, when the end is closed (an empty set
    /// is never resurrected), when `owner` is [`NO_OWNER`], when it already owns
    /// the end, and when there is no memory for a new block.
    pub fn add(&self, memory: &impl OwnerMemory, owner: u32) -> bool {
        !self.is_empty() && self.insert(memory, owner)
    }

    /// [`add`](Self::add) without the test for a closed end, which only
    /// [`reset`](Self::reset) may open.
    fn insert(&self, memory: &impl OwnerMemory, owner: u32) -> bool {
        if owner == NO_OWNER || self.contains(memory, owner) {
            return false;
        }
        let Some(block) = self.last_with_room(memory) else {
            return false;
        };
        let block = memory.owner_block(block);
        let used = block.used.load(Ordering::Relaxed);
        block.owners[used].store(owner, Ordering::Relaxed);
        block.used.store(used + 1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Remove `owner`. `false` means it was not an owner, which the kernel
    /// reports as a stale descriptor (`EINVAL`), exactly like a double `close`.
    /// A block that becomes empty is given back.
    pub fn remove(&self, memory: &impl OwnerMemory, owner: u32) -> bool {
        if owner == NO_OWNER {
            return false;
        }
        let mut link = &self.first;
        loop {
            let block = link.load(Ordering::Relaxed);
            if block == 0 {
                return false;
            }
            let current = memory.owner_block(block);
            if let Some(at) = current.position(owner) {
                let last = current.used.load(Ordering::Relaxed) - 1;
                let moved = current.owners[last].load(Ordering::Relaxed);
                current.owners[at].store(moved, Ordering::Relaxed);
                current.used.store(last, Ordering::Relaxed);
                self.count.fetch_sub(1, Ordering::Relaxed);
                if last == 0 {
                    link.store(current.next.load(Ordering::Relaxed), Ordering::Relaxed);
                    memory.give_back_owners(block);
                }
                return true;
            }
            link = &current.next;
        }
    }

    fn find(&self, memory: &impl OwnerMemory, owner: u32) -> bool {
        let mut block = self.first.load(Ordering::Relaxed);
        while block != 0 {
            let current = memory.owner_block(block);
            if current.position(owner).is_some() {
                return true;
            }
            block = current.next.load(Ordering::Relaxed);
        }
        false
    }

    /// The block to add to: the first with room, or a new one at the end.
    fn last_with_room(&self, memory: &impl OwnerMemory) -> Option<u64> {
        let mut link = &self.first;
        loop {
            let block = link.load(Ordering::Relaxed);
            if block == 0 {
                let new = memory.take_owners()?;
                link.store(new, Ordering::Relaxed);
                return Some(new);
            }
            let current = memory.owner_block(block);
            if current.used.load(Ordering::Relaxed) < OWNERS_PER_BLOCK {
                return Some(block);
            }
            link = &current.next;
        }
    }

    /// Give back every block and close the end.
    fn clear(&self, memory: &impl OwnerMemory) {
        let mut block = self.first.swap(0, Ordering::Relaxed);
        while block != 0 {
            let next = memory.owner_block(block).next.load(Ordering::Relaxed);
            memory.give_back_owners(block);
            block = next;
        }
        self.count.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    const PARENT: u32 = 3;
    const CHILD: u32 = 4;

    /// Owner blocks as the kernel has them, up to a limit. A block given back is
    /// no longer found, so a later use of it fails the test.
    struct Blocks {
        left: RefCell<usize>,
        last: RefCell<u64>,
        map: RefCell<BTreeMap<u64, &'static OwnerBlock>>,
    }

    impl Blocks {
        fn new(limit: usize) -> Self {
            Self {
                left: RefCell::new(limit),
                last: RefCell::new(0),
                map: RefCell::default(),
            }
        }

        fn live(&self) -> usize {
            self.map.borrow().len()
        }
    }

    impl OwnerMemory for Blocks {
        fn take_owners(&self) -> Option<u64> {
            let mut left = self.left.borrow_mut();
            *left = left.checked_sub(1)?;
            let mut last = self.last.borrow_mut();
            *last += 1;
            let block: &'static OwnerBlock = Box::leak(Box::new(OwnerBlock::new()));
            self.map.borrow_mut().insert(*last, block);
            Some(*last)
        }

        fn give_back_owners(&self, block: u64) {
            assert!(self.map.borrow_mut().remove(&block).is_some());
            *self.left.borrow_mut() += 1;
        }

        fn owner_block(&self, block: u64) -> &OwnerBlock {
            self.map.borrow()[&block]
        }
    }

    #[test]
    fn a_fresh_set_is_closed_and_holds_nobody() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        assert!(set.is_empty());
        assert!(!set.holds(&memory, PARENT));
        assert!(!set.contains(&memory, PARENT));
    }

    #[test]
    fn reset_installs_exactly_one_owner() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        assert!(set.reset(&memory, PARENT));
        assert!(set.holds(&memory, PARENT));
        assert!(!set.holds(&memory, CHILD));
    }

    #[test]
    fn reset_with_no_owner_closes_the_end_and_gives_its_blocks_back() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        assert!(set.reset(&memory, PARENT));
        assert_eq!(memory.live(), 1);
        assert!(set.reset(&memory, NO_OWNER));
        assert!(set.is_empty());
        assert_eq!(memory.live(), 0);
        assert!(
            !set.add(&memory, CHILD),
            "a closed end must never be resurrected"
        );
    }

    #[test]
    fn inheritance_adds_as_many_owners_as_memory_gives() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, PARENT);
        assert!(set.add(&memory, CHILD));
        assert!(set.add(&memory, 9), "there is no cap of two owners");
        assert!(set.add(&memory, 10));
        assert!(set.holds(&memory, 9) && set.holds(&memory, 10));
    }

    #[test]
    fn owners_go_on_past_one_block() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, 0);
        for owner in 1..(3 * OWNERS_PER_BLOCK as u32) {
            assert!(set.add(&memory, owner), "owner {owner}");
        }
        assert_eq!(memory.live(), 3);
        for owner in 0..(3 * OWNERS_PER_BLOCK as u32) {
            assert!(set.holds(&memory, owner), "owner {owner}");
        }
        assert!(!set.holds(&memory, 3 * OWNERS_PER_BLOCK as u32));
    }

    #[test]
    fn no_memory_refuses_a_new_owner_and_changes_nothing() {
        let memory = Blocks::new(1);
        let set = OwnerSet::new();
        set.reset(&memory, 0);
        for owner in 1..OWNERS_PER_BLOCK as u32 {
            assert!(set.add(&memory, owner));
        }
        assert!(
            !set.add(&memory, 9999),
            "the block is full and there is no memory"
        );
        assert!(set.holds(&memory, 0) && !set.holds(&memory, 9999));
    }

    #[test]
    fn removing_an_owner_leaves_the_others_in_charge() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, PARENT);
        set.add(&memory, CHILD);
        assert!(set.remove(&memory, PARENT));
        assert!(!set.holds(&memory, PARENT));
        assert!(set.holds(&memory, CHILD));
    }

    #[test]
    fn closing_every_owner_closes_the_end_and_frees_its_blocks() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, PARENT);
        set.add(&memory, CHILD);
        assert!(set.remove(&memory, CHILD));
        assert!(set.remove(&memory, PARENT));
        assert!(set.is_empty());
        assert_eq!(memory.live(), 0);
        assert!(!set.add(&memory, PARENT), "a fully closed end stays closed");
    }

    #[test]
    fn a_block_that_empties_in_the_middle_is_unlinked() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, 0);
        for owner in 1..(2 * OWNERS_PER_BLOCK as u32) {
            set.add(&memory, owner);
        }
        assert_eq!(memory.live(), 2);
        // The second block holds the owners from OWNERS_PER_BLOCK on.
        for owner in OWNERS_PER_BLOCK as u32..(2 * OWNERS_PER_BLOCK as u32) {
            assert!(set.remove(&memory, owner));
        }
        assert_eq!(memory.live(), 1, "the emptied block is given back");
        assert!(set.holds(&memory, 0));
        assert!(set.holds(&memory, 1));
    }

    #[test]
    fn a_double_close_is_refused_not_silently_accepted() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, PARENT);
        assert!(set.remove(&memory, PARENT));
        assert!(
            !set.remove(&memory, PARENT),
            "the second close is a stale descriptor"
        );
    }

    #[test]
    fn a_foreign_owner_never_holds_the_end() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, PARENT);
        assert!(!set.holds(&memory, 200));
        assert!(!set.remove(&memory, 200));
        assert!(
            set.holds(&memory, PARENT),
            "a failed foreign close changes nothing"
        );
    }

    #[test]
    fn no_owner_is_never_an_owner() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        assert!(!set.add(&memory, NO_OWNER));
        assert!(!set.contains(&memory, NO_OWNER));
        assert!(!set.holds(&memory, NO_OWNER));
        assert!(!set.remove(&memory, NO_OWNER));
        set.reset(&memory, PARENT);
        assert!(!set.add(&memory, NO_OWNER));
        assert!(set.add(&memory, CHILD));
    }

    #[test]
    fn a_process_is_in_the_set_once() {
        let memory = Blocks::new(4);
        let set = OwnerSet::new();
        set.reset(&memory, PARENT);
        assert!(!set.add(&memory, PARENT));
        assert!(set.add(&memory, CHILD));
        assert!(set.remove(&memory, PARENT));
        assert!(!set.holds(&memory, PARENT), "one add, one remove");
    }
}
