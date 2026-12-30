//! Pipe-end ownership policy — who may use one end of an anonymous pipe.
//!
//! The kernel (`kernel/src/userland/pipe.rs`) has the descriptor encoding, the
//! caller checks and the memory. The table of the pipes and their rings are in
//! [`pipes`]; here is *which processes hold an end*, and that is arithmetic
//! on a bounded owner set. The kernel crate is never built for the host
//! (`x86_64-unknown-none` only), so those rules live here to be machine-checked
//! without a boot — the same rationale as `mmpolicy`.
//!
//! # Contract
//!
//! An end carries at most [`MAX_END_OWNERS`] owners: the process that created
//! the pipe, plus the one child it handed the end to at spawn time
//! . [`NO_OWNER`] (`u32::MAX`) means *nobody*.
//!
//! | transition | result |
//! |---|---|
//! | [`reset`](OwnerSet::reset) | one owner, or an empty set for `NO_OWNER` |
//! | [`add`](OwnerSet::add) | a second owner; refuses a closed end, a duplicate, a full set, `NO_OWNER` |
//! | [`remove`](OwnerSet::remove) | clears the caller's slot; `false` when it was not an owner |
//! | [`holds`](OwnerSet::holds) | "this process may use the end": non-empty **and** a member |
//!
//! `add` refusing an empty set is the fail-closed rule that matters: a closed
//! end is never resurrected by an inheritance pass, so a recycled PID slot
//! cannot reopen a pipe whose readers already saw EOF.
//!
//! The methods take `&self` and use `Relaxed` atomics: the kernel runs them
//! with `RFLAGS.IF` clear on a single core (the `int 0x80` gate), so there is
//! no concurrent writer, and the set is a latch for the ownership invariant —
//! never a lock.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

use core::sync::atomic::{AtomicU32, Ordering};

pub mod pipes;
pub mod stdio;

/// The empty owner slot.
pub const NO_OWNER: u32 = u32::MAX;

/// Owners one pipe end can carry: the creator and the one child it was handed
/// to. A grandchild gets nothing through this slice — the cap is the point.
pub const MAX_END_OWNERS: usize = 2;

/// The `MAX_END_OWNERS` owner slots of one end of one pipe.
#[derive(Debug)]
pub struct OwnerSet {
    slots: [AtomicU32; MAX_END_OWNERS],
}

impl OwnerSet {
    /// A closed end (no owner).
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(NO_OWNER) }; MAX_END_OWNERS],
        }
    }

    /// Replace the set with exactly `owner`. `NO_OWNER` clears it, so a
    /// hostile value can never occupy a slot.
    pub fn reset(&self, owner: u32) {
        for (index, slot) in self.slots.iter().enumerate() {
            let value = if index == 0 { owner } else { NO_OWNER };
            slot.store(value, Ordering::Relaxed);
        }
    }

    /// Add `owner` as a second owner (spawn-time inheritance).
    ///
    /// Refuses — leaving the set untouched — when the end is closed (an empty
    /// set is never resurrected), when `owner` is not a real PID slot
    /// (`NO_OWNER`), when it already owns the end (a duplicate would occupy a
    /// slot and make [`remove`](Self::remove) ambiguous), and when both slots
    /// are taken.
    pub fn add(&self, owner: u32) -> bool {
        if owner == NO_OWNER || self.is_empty() || self.contains(owner) {
            return false;
        }
        for slot in self.slots.iter() {
            if slot
                .compare_exchange(NO_OWNER, owner, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return true;
            }
        }
        false
    }

    /// Remove `owner`. `false` means the caller was not an owner, which the
    /// kernel reports as a stale descriptor (`EINVAL`), exactly like a
    /// double `close`.
    pub fn remove(&self, owner: u32) -> bool {
        if owner == NO_OWNER {
            return false;
        }
        for slot in self.slots.iter() {
            if slot
                .compare_exchange(owner, NO_OWNER, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return true;
            }
        }
        false
    }

    /// Is `owner` one of the end's owners?
    pub fn contains(&self, owner: u32) -> bool {
        owner != NO_OWNER && self.contains_raw(owner)
    }

    /// Can another owner be added? A closed end has no room.
    pub fn has_room(&self) -> bool {
        !self.is_empty() && self.contains_raw(NO_OWNER)
    }

    fn contains_raw(&self, value: u32) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.load(Ordering::Relaxed) == value)
    }

    /// No owner at all: the end is closed (EOF for a writer-less read end,
    /// `EPERM` for a read-less write).
    pub fn is_empty(&self) -> bool {
        self.slots
            .iter()
            .all(|slot| slot.load(Ordering::Relaxed) == NO_OWNER)
    }

    /// May `owner` use the end? A closed end is never usable, even by
    /// `NO_OWNER`'s numeric neighbours.
    pub fn holds(&self, owner: u32) -> bool {
        !self.is_empty() && self.contains(owner)
    }
}

