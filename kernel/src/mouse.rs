//! Polled i8042 AUX (PS/2) mouse: bounded bring-up and standard three-byte
//! relative packet decoding.
//!
//! The keyboard remains the owner of non-AUX bytes. Its PS/2 poll forwards an
//! AUX byte here instead of dropping it, while [`poll`] only ever reads bytes
//! whose status has AUX_OBF set. IRQ12 remains masked (the PIC currently
//! unmasks IRQ0 only). The timer tick reads the state too, but only while a
//! program owns the events (`gfx_event::tick`); every other reader is then a
//! system call with interrupts off, so there is one consumer at a time.
//! USB HID pointer devices are intentionally outside this driver.
//!
//! The one bounded wait here — the AUX command reply — **sleeps** through
//! [`crate::power::idle`] instead of spinning: `hlt` until the next IRQ0 tick
//! with IF=1, `spin_loop` with IF=0 (the ring-3 syscall path, where the PIT
//! is frozen). It is bounded twice, by a tick deadline ([`AUX_REPLY_TICKS`])
//! and by [`POLL_LIMIT`] iterations, so a wedged controller still fails
//! closed with the same error instead of burning a core.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::keyboard;

const OBF: u8 = 0x01;
const AUX_OBF: u8 = 0x20;
const CFG_MOUSE_INT: u8 = 0x02;
const CFG_MOUSE_DISABLE: u8 = 0x20;

const CMD_READ_CFG: u8 = 0x20;
const CMD_WRITE_CFG: u8 = 0x60;
const CMD_ENABLE_AUX: u8 = 0xA8;
const CMD_WRITE_AUX: u8 = 0xD4;
const MOUSE_SET_DEFAULTS: u8 = 0xF6;
const MOUSE_ENABLE_REPORTING: u8 = 0xF4;
const MOUSE_ACK: u8 = 0xFA;

/// Every controller wait and stale-AUX drain is finite. No controller reset
/// (`0xFE`) is ever sent on the shared i8042 command port.
const POLL_LIMIT: u32 = 100_000;
/// Tick budget for one i8042 AUX reply. The ACK arrives in well under a
/// millisecond on real hardware, so 20 ms (two PIT ticks) is generous — but
/// it is a *time* bound, which the iteration count alone no longer is: the
/// wait now sleeps a whole tick per iteration instead of spinning for
/// nanoseconds, so without a tick deadline a wedged controller would turn
/// `POLL_LIMIT` iterations into minutes instead of microseconds.
const AUX_REPLY_TICKS: u64 = 2;
const STALE_AUX_LIMIT: usize = 16;
const POLL_BYTE_LIMIT: usize = 12;
const PACKET_QUEUE_CAP: usize = 16;

static AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Button state carried by every complete packet. Keeping the whole state
/// (rather than synthesizing press/release events) makes overflow packets
/// unable to invent motion while still allowing a real release to end a drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseButtons(u8);

impl MouseButtons {
    pub const LEFT: u8 = 1;
    pub const RIGHT: u8 = 2;
    pub const MIDDLE: u8 = 4;

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn left(self) -> bool {
        self.0 & Self::LEFT != 0
    }

    pub const fn right(self) -> bool {
        self.0 & Self::RIGHT != 0
    }

    pub const fn middle(self) -> bool {
        self.0 & Self::MIDDLE != 0
    }

    /// Mask a raw HID boot-mouse button byte down to the three defined bits.
    /// Unknown bits are dropped rather than invented (the event service
    /// refuses unknown button bits anyway).
    pub(crate) const fn from_bits(bits: u8) -> Self {
        Self(bits & (Self::LEFT | Self::RIGHT | Self::MIDDLE))
    }
}

/// One real, complete three-byte PS/2 report. `dx`/`dy` are screen-relative:
/// positive Y is down (the wire's upward-positive Y is negated by the decoder).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    pub dx: i16,
    pub dy: i16,
    pub buttons: MouseButtons,
    pub overflow: bool,
}

impl MouseEvent {
    const EMPTY: Self = Self {
        dx: 0,
        dy: 0,
        buttons: MouseButtons(0),
        overflow: false,
    };
}

