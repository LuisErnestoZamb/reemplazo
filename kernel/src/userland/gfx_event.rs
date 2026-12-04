//! Exclusive ring-3 keyboard/mouse events over the existing polled decoders.
//!
//! The kernel shell and WM remain the decoders' only kernel-mode consumers; they
//! are not running while a ring-3 process executes. Ring-3 consumers share the
//! console's first-use ownership token, so a foreign process is refused before
//! it can pump either decoder. The fixed-size queue refuses overflow rather
//! than overwriting an event that the owner has not observed.

use core::cell::UnsafeCell;

use crate::gfx::input::{EVENT_QUEUE_CAP, Event, EventQueue};
use crate::keyboard::Key;
use crate::mouse::{MouseButtons, MouseEvent};

use super::console;
use super::syscall::EINVAL;
use super::userptr;

/// `gfx_event_read(buf: *mut u8, len: u64) -> i64` (40).
pub const NR_GFX_EVENT_READ: u64 = 40;
/// `gfx_wait_event(buf: *mut u8, len: u64, timeout_ms: u64) -> i64` (41).
pub const NR_GFX_WAIT_EVENT: u64 = 41;

const EVENT_RECORD_LEN: usize = 16;
const MAX_WAIT_MS: u64 = 60_000;
const INPUT_POLLS_PER_PASS: usize = 16;
const EVENT_KEY: u8 = 1;
const EVENT_MOUSE: u8 = 2;
const FLAG_MOUSE_OVERFLOW: u8 = 1;
const FLAG_BUTTON_STATE_CHANGE: u8 = 2;

struct EventState {
    queue: EventQueue,
    previous_buttons: u32,
    overflow_reported: bool,
    non_ascii_dropped: u32,
    non_ascii_reported: bool,
}

impl EventState {
    const fn new() -> Self {
        Self {
            queue: EventQueue::new(),
            previous_buttons: 0,
            overflow_reported: false,
            non_ascii_dropped: 0,
            non_ascii_reported: false,
        }
    }
}

struct EventCell(UnsafeCell<EventState>);

// SAFETY: every access is scoped by IrqGuard on the single boot core. No
// reference escapes its closure, and no IRQ handler touches this queue.
unsafe impl Sync for EventCell {}

static EVENTS: EventCell = EventCell(UnsafeCell::new(EventState::new()));

/// Save IF and mask interrupts, restoring the previous state on drop. The wait
/// syscall deliberately takes a fresh guard per poll: no guard is live across
/// `power::idle_syscall()`.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn new() -> Self {
        let flags: u64;
        // SAFETY: pushfq/pop reads RFLAGS and cli masks interrupts at CPL0.
        // The stack access is intentional; Drop restores IF only if it was set.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        Self { flags }
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut EventState) -> R) -> R {
        // SAFETY: IF=0 excludes every other access on this single core. The
        // mutable reference is confined to this closure and never escapes.
        f(unsafe { &mut *EVENTS.0.get() })
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        const RFLAGS_IF: u64 = 1 << 9;
        if self.flags & RFLAGS_IF != 0 {
            // SAFETY: IF was set on entry, so sti restores exactly that state.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
    }
}

fn with_state<R>(f: impl FnOnce(&mut EventState) -> R) -> R {
    IrqGuard::new().with_state(f)
}

/// Clear only the owner's unread events. Drop counters and their once-per-boot
/// diagnostic latches remain global for the whole boot.
pub(in crate::userland) fn release_pid(_pid: u32) {
    with_state(|state| {
        for _ in 0..EVENT_QUEUE_CAP {
            if state.queue.pop().is_none() {
                break;
            }
        }
        state.previous_buttons = 0;
    });
}

/// The exact `console::encode_key` vocabulary. Non-ASCII characters return
/// `None`; the pump counts and refuses them before they enter the queue.
fn encode_key(key: Key) -> Option<u32> {
    use crate::userland::console::KEY_EXT_BASE;

    let code = match key {
        Key::Char(c) if c.is_ascii() => c as u8 as i64,
        Key::Char(_) => return None,
        Key::Enter => 0x0D,
        Key::Backspace => 0x08,
        Key::Tab => 0x09,
        Key::Esc => 0x1B,
        Key::Delete => 0x7F,
        Key::Up => KEY_EXT_BASE,
        Key::Down => KEY_EXT_BASE + 1,
        Key::Left => KEY_EXT_BASE + 2,
        Key::Right => KEY_EXT_BASE + 3,
        Key::Home => KEY_EXT_BASE + 4,
        Key::End => KEY_EXT_BASE + 5,
        Key::PageUp => KEY_EXT_BASE + 6,
        Key::PageDown => KEY_EXT_BASE + 7,
    };
    Some(code as u32)
}

