//! Polled i8042 (PS/2) keyboard driver — the QEMU input path — plus
//! the USB fallback for machines without one.
//!
//! # The MacBook reality
//!
//! The target's built-in keyboard is **USB HID, not PS/2**: it attaches
//! to UHCI `00:1d.0` as Apple `05ac:021a/021b` ("Apple Internal Keyboard
//! / Trackpad"), and Linux reports *no PS/2 controller at all* on this
//! machine (`i8042: PNP: No PS/2 controller found.`). This driver
//! therefore serves the **QEMU path** — QEMU's `pc` machine always
//! exposes an i8042 at ports `0x60`/`0x64`. On the MacBook, [`init`]
//! fails soft: every wait is bounded, nothing panics, and input comes
//! from the **UHCI + HID** driver instead (`crate::usb`):
//! [`poll_decoded`] reads the i8042 first and *also* drains the USB
//! driver's translated set-1 byte stream, feeding the *same*
//! `pc-keyboard` decoder — one decoder, one consumer, whichever wire
//! the bytes came from.
//!
//! # Why both sources are drained (and why that can't double-type)
//!
//! QEMU's input dispatch is **unicast**, not broadcast:
//! `qemu_input_event_send_impl` (`ui/input.c`) delivers each event to
//! exactly one handler — the first match in `qemu_input_find_handler` —
//! and `hid_init` (`hw/input/hid.c`) calls
//! `qemu_input_handler_activate` on the USB keyboard handler, moving
//! it to the head of that list. Consequence: with QEMU's
//! `-device usb-kbd` attached (the smoke's flags), **every injected
//! `sendkey` lands on the USB keyboard and the PS/2 handler sees
//! none** — verified by tracing (`-trace enable=ps2_*` shows zero
//! `ps2_keyboard_event` hits for injected keys, while without
//! usb-kbd... the handler simply never wins the race). So the USB
//! queue must be drained *alongside* PS/2 or `KEYBOARD_OK` would have
//! nothing to type through. Because dispatch is unicast, one keystroke
//! can only ever arrive via **one** of the two wires — draining both
//! cannot double-type. On the real MacBook there is no i8042 at all
//! so only the USB path exists there.
//!
//! # Scope (polled first, no IRQ)
//!
//! - **Polled**: the shell loop calls [`next_char`] whenever the serial
//!   UART has nothing to read. IRQ1 (vector 33) stays masked and no
//!   interrupt handler exists yet — that is a later step.
//! - Bring-up performs the read/modify/write of the controller config
//!   byte: set **bit 6 (KCC/translation)** so the wire
//!   protocol is deterministic **scan code set 1** regardless of what
//!   SeaBIOS/GRUB left behind, set **bit 0 (IRQ1)** so the later
//!   handler has a configured source, clear **bit 1 (IRQ12)** and keep
//!   the interfaces enabled. Aux (mouse) bytes are forwarded to
//!   `crate::mouse` (which discards them until its opt-in WM mode initializes
//!   AUX); IRQ12 never fires because the PIC masks it.
//! - Command **`0xFE` is never sent** — QEMU treats it as a VM reset
//!   request.
//! - Decoding — make/break, sticky `E0` prefixes, Shift (both keys) and
//!   CapsLock state, US layout — is the `pc-keyboard` crate
//!   (`ScancodeSet1` + `Us104Key`), evaluated in
//!   `docs/pc-keyboard-eval.md`. [`next_char`] (the shell) keeps the
//!   historical filter: keys with no ASCII mapping (F-keys, arrows,
//!   Win/Menu, media keys) decode to `RawKey` and are ignored.
//!   [`next_event`] (full-screen apps) maps the navigation/editing
//!   subset of those `RawKey`s on top — see its docs.

use crate::port::{inb, outb};
use core::sync::atomic::{AtomicBool, Ordering};
use mmpolicy::keys::{self, Motion};
use pc_keyboard::layouts::Us104Key;
use pc_keyboard::{DecodedKey, HandleControl, PS2Keyboard, ScancodeSet1};

const DATA_PORT: u16 = 0x60; // read: output buffer; write: data byte
const STATUS_PORT: u16 = 0x64; // read: status register; write: command register

