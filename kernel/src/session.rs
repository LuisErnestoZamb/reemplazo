//! The signed-in session (issue #35).
//!
//! What the account service granted: its access token, never the one the user
//! typed. It is kept in memory and, when the machine has a place for files, on
//! the disk, where no program can read it. The disk is not encrypted: whoever
//! has the machine can read it there (operator's decision, ledger D-63).
//!
//! A saved session opens the desktop even after it expired and without a
//! network. The service checks the token on every request.

use alloc::vec::Vec;
use core::ptr::{addr_of, addr_of_mut};

use crate::userland::storage;

/// When it expires, in seconds since 1970 (0 = the clock was not readable), as
/// 8 bytes little endian, then the access token.
static mut SESSION: Option<Vec<u8>> = None;
const HEADER: usize = 8;

/// Take the session a previous boot saved. Call it after `storage::mount`.
pub(crate) fn restore() {
    let saved = storage::load_session().filter(|session| session.len() > HEADER);
    serial_println!(
        "session: {}",
        if saved.is_some() { "restored" } else { "none" }
    );
    set(saved);
}

pub(crate) fn exists() -> bool {
    // SAFETY: single core, and only the boot path uses this module, before
    // any program runs. The reference does not leave this function.
    unsafe { (*addr_of!(SESSION)).is_some() }
}

/// Keep what the service just granted.
pub(crate) fn keep(access_token: &str, expires_in: u64) {
    let expires = crate::rtc::now_epoch().map_or(0, |now| now.saturating_add(expires_in));
    let mut session = Vec::with_capacity(HEADER + access_token.len());
    session.extend_from_slice(&expires.to_le_bytes());
    session.extend_from_slice(access_token.as_bytes());
    serial_println!(
        "session: {}",
        if storage::save_session(&session) {
            "saved"
        } else {
            "not on the disk, only in memory"
        }
    );
    set(Some(session));
}

fn set(session: Option<Vec<u8>>) {
    // SAFETY: as in `exists`.
    let old = unsafe { (*addr_of_mut!(SESSION)).take() };
    if let Some(mut old) = old {
        crate::tls::wipe(&mut old);
    }
    // SAFETY: as in `exists`; the borrow above ended.
    unsafe { *addr_of_mut!(SESSION) = session };
}
