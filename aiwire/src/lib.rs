//! JSON wire types of the account service: see [`account`].
//!
//! Everything with wire input lives in a pure, host-tested crate. JSON itself
//! is **not** hand-rolled: `serde_json` + `serde` are official `no_std` +
//! `alloc`, and pinned in `Cargo.lock`.
//!
//! All input is untrusted: malformed or truncated data is refused, never a
//! panic and never a "best effort" parse.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

pub mod account;