// Status register bits (QEMU `KBD_STAT_*`).
const OBF: u8 = 0x01; // output buffer full — the poll bit
const IBF: u8 = 0x02; // input buffer full — controller busy
const AUX_OBF: u8 = 0x20; // pending byte is from the mouse channel

// Controller config byte bits (QEMU `KBD_MODE_*`).
const CFG_KBD_INT: u8 = 0x01; // keyboard data raises IRQ1
const CFG_MOUSE_INT: u8 = 0x02; // aux data raises IRQ12 (cleared: we don't want it)
const CFG_KBD_DISABLE: u8 = 0x10; // keyboard interface disabled
const CFG_MOUSE_DISABLE: u8 = 0x20; // aux interface disabled
const CFG_TRANSLATE: u8 = 0x40; // KCC: set 2 → set 1 translation (the bit we set)

// Controller commands (write to 0x64).
const CMD_READ_CFG: u8 = 0x20; // reply: config byte at 0x60
const CMD_WRITE_CFG: u8 = 0x60; // next 0x60 write is the new config byte
const CMD_ENABLE_KBD: u8 = 0xAE; // enable the keyboard interface

// Keyboard-side command (write to 0x60).
const KBD_ENABLE_SCAN: u8 = 0xF4; // reply: 0xFA ACK
const KBD_ACK: u8 = 0xFA;

/// Absolute iteration cap for every controller poll. Bounded waits are the
/// fail-soft contract: no loop here may spin forever. With IF=0 the PIT is
/// frozen and `power::idle` spins, so this cap remains the finite fallback;
/// with IF=1 the tick deadlines below are the effective time bound.
const POLL_LIMIT: u32 = 100_000;
/// Tick budget for controller waits: five PIT ticks = 50 ms, generous for an
/// i8042 whose IBF clears in microseconds. With IF=1 this deadline is the real
/// bound and IRQ0 wakes each `power::idle` `hlt`; with IF=0 the PIT is frozen
/// and `POLL_LIMIT` remains the finite fallback.
const CTRL_TICKS: u64 = 5;
/// Tick budget for the scan-enable ACK: five PIT ticks = 50 ms, generous for a
/// reply that normally takes milliseconds. With IF=1 this deadline is the real
/// bound and IRQ0 wakes each `power::idle` `hlt`; with IF=0 the PIT is frozen
/// and `POLL_LIMIT` remains the finite fallback.
const SCAN_ACK_TICKS: u64 = 5;
/// Bytes dropped when flushing a stale output buffer at bring-up.
const FLUSH_LIMIT: u32 = 256;

/// Set once [`init`] configures the controller; keeps [`next_char`]'s
/// fast path a single relaxed load when there is no keyboard.
static AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Set-1 → Unicode decoder (Shift/CapsLock state lives inside it).
/// `static mut` + raw-pointer access because the decoder needs `&mut`
/// and the kernel has no interior-mutability wrapper yet; the access
/// contract is documented on [`next_char`].
static mut DECODER: PS2Keyboard<Us104Key, ScancodeSet1> =
    PS2Keyboard::new(ScancodeSet1::new(), Us104Key, HandleControl::Ignore);

/// i8042 bring-up: bounded probe, flush, config
/// byte read/modify/write (IRQ1 + translation), interface enable,
/// keyboard scan-enable. On failure it prints why and leaves the
/// keyboard unavailable: the MacBook's expected outcome, never
/// a panic — the smoke test then fails on the missing `KEYBOARD_OK`.
pub fn init() {
    match configure() {
        Ok(()) => {
            AVAILABLE.store(true, Ordering::Relaxed);
            serial_println!("keyboard: i8042 ready (translation on → scancode set 1)");
        }
        Err(why) => serial_println!(
            "keyboard: no i8042 controller ({why}) — PS/2 input disabled, \
             USB path active if a UHCI keyboard was found (crate::usb)"
        ),
    }
}

