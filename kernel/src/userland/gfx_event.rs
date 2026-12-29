//! Exclusive ring-3 keyboard/mouse events over the existing polled decoders.
//!
//! While a program owns the events, the timer tick reads both devices
//! ([`tick`]), so that no wait of any program stops the pointer or loses a key.
//! The kernel shell and WM are the decoders' other consumers; they
//! are not running while a ring-3 process executes. Ring-3 consumers share the
//! console's first-use ownership token, so a foreign process is refused before
//! it can pump either decoder. The fixed-size queue refuses overflow rather
//! than overwriting an event that the owner has not observed.

use core::cell::UnsafeCell;

use crate::gfx::compositor;
use crate::gfx::input::{EVENT_QUEUE_CAP, Event, EventQueue};
use crate::keyboard::Key;
use crate::mouse::{MouseButtons, MouseEvent};

use mmpolicy::priority::Wake;

use super::syscall::EINVAL;
use super::userptr;
use super::{console, sched, turn};

/// `gfx_event_read(buf: *mut u8, len: u64) -> i64` (40).
pub const NR_GFX_EVENT_READ: u64 = 40;
/// `gfx_wait_event(buf: *mut u8, len: u64, timeout_ms: u64) -> i64` (41).
pub const NR_GFX_WAIT_EVENT: u64 = 41;

const EVENT_RECORD_LEN: usize = 16;
const MAX_WAIT_MS: u64 = 60_000;
/// A tick's worth of input fits many times over; the rest waits for the next.
const INPUT_PASSES: usize = 32;
/// How long a waiting owner sleeps when no event wakes it.
const LOOK_TICKS: u64 = 5;
const EVENT_KEY: u8 = 1;
const EVENT_MOUSE: u8 = 2;
const FLAG_MOUSE_OVERFLOW: u8 = 1;
const FLAG_BUTTON_STATE_CHANGE: u8 = 2;

struct EventState {
    queue: EventQueue,
    previous_buttons: u32,
    /// The buttons of the last mouse event that was queued, and whether that
    /// event was a movement alone, to which another one can be added.
    queued_buttons: MouseButtons,
    queued_motion: bool,
    owner_pid: Option<u32>,
    overflow_reported: bool,
    non_ascii_dropped: u32,
    non_ascii_reported: bool,
    /// A pointer motion was applied during the last pump pass and its screen
    /// flush is still pending (D-53: the pump flushes the pointer, not the
    /// shell's whole scene).
    cursor_moved: bool,
}

impl EventState {
    const fn new() -> Self {
        Self {
            queue: EventQueue::new(),
            previous_buttons: 0,
            queued_buttons: MouseButtons::empty(),
            queued_motion: false,
            owner_pid: None,
            overflow_reported: false,
            non_ascii_dropped: 0,
            non_ascii_reported: false,
            cursor_moved: false,
        }
    }

    /// Total refused events, including both queue overflow and non-ASCII keys.
    pub(in crate::userland) fn dropped(&self) -> u32 {
        self.queue.dropped().saturating_add(self.non_ascii_dropped)
    }
}

struct EventCell(UnsafeCell<EventState>);

// SAFETY: every access is scoped by IrqGuard on the single boot core, the timer
// tick's included. No reference escapes its closure, and no closure lets
// interrupts in (`power::window`), so two never overlap.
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

/// Clear only the recorded console owner's unread events. Drop counters and
/// their once-per-boot diagnostic latches remain global for the whole boot.
pub(in crate::userland) fn release_pid(pid: u32) {
    with_state(|state| {
        if state.owner_pid == Some(pid) {
            for _ in 0..EVENT_QUEUE_CAP {
                if state.queue.pop().is_none() {
                    break;
                }
            }
            state.previous_buttons = 0;
            state.owner_pid = None;
        }
    });
}

fn drop_non_ascii(state: &mut EventState) {
    state.non_ascii_dropped = state.non_ascii_dropped.saturating_add(1);
    if !state.non_ascii_reported {
        state.non_ascii_reported = true;
        serial_println!(
            "gfx: non-ASCII key event dropped (not delivered, dropped={})",
            state.dropped()
        );
    }
}

fn push_event(state: &mut EventState, event: Event) {
    if let Some(owner) = state.owner_pid {
        sched::wake(owner);
    }
    if let Event::Key(key) = event
        && console::encode_key(key).is_none()
    {
        drop_non_ascii(state);
        return;
    }
    if !state.queue.push(event) && !state.overflow_reported {
        state.overflow_reported = true;
        serial_println!(
            "gfx: event queue overflow (dropped events refused, dropped={})",
            state.dropped()
        );
    }
}

fn push_mouse(state: &mut EventState, mouse: MouseEvent) {
    let motion = mouse.buttons == state.queued_buttons && !mouse.overflow;
    if motion && state.queued_motion && state.queue.extend_motion(mouse) {
        return;
    }
    state.queued_buttons = mouse.buttons;
    state.queued_motion = motion;
    push_event(state, Event::Mouse(mouse));
}

