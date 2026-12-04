//! UAL-6 ring-3 keyboard/mouse event proof, run after the network proof.
//!
//! The host types `a` through QEMU's HMP monitor immediately after observing
//! USER_EVENT_WAITING. All negative calls precede that injection, so the queue
//! is empty by construction. The elapsed assertion is live: idle_syscall lets
//! PIT IRQ0 advance the same clock that sys::time reads while this process
//! waits in ring 0.

use userlib as sys;

use super::{die, expect};

const BAD_PTR: u64 = 0xdead_beef;

pub fn prove() {
    // These buffers are stack-local and total only a few dozen bytes, far below
    // the process's 16 KiB stack. No zero-filled static or second writable
    // PT_LOAD is introduced.
    let mut record = [0u8; sys::EVENT_RECORD_LEN];
    let mut short = [0u8; sys::EVENT_RECORD_LEN - 1];

    expect(
        sys::gfx_event_read(&mut record) == 0,
        b"event queue not empty",
    );
    expect(
        sys::gfx_event_read(&mut short) == sys::EINVAL,
        b"short event read accepted",
    );
    expect(
        sys::gfx_event_read_raw(BAD_PTR as *mut u8, sys::EVENT_RECORD_LEN) == sys::EFAULT,
        b"bad event read pointer accepted",
    );
    expect(
        sys::gfx_wait_event(&mut short, 0) == sys::EINVAL,
        b"short event wait accepted",
    );
    expect(
        sys::gfx_wait_event_raw(BAD_PTR as *mut u8, sys::EVENT_RECORD_LEN, 0) == sys::EFAULT,
        b"bad event wait pointer accepted",
    );
    expect(
        sys::gfx_wait_event(&mut record, 0) == 0,
        b"zero-timeout event wait blocked or produced input",
    );

    let started = sys::time();
    let waited = sys::gfx_wait_event(&mut record, 100);
    let elapsed = sys::time().saturating_sub(started);
    expect(
        waited == 0 && elapsed >= 100 && elapsed < 2_000,
        b"event wait timeout/elapsed",
    );

    sys::write_str("USER_EVENT_WAITING\n");
    expect(
        sys::gfx_wait_event(&mut record, 5_000) == sys::EVENT_RECORD_LEN as i64,
        b"injected key was not delivered",
    );
    let event = match sys::EventRecord::from_bytes(&record) {
        Some(event) => event,
        None => die(b"malformed injected key record"),
    };
    expect(
        event.kind == 1
            && event.flags == 0
            && event.a == i32::from(b'a')
            && event.b == 0
            && event.c == 0,
        b"injected key record contents",
    );
    sys::write_str("USER_EVENT_OK\n");
}
