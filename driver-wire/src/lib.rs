//! The driver service as `docs/driver-protocol.md` defines it: what the system
//! sends (§ 1), what it hears (§ 2), when it may ask again, what it remembers
//! having asked, and whether a downloaded package can be trusted (§§ 3 and 4).
//!
//! Everything read here is untrusted input, from the network or from a disk.
//! Nothing here loads a driver.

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