/// Poll one decoded character, if a keystroke is waiting. `None` means
/// "nothing this iteration" — no controller, output buffer empty, an
/// AUX byte (forwarded to the mouse decoder), an `E0`/`E1` prefix byte, a modifier-only
/// event, or a key with no ASCII mapping. Called from the shell loop.
///
/// Semantics are frozen: the shell's line discipline is built on this
/// exact filter (ASCII only, `RawKey` dropped). Apps that need arrows
/// and Esc use [`next_event`] instead — the two never run at the same
/// time (see [`poll_decoded`]).
pub fn next_char() -> Option<char> {
    match poll_decoded()? {
        DecodedKey::Unicode(c) if c.is_ascii() => Some(c),
        _ => None, // RawKey: modifiers, F-keys, arrows, media keys — ignore
    }
}

/// One decoded keystroke for full-screen apps (`kernel/src/apps`):
/// the characters plus the navigation/editing keys the shell's
/// [`next_char`] deliberately throws away.
///
/// Mapped only from what pc-keyboard actually decodes: `Escape`,
/// `Return`/`NumpadEnter`, `Tab`, `Backspace` and `Delete` arrive as
/// [`DecodedKey::Unicode`] control characters (us104 layout), the
/// inverted-T arrows and the extended-block keys as
/// [`DecodedKey::RawKey`]. Everything else (F-keys, media keys,
/// modifiers, unknown scancodes) is `None` — no event is invented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Esc,
    Enter,
    Backspace,
    Tab,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// A letter with Ctrl held, as its control code. Only
    /// [`next_program_event`] gives it.
    Ctrl(u8),
    /// A motion with Shift held. Only [`next_program_event`] gives it.
    Select(Motion),
}

/// [`next_event`] for the programs, which also need to know that Ctrl or Shift
/// is held. The kernel's own screens have no use for it: there Shift and an
/// arrow stay an arrow, and Ctrl and a letter that letter.
pub fn next_program_event() -> Option<Key> {
    let key = next_event()?;
    // The decoder has read nothing after this key yet, so its modifiers are the
    // ones the key was pressed with.
    let (ctrl, shift) = held();
    let motion = match key {
        Key::Char(letter) if ctrl => {
            return Some(keys::control(letter).map_or(key, Key::Ctrl));
        }
        Key::Up => Motion::Up,
        Key::Down => Motion::Down,
        Key::Left => Motion::Left,
        Key::Right => Motion::Right,
        Key::Home => Motion::Home,
        Key::End => Motion::End,
        Key::PageUp => Motion::PageUp,
        Key::PageDown => Motion::PageDown,
        _ => return Some(key),
    };
    Some(if shift { Key::Select(motion) } else { key })
}

/// Is Ctrl held, and Shift? For the consumer of the last key alone.
fn held() -> (bool, bool) {
    // SAFETY: `DECODER` has one consumer at a time (see `poll_decoded`), and
    // this is that consumer, right after its `next_event` returned: no `&mut`
    // to the decoder is alive, and the reference ends with this function.
    let modifiers = unsafe { &*core::ptr::addr_of!(DECODER) }.get_modifiers();
    (modifiers.is_ctrl(), modifiers.is_shifted())
}

/// Poll one decoded [`Key`], if a keystroke is waiting.
///
/// Shares the decoder with [`next_char`] under the same single-consumer
/// contract: exactly one of the two is called at a time — the shell's
/// idle loop feeds [`next_char`], and it stops polling for the whole
/// duration a builtin like `tui` runs (the builtin *is* the call stack
/// under `shell::run`), so [`next_event`] is the only consumer inside
/// that window. IRQ1 is masked, and the timer tick reads only while a program
/// owns the events: every other reader is then a system call with interrupts
/// off, so the two never overlap.
pub fn next_event() -> Option<Key> {
    match poll_decoded()? {
        DecodedKey::Unicode(c) => match c {
            '\n' | '\r' => Some(Key::Enter),
            '\u{1b}' => Some(Key::Esc),
            '\u{8}' => Some(Key::Backspace),
            '\u{7f}' => Some(Key::Delete), // us104: the Delete key
            '\t' => Some(Key::Tab),
            c if !c.is_control() => Some(Key::Char(c)),
            _ => None, // other control bytes: no event
        },
        DecodedKey::RawKey(code) => match code {
            pc_keyboard::KeyCode::ArrowUp => Some(Key::Up),
            pc_keyboard::KeyCode::ArrowDown => Some(Key::Down),
            pc_keyboard::KeyCode::ArrowLeft => Some(Key::Left),
            pc_keyboard::KeyCode::ArrowRight => Some(Key::Right),
            pc_keyboard::KeyCode::Home => Some(Key::Home),
            pc_keyboard::KeyCode::End => Some(Key::End),
            pc_keyboard::KeyCode::PageUp => Some(Key::PageUp),
            pc_keyboard::KeyCode::PageDown => Some(Key::PageDown),
            pc_keyboard::KeyCode::Delete => Some(Key::Delete),
            _ => None, // F-keys, modifiers, media keys, Unknown
        },
    }
}