/// Pure three-byte decoder, separate from port I/O so malformed sequences can
/// be host-tested without a kernel or a machine.
#[derive(Debug, Clone, Copy)]
struct PacketDecoder {
    bytes: [u8; 3],
    index: usize,
}

impl PacketDecoder {
    const fn new() -> Self {
        Self {
            bytes: [0; 3],
            index: 0,
        }
    }

    fn push(&mut self, byte: u8) -> Option<MouseEvent> {
        if self.index == 0 {
            // Bit 3 is always one in the first standard packet byte. Until it
            // arrives, ignore the byte instead of losing phase permanently.
            if byte & 0x08 == 0 {
                return None;
            }
        } else if self.index >= self.bytes.len() {
            // Defensive resynchronization; the normal completion path resets
            // index to zero, so this branch is unreachable by construction.
            self.index = 0;
            return None;
        }
        self.bytes[self.index] = byte;
        self.index += 1;
        if self.index != self.bytes.len() {
            return None;
        }
        self.index = 0;
        let [status, x, y] = self.bytes;
        let dx = sign_extend_9(x, status & 0x10 != 0);
        let wire_dy = sign_extend_9(y, status & 0x20 != 0);
        let overflow = status & 0xC0 != 0;
        Some(MouseEvent {
            // Overflow reports have unreliable deltas. Buttons remain real;
            // motion is suppressed rather than clamped into a phantom jump.
            dx: if overflow { 0 } else { dx },
            dy: if overflow { 0 } else { -wire_dy },
            buttons: MouseButtons(status & 0x07),
            overflow,
        })
    }
}

fn sign_extend_9(byte: u8, negative: bool) -> i16 {
    if negative {
        i16::from(byte) | !0x00FF
    } else {
        i16::from(byte)
    }
}

#[derive(Clone, Copy)]
struct PacketQueue {
    entries: [MouseEvent; PACKET_QUEUE_CAP],
    head: usize,
    len: usize,
    dropped: u32,
}

