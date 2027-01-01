//! Pipe-end ownership policy — who may use one end of an anonymous pipe.
//!
//! The kernel's pipe table (`kernel/src/userland/pipe.rs`) gives the
//! memory of the rings ([`pipes`]), the descriptor encoding and the caller checks; the only part with
//! interesting rules is *which processes hold an end*. That is arithmetic on
//! an owner set ([`owners`]), kept in blocks taken from the memory for
//! programs, so the number of owners is limited by memory alone (issue #78).
//! The kernel crate is never built for the host (`x86_64-unknown-none` only),
//! so those rules live here to be machine-checked without a boot, the same
//! rationale as `mmpolicy`.
//!
//! # Contract
//!
//! | transition | result |
//! |---|---|
//! | [`reset`](owners::OwnerSet::reset) | exactly one owner, or closed for `NO_OWNER` |
//! | [`add`](owners::OwnerSet::add) | one more owner; refuses a closed end, a duplicate, `NO_OWNER`, and no memory for a block |
//! | [`remove`](owners::OwnerSet::remove) | clears the caller's place; `false` when it was not an owner |
//! | [`holds`](owners::OwnerSet::holds) | "this process may use the end": non-empty **and** a member |
//!
//! `add` refusing an empty set is the fail-closed rule that matters: a closed
//! end is never resurrected by an inheritance pass, so a recycled PID slot
//! cannot reopen a pipe whose readers already saw EOF.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod files;
pub mod owners;
pub mod pipes;
pub mod stdio;

pub use owners::{NO_OWNER, OwnerSet};