/// Move everything the devices have into the queue. When that is full they
/// keep the rest.
fn pump(state: &mut EventState) {
    // F1.5b: the USB HID pointer (the MacBook trackpad's path) feeds the same
    // `mouse` queue the PS/2 decoder fills, so both sources share one
    // consumer and one ordering below.
    for _ in 0..INPUT_PASSES {
        if state.queue.is_full() {
            return;
        }
        crate::latency::input();
        crate::usb::poll_pointer();
        crate::mouse::poll();
        let mut idle = true;
        while !state.queue.is_full()
            && let Some(mouse) = crate::mouse::next_event()
        {
            idle = false;
            // Motion with no focus/raise (F1.5 §7 answer 2). The button bits
            // still travel in the record.
            let moved = compositor::pointer_move(i32::from(mouse.dx), i32::from(mouse.dy));
            if moved {
                state.cursor_moved = true;
            }
            push_mouse(state, mouse);
        }
        if state.queue.is_full() {
            return;
        }
        // Part of a key's code also reads as "no key".
        if let Some(key) = crate::keyboard::next_program_event() {
            push_event(state, Event::Key(key));
        } else if idle && !crate::keyboard::waiting() {
            return;
        }
    }
}

/// The timer tick's turn to read the devices, whatever the programs are doing.
/// It runs with interrupts off and never waits for more than a USB frame.
pub(crate) fn tick() {
    if crate::sshd::has_the_devices() {
        return;
    }
    let moved = with_state(|state| {
        if state.owner_pid.is_some() {
            pump(state);
        }
        state.cursor_moved
    });
    // While a scene is being drawn the pointer waits for the next tick.
    if !moved || crate::gfx::compositor_in_use() {
        return;
    }
    let drawn = crate::gfx::with_compositor(|compositor| compositor.present_cursor_now());
    // A scene is due as well: the owner's next call draws both.
    if let Some(Some(outcome)) = drawn {
        with_state(|state| state.cursor_moved = false);
        report_cursor(outcome);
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

fn encode_key_event(state: &mut EventState, key: Key) -> Option<[u8; EVENT_RECORD_LEN]> {
    let code = match console::encode_key(key) {
        Some(code) => code,
        None => {
            drop_non_ascii(state);
            return None;
        }
    };
    let mut record = [0u8; EVENT_RECORD_LEN];
    record[0] = EVENT_KEY;
    record[4..8].copy_from_slice(&code.to_le_bytes());
    Some(record)
}

/// Pump once and pop at most one complete record. The state guard is dropped
/// before the caller copies to userspace or sleeps — and before the pointer's
/// own screen flush, which must not run with interrupts masked (D-53).
fn next_record() -> Option<[u8; EVENT_RECORD_LEN]> {
    let (record, cursor_moved) = with_state(|state| {
        pump(state);
        let moved = core::mem::replace(&mut state.cursor_moved, false);
        let record = match state.queue.pop() {
            Some(Event::Key(key)) => encode_key_event(state, key),
            Some(Event::Mouse(mouse)) => Some(encode_mouse(mouse, &mut state.previous_buttons)),
            None => None,
        };
        (record, moved)
    });
    if cursor_moved {
        flush_cursor();
    }
    record
}

/// Flush the pointer's rectangle for the motion this pass applied.
///
/// The shell used to re-present its whole scene for every mouse record, which
/// re-rendered and full-flushed ~8 MiB at the trackpad's ~200 Hz — the D-53
/// fan. The motion is ours (the kernel moved the cursor), so the kernel also
/// flushes it, and the shell only presents when *its* content changes. A
/// failure here is one bounded diagnostic and never fails the input syscall:
/// the next full present repairs the screen.
fn flush_cursor() {
    let outcome = crate::gfx::with_compositor(|compositor| compositor.present_cursor());
    // No compositor installed: nothing owns the screen yet.
    if let Some(outcome) = outcome {
        report_cursor(outcome);
    }
}

fn report_cursor(outcome: Result<(), compositor::CompositorError>) {
    if let Err(error) = outcome {
        serial_println!("gfx: pointer present failed: {error:?}");
    }
}

fn validate_request(buf: u64, len: u64) -> Result<(), i64> {
    let perm = console::claim_or_check();
    if perm != 0 {
        return Err(perm);
    }
    // Mirror the console token after its claim succeeds; release_pid checks
    // this recorded pid independently instead of trusting every caller.
    with_state(|state| state.owner_pid = console::owner());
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
        // D-53: the periodic `idle: NN% net: tx=.. rx=.. err=..` boot-ring
        // line. The wait loop is the shell's own idle path, so sampling here
        // measures exactly what the photograph must prove; the call is two
        // atomic loads and one clock read until the five-second window elapses.
        crate::idle::report_due_now();
        crate::logdisk::write_deferred();
        if let Some(record) = next_record() {
            return copy_record(buf, &record);
        }
        if crate::clock::now_ms() >= deadline {
            return 0;
        }
        // An event ends it sooner. `next_record`'s borrows are over.
        turn::pause(crate::pit::ticks() + LOOK_TICKS, Wake::Event);
        // Another thread of the program may have unmapped it meanwhile.
        if let Err(errno) = userptr::validate_write(buf, EVENT_RECORD_LEN) {
            return errno;
        }
    }
}

/// Dispatch one ring-3 event syscall. `None` preserves the final ENOSYS
/// fallthrough for every number this service does not own.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_gfx_event(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_GFX_EVENT_READ => sys_event_read(args[0], args[1]),
        NR_GFX_WAIT_EVENT => sys_wait_event(args[0], args[1], args[2]),
        _ => return None,
    };
    Some(ret)
}