/// One shared poll→decode step for [`next_char`] and [`next_event`]:
/// one scancode byte in (PS/2 first, then USB), one [`DecodedKey`]
/// out (`None` = nothing usable this iteration).
///
/// SAFETY contract: the decoder has exactly **one** consumer at a
/// time — the shell's idle loop (`next_char`), or a builtin that
/// borrowed the loop's stack for its whole run (`next_event`), or, while a
/// program owns the events, its system calls and the timer tick, both with
/// interrupts off. So no re-entry or aliasing is possible. The USB queue
/// obeys the same rule: `crate::usb`'s bytes are drained only here.
fn poll_decoded() -> Option<DecodedKey> {
    // PS/2 first — the i8042 path is untouched and preferred whenever
    // a byte is waiting (module header: QEMU's dispatch is unicast, so
    // exactly one of the two sources ever carries a keystroke).
    if AVAILABLE.load(Ordering::Relaxed)
        && let Some(key) = poll_ps2()
    {
        return Some(key);
    }
    // USB HID path (the MacBook; and in QEMU, the usb-kbd wire — see
    // the module header): pump one interrupt-IN transfer, then feed
    // one translated set-1 byte into the same decoder — `usbwire` did
    // the usage→set-1 translation, `pc-keyboard` still owns decoding.
    crate::usb::poll();
    crate::usb::poll_consumer();
    crate::optical::poll();
    let byte = crate::usb::next_scancode()?;
    // SAFETY: see the function docs — one consumer at a time.
    let decoder = unsafe { &mut *core::ptr::addr_of_mut!(DECODER) };
    let event = decoder.add_byte(byte).ok().flatten()?;
    decoder.process_keyevent(event)
}

/// Has either wire something that was not read yet?
pub(crate) fn waiting() -> bool {
    (AVAILABLE.load(Ordering::Relaxed) && status() & OBF != 0) || crate::usb::bytes_waiting()
}

/// One PS/2 byte → decoded key: controller check, AUX forwarding, or one
/// keyboard scancode from port `0x60` (reading it also clears OBF).
fn poll_ps2() -> Option<DecodedKey> {
    let st = status();
    if st & OBF == 0 {
        return None;
    }
    if st & AUX_OBF != 0 {
        // Preserve keyboard ownership of the shared output buffer: only the
        // byte positively tagged AUX goes to the mouse packet decoder. Before
        // mouse::init this retains the historical discard behavior.
        crate::mouse::on_aux_byte(read_data());
        return None;
    }
    let byte = read_data();

    // SAFETY: see `poll_decoded` — one consumer at a time.
    let decoder = unsafe { &mut *core::ptr::addr_of_mut!(DECODER) };
    // Err = unknown scancode (ignored, decoder state already reset),
    // None = E0/E1 prefix byte consumed.
    let event = decoder.add_byte(byte).ok().flatten()?;
    decoder.process_keyevent(event)
}

