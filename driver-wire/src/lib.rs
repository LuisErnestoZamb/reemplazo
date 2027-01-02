//! The driver delivery protocol, version 1: what the system sends the driver
//! service, what it hears, when it may ask again, what it remembers having
//! asked, and whether a downloaded package can be trusted.
//!
//! Everything read here is untrusted input, from the network or from a disk.
//! Nothing here loads a driver.
//!
//! # Revocation list
//!
//! `GET /drivers/revocations` needs no session. Nothing here reads it yet.
//!
//! ```text
//! { "schema": 1, "version": 3,
//!   "revoked": [ { "name": "hda", "build": 7, "arch": "x86_64", "driver_abi": 1 } ],
//!   "revoked_keys": [ 1 ],
//!   "signed": true,
//!   "signed_payload": "{\"schema\":1,\"version\":3,\"revoked\":[...],\"revoked_keys\":[1]}",
//!   "signature": "<base64>" }
//! ```
//!
//! - The signature is Ed25519, made with the recovery key, over
//!   `"reemplazo-revocations-v1\n"` followed by the bytes of `signed_payload`.
//!   The recovery key signs nothing else and is not a release key.
//! - Only what `signed_payload` says counts: the fields beside it are a copy
//!   for people to read. Check the signature before parsing it.
//! - `"signed": false`, with neither `signed_payload` nor `signature`, means
//!   nobody has signed this version yet. Such a list is not to be trusted.
//! - `version` only grows. A list older than the stored one is refused.
//! - `revoked` and `revoked_keys` are what [`package`] takes as
//!   `revoked_builds` and `revoked_keys`.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod answer;
pub mod download;
pub mod package;
pub mod record;
pub mod request;
pub mod retry;
pub mod rows;
pub mod store;

/// Version of the interface between the kernel and a driver.
pub const DRIVER_ABI: u32 = 1;
pub const ARCH: &str = "x86_64";
/// Largest package, whole.
pub const PACKAGE_CAP: usize = 4 << 20;

/// `N` lower-case hex digits, no more and no fewer.
fn is_hex(text: &str, digits: usize) -> bool {
    text.len() == digits && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A driver's name: it ends up in file names and on the screen.
fn is_name(text: &str) -> bool {
    (1..=32).contains(&text.len())
        && text
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'-' | b'_'))
}