fn push_event(state: &mut EventState, event: Event) {
    if matches!(event, Event::Key(Key::Char(c)) if !c.is_ascii()) {
        state.non_ascii_dropped = state.non_ascii_dropped.saturating_add(1);
        if !state.non_ascii_reported {
            state.non_ascii_reported = true;
            serial_println!("gfx: non-ASCII key event dropped (not delivered)");
        }
        return;
    }
    if !state.queue.push(event) && !state.overflow_reported {
        state.overflow_reported = true;
        serial_println!("gfx: event queue overflow (dropped events refused)");
    }
}

/// Poll a bounded burst, exactly on the syscall side (never from an IRQ).
fn pump(state: &mut EventState) {
    crate::mouse::poll();
    for _ in 0..INPUT_POLLS_PER_PASS {
        if let Some(mouse) = crate::mouse::next_event() {
            push_event(state, Event::Mouse(mouse));
        }
        if let Some(key) = crate::keyboard::next_event() {
            push_event(state, Event::Key(key));
        } else {
            break;
        }
    }
}

fn buttons(bits: MouseButtons) -> u32 {
    u32::from(bits.left()) | (u32::from(bits.right()) << 1) | (u32::from(bits.middle()) << 2)
}

fn encode_mouse(event: MouseEvent, previous_buttons: &mut u32) -> [u8; EVENT_RECORD_LEN] {
    let mut record = [0u8; EVENT_RECORD_LEN];
    let current_buttons = buttons(event.buttons);
    record[0] = EVENT_MOUSE;
    record[1] = u8::from(event.overflow) * FLAG_MOUSE_OVERFLOW;
    if current_buttons != *previous_buttons {
        record[1] |= FLAG_BUTTON_STATE_CHANGE;
        *previous_buttons = current_buttons;
    }
    record[4..8].copy_from_slice(&i32::from(event.dx).to_le_bytes());
    record[8..12].copy_from_slice(&i32::from(event.dy).to_le_bytes());
    record[12..16].copy_from_slice(&current_buttons.to_le_bytes());
    record
}

fn encode_key_event(key: Key) -> Option<[u8; EVENT_RECORD_LEN]> {
    let code = encode_key(key)?;
    let mut record = [0u8; EVENT_RECORD_LEN];
    record[0] = EVENT_KEY;
    record[4..8].copy_from_slice(&code.to_le_bytes());
    Some(record)
}

/// Pump once and pop at most one complete record. The state guard is dropped
/// before the caller copies to userspace or sleeps.
fn next_record() -> Option<[u8; EVENT_RECORD_LEN]> {
    with_state(|state| {
        pump(state);
        match state.queue.pop()? {
            Event::Key(key) => encode_key_event(key),
            Event::Mouse(mouse) => Some(encode_mouse(mouse, &mut state.previous_buttons)),
        }
    })
}

fn validate_request(buf: u64, len: u64) -> Result<(), i64> {
    let perm = console::claim_or_check();
    if perm != 0 {
        return Err(perm);
    }
    if len < EVENT_RECORD_LEN as u64 || len > userptr::MAX_IO_LEN as u64 {
        return Err(EINVAL);
    }
    userptr::validate_write(buf, EVENT_RECORD_LEN)
}

fn copy_record(buf: u64, record: &[u8; EVENT_RECORD_LEN]) -> i64 {
    // SAFETY: validate_request proved exactly these 16 bytes writable in one
    // live user VMA. The single-core dispatch cannot run the user process or
    // switch address spaces before this copy; a wait's PIT IRQ does not
    // reschedule a ring-0 frame. The borrow ends with this syscall.
    let destination = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, EVENT_RECORD_LEN) };
    destination.copy_from_slice(record);
    EVENT_RECORD_LEN as i64
}

fn sys_event_read(buf: u64, len: u64) -> i64 {
    if let Err(errno) = validate_request(buf, len) {
        return errno;
    }
    match next_record() {
        Some(record) => copy_record(buf, &record),
        None => 0,
    }
}

fn sys_wait_event(buf: u64, len: u64, timeout_ms: u64) -> i64 {
    if let Err(errno) = validate_request(buf, len) {
        return errno;
    }
    if timeout_ms > MAX_WAIT_MS {
        return EINVAL;
    }
    let deadline = crate::clock::now_ms().saturating_add(timeout_ms);
    loop {
        if let Some(record) = next_record() {
            return copy_record(buf, &record);
        }
        if crate::clock::now_ms() >= deadline {
            return 0;
        }
        // SAFETY: this is the int 0x80 path with IF=0 after the PIT/PIC/IDT
        // were armed. next_record's IRQ guard and mutable state borrow have
        // both been dropped, no scheduler borrow is live, and IRQ0 cannot
        // preempt this ring-0 frame. idle_syscall restores IF=0 on return.
        unsafe { crate::power::idle_syscall() };
    }
}

/// Dispatch one ring-3 event syscall. `None` preserves the final ENOSYS
/// fallthrough for every number this service does not own.
pub fn dispatch_gfx_event(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_GFX_EVENT_READ => sys_event_read(args[0], args[1]),
        NR_GFX_WAIT_EVENT => sys_wait_event(args[0], args[1], args[2]),
        _ => return None,
    };
    Some(ret)
}