impl PacketQueue {
    const fn new() -> Self {
        Self {
            entries: [MouseEvent::EMPTY; PACKET_QUEUE_CAP],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }

    /// Returns `false` when the queue is full: the newest report is refused
    /// (never an overwrite) and the drop is counted. Callers that own a
    /// diagnostic channel report the refusal (layer-A F3: the USB pointer
    /// path used to drop silently).
    fn push(&mut self, event: MouseEvent) -> bool {
        if self.len == PACKET_QUEUE_CAP {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        let tail = (self.head + self.len) % PACKET_QUEUE_CAP;
        self.entries[tail] = event;
        self.len += 1;
        true
    }

    fn pop(&mut self) -> Option<MouseEvent> {
        if self.len == 0 {
            return None;
        }
        let event = self.entries[self.head];
        self.head = (self.head + 1) % PACKET_QUEUE_CAP;
        self.len -= 1;
        Some(event)
    }
}

struct MouseState {
    decoder: PacketDecoder,
    queue: PacketQueue,
}

impl MouseState {
    const fn new() -> Self {
        Self {
            decoder: PacketDecoder::new(),
            queue: PacketQueue::new(),
        }
    }
}

static mut STATE: MouseState = MouseState::new();

/// Initialize AUX without changing keyboard translation or keyboard enable
/// bits. Failure is soft and leaves polling unavailable; the keyboard path is
/// unchanged. Calls to the controller are bounded and normally quiescent, like
/// the existing keyboard bring-up. A keyboard byte arriving exactly during an
/// AUX ACK wait is left pending and causes initialization to fail rather than
/// being discarded as a mouse reply.
pub fn init() {
    AVAILABLE.store(false, Ordering::Relaxed);
    // SAFETY: early single-core mode setup, before the WM poll loop and with
    // no IRQ12 handler. No other reference to STATE exists at this point.
    unsafe { core::ptr::addr_of_mut!(STATE).write(MouseState::new()) };
    match configure() {
        Ok(()) => {
            AVAILABLE.store(true, Ordering::Relaxed);
            serial_println!("mouse: i8042 AUX ready (three-byte packets, polled)");
        }
        Err(why) => serial_println!("mouse: unavailable ({why}); keyboard path unchanged"),
    }
}

fn configure() -> Result<(), &'static str> {
    if keyboard::status() == 0xFF {
        return Err("i8042 status reads 0xFF");
    }
    // Drop only stale bytes positively identified as AUX. Never flush a
    // pending keyboard scancode to make the mouse probe more convenient.
    for _ in 0..STALE_AUX_LIMIT {
        let status = keyboard::status();
        if status & OBF == 0 || status & AUX_OBF == 0 {
            break;
        }
        let _ = keyboard::read_data();
    }

    if !keyboard::send_cmd(CMD_ENABLE_AUX) {
        return Err("enable-AUX command not accepted");
    }
    if !keyboard::send_cmd(CMD_READ_CFG) || !keyboard::wait_obf() {
        return Err("controller config unavailable");
    }
    let mut config = keyboard::read_data();
    config &= !(CFG_MOUSE_DISABLE | CFG_MOUSE_INT);
    if !keyboard::send_cmd(CMD_WRITE_CFG) || !keyboard::write_data(config) {
        return Err("controller config not writable");
    }

    mouse_command(MOUSE_SET_DEFAULTS)?;
    mouse_command(MOUSE_ENABLE_REPORTING)?;
    Ok(())
}

fn mouse_command(command: u8) -> Result<(), &'static str> {
    if !keyboard::send_cmd(CMD_WRITE_AUX) || !keyboard::write_data(command) {
        return Err("AUX command not accepted");
    }
    // Two bounds, as everywhere else in the kernel: a tick deadline (the
    // real one with IF=1) and the iteration cap (the one that still fires
    // with IF=0, where the PIT is frozen). The tick deadline is what keeps
    // this wait bounded now that each iteration may *sleep* for a whole
    // tick instead of spinning for nanoseconds.
    let deadline = crate::pit::ticks().saturating_add(AUX_REPLY_TICKS);
    for _ in 0..POLL_LIMIT {
        let status = keyboard::status();
        if status & OBF == 0 {
            if crate::pit::ticks() >= deadline {
                break; // timed out: same fail-closed outcome as before
            }
            // Sleep, do not spin: `power::idle` is `hlt` with IF=1 (the
            // PIT tick wakes us) and `spin_loop` with IF=0 — the same
            // primitive the USB driver's bounded waits use.
            crate::power::idle();
            continue;
        }
        if status & AUX_OBF == 0 {
            return Err("keyboard byte pending during AUX reply");
        }
        return if keyboard::read_data() == MOUSE_ACK {
            Ok(())
        } else {
            Err("AUX command was not ACKed")
        };
    }
    Err("AUX reply timed out")
}

/// Feed one byte already identified as AUX by the keyboard's controller poll.
/// Before successful [`init`], this deliberately retains the old drop behavior.
pub(crate) fn on_aux_byte(byte: u8) {
    if !AVAILABLE.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: single-core polled input. This is called either by `poll` or by
    // `keyboard::poll_ps2` on the same call stack, one consumer at a time
    // (module docs), so the mutable reference cannot alias another borrower.
    let state = unsafe { &mut *core::ptr::addr_of_mut!(STATE) };
    if let Some(event) = state.decoder.push(byte) {
        // The PS/2 path has no diagnostic channel of its own; `dropped_packets`
        // reports the shared counter.
        let _ = state.queue.push(event);
    }
}

/// Drain a bounded number of AUX bytes. Non-AUX data is left untouched for the
/// keyboard decoder, even if that means a mouse packet waits one more pass.
pub fn poll() {
    if !AVAILABLE.load(Ordering::Relaxed) {
        return;
    }
    for _ in 0..POLL_BYTE_LIMIT {
        let status = keyboard::status();
        if status & OBF == 0 || status & AUX_OBF == 0 {
            break;
        }
        on_aux_byte(keyboard::read_data());
    }
}

/// Is the i8042 AUX controller initialized and reporting? The USB HID
/// pointer path does **not** set this flag: it has its own source
/// (`usb::pointer_available`), and this answers only the PS/2 question.
pub fn available() -> bool {
    AVAILABLE.load(Ordering::Relaxed)
}

