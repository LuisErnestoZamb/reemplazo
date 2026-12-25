//! The signed-in session (issue #35).
//!
//! What the account service granted: its access token, never the code the user
//! typed. With it goes what the user chose about the list of devices. It is
//! kept in memory and, when the machine has a place for files, on the disk,
//! where no program can read it. The disk is not encrypted: whoever has the
//! machine can read it there (operator's decision, ledger D-63).
//!
//! A saved session opens the desktop even after it expired and without a
//! network. The service checks the token on every request.

use alloc::vec::Vec;
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicBool, Ordering};

use driver_wire::record::{self, Choice, Record};
use driver_wire::request::PciId;

use crate::userland::storage;

/// As [`record`] writes it, and only if it can be read back.
static mut SESSION: Option<Vec<u8>> = None;
/// The disk has the same.
static SAVED: AtomicBool = AtomicBool::new(false);

/// Take the session a previous boot saved. Call it after `storage::mount`. One
/// that cannot be read counts as none.
pub(crate) fn restore() {
    let mut saved = storage::load_session();
    if let Some(damaged) = saved.as_mut().filter(|bytes| record::read(bytes).is_none()) {
        crate::tls::wipe(damaged);
        saved = None;
    }
    serial_println!(
        "session: {}",
        if saved.is_some() { "restored" } else { "none" }
    );
    SAVED.store(saved.is_some(), Ordering::Relaxed);
    set(saved);
}

pub(crate) fn exists() -> bool {
    with(|_| ()).is_some()
}

/// Will the next boot find it?
pub(crate) fn is_saved() -> bool {
    SAVED.load(Ordering::Relaxed)
}

/// Run `f` on the session. `f` must not change it.
pub(crate) fn with<R>(f: impl FnOnce(&Record<'_>) -> R) -> Option<R> {
    // SAFETY: single core. Only `set` writes the option, from the sign-in on
    // the boot path. `userland::driver_work` starts after that and only reads,
    // so nothing changes it while an `f` there lets others run; no `f` calls
    // `set`. The reference ends with this function.
    let bytes = unsafe { (*addr_of!(SESSION)).as_deref() }?;
    record::read(bytes).map(|record| f(&record))
}

/// Keep what the service just granted, on the disk before anything else. `None`,
/// with nothing changed, when it is not something that can be kept.
pub(crate) fn keep(access_token: &str, expires_in: Option<u64>) -> Option<()> {
    let expires = expires_in
        .and_then(|seconds| Some(crate::rtc::now_epoch()?.saturating_add(seconds)))
        .unwrap_or(0);
    save(record::granted(expires, access_token)?);
    Some(())
}

/// What the user chose about exactly these devices, if they did.
pub(crate) fn choice(devices: &[PciId]) -> Option<Choice> {
    with(|record| record.choice(devices)).flatten()
}

/// Remember it, so that no other boot asks about them.
pub(crate) fn choose(choice: Choice, devices: &[PciId]) {
    let changed =
        with(|record| record::write(record.expires, record.credential, Some((choice, devices))));
    if let Some(changed) = changed {
        save(changed);
    }
}

fn save(session: Vec<u8>) {
    let saved = storage::save_session(&session);
    SAVED.store(saved, Ordering::Relaxed);
    serial_println!(
        "session: {}",
        if saved {
            "saved"
        } else {
            "not on the disk, only in memory"
        }
    );
    set(Some(session));
}

fn set(session: Option<Vec<u8>>) {
    // SAFETY: as in `with`, and no reference from there is alive.
    let old = unsafe { (*addr_of_mut!(SESSION)).take() };
    if let Some(mut old) = old {
        crate::tls::wipe(&mut old);
    }
    // SAFETY: as above; the borrow ended.
    unsafe { *addr_of_mut!(SESSION) = session };
}