/// The full bring-up sequence, with every wait bounded.
fn configure() -> Result<(), &'static str> {
    // No controller? On the MacBook the ports float to 0xFF.
    if status() == 0xFF {
        return Err("status reads 0xFF");
    }
    if !wait_ibf_clear() {
        return Err("IBF never clears");
    }
    flush();

    // Read the config byte instead of assuming either firmware state —
    // SeaBIOS/GRUB may have left translation on or off.
    if !send_cmd(CMD_READ_CFG) {
        return Err("read-config command not accepted");
    }
    if !wait_obf() {
        return Err("no config-byte reply");
    }
    let mut cfg = read_data();

    // IRQ1 + translation on; IRQ12 off; interfaces on.
    // On QEMU this flips the byte stream to set 1.
    cfg |= CFG_KBD_INT | CFG_TRANSLATE;
    cfg &= !(CFG_MOUSE_INT | CFG_KBD_DISABLE | CFG_MOUSE_DISABLE);

    if !send_cmd(CMD_WRITE_CFG) || !write_data(cfg) {
        return Err("config byte not writable");
    }
    if !send_cmd(CMD_ENABLE_KBD) {
        return Err("keyboard interface not enableable");
    }

    // Belt and braces (last step): tell the keyboard to enable
    // scanning. QEMU's keyboard already scans, so a missing 0xFA ACK is
    // non-fatal — we bound the wait and move on.
    if write_data(KBD_ENABLE_SCAN) {
        let deadline = crate::pit::ticks().saturating_add(SCAN_ACK_TICKS);
        for _ in 0..POLL_LIMIT {
            if status() & OBF == 0 {
                if crate::pit::ticks() >= deadline {
                    break; // no ACK: still non-fatal, just stop waiting
                }
                // IRQ0 wakes the `hlt` with IF=1; with IF=0 this is the old
                // spin and the iteration cap above remains the finite bound.
                crate::power::idle();
                continue;
            }
            if read_data() == KBD_ACK {
                break;
            }
        }
    }
    Ok(())
}

#[inline]
pub(crate) fn status() -> u8 {
    // SAFETY: 0x64 is the standard i8042 status port; reading an
    // absent controller returns 0xFF, which `configure` treats as
    // "no device". Polled port I/O cannot violate memory safety.
    unsafe { inb(STATUS_PORT) }
}

/// Wait (bounded) for the controller's input buffer to accept a write.
fn wait_ibf_clear() -> bool {
    let deadline = crate::pit::ticks().saturating_add(CTRL_TICKS);
    for _ in 0..POLL_LIMIT {
        if status() & IBF == 0 {
            return true;
        }
        if crate::pit::ticks() >= deadline {
            return false;
        }
        // Check the port before sleeping: the ready fast path is unchanged.
        // IRQ0 wakes the `hlt` with IF=1; with IF=0 this spins and the
        // iteration cap is the finite fallback because the PIT cannot advance.
        crate::power::idle();
    }
    false
}

/// Wait (bounded) for a reply byte to arrive at 0x60.
pub(crate) fn wait_obf() -> bool {
    let deadline = crate::pit::ticks().saturating_add(CTRL_TICKS);
    for _ in 0..POLL_LIMIT {
        if status() & OBF != 0 {
            return true;
        }
        if crate::pit::ticks() >= deadline {
            return false;
        }
        // As above: preserve the ready fast path, then sleep until IRQ0 with
        // IF=1 or fall back to a capped spin with IF=0.
        crate::power::idle();
    }
    false
}

pub(crate) fn read_data() -> u8 {
    // SAFETY: standard i8042 data port; polled, single reader (the
    // shell loop) — no concurrent reader can race us.
    unsafe { inb(DATA_PORT) }
}

/// Send a controller command to 0x64, waiting for IBF to clear first
/// (a write while IBF is set is dropped by the chip).
pub(crate) fn send_cmd(cmd: u8) -> bool {
    if !wait_ibf_clear() {
        return false;
    }
    // SAFETY: contract of this helper — caller established a live
    // controller via `configure`'s probe; `out` to 0x64 is the
    // documented command interface. Never used for 0xFE.
    unsafe { outb(STATUS_PORT, cmd) };
    true
}

/// Write a data byte to 0x60, waiting for IBF to clear first.
pub(crate) fn write_data(val: u8) -> bool {
    if !wait_ibf_clear() {
        return false;
    }
    // SAFETY: as `send_cmd` — live controller, data port 0x60.
    unsafe { outb(DATA_PORT, val) };
    true
}

/// Drain whatever sits in the output buffer , bounded.
/// This runs before mouse initialization, so stale AUX bytes are discarded;
/// after initialization the normal poll above forwards them instead.
fn flush() {
    for _ in 0..FLUSH_LIMIT {
        if status() & OBF == 0 {
            break;
        }
        let _ = read_data();
    }
}