impl Default for OwnerSet {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARENT: u32 = 3;
    const CHILD: u32 = 4;

    #[test]
    fn a_fresh_set_is_closed_and_holds_nobody() {
        let set = OwnerSet::new();
        assert!(set.is_empty());
        assert!(!set.holds(PARENT));
        assert!(!set.contains(PARENT));
    }

    #[test]
    fn reset_installs_exactly_one_owner() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(set.holds(PARENT));
        assert!(!set.is_empty());
        assert!(!set.holds(CHILD));
        assert!(set.add(CHILD), "a reset end has one free slot");
    }

    #[test]
    fn reset_with_no_owner_closes_the_end() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        set.reset(NO_OWNER);
        assert!(set.is_empty());
        assert!(!set.holds(PARENT));
        assert!(!set.add(CHILD), "a closed end must never be resurrected");
    }

    #[test]
    fn inheritance_adds_the_child_and_both_keep_working() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(set.add(CHILD));
        assert!(set.holds(PARENT));
        assert!(set.holds(CHILD));
        assert!(!set.is_empty());
    }

    #[test]
    fn the_cap_refuses_a_third_owner() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(set.add(CHILD));
        assert!(!set.add(9), "two owners is the documented cap");
        assert!(!set.holds(9));
        assert_eq!(MAX_END_OWNERS, 2);
    }

    #[test]
    fn there_is_room_for_one_child_in_an_open_end() {
        let set = OwnerSet::new();
        assert!(!set.has_room(), "closed");
        set.reset(PARENT);
        assert!(set.has_room());
        assert!(set.add(CHILD));
        assert!(!set.has_room());
        assert!(set.remove(PARENT));
        assert!(set.has_room());
    }

    #[test]
    fn a_duplicate_add_does_not_occupy_the_free_slot() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(!set.add(PARENT), "already an owner");
        assert!(set.add(CHILD), "the duplicate left the second slot free");
    }

    #[test]
    fn removing_one_owner_leaves_the_other_in_charge() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(set.add(CHILD));
        assert!(set.remove(PARENT));
        assert!(!set.holds(PARENT));
        assert!(set.holds(CHILD));
        assert!(!set.is_empty());
    }

    #[test]
    fn closing_every_owner_closes_the_end() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(set.add(CHILD));
        assert!(set.remove(CHILD));
        assert!(set.remove(PARENT));
        assert!(set.is_empty());
        assert!(!set.holds(PARENT));
        assert!(!set.add(PARENT), "a fully closed end stays closed");
    }

    #[test]
    fn a_double_close_is_refused_not_silently_accepted() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(set.remove(PARENT));
        assert!(
            !set.remove(PARENT),
            "the second close is a stale descriptor"
        );
    }

    #[test]
    fn a_foreign_owner_never_holds_the_end() {
        let set = OwnerSet::new();
        set.reset(PARENT);
        assert!(!set.holds(200));
        assert!(!set.remove(200));
        assert!(set.holds(PARENT), "a failed foreign close changes nothing");
    }

    #[test]
    fn no_owner_is_never_an_owner() {
        let set = OwnerSet::new();
        assert!(!set.add(NO_OWNER));
        assert!(!set.contains(NO_OWNER));
        assert!(!set.holds(NO_OWNER));
        assert!(!set.remove(NO_OWNER));
        set.reset(PARENT);
        assert!(!set.add(NO_OWNER), "NO_OWNER can never take the free slot");
        assert!(
            set.add(CHILD),
            "and the slot is still free for a real owner"
        );
    }
}