/// Push one already-decoded pointer report (the USB HID boot mouse, F1.5b)
/// into the same FIFO the PS/2 decoder fills. One queue, one consumer
/// ordering: `gfx_event` cannot observe PS/2 and USB reports out of order.
///
/// Returns `false` when the report was refused (queue full). The USB caller
/// reports the refusal on the serial line — the dropped report must never be
/// silent on a machine whose only pointer is USB (layer-A F3).
///
/// SAFETY contract (single consumer): called from the polled `gfx_event`
/// pump only, in a system call or in the timer tick (module docs).
pub(crate) fn inject_event(event: MouseEvent) -> bool {
    // SAFETY: single-core polled input; `gfx_event::pump` is the only caller
    // and runs with interrupts off, so this mutable borrow cannot alias.
    let state = unsafe { &mut *core::ptr::addr_of_mut!(STATE) };
    state.queue.push(event)
}

/// Pop the oldest complete report from the shared (PS/2 ∪ USB) queue.
///
/// Unlike [`poll`]/[`next_event`]'s historical gate, this is **not** gated
/// on `AVAILABLE`: a machine with no i8042 AUX can still have a USB pointer,
/// and its reports must be delivered.
pub fn next_event() -> Option<MouseEvent> {
    // SAFETY: same single-consumer contract as `on_aux_byte`.
    let state = unsafe { &mut *core::ptr::addr_of_mut!(STATE) };
    state.queue.pop()
}

/// Diagnostics for the WM serial summary. Saturation avoids wrap after a long
/// run; dropping a complete new report is preferable to overwriting an unseen
/// button transition already in the queue.
///
/// Reports the **union** of both sources: the USB HID pointer feeds the same
/// queue via [`inject_event`], so a machine with no i8042 AUX (the MacBook's
/// own trackpad) must still see its drops counted (layer-A F3).
pub fn dropped_packets() -> u32 {
    // SAFETY: read-only under the same polled, single-core contract.
    unsafe { (*core::ptr::addr_of!(STATE)).queue.dropped }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(decoder: &mut PacketDecoder, bytes: [u8; 3]) -> Option<MouseEvent> {
        let mut result = None;
        for byte in bytes {
            result = decoder.push(byte);
        }
        result
    }

    #[test]
    fn signs_axes_and_flips_screen_y() {
        let mut decoder = PacketDecoder::new();
        let event = packet(&mut decoder, [0x08, 5, 3]).expect("complete packet");
        assert_eq!((event.dx, event.dy), (5, -3));
        let event = packet(&mut decoder, [0x38, 0xFE, 0xFC]).expect("complete packet");
        assert_eq!((event.dx, event.dy), (-2, 4));
        assert_eq!(sign_extend_9(0, false), 0);
        assert_eq!(sign_extend_9(0xFF, true), -1);
    }

    #[test]
    fn bad_sync_is_ignored_until_a_first_byte_arrives() {
        let mut decoder = PacketDecoder::new();
        for byte in [1, 2, 3, 4, 5] {
            assert_eq!(decoder.push(byte), None);
        }
        let event = packet(&mut decoder, [0x09, 7, 0]).expect("resynchronized packet");
        assert_eq!(event.dx, 7);
        assert!(event.buttons.left());
        assert!(!event.buttons.right());
    }

    #[test]
    fn overflow_suppresses_motion_but_preserves_buttons() {
        let mut decoder = PacketDecoder::new();
        let event = packet(&mut decoder, [0xC9, 0xFF, 0xFF]).expect("overflow packet");
        assert!(event.overflow);
        assert_eq!((event.dx, event.dy), (0, 0));
        assert!(event.buttons.left());
        let event = packet(&mut decoder, [0x08, 1, 1]).expect("recovery packet");
        assert!(!event.overflow);
        assert_eq!((event.dx, event.dy), (1, -1));
    }

    #[test]
    fn packet_queue_is_bounded_and_fifo() {
        let mut queue = PacketQueue::new();
        for dx in 0..PACKET_QUEUE_CAP + 2 {
            queue.push(MouseEvent {
                dx: dx as i16,
                ..MouseEvent::EMPTY
            });
        }
        assert_eq!(queue.dropped, 2);
        for dx in 0..PACKET_QUEUE_CAP {
            assert_eq!(queue.pop().expect("queued event").dx, dx as i16);
        }
        assert!(queue.pop().is_none());
    }
}
