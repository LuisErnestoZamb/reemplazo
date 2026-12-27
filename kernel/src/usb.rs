//! UHCI host controller + HID boot-keyboard driver — the MacBook's
//! real input path (the built-in
//! keyboard is USB HID on UHCI `00:1d.0`, and the machine has **no**
//! i8042 at all).
//!
//! # Scope and documented limits
//!
//! - **UHCI only.** EHCI/OHCI are out of scope (the MacBook is
//!   "UHCI + EHCI only", and its keyboard is full-speed so it stays on
//!   UHCI; QEMU's smoke uses the PIIX3 companion at `00:01.2`).
//! - **Polled, no IRQ.** Interrupt-IN transfers are scheduled and
//!   polled with bounded waits, exactly like `e1000`/`ata` — IRQ-driven
//!   USB (resolving the PIRQ line) is future work. Every
//!   wait has a `POLL_LIMIT` iteration cap and a `pit::ticks()` deadline.
//!   The wait for a frame, which the timer tick may need, goes by the TSC.
//!   With IF=1 the tick deadline requires a live IRQ0; with IF=0 the
//!   iteration cap bounds the spin even though the PIT cannot advance.
//! - **Boot keyboard only.** The keyboard's own HID *report descriptor* is
//!   declared in the config but never fetched or parsed (`usbwire` carries
//!   its length only) — the boot interface fixes the report at 8 bytes
//!   (HID 1.11 §7.1).
//! - **The keyboard's consumer control is one more pipe** (issue #33, phase
//!   B): an interface without boot protocol, whose report descriptor says
//!   where its media keys are ([`usbwire::consumer`]). [`claim_consumer`]
//!   reads it through that pipe's own arena, once the keyboard works. If
//!   anything fails there is no such pipe, and the keyboard goes on. Only the
//!   boot looks for it, not [`hotplug`].
//! - **The Apple trackpad is a second, vendor-specific pipe (packet 47).**
//!   Interface 1 of the `05ac:021a..021c` composite (class 3 / protocol 2,
//!   the face `atp_table` claims) is Apple's geyser 3/4 raw-sensor protocol,
//!   not a HID boot mouse: 64-byte interrupt reports
//!   decoded by `usbwire::geyser` into relative deltas. Its claim, the
//!   GET/SET 0x0300 init and its polls all run on the **pointer pipe's own
//!   arena and QH** — never the keyboard's — and the init runs before any
//!   interrupt TD exists on it (the first hardware run's wedge: a control
//!   transfer through the keyboard's arena left the keyboard enumerated but
//!   silent). One HID pipe per UHCI port: both ports occupied ⇒ the
//!   keyboard wins and the trackpad is skipped with one line.
//! - **Decoded key events feed `keyboard.rs`'s existing set-1
//!   decoder**: this driver translates HID reports into set-1
//!   make/break bytes (`usbwire::Translator`) and hands them to the
//!   *same* `pc-keyboard` decoder the PS/2 path uses, preserving the
//!   single-consumer contract. Both wires are drained — and that can
//!   never double-type, because QEMU's input dispatch is **unicast**
//!   (`qemu_input_event_send_impl` in `ui/input.c` delivers each event
//!   to exactly one handler; `hw/input/hid.c` `hid_init` activates the
//!   USB keyboard handler to the head of the list, so with
//!   `-device usb-kbd` every `sendkey` lands on USB and PS/2 sees
//!   none — verified by trace: zero `ps2_keyboard_event` hits for
//!   injected keys). The MacBook has no i8042 at all, so there
//!   only the USB path exists.
//!
//! # Devices that come later
//!
//! [`hotplug`] watches the ports of every UHCI controller while the system
//! runs. The boot itself only looks for the first keyboard and pointer.
//!
//! # Bounded waits and the interrupt-IN hot path
//!
//! Controller bring-up and synchronous transfers wait through
//! [`crate::power::idle`] instead of `core::hint::spin_loop()`:
//!
//! - **IF=1 (ring 0):** `hlt` until the next interrupt. IRQ0 (the PIT
//!   at [`crate::pit::HZ`] = 100 Hz) is the only unmasked line, so one
//!   idle step is ≤10 ms. The PIT counter keeps advancing while the CPU
//!   sleeps, preserving every tick deadline below.
//! - **IF=0 (the ring-3 `key_read` path, where the PIT is frozen):**
//!   [`crate::power::idle`] degrades to `spin_loop`, preserving the old
//!   synchronous polling semantics. [`UsbKbd::wait_td`] keeps its
//!   `NAK_FRAMES` fallback because UHCI frames advance independently of
//!   the frozen PIT.
//!
//! The shell's interrupt-IN poll needs different treatment. Sleeping in
//! every NAK wait made one pump take 40–50 ms, while QEMU's endpoint
//! retains only the newest HID report. With IF=1 the runtime poll now
//! leaves its TD scheduled across shell passes: an active NAK is already
//! the proof that the schedule is live, so the pump returns immediately
//! and the shell's own 10 ms idle supplies the cadence. A completed TD is
//! unlinked before its report buffer is read; a new TD is never written
//! until a frame boundary after the unlink. Thus an idle prompt performs
//! only a few register/DMA reads per 10 ms pass instead of spinning or
//! sleeping inside the USB driver.
//!
//! The initial synchronous boot proof and diagnostics still use the
//! bounded waits above. A short (at most one frame in the common case)
//! inline frame-barrier spin is used only when a new asynchronous TD is
//! armed; a steady idle NAK never rearms it. On the real 2007 MacBook2,1
//! the old 40 ms spin per pump pinned one Core2 core at **89 % duty**;
//! the expected steady-shell duty here is well below 1 %.
//!
//! **Fail-closed note:** the `hlt` paths assume IRQ0 is live. It is:
//! [`crate::usb::init`] runs *after* `main::arm_interrupts` (IDT +
//! PIC + PIT armed, `sti` executed), and the same assumption is already
//! made by `power::wait_ms`, `gfx::wm`'s event loop, the app launcher
//! and `sshd`. Before that point the waits run with IF=0 and fall back
//! to `spin_loop`, exactly as they did.
//!
//! # How to verify (what the smoke does *not* cover)
//!
//! - `cargo xtask smoke` proves **enumeration + configuration**
//!   (`USB_KBD_OK`, right after `PCI_OK`) and one live interrupt-IN
//!   poll (QEMU's `usb-kbd` NAKs an idle endpoint — see the
//!   `usb: interrupt-IN` line in the log). Because QEMU's `sendkey`
//!   unicast-routes to the USB keyboard when `-device usb-kbd` is
//!   attached (module header), the smoke's `KEYBOARD_OK` typing now
//!   travels **through this driver** — HID report → `usbwire`
//!   translation → the shared set-1 decoder → line discipline.
//! - Manual check beyond the smoke: `cargo xtask run` and type on the
//!   monitor (`printf 'sendkey h\\nret\\n' | nc 127.0.0.1 <port>`) —
//!   the same path, at leisure.
//! - **Real hardware**: the MacBook keyboard path is this code plus
//!   remote observation once sky2/sshd land; validate by Option/C DVD
//!   boot (AGENTS.md). Nothing here has run on the real ICH7 UHCI yet
//!   — hardware-gated.
//! - **The trackpad** has no QEMU model: `USB_TRACKPAD_OK` can never appear
//!   in a lane (no `05ac:021b`), so the lanes prove only that the new code
//!   is inert there. The parser is host-tested in `usbwire`; the proof that
//!   the pointer moves is the operator's hardware gate (packet 47 §3).
//!
//! # Register-level sources (nothing here is remembered)
//!
//! - **UHCI Design Guide 1.1d** (Intel, March 1996; PDF mirrors:
//!   `o3one.org/hwdocs/usb/uhci11d.pdf`,
//!   `stuff.mit.edu/afs/sipb/contrib/doc/specs/protocol/usb/UHCI11D.PDF`):
//!   §2.1.1 USBCMD (RS bit0, HCRESET bit1, GRESET bit2; **MAXP bit7**
//!   "1 = 64 bytes … maximum packet size that can be used for full
//!   speed bandwidth reclamation at the end of a frame"; **CF bit6**
//!   "has no effect on the hardware … a semaphore service for
//!   software", set as the last configuration action), §5.2.1
//!   **LEGSUP** at PCI config `C0-C1h`, default `2000h`, *Read/Write
//!   Clear*, 60h/64h trap enables in bits 0-5, W1C status in 8-11+15.
//! - **Linux `drivers/usb/host/uhci-hcd.h`** (register offsets USBCMD
//!   0, USBSTS 2, USBINTR 4, FRNUM 6, USBFLBASEADD 8, USBSOF 12,
//!   PORTSC1 16 / PORTSC2 18; USBSTS/PORTSC/TD_CTRL/TD_TOKEN bit
//!   values; `USBLEGSUP 0xc0`, `USBLEGSUP_RWC 0x8f00`,
//!   `USBRES_INTEL 0xc4`).
//! - **QEMU v10.0.0** `hw/usb/uhci-regs.h` + `hcd-uhci.c` (the same
//!   bit values as `UHCI_CMD_*`/`UHCI_STS_*`/`TD_CTRL_*`/
//!   `UHCI_PORT_*`; `uhci_reset` writes port `ctrl = 0x0080` — RES1 —
//!   but then `usb_port_reset` re-runs `uhci_attach`, which restores
//!   `CCS|CSC`, so a HCRESET does **not** hide an attached device;
//!   `usb_device_reset` in `hw/usb/core.c` sets `addr = 0` and
//!   `state = USB_STATE_DEFAULT`, which is what makes the port reset
//!   below restart enumeration at address 0; frame processing reads
//!   `fl_base + (frnum & 0x3ff) << 2`; I/O BAR on **PCI BAR 4**:
//!   "Use region 4 for consistency with real hardware"; PIIX3 device
//!   `8086:7020` created by `hw/isa/piix.c` `pci_piix_realize` when
//!   `has-usb`, which `hw/i386/pc_piix.c` sets from
//!   `machine_usb(machine)` — our `-usb` flag).
//! - **OSDev "Universal Host Controller Interface"** (probe recipe:
//!   class `0C/03/00`, I/O base in BAR4, register table matching the
//!   sources above; "start the controller by setting bit 0 and bit 7"
//!   → RS + MAXP).
//! - **The real machine** (measured) — four ICH7 UHCI
//!   companions `8086:27c8..27cb` (keyboard on `00:1d.0`, port 2,
//!   Apple `05ac:021a/021b`), EHCI `8086:27cc` prog-if `20` (excluded
//!   by our probe), no i8042.
//! - **HID 1.11** §7.1/§7.2.2/§7.2.4 for the 8-byte report,
//!   SET_IDLE and SET_PROTOCOL; **USB 2.0** §9.3 for SETUP packets,
//!   §9.6.1/§9.6.3 for descriptor requests, §5.6.3 for the DATA0
//!   toggle at endpoint enable.
//!
//! The task brief mentioned "GPPTE bits" for the PIIX3 legacy enable;
//! no such mnemonic exists in the UHCI Design Guide, QEMU, Linux or
//! ReactOS (searched) — the register those sources document is
//! **LEGSUP @ `C0h`** (above), which is what [`disable_legacy`] writes.
//! That deviation is recorded in the commit message.

use crate::mouse::{MouseButtons, MouseEvent};
use crate::pci::{Scan, read32, write32};
use crate::port::inw;
use crate::wait::Wait;
use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering, fence};
use pci::Device;
use usbwire::consumer::{self, ConsumerKeys};
use usbwire::hotplug::{PortWatch, device_left, setup};
use usbwire::special::{MediaKey, SpecialKeys};
use usbwire::{
    BootKeyboard, BootMouse, Translator, find_boot_keyboard, find_boot_mouse, parse_boot_mouse,
    parse_boot_report, parse_device,
};

// --- The Apple trackpad composite (packet 47) ------------------------------
/// The trackpad's interface of the composite: If 0 is the boot keyboard and
/// If 2 the consumer/eject HID. Hard-pinned like Linux's `atp_table` — the
/// claim is one machine's built-in device, never a heuristic.
const GEYSER_INTERFACE: u8 = 1;
/// `ATP_GEYSER_MODE_REQUEST_VALUE` 0x300 / `..._REQUEST_INDEX` **0** — the
/// feature report index, *not* the interface number (`appletouch.c:174-175`).
const GEYSER_MODE_VALUE: u16 = 0x0300;
const GEYSER_MODE_INDEX: u16 = 0;
/// `ATP_GEYSER_MODE_VENDOR_VALUE` — byte 0 of the report the init writes
/// back (`appletouch.c:176,290`). The live capture writes the same eight
/// bytes the read returned, with this value in byte 0.
const GEYSER_MODE_VENDOR_VALUE: u8 = 0x04;
/// Attempts for one control-WRITE transfer before the init gives up
/// (fail-soft: the pointer is disabled, the keyboard never is). Bounded
/// retries, never a spin — a stall is definitive and is not retried.
const CONTROL_WRITE_ATTEMPTS: u32 = 3;

// --- PCI probe -------------------------------------------------------------
// Class 0C/03/00 = serial-bus controller / USB / UHCI (OSDev UHCI wiki;
// QEMU hcd-uhci.c sets class_id = PCI_CLASS_SERIAL_USB and
// pci_conf[PCI_CLASS_PROG] = 0x00; the MacBook's UHCI companions show
// prog-if 00 — the EHCI's prog-if 20 excludes
// it from this probe).
const UHCI_CLASS: u8 = 0x0C;
const UHCI_SUBCLASS: u8 = 0x03;
const UHCI_PROG_IF: u8 = 0x00;

// PCI command register (offset 0x04) bits — PCI Local Bus Spec §6.2.1:
// bit 0 I/O Space Enable, bit 2 Bus Master Enable (DMA needs both).
const CMD_IO_SPACE: u16 = 1 << 0;
const CMD_BUS_MASTER: u16 = 1 << 2;

/// UHCI's I/O BAR lives in **BAR4** (config offset 0x20): the UHCI
/// Design Guide's PCI layout, QEMU's `pci_register_bar(&s->dev, 4,
/// PCI_BASE_ADDRESS_SPACE_IO, …)` ("Use region 4 for consistency with
/// real hardware"), the OSDev probe recipe, and the MacBook's
/// `0x2080-0x209f` window all agree.
const IO_BAR_OFFSET: u8 = 0x20;

/// USB Legacy Support register (PCI config `C0-C1h`, UHCI Design Guide
/// §5.2.1, default `2000h`, Read/Write Clear).
const USBLEGSUP: u8 = 0xC0;
/// W1C status bits 8-11+15 written as 1 (clear the 60h/64h trap
/// statuses) with every enable bit (0-5, 7) and USBPIRQDEN (13)
/// written as 0 (no SMI traps, no USB PIRQ — we are polled). `0x8F00`
/// = ReactOS `PCI_LEGSUP_CLEAR_SMI` == Linux `USBLEGSUP_RWC`, both
/// cited; the bit meanings come from UHCI Design Guide §5.2.1.
const USBLEGSUP_DISABLE: u32 = 0x8F00;
/// Intel-specific "USB resume enable" byte (Linux `USBRES_INTEL`),
/// cleared with the read-modify-write Linux's `uhci_pci_configure_hc`
/// does for vendor Intel ("Disable platform-specific non-PME#
/// wakeup").
const USBRES_INTEL: u8 = 0xC4;

// --- UHCI I/O registers (Linux uhci-hcd.h / QEMU uhci-regs.h / OSDev) -----
const USBCMD: u16 = 0x00;
const USBSTS: u16 = 0x02;
const USBINTR: u16 = 0x04; // stays 0: this milestone is polled
const FRNUM: u16 = 0x06;
const USBFLBASEADD: u16 = 0x08; // 32-bit: low half here, high half at +2
const USBSOF: u16 = 0x0C;
const PORTSC1: u16 = 0x10; // PORTSC2 = 0x12 (Linux USBPORTSC1 = 16, +2 each)

// USBCMD bits (UHCI Design Guide §2.1.1 / Linux USBCMD_*).
const USBCMD_RS: u16 = 0x0001; // Run/Stop
const USBCMD_HCRESET: u16 = 0x0002; // HC reset (self-clearing)
const USBCMD_CF: u16 = 0x0040; // Configure Flag: "no effect on the hardware"
const USBCMD_MAXP: u16 = 0x0080; // 64-byte reclamation packets (§2.1.1)

// USBSTS bits (Linux USBSTS_*; QEMU UHCI_STS_* identical values).
const USBSTS_HCH: u16 = 0x0020; // HC Halted (set while stopped)
/// Status-change bits we acknowledge (W1C): USBINT, ERROR, RD, HSE, HCPE.
/// Deliberately **excludes** HCH: QEMU implements every status bit as
/// W1C, so writing it would clear "halted" and defeat the checks below;
/// on real hardware HCH is read-only and ignores the write either way.
const USBSTS_CLEAR: u16 = 0x001F;

// PORTSC bits (Linux USBPORTSC_*; QEMU UHCI_PORT_* same values).
const PORT_CCS: u16 = 0x0001; // Current Connect Status (RO)
const PORT_CSC: u16 = 0x0002; // Connect Status Change (W1C)
const PORT_PE: u16 = 0x0004; // Port Enable
const PORT_PEC: u16 = 0x0008; // Port Enable Change (W1C)
const PORT_LSDA: u16 = 0x0100; // Low-Speed Device Attached (RO)
const PORT_PR: u16 = 0x0200; // Port Reset (QEMU UHCI_PORT_RESET = 1 << 9)

/// Root-hub ports per UHCI controller: QEMU `UHCI_PORTS 2`
/// (hcd-uhci.h), and the ICH7 routes exactly two port pairs to UHCI #1
/// (the ICH7 datasheet USB signal table: "USBP0
/// … USBP1 … can be routed to UHCI controller #1") — the keyboard sits
/// on port 2.
const UHCI_PORTS: u16 = 2;
/// HID pipes of one controller. A device takes one, the MacBook's keyboard with
/// its trackpad and its consumer control three, so a new device on the other
/// port always finds one.
const PIPES: usize = 4;

// --- Transfer structures (Linux uhci-hcd.h; QEMU uhci_read_td) ------------
const LINK_TERM: u32 = 0x0001; // terminate (bit 0)
const LINK_QH: u32 = 0x0002; // queue-head type (bit 1)

// TD control/status bits (Linux TD_CTRL_*; QEMU uhci-regs.h identical).
const TD_ACTIVE: u32 = 1 << 23;
const TD_STALL: u32 = 1 << 22;
const TD_DBUFERR: u32 = 1 << 21;
const TD_BABBLE: u32 = 1 << 20;
const TD_NAK: u32 = 1 << 19;
const TD_CRCTIMEO: u32 = 1 << 18;
const TD_BITSTUFF: u32 = 1 << 17;
const TD_ACTLEN_MASK: u32 = 0x7FF;
/// C_ERR field (bits 28:27) = 3: let the controller retry a failed
/// transaction before reporting an error (Linux `uhci_maxerr(3)`
/// pattern).
const TD_CERR3: u32 = 3 << 27;
/// Token bit12: the transfer targets a **low-speed** device (UHCI
/// spec "Token" field). Real keyboards (the MacBook's included) are
/// low-speed HID; QEMU's usb-kbd is full-speed, which is why the
/// smoke never needed this bit before.
const TD_LOW_SPEED: u32 = 1 << 12;

// TD token bits (Linux TD_TOKEN_*): PID 7:0, device 14:8, endpoint
// 18:15, data toggle 19, expected length (len - 1) 31:21.
const TD_TOKEN_EXPLEN_SHIFT: u32 = 21;
/// Token length field for a zero-length TD: Linux `uhci_explen(0)`
/// encodes `(0 - 1) & 0x7FF` = 0x7FF; QEMU decodes it back as
/// `((token >> 21) + 1) & 0x7ff` = 0 bytes.
const TD_EXPLEN_ZERO: u32 = 0x7FF;

// PIDs (USB 2.0 §8.3.1 PID encoding; OSDev UHCI table: "0x69 = IN,
// 0xE1 = OUT, 0x2D = SETUP").
const PID_SETUP: u8 = 0x2D;
const PID_IN: u8 = 0x69;
const PID_OUT: u8 = 0xE1;

/// Arena layout inside one 4 KiB frame (the QH sits at offset 0 so it
/// is 16-byte aligned — QEMU fetches descriptors at `link & ~0xf`).
const ARENA_QH: usize = 0x000; // 16 bytes reserved (QH is 8)
const ARENA_TD: usize = 0x010;
/// Control transfers: setup TD + up to 32 data TDs (256 B ÷ min
/// packet 8) + status TD = 34; 36 gives head-room (matches
/// `usbwire::MAX_CONFIG_TOTAL` ÷ 8 + 2).
const MAX_TDS: usize = 36;
const ARENA_SETUP: usize = 0x280; // 8-byte SETUP staging
const ARENA_DATA: usize = 0x300; // control/interrupt data staging
/// Staging for one configuration descriptor (`usbwire::MAX_CONFIG_TOTAL`).
const DATA_BUF_LEN: usize = 256;

// --- Bounds (tick deadline with live IRQ0; iteration fallback with IF=0) ---
/// Absolute iteration cap per wait. With IF=1 the tick deadlines below
/// fire far earlier and require the live IRQ0 wakeup assumed by
/// `power::idle`; this cap cannot recover a wait if IRQ0 itself dies.
/// With IF=0 (the ring-3 syscall path) the PIT is frozen, every
/// iteration is a spin, and this cap is the finite fallback.
const POLL_LIMIT: u32 = 5_000_000;
/// Tick deadline (PIT `HZ = 100` → 10 ticks = 100 ms) for one transfer.
const TRANSFER_TICKS: u64 = 20;
/// How long an interrupt-IN TD may NAK before we call it idle: 4 ticks
/// = 40 ms, ~5 bInterval(8 ms) windows for the device to deliver a
/// report. Aborting on the *first* NAK is what left the real keyboard
/// silent: the controller retries on the next frame, so we must wait
/// for the TD to complete instead of unlinking it immediately.
const NAK_TICKS: u64 = 4;
/// The same 40 ms measured in UHCI frames. Ring-3 syscalls run with IF=0,
/// so the PIT cannot advance there; the running controller's frame counter
/// still can, and distinguishes an idle NAK from a stopped schedule.
const NAK_FRAMES: u16 = 40;
/// Frame-counter wait bound: one frame is 1 ms; 5 ticks = 50 ms.
const FRAME_TICKS: u64 = 5;
/// The same for a wait that may have interrupts off. A frame takes 1 ms.
const FRAME_US: u64 = 20_000;

/// Failed transfers in a row before a device is given up.
const MAX_FAILURES: u8 = 3;
// The liveness bound is `mmpolicy::STALLED_FRAME_LIMIT` distinct controller
// frames (each ≈1 ms), applied by `mmpolicy::stalled_frame_step` — one step
// per observed frame value, so a burst of polls inside one frame adds one
// step only and a public `gfx_event_read` busy-poller can never latch the
// pipe dead (layer-A F2).
/// HCRESET self-clear and post-reset/start waits: 50 ms each (the USB
/// reset-signaling minimum is 10 ms; 50 clears it with margin).
const RESET_TICKS: u64 = 5;
/// Port-reset hold and post-enable settle (USB 2.0 port-reset recovery
/// is milliseconds; 50 ms each is generous and bounded).
const PORT_RESET_TICKS: u64 = 5;
const PORT_SETTLE_TICKS: u64 = 5;

/// Translated set-1 bytes waiting for `keyboard.rs` to drain: one boot
/// report is at most `Translator::MAX_BYTES` (36), so 64 holds a report
/// plus head-room; overflow drops the *newest* bytes (documented,
/// bounded — never a partial transition).
const PENDING_LEN: usize = 64;

/// Set while there is a USB keyboard, since [`init`] or plugged in later; keeps
/// the shell's fast path a single relaxed load when there is none.
static AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Set while there is a USB HID pointer (F1.5b). Independent of
/// `AVAILABLE`: a machine can have a pointer without a keyboard, or vice
/// versa.
static POINTER_AVAILABLE: AtomicBool = AtomicBool::new(false);

/// The live controller + keyboard. Raw pointers into DMA memory shared
/// with the device — accessed through volatile reads/writes only, and
/// by one consumer at a time: the kernel's own shell, or, while a program owns
/// the events, its system calls and the timer tick, both with interrupts off
/// (`gfx_event::tick`; `USBINTR` stays 0). `static mut` + `addr_of_mut!` mirrors
/// `keyboard::DECODER`'s documented single-consumer contract.
/// [`hotplug`] puts it here and takes it out, as part of that consumer.
static mut KBD: Option<Box<UsbKbd>> = None;

/// The live USB HID pointer pipe (the same controller, a second chained
/// QH). Same ownership contract as [`KBD`].
static mut POINTER: Option<Box<UsbKbd>> = None;

/// The keyboard's consumer control, if it has one. Same ownership contract as
/// [`KBD`].
static mut CONSUMER: Option<Consumer> = None;

mod hotplug;

// --- Register access -------------------------------------------------------

/// 16-bit port output. `crate::port` has `outb`/`outl`/`inw` but no
/// `outw`, and UHCI's registers are 16-bit words (Linux drives them
/// with `uhci_writew`); the safety contract is exactly `port::outb`'s.
///
/// # Safety
/// `port` must be the validated UHCI I/O window (from
/// [`decode_io_bar`]) and `val` a UHCI register value.
#[inline]
unsafe fn outw(port: u16, val: u16) {
    // SAFETY: forwarded to the caller's contract above; `out` touches
    // I/O space only.
    unsafe {
        core::arch::asm!(
            "out dx, ax",
            in("dx") port,
            in("ax") val,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Read one 16-bit UHCI register. `io` must be a validated UHCI I/O
/// base (everything in this module gets it from [`decode_io_bar`]).
#[inline]
fn reg_read(io: u16, off: u16) -> u16 {
    // SAFETY: `io` is the decoded BAR4 window (non-zero, fits its
    // 32-byte register range) and `off` is a register constant above;
    // 16-bit `in` matches the register width (Linux `uhci_readw`).
    // Polled, single-core — no concurrent access.
    unsafe { inw(io.wrapping_add(off)) }
}

/// Write one 16-bit UHCI register (contract of [`reg_read`]).
#[inline]
fn reg_write(io: u16, off: u16, val: u16) {
    // SAFETY: as `reg_read`; `outw`'s contract is the same port-I/O
    // contract `crate::port::outb` uses.
    unsafe { outw(io.wrapping_add(off), val) };
}

/// Clear Run/Stop and prove the controller reached its halt point before
/// any DMA memory can be reclaimed. RS=0 alone is only a request: until
/// USBSTS.HCH is set, the controller may still fetch QH/TDs and DMA into
/// their buffers (UHCI Design Guide §2.1.1/§2.1.2).
fn stop_controller(io: u16) -> Result<(), &'static str> {
    reg_write(io, USBCMD, USBCMD_MAXP | USBCMD_CF); // RS = 0
    let mut spins = 0u32;
    let deadline = crate::pit::ticks().saturating_add(RESET_TICKS);
    while reg_read(io, USBSTS) & USBSTS_HCH == 0 {
        if spins > POLL_LIMIT || crate::pit::ticks() >= deadline {
            return Err("controller did not halt after Run/Stop cleared");
        }
        spins += 1;
        // Sleep, do not spin: the deadline is tick-bounded and IRQ0
        // wakes us (module header: "Bounded waits sleep, they do not
        // spin"). The deadline and the error string are unchanged.
        crate::power::idle();
    }
    Ok(())
}

/// Decode BAR4 as an I/O base: bit0 set (I/O-space BAR, PCI Local Bus
/// Spec §6.2.1), non-zero, and the full 32-byte register window
/// (`0x00..=0x18` reaches PORTSC2) must fit in 16-bit port space.
fn decode_io_bar(bar: u32) -> Result<u16, &'static str> {
    if bar & 1 == 0 {
        return Err("BAR4 is not an I/O BAR");
    }
    let base = bar & !0x3;
    if base == 0 {
        return Err("BAR4 unassigned");
    }
    if u64::from(base) + 0x18 > 0x1_0000 {
        return Err("BAR4 window overflows 16-bit port space");
    }
    Ok(base as u16)
}

/// Disable the BIOS's legacy keyboard/mouse SMI traps (UHCI Design
/// Guide §5.2.1 LEGSUP): write the W1C status mask with every enable
/// bit cleared, then zero Intel's USBRES_INTEL wakeup byte (Linux
/// `uhci_pci_configure_hc`). Returns the readback for the log — QEMU
/// does not emulate LEGSUP (hcd-uhci.c has no `0xC0` handler; the
/// value lands in generic PCI config storage), so callers log it and
/// never assert on it.
fn disable_legacy(loc: pci::Location, vendor: u16) -> u16 {
    write32(loc, USBLEGSUP, USBLEGSUP_DISABLE);
    if vendor == 0x8086 {
        let res = read32(loc, USBRES_INTEL);
        write32(loc, USBRES_INTEL, res & !0xFF);
    }
    (read32(loc, USBLEGSUP) & 0xFFFF) as u16
}

// --- Timing ----------------------------------------------------------------

/// Sleep for `ticks` PIT ticks. With IF=1 a live IRQ0 is the wakeup and
/// the tick deadline is the effective bound; with IF=0 `POLL_LIMIT`
/// bounds the spin when the PIT cannot advance.
fn wait_ticks(ticks: u64) {
    let deadline = crate::pit::ticks().saturating_add(ticks.max(1));
    let mut spins = 0u32;
    while crate::pit::ticks() < deadline {
        if spins > POLL_LIMIT {
            return; // IF=0: frozen PIT cannot advance; bounded spin gives up
        }
        spins += 1;
        // `hlt` until the next IRQ0 tick (IF=1) — the same 10 ms
        // granularity the spin used to cover, at ~0 % CPU. With IF=0
        // this degrades to `spin_loop` (module header).
        crate::power::idle();
    }
}

// --- Device structures -----------------------------------------------------

/// Transfer Descriptor (16 bytes — hardware ABI, Linux `struct uhci_td`).
#[repr(C)]
#[derive(Clone, Copy)]
struct Td {
    link: u32,
    status: u32,
    token: u32,
    buffer: u32,
}

/// Queue Header (8 bytes — Linux `struct uhci_qh` hardware fields).
#[repr(C)]
#[derive(Clone, Copy)]
struct Qh {
    link: u32,
    element: u32,
}

// Layout is a hardware ABI: catch compiler surprises at compile time.
const _: () = assert!(core::mem::size_of::<Td>() == 16);
const _: () = assert!(core::mem::size_of::<Qh>() == 8);

/// One TD to schedule (everything the token/status fields need).
#[derive(Clone, Copy)]
struct TdSpec {
    addr: u8,     // device address (token bits 14:8)
    ep: u8,       // endpoint number (token bits 18:15), masked from wire
    pid: u8,      // SETUP/IN/OUT
    toggle: bool, // data toggle
    len: usize,   // payload bytes (0 = zero-length/status)
    buffer: u32,  // DMA buffer (physical address)
}

impl TdSpec {
    const NONE: TdSpec = TdSpec {
        addr: 0,
        ep: 0,
        pid: PID_SETUP,
        toggle: false,
        len: 0,
        buffer: 0,
    };
}

/// Result of waiting on a chain: completed, or the device NAKed (only
/// possible on the polled interrupt-IN endpoint — an idle keyboard
/// NAKs every poll, QEMU `dev-hid.c` `USB_RET_NAK`).
#[derive(Clone, Copy)]
enum Done {
    Complete,
    Nak,
}

/// Why a transfer was refused — every arm maps to a TD status bit
/// (Linux `TD_CTRL_*`), never an invented condition.
fn td_error(status: u32) -> Option<&'static str> {
    if status & TD_STALL != 0 {
        Some("endpoint stalled")
    } else if status & TD_CRCTIMEO != 0 {
        Some("CRC/timeout error")
    } else if status & TD_BABBLE != 0 {
        Some("babble detected")
    } else if status & TD_DBUFERR != 0 {
        Some("data buffer error")
    } else if status & TD_BITSTUFF != 0 {
        Some("bit-stuff error")
    } else {
        None
    }
}

/// Bytes a completed TD transferred: hardware writes `len - 1` into
/// status bits 10:0 (QEMU `uhci_complete_td`: `(len - 1) & 0x7ff`);
/// `+1` with carry-out then mask decodes a zero-length status TD back
/// to 0 (Linux `uhci_actual_length`).
fn actual_len(status: u32) -> usize {
    (status.wrapping_add(1) & TD_ACTLEN_MASK) as usize
}

fn fatal(msg: &str) -> ! {
    serial_println!("FATAL: usb: {msg}");
    crate::halt()
}

/// Hand out one physical frame as DMA memory; the identity map makes
/// phys == virt (entry.S maps the first 4 GiB and the allocator only
/// hands out frames inside it — `memory::TRACKED_BYTES`), which is
/// also what UHCI's 32-bit physical pointers need.
fn alloc_frame(msg: &'static str) -> crate::memory::Frame {
    match crate::memory::alloc() {
        Some(frame) => frame,
        None => fatal(msg),
    }
}

// --- The driver ------------------------------------------------------------

/// A probed, running UHCI controller with one enumerated boot keyboard.
///
/// Owns two DMA frames (frame list + arena) for the machine's lifetime,
/// exactly like `e1000`'s rings — never freed while the controller
/// runs.
/// What kind of HID boot pipe this record drives. The transport (TD/QH,
/// control transfers, interrupt polling) is identical; only the report
/// decode and the destination queue differ (F1.5b).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Keyboard,
    Pointer,
    /// The Apple geyser 3/4 trackpad: a 64-byte raw-sensor protocol, not a
    /// HID boot mouse (packet 47).
    Trackpad,
    /// Media keys, laid out as the interface's report descriptor says.
    Consumer,
}

/// One completed interrupt report, sized and validated by the pipe's role
/// (packet 47 §8 F2: each pipe declares its expected report length; a
/// mismatched length is dropped with a diagnostic, never parsed).
enum Report {
    /// A HID 1.11 §7.1 boot keyboard report (exactly 8 bytes).
    Keyboard([u8; usbwire::BOOT_REPORT_LEN]),
    /// A HID 1.11 §7.1 boot mouse report (3 bytes, or 4 with a wheel byte).
    Pointer([u8; usbwire::BOOT_MOUSE_REPORT_LEN + 1]),
    /// A geyser 3/4 raw sensor report (exactly `usbwire::geyser::DATALEN`).
    Trackpad([u8; usbwire::geyser::DATALEN]),
    /// A consumer-control report: the first `last_report_len` bytes.
    Consumer([u8; CONSUMER_REPORT_MAX]),
}

/// A full-speed interrupt packet (USB 2.0 §5.7.3).
const CONSUMER_REPORT_MAX: usize = 64;

struct UsbKbd {
    io: u16,
    /// Frame-list frame (1024 × 4 B = 4 KiB). Only the **first** pipe on a
    /// controller owns it; secondary pipes chain after this pipe's QH.
    _fl_frame: Option<crate::memory::Frame>,
    /// Arena frame: QH + TDs + SETUP/data staging (phys == virt).
    _arena_frame: crate::memory::Frame,
    arena: *mut u8,
    /// The QH this pipe's descriptor lives in, and the horizontal link to
    /// the **next** pipe's QH (or `LINK_TERM`). Both `schedule_specs` and
    /// `unlink_specs` write this link, so chaining a second device never
    /// severs it.
    chain_next: u32,
    /// Keyboard or pointer report decode.
    role: Role,
    /// Byte length of the last completed interrupt report (a boot keyboard
    /// is exactly 8; a boot mouse 3, or 4 with a wheel). Used by `pump`.
    last_report_len: usize,
    /// Device address (0 until SET_ADDRESS lands).
    addr: u8,
    /// Endpoint-0 max packet size (8 until the first descriptor read).
    maxpkt0: u8,
    /// The device answered on a low-speed port (PORTSC LSDA): every
    /// TD this keyboard schedules carries [`TD_LOW_SPEED`].
    low_speed: bool,
    /// Raw TD status of the last interrupt poll (diagnostics).
    last_status: u32,
    /// FRNUM when the QH was last unlinked. The next TD writer only has
    /// to wait if no frame boundary has passed since that unlink.
    last_unlink_frame: Option<u16>,
    /// The keyboard's interrupt-IN endpoint (validated by `usbwire`).
    endpoint: usbwire::EndpointDescriptor,
    /// Interrupt pipe data toggle (DATA0 at endpoint enable, USB 2.0
    /// §5.6.3), flipped after every completed transfer.
    int_toggle: bool,
    /// IF=1 runtime state: one interrupt TD remains device-owned across
    /// shell passes until it completes. The deadlines distinguish the
    /// first transfer timeout from a post-NAK frame-counter failure.
    int_in_flight: bool,
    int_nak_seen: bool,
    int_frame: u16,
    int_deadline: u64,
    /// Distinct controller frames observed while the transfer was active but
    /// untouched (≈1 ms each, cadence-independent). The ring-3 path runs with
    /// IF=0, so `int_deadline` (a PIT tick) is frozen there; this counter is
    /// the liveness bound in that mode (`mmpolicy::stalled_frame_step`).
    int_stalled_frames: u32,
    /// The frame value already counted in `int_stalled_frames`
    /// (`mmpolicy::STALLED_FRAME_NONE` before the first observation).
    int_stalled_frame: u16,
    /// What this model's printed special keys mean (issue #33).
    special: SpecialKeys,
    /// HID usage → set-1 diff engine (`usbwire`).
    translator: Translator,
    /// Translated bytes waiting for `keyboard.rs`.
    pending: [u8; PENDING_LEN],
    pending_pos: usize,
    pending_len: usize,
    /// The geyser 3/4 raw-sensor decoder (packet 47). Only the trackpad role
    /// reads it; every other pipe carries an unused, zeroed state.
    geyser: usbwire::geyser::Geyser,
    /// Failed pump steps since the last one that worked.
    failures: u8,
    /// Runtime failure latch: one message, then USB input stops.
    dead: bool,
    /// Its place among the controller's pipes, and the port of its device.
    slot: usize,
    port: u16,
    /// The device was unplugged. A keyboard's last bytes, which let go of
    /// the keys that were down, may still wait to be read.
    gone: bool,
}

/// Enumeration outcome that distinguishes "some other USB device"
/// (keep searching ports) from "the bus/controller is broken"
/// (fail closed).
enum EnumErr {
    NotKeyboard,
    Broken(&'static str),
}

/// What one controller's port scan found.
#[derive(Default)]
struct Found {
    keyboard: Option<Box<UsbKbd>>,
    pointer: Option<Box<UsbKbd>>,
    /// Interfaces of the keyboard that may be a consumer control. They are
    /// asked once the keyboard is in use.
    consumer: Option<ConsumerOffer>,
}

/// Where a consumer control may be: the keyboard's place on the bus, and its
/// interfaces.
struct ConsumerOffer {
    port: u16,
    addr: u8,
    maxpkt0: u8,
    low_speed: bool,
    candidates: [Option<consumer::Candidate>; consumer::MAX_CANDIDATES],
}

/// A consumer control in use.
struct Consumer {
    pipe: Box<UsbKbd>,
    keys: ConsumerKeys,
}

impl Found {
    fn is_empty(&self) -> bool {
        self.keyboard.is_none() && self.pointer.is_none()
    }
}

/// Which boot interface a device turned out to expose.
enum Classified {
    Keyboard {
        vid: u16,
        pid: u16,
        boot: BootKeyboard,
        /// The composite's geyser trackpad interface, claimed only for
        /// `05ac:021a..021c` and only when the descriptor walk confirms
        /// interface 1 (packet 47). `None` on every other device.
        trackpad: Option<usbwire::GeyserTrackpad>,
        /// From the configuration descriptor only: nothing was asked yet.
        candidates: [Option<consumer::Candidate>; consumer::MAX_CANDIDATES],
    },
    Pointer {
        vid: u16,
        pid: u16,
        boot: BootMouse,
    },
}

/// Build one HID pipe record over an arena frame. `chain_next` is the
/// horizontal link to the next pipe's QH (or [`LINK_TERM`] for the tail).
fn new_pipe(
    io: u16,
    fl: Option<crate::memory::Frame>,
    arena: crate::memory::Frame,
    chain_next: u32,
) -> UsbKbd {
    UsbKbd {
        low_speed: false, // set by the port scan, before enumeration
        last_status: 0,
        io,
        _fl_frame: fl,
        _arena_frame: arena,
        arena: arena.start_phys() as *mut u8,
        chain_next,
        role: Role::Keyboard,
        last_report_len: 0,
        addr: 0,
        maxpkt0: 8, // USB 2.0 §9.2.6.1: the first descriptor read is 8 bytes
        endpoint: usbwire::EndpointDescriptor {
            address: 0,
            attributes: 0,
            max_packet_size: 0,
            interval: 0,
        },
        int_toggle: false,
        last_unlink_frame: None,
        int_in_flight: false,
        int_nak_seen: false,
        int_frame: 0,
        int_deadline: 0,
        int_stalled_frames: 0,
        int_stalled_frame: mmpolicy::STALLED_FRAME_NONE,
        special: SpecialKeys::none(),
        translator: Translator::new(),
        pending: [0; PENDING_LEN],
        pending_pos: 0,
        pending_len: 0,
        geyser: usbwire::geyser::Geyser::new(),
        failures: 0,
        dead: false,
        slot: 0,
        port: 0,
        gone: false,
    }
}

/// One controller, for as long as the system runs.
struct Controller {
    io: u16,
    location: pci::Location,
    /// The pipes that no device in use has.
    pipes: [Option<Box<UsbKbd>>; PIPES],
    ports: [PortWatch; UHCI_PORTS as usize],
    /// The schedule runs. Without a device it does not, and the ports still
    /// say when one comes.
    running: bool,
}

/// Bring one UHCI function up and enumerate up to two HID boot devices
/// (a keyboard and a pointer) on it.
///
/// F1.5b: the MacBook's built-in trackpad is a USB HID device, so the port
/// scan no longer stops at the first keyboard. Both devices share the one
/// controller: their QHs are chained horizontally from the frame list
/// (`fl → keyboard-QH → pointer-QH`), each with its own TD arena, so one
/// device's NAK never stalls the other.
///
/// `Ok(Found)` — zero, one or both interfaces configured.
/// `Err` — present-but-broken *controller* (bad BAR, dead controller): the
/// boot path fails closed. A single device that fails enumeration is logged
/// and skipped (the other device, and the keyboard-only boot, survive).
fn bring_up(dev: &Device) -> Result<(Found, Controller), &'static str> {
    let mut controller = prepare(dev)?;
    start(&mut controller)?;
    let found = scan_ports(&mut controller);
    // Healthy controller, no HID device: nothing to run the schedule for.
    if found.is_empty() {
        stop_controller(controller.io)?;
        controller.running = false;
    }
    Ok((found, controller))
}

/// Take a controller over from the firmware and give it an empty schedule. It
/// stays halted; [`start`] runs it.
fn prepare(dev: &Device) -> Result<Controller, &'static str> {
    let loc = dev.location;

    // Enable I/O space + bus master (PCI Local Bus Spec §6.2.1 bits;
    // DMA needs BM). Same read-modify-write pattern as `e1000`.
    let cmd = read32(loc, 0x04);
    let want = CMD_IO_SPACE | CMD_BUS_MASTER;
    write32(
        loc,
        0x04,
        (cmd & 0xFFFF_0000) | ((cmd as u16 | want) as u32),
    );
    if read32(loc, 0x04) as u16 & want != want {
        return Err("could not enable I/O space + bus master");
    }

    // BAR4 → I/O base (module docs: BAR4 is UHCI's I/O BAR).
    let io = decode_io_bar(read32(loc, IO_BAR_OFFSET))?;

    // Legacy traps off (UHCI Design Guide §5.2.1) before we touch the
    // controller or the i8042 ports the BIOS may be trapping.
    let legsup = disable_legacy(loc, dev.vendor_id);
    serial_println!("usb: {loc} I/O {io:#06x}, legsup {legsup:#06x} (legacy traps off)");

    // Reset to a known state. HCRESET (Design Guide §2.1.1) clears the
    // controller and — in QEMU — re-runs the port attach cycle
    // (`uhci_reset` → `usb_port_reset` → `uhci_attach` restores
    // `CCS|CSC`), so the attached keyboard stays visible; the device
    // itself comes back at address 0 / DEFAULT state (`usb_device_reset`,
    // hw/usb/core.c), which is what our address-0 probe relies on.
    reg_write(io, USBINTR, 0); // no USB interrupts: polled milestone
    reg_write(io, USBCMD, USBCMD_HCRESET);
    let mut spins = 0u32;
    let deadline = crate::pit::ticks().saturating_add(RESET_TICKS);
    while reg_read(io, USBCMD) & USBCMD_HCRESET != 0 {
        if spins > POLL_LIMIT || crate::pit::ticks() >= deadline {
            return Err("HCRESET never cleared");
        }
        spins += 1;
        crate::power::idle(); // sleep, do not spin (module header)
    }
    if reg_read(io, USBSTS) & USBSTS_HCH == 0 {
        return Err("controller not halted after reset");
    }
    reg_write(io, USBSTS, USBSTS_CLEAR); // ack stale status, keep HCH

    // DMA memory: the frame list (every entry → the first QH, so the
    // schedule runs every frame instead of only frame 0 of 1024) and one
    // arena per HID pipe. F1.5b: the first pipe (keyboard) owns the frame
    // list and chains horizontally to the second (pointer), so the two
    // interrupt pipes are both serviced each frame from one controller.
    let fl_frame = alloc_frame("out of frames (UHCI frame list)");
    let arenas: [_; PIPES] =
        core::array::from_fn(|_| alloc_frame("out of frames (UHCI pipe arena)"));
    let qh = |slot: usize| (arenas[slot].start_phys() + ARENA_QH as u64) as u32 | LINK_QH;
    // pipe0 → pipe1 → … → terminate (UHCI horizontal queue chain).
    let after = |slot: usize| {
        if slot + 1 < PIPES {
            qh(slot + 1)
        } else {
            LINK_TERM
        }
    };
    // SAFETY: fresh frames from the identity-mapped allocator (phys ==
    // virt, < 4 GiB); zeroed/filled before the device can read them.
    unsafe {
        let fl = fl_frame.start_phys() as *mut u32;
        for i in 0..1024usize {
            write_volatile(fl.add(i), qh(0));
        }
        for (slot, arena) in arenas.iter().enumerate() {
            write_volatile(
                (arena.start_phys() as *mut u8).cast::<Qh>(),
                Qh {
                    link: after(slot),
                    element: LINK_TERM,
                },
            );
        }
    }

    let pipes = core::array::from_fn(|slot| {
        let mut pipe = new_pipe(
            io,
            (slot == 0).then_some(fl_frame),
            arenas[slot],
            after(slot),
        );
        pipe.slot = slot;
        Some(Box::new(pipe))
    });

    // Program the schedule: FRBASEADD (two 16-bit halves — QEMU's
    // `UHCI_USBFLBASEADD`/`+2` handlers and Linux's `uhci_writel`
    // both consume it this way; the frame list is 4 KiB-aligned by
    // construction), SOF modify = the spec default 64 (Linux
    // `USBSOF_DEFAULT`), then CF as the last configuration action
    // (Design Guide §2.1.1: software-only semaphore) together with
    // MAXP=64 (§2.1.1: smaller reclamation packets risk a babble in
    // the frame-end window) and RS to start the schedule.
    let fl_phys = fl_frame.start_phys();
    if fl_phys & 0xFFF != 0 {
        return Err("frame list not 4 KiB aligned");
    }
    reg_write(io, USBFLBASEADD, fl_phys as u16);
    reg_write(io, USBFLBASEADD + 2, (fl_phys >> 16) as u16);
    reg_write(io, USBSOF, 64);
    reg_write(io, USBCMD, USBCMD_MAXP | USBCMD_CF);
    serial_println!("usb: {loc} ready, frame list at {fl_phys:#010x}");
    Ok(Controller {
        io,
        location: loc,
        pipes,
        ports: [PortWatch::new(); UHCI_PORTS as usize],
        running: false,
    })
}

/// Run the schedule, on the boot path.
fn start(controller: &mut Controller) -> Result<(), &'static str> {
    let io = controller.io;
    reg_write(io, USBCMD, USBCMD_RS | USBCMD_MAXP | USBCMD_CF);
    let mut spins = 0u32;
    let deadline = crate::pit::ticks().saturating_add(RESET_TICKS);
    while reg_read(io, USBSTS) & USBSTS_HCH != 0 {
        if spins > POLL_LIMIT || crate::pit::ticks() >= deadline {
            return Err("controller did not start (HCH stayed set)");
        }
        spins += 1;
        crate::power::idle(); // sleep, do not spin (module header)
    }
    controller.running = true;
    Ok(())
}

/// Look for a keyboard and a pointer on the ports. What is on a port and not in
/// use afterwards is looked at again once the system runs ([`hotplug`]).
fn scan_ports(controller: &mut Controller) -> Found {
    let io = controller.io;
    let pipes = &mut controller.pipes;

    // Port scan → enumeration, one port at a time. Each responding port
    // takes the next pipe (keyboard first, then pointer); a device that is
    // neither is logged and skipped, and a single device failing to
    // enumerate never sinks the other one or the keyboard-only boot.
    let mut found = Found::default();
    let mut used = 0usize;
    for port in 0..UHCI_PORTS {
        let sc = reg_read(io, PORTSC1 + 2 * port);
        // Raw status in the log first: every later decision is read
        // from this register, and the smoke log must show why a port
        // was or wasn't used (numeric only — this is a register value,
        // not device data).
        serial_println!("usb: port {port} status {sc:#06x}");
        if sc & PORT_CCS == 0 {
            record_port(sc, 0);
            continue; // nothing connected
        }
        let idx = used;
        used += 1;
        if idx >= pipes.len() {
            serial_println!("usb: port {port} ignored (only {} HID pipes)", pipes.len());
            continue;
        }
        let Some(pipe) = pipes[idx].as_mut() else {
            serial_println!("usb: port {port} skipped (no free HID pipe)");
            continue;
        };
        let low_speed = sc & PORT_LSDA != 0;
        if low_speed {
            // Real keyboards are often low-speed HID (the MacBook's
            // is); enumerate them with the TD low-speed bit set.
            serial_println!("usb: port {port} low-speed device — enumerating");
        }
        pipe.low_speed = low_speed;
        pipe.port = port;
        // Reset the port: PR is write-triggered and read-only in
        // PORTSC (QEMU `UHCI_PORT_READ_ONLY` includes bit 9; real
        // hardware clears it itself), so: assert PR, hold 50 ms (USB
        // 2.0 needs ≥10 ms of reset signaling), then enable PE and let
        // the device settle. CSC/PEC ride along as W1C acks. The reset
        // also puts the device at address 0 / DEFAULT state
        // (`usb_device_reset`, hw/usb/core.c) — even if firmware left
        // it addressed, enumeration below starts clean.
        reg_write(io, PORTSC1 + 2 * port, PORT_PR | PORT_CSC | PORT_PEC);
        wait_ticks(PORT_RESET_TICKS);
        // Clear the reset **without** writing PE: on the real UHCI the
        // controller enables the port itself after the reset-recovery
        // interval (QEMU accepts a manual PE write, the MacBook's does
        // not — the first hardware run left PE=0 on every occupied
        // port). Poll for PE with a bounded deadline instead.
        reg_write(io, PORTSC1 + 2 * port, PORT_CSC | PORT_PEC);
        // Reset-recovery interval first: on the real UHCI the port must
        // not be enabled at the instant PR clears (the MacBook's first
        // run left PE=0 on every occupied port).
        wait_ticks(PORT_SETTLE_TICKS);
        let mut spins = 0u32;
        let deadline = crate::pit::ticks().saturating_add(PORT_SETTLE_TICKS * 4);
        let mut sc = reg_read(io, PORTSC1 + 2 * port);
        // The real controller enables the port itself after recovery;
        // poll for that first, then fall back to the explicit enable
        // write QEMU's model needs.
        while sc & PORT_PE == 0 && sc & PORT_CCS != 0 {
            if spins > POLL_LIMIT || crate::pit::ticks() >= deadline {
                break;
            }
            spins += 1;
            crate::power::idle(); // sleep, do not spin (module header)
            sc = reg_read(io, PORTSC1 + 2 * port);
        }
        if sc & PORT_PE == 0 && sc & PORT_CCS != 0 {
            reg_write(io, PORTSC1 + 2 * port, PORT_PE | PORT_CSC | PORT_PEC);
            wait_ticks(PORT_SETTLE_TICKS);
            sc = reg_read(io, PORTSC1 + 2 * port);
        }
        if sc & PORT_CCS == 0 || sc & PORT_PE == 0 {
            serial_println!("usb: port {port} did not enable after reset ({sc:#06x})");
            record_port(sc, 4);
            continue; // no device survived — try next port
        }

        // Unique USB address per device on the bus (USB 2.0 §9.4.6):
        // SET_ADDRESS 1 for the first responding port, 2 for the second.
        let address = (idx as u8) + 1;
        match classify(pipe, address) {
            Ok(Classified::Keyboard {
                vid,
                pid,
                boot,
                trackpad,
                candidates,
            }) => {
                serial_println!(
                    "usb: boot keyboard {vid:#04x}:{pid:#04x} iface {}, ep {:#04x}",
                    boot.interface_number,
                    boot.endpoint.address
                );
                // The trackpad pipe inherits the device's bus state from the
                // keyboard pipe (same address, same endpoint-0 packet size,
                // same port speed): capture it before the pipe moves.
                let (device_addr, device_maxpkt0, device_low_speed) = {
                    let Some(pipe) = pipes[idx].as_ref() else {
                        continue;
                    };
                    (pipe.addr, pipe.maxpkt0, pipe.low_speed)
                };
                note_keyboard(
                    vid,
                    pid,
                    &boot,
                    (device_addr, device_maxpkt0, device_low_speed),
                );
                found.keyboard = pipes[idx].take();
                found.consumer = candidates
                    .iter()
                    .any(Option::is_some)
                    .then_some(ConsumerOffer {
                        port,
                        addr: device_addr,
                        maxpkt0: device_maxpkt0,
                        low_speed: device_low_speed,
                        candidates,
                    });
                controller.ports[usize::from(port)] = PortWatch::in_use();
                // Claim interface 1 on the other free pipe, if any. The init
                // runs here — on that pipe's own arena and before any
                // interrupt TD exists on it.
                if let Some(trackpad) = trackpad {
                    found.pointer = claim_trackpad(
                        pipes,
                        port,
                        device_addr,
                        device_maxpkt0,
                        device_low_speed,
                        trackpad,
                    );
                }
            }
            Ok(Classified::Pointer { vid, pid, boot }) => {
                serial_println!(
                    "usb: boot pointer {vid:#04x}:{pid:#04x} iface {}, ep {:#04x}",
                    boot.interface_number,
                    boot.endpoint.address
                );
                found.pointer = pipes[idx].take();
                controller.ports[usize::from(port)] = PortWatch::in_use();
            }
            Err(EnumErr::NotKeyboard) => {
                serial_println!("usb: port {port} device is not a boot keyboard/pointer");
                record_port(sc, 1);
            }
            Err(EnumErr::Broken(why)) => {
                serial_println!("usb: port {port} enumeration failed (continuing): {why}");
                record_port(sc, 2);
            }
        }
    }

    found
}

/// Claim interface 1 of the composite on the other free HID pipe and run the
/// geyser init there (packet 47 §2 increment 2/3).
///
/// The pipe copies the keyboard pipe's already-addressed bus state (same
/// device, so the same address / endpoint-0 packet size / port speed) and
/// gets its own arena and QH, so no control or interrupt transfer of the
/// trackpad ever shares the keyboard's TD arena — the §1 wedge finding.
/// The init runs **before any interrupt TD exists on this pipe**, which is
/// what keeps the keyboard's first TD out of the window entirely.
///
/// Failure is soft: one serial line, `LAST_ERROR` records it, no pipe, and
/// the keyboard/shell are untouched. `USB_TRACKPAD_OK` is additive and
/// unreachable in QEMU (no `05ac:021b`).
fn claim_trackpad(
    pipes: &mut [Option<Box<UsbKbd>>],
    port: u16,
    addr: u8,
    maxpkt0: u8,
    low_speed: bool,
    trackpad: usbwire::GeyserTrackpad,
) -> Option<Box<UsbKbd>> {
    let Some(slot) = pipes.iter().position(|pipe| pipe.is_some()) else {
        // Both ports occupied: the keyboard wins, the trackpad is skipped
        // (packet 47 §2).
        serial_println!("usb: trackpad skipped (no free HID pipe; keyboard first)");
        return None;
    };
    // SAFETY: boot-path record, single core.
    unsafe { TRACKPAD_STATS.claimed = true };
    let mut pipe = pipes[slot].take()?;
    pipe.port = port;
    pipe.addr = addr;
    pipe.maxpkt0 = maxpkt0;
    pipe.low_speed = low_speed;
    pipe.endpoint = trackpad.endpoint;
    pipe.role = Role::Trackpad;
    pipe.int_toggle = false; // DATA0 at endpoint enable (USB 2.0 §5.6.3)
    match pipe.geyser_init() {
        Ok(()) => {
            serial_println!(
                "usb: trackpad iface {} ep {:#04x} (geyser raw mode)",
                trackpad.interface_number,
                trackpad.endpoint.address
            );
            // The marker also lands in the persistent log so the operator's
            // remote session can read it without a serial console (packet 47
            // §3: the claim must be observable remotely).
            crate::logdisk::log(0xF7, b"USB_TRACKPAD_OK");
            serial_println!("USB_TRACKPAD_OK"); // additive; absent in QEMU
            // SAFETY: boot-path record, single core.
            unsafe { TRACKPAD_STATS.init_ok = true };
            Some(pipe)
        }
        Err(why) => {
            serial_println!("usb: trackpad init failed ({why}); keyboard unaffected");
            // SAFETY: boot-path record, single core.
            unsafe { LAST_ERROR = Some(why) };
            pipes[slot].replace(pipe);
            None
        }
    }
}

/// Put the keyboard's consumer control to use, on a pipe that is free.
///
/// Called when the scan is over and the keyboard has answered on its own pipe,
/// which has nothing in flight. The report descriptor is read through the new
/// pipe's arena, before any interrupt TD exists on it, as [`claim_trackpad`]
/// does. Every transfer has a bound. A refusal costs one line; a transfer that
/// fails also ends the search, so that a device in trouble is not asked again.
fn claim_consumer(pipes: &mut [Option<Box<UsbKbd>>], offer: &ConsumerOffer) -> Option<Consumer> {
    let Some(slot) = pipes.iter().position(Option::is_some) else {
        serial_println!("usb: consumer control skipped (no free HID pipe)");
        return None;
    };
    let mut pipe = pipes[slot].take()?;
    pipe.port = offer.port;
    pipe.addr = offer.addr;
    pipe.maxpkt0 = offer.maxpkt0;
    pipe.low_speed = offer.low_speed;
    pipe.role = Role::Consumer;
    pipe.int_toggle = false; // DATA0 at endpoint enable (USB 2.0 §5.6.3)
    for candidate in offer.candidates.iter().flatten() {
        let number = candidate.interface_number;
        let length = usize::from(candidate.report_descriptor_length);
        let mut descriptor = [0u8; DATA_BUF_LEN];
        let Some(descriptor) = descriptor.get_mut(..length) else {
            serial_println!("usb: iface {number} skipped (report descriptor of {length} bytes)");
            continue;
        };
        // GET_DESCRIPTOR(report) goes to the interface (HID 1.11 §7.1.1).
        let request = setup(
            0x81,
            0x06,
            0x2200,
            u16::from(number),
            candidate.report_descriptor_length,
        );
        match pipe.control_in(&request, descriptor) {
            Ok(got) if got == length => {}
            Ok(got) => {
                serial_println!("usb: iface {number} skipped ({got} of {length} bytes)");
                continue;
            }
            Err(why) => {
                serial_println!("usb: iface {number} did not say what it is ({why})");
                break;
            }
        }
        match ConsumerKeys::parse(descriptor) {
            Ok(keys) => {
                pipe.endpoint = candidate.endpoint;
                serial_println!(
                    "usb: consumer control iface {number} ep {:#04x} maxpkt {}",
                    candidate.endpoint.address,
                    candidate.endpoint.max_packet_size
                );
                return Some(Consumer { pipe, keys });
            }
            Err(why) => serial_println!("usb: iface {number} is no consumer control ({why:?})"),
        }
    }
    pipes[slot] = Some(pipe);
    None
}

/// Full enumeration + configuration of one HID device (the port is already
/// reset/ready). Fails closed on any transfer error; returns
/// [`EnumErr::NotKeyboard`] only when a *valid* device answers but exposes
/// neither a HID boot keyboard nor a HID boot pointer (F1.5b).
///
/// `address` is the device's unique bus address (1 or 2); two devices on one
/// UHCI controller must not both claim address 1.
fn classify(kbd: &mut UsbKbd, address: u8) -> Result<Classified, EnumErr> {
    // Fresh start per port (a previous port's failed/partial
    // enumeration must not leak its address or packet size).
    kbd.addr = 0;
    kbd.maxpkt0 = 8;
    kbd.int_toggle = false;

    // 1. First 8 bytes at address 0 (USB 2.0 §9.2.6.1) → bMaxPacketSize0.
    let mut probe = [0u8; 8];
    let got = kbd
        .control_in(&setup(0x80, 0x06, 0x0100, 0, 8), &mut probe)
        .map_err(EnumErr::Broken)?;
    if got != 8 || probe[0] != 18 || probe[1] != 0x01 {
        return Err(EnumErr::Broken("device descriptor header invalid"));
    }
    let max0 = probe[7];
    if !matches!(max0, 8 | 16 | 32 | 64) {
        return Err(EnumErr::Broken("illegal bMaxPacketSize0"));
    }

    // 2. SET_ADDRESS `address` — its status stage still travels to
    // address 0 (the device switches when the transfer completes).
    kbd.control_out(&setup(0x00, 0x05, u16::from(address), 0, 0))
        .map_err(EnumErr::Broken)?;
    kbd.addr = address;
    kbd.maxpkt0 = max0;

    // 3. Full device descriptor (18 bytes) — `usbwire` validates it.
    let mut dev = [0u8; 18];
    let got = kbd
        .control_in(&setup(0x80, 0x06, 0x0100, 0, 18), &mut dev)
        .map_err(EnumErr::Broken)?;
    if got != 18 {
        return Err(EnumErr::Broken("short device descriptor"));
    }
    if dev[..8] != probe[..8] {
        return Err(EnumErr::Broken("device descriptor changed between reads"));
    }
    let dd = parse_device(&dev).map_err(|e| {
        serial_println!("usb: device descriptor refused: {e:?}");
        EnumErr::Broken("device descriptor refused")
    })?;

    // 4. Configuration descriptor: header first (wTotalLength), then
    // the whole thing — every length bounds-checked before use.
    let mut head = [0u8; 9];
    let got = kbd
        .control_in(&setup(0x80, 0x06, 0x0200, 0, 9), &mut head)
        .map_err(EnumErr::Broken)?;
    if got != 9 {
        return Err(EnumErr::Broken("short configuration header"));
    }
    let total = u16::from_le_bytes([head[2], head[3]]) as usize;
    if !(9..=DATA_BUF_LEN).contains(&total) {
        return Err(EnumErr::Broken("implausible wTotalLength"));
    }
    let mut cfg = [0u8; DATA_BUF_LEN];
    let got = kbd
        .control_in(
            &setup(0x80, 0x06, 0x0200, 0, total as u16),
            &mut cfg[..total],
        )
        .map_err(EnumErr::Broken)?;
    if got != total {
        return Err(EnumErr::Broken("short configuration descriptor"));
    }
    // 5. Pick the interface. A boot keyboard wins when present; otherwise a
    // boot pointer (F1.5b). A malformed device that claims to be a
    // keyboard is still refused (fail closed), but a device that is
    // simply neither is skipped so the scan can reach the other port.
    let kb_error = match find_boot_keyboard(&cfg[..total]) {
        Ok(boot) => {
            configure_interface(kbd, boot.config_value, boot.interface_number)?;
            kbd.endpoint = boot.endpoint;
            kbd.int_toggle = false; // DATA0 at endpoint enable (USB 2.0 §5.6.3)
            kbd.role = Role::Keyboard;
            kbd.special = SpecialKeys::for_device(dd.vendor_id, dd.product_id);
            log_enumerated(
                kbd,
                boot.endpoint.address,
                boot.endpoint.max_packet_size,
                "kbd",
            );
            // Informational only: record every other HID interface.
            detect_pointers(&cfg[..total], dd.vendor_id, dd.product_id);
            // The composite claim (packet 47): If 1 of `05ac:021a..021c` is
            // Apple's geyser trackpad. Decided from the configuration
            // descriptor only — no control transfer to that interface here
            // (the §1 wedge finding); `bring_up` claims it on the free pipe,
            // through that pipe's own arena.
            // VID/PID is the device half of Linux's `atp_table`
            // (`appletouch.c:132-134`); the interface half is the finder's
            // class 3 / protocol 2 / exact-64-byte contract.
            let trackpad = if usbwire::is_geyser_product(dd.vendor_id, dd.product_id) {
                match usbwire::find_geyser_trackpad(&cfg[..total], GEYSER_INTERFACE) {
                    Ok(trackpad) => {
                        serial_println!(
                            "usb: geyser trackpad on iface {} ep {:#04x} maxpkt {}",
                            trackpad.interface_number,
                            trackpad.endpoint.address,
                            trackpad.endpoint.max_packet_size
                        );
                        Some(trackpad)
                    }
                    Err(e) => {
                        serial_println!(
                            "usb: composite trackpad not claimed ({e:?}); keyboard unchanged"
                        );
                        None
                    }
                }
            } else {
                None
            };
            return Ok(Classified::Keyboard {
                vid: dd.vendor_id,
                pid: dd.product_id,
                boot,
                trackpad,
                candidates: consumer::candidates(&cfg[..total]),
            });
        }
        Err(usbwire::Error::NotBootKeyboard) => None,
        Err(other) => Some(other),
    };

    match find_boot_mouse(&cfg[..total]) {
        Ok(boot) => {
            configure_interface(kbd, boot.config_value, boot.interface_number)?;
            kbd.endpoint = boot.endpoint;
            kbd.int_toggle = false;
            kbd.role = Role::Pointer;
            log_enumerated(
                kbd,
                boot.endpoint.address,
                boot.endpoint.max_packet_size,
                "ptr",
            );
            Ok(Classified::Pointer {
                vid: dd.vendor_id,
                pid: dd.product_id,
                boot,
            })
        }
        Err(usbwire::Error::NotBootMouse) => match kb_error {
            // Neither interface class: a valid device we do not drive.
            None => {
                let mut ifaces = [usbwire::HidPointer {
                    interface_number: 0,
                    protocol: 0,
                    report_descriptor_length: 0,
                }; 4];
                if let Ok(n) = usbwire::find_hid_interfaces(&cfg[..total], &mut ifaces) {
                    serial_println!(
                        "usb: unclassified {:#06x}:{:#06x} hid ifaces={n} total={total}",
                        dd.vendor_id,
                        dd.product_id
                    );
                    for iface in &ifaces[..n] {
                        serial_println!(
                            "usb: unclassified {:#06x}:{:#06x} iface {} protocol {}",
                            dd.vendor_id,
                            dd.product_id,
                            iface.interface_number,
                            iface.protocol
                        );
                    }
                } else {
                    serial_println!(
                        "usb: unclassified {:#06x}:{:#06x} (no HID walk)",
                        dd.vendor_id,
                        dd.product_id
                    );
                }
                Err(EnumErr::NotKeyboard)
            }
            Some(other) => {
                serial_println!("usb: config descriptor refused: {other:?}");
                Err(EnumErr::Broken("boot-keyboard config refused"))
            }
        },
        Err(other) => {
            serial_println!(
                "usb: mouse walk refused ({other:?}) for {:#06x}:{:#06x}",
                dd.vendor_id,
                dd.product_id
            );
            let mut ifaces = [usbwire::HidPointer {
                interface_number: 0,
                protocol: 0,
                report_descriptor_length: 0,
            }; 4];
            if let Ok(n) = usbwire::find_hid_interfaces(&cfg[..total], &mut ifaces) {
                for iface in &ifaces[..n] {
                    serial_println!(
                        "usb: iface {} protocol {} report {}",
                        iface.interface_number,
                        iface.protocol,
                        iface.report_descriptor_length
                    );
                }
            }
            Err(EnumErr::NotKeyboard)
        }
    }
}

/// SET_CONFIGURATION, then HID boot protocol + infinite idle (HID 1.11
/// §7.2.4 Set_Protocol boot = 0, §7.2.2 Set_Idle 0; bmRequestType 0x21 =
/// host-to-device, class, interface). Shared by the keyboard and pointer.
fn configure_interface(
    kbd: &mut UsbKbd,
    config_value: u8,
    interface_number: u8,
) -> Result<(), EnumErr> {
    kbd.control_out(&setup(0x00, 0x09, u16::from(config_value), 0, 0))
        .map_err(EnumErr::Broken)?;
    kbd.control_out(&setup(0x21, 0x0B, 0, u16::from(interface_number), 0))
        .map_err(EnumErr::Broken)?;
    kbd.control_out(&setup(0x21, 0x0A, 0, u16::from(interface_number), 0))
        .map_err(EnumErr::Broken)?;
    Ok(())
}

fn log_enumerated(kbd: &UsbKbd, ep: u8, maxpkt: u16, kind: &str) {
    crate::logdisk::log(
        0xF3,
        format!(
            "usb: {kind} enumerated addr={} ep={ep:#x} maxpkt={maxpkt}",
            kbd.addr
        )
        .as_bytes(),
    );
}

/// Walk the configuration for HID interfaces and record the
/// classification in the persistent log — read from the configuration
/// descriptor only, never a control transfer to another interface.
/// The boot keyboard's interface shows up here too (protocol 1), which
/// proves the walk sees the whole device. All failures are bounded and
/// logged, never fatal.
fn detect_pointers(cfg: &[u8], vid: u16, pid: u16) {
    let mut ifaces = [usbwire::HidPointer {
        interface_number: 0,
        protocol: 0,
        report_descriptor_length: 0,
    }; 4];
    let n = match usbwire::find_hid_interfaces(cfg, &mut ifaces) {
        Ok(n) => n,
        Err(e) => {
            serial_println!("usb: hid interface walk refused: {e:?}");
            crate::logdisk::log(0xF2, b"usb: hid interface walk refused");
            return;
        }
    };
    // Classification is read from the *configuration descriptor only*
    // (bInterfaceProtocol + interface class). We deliberately do NOT
    // fetch report descriptors: a control transfer to the trackpad
    // interface of the composite keyboard+trackpad device shares the
    // keyboard's TD arena and can wedge its interrupt pipe — the
    // first hardware run left the keyboard enumerated but silent.
    // Detection stays honest: protocol 1 = keyboard, protocol 2 = mouse
    // *or the Apple geyser trackpad* (`atp_table` matches class 3 +
    // protocol 0x02, `appletouch.c:96-105`, so this walk surfaces If 1 as
    // a "pointer" — the geyser claim is the strict one), 0 = none.
    let mut pointers = 0usize;
    for iface in &ifaces[..n] {
        let is_mouse = iface.protocol == 2;
        let kind = match iface.protocol {
            1 => "keyboard",
            2 => "pointer",
            _ => "hid/vendor",
        };
        serial_println!(
            "usb: iface {}: {kind} (protocol {})",
            iface.interface_number,
            iface.protocol
        );
        if is_mouse {
            pointers += 1;
            crate::logdisk::log(
                0xEF,
                format!(
                    "usb: iface {}: pointer (protocol 2)",
                    iface.interface_number
                )
                .as_bytes(),
            );
        }
    }
    let line = alloc::format!("usb: {vid:04x}:{pid:04x} hid ifaces={n} pointers={pointers}");
    serial_println!("usb: hid ifaces={n} pointers={pointers} ({vid:04x}:{pid:04x})");
    crate::logdisk::log(0xF0, line.as_bytes());
}

impl UsbKbd {
    fn td_ptr(&self, i: usize) -> *mut Td {
        // SAFETY: arena is a fresh 4 KiB frame; ARENA_TD + i*16 with
        // i < MAX_TDS stays inside it (0x10 + 36*16 = 0x250 < 0x400).
        unsafe { self.arena.add(ARENA_TD + i * 16).cast() }
    }

    fn td_phys(&self, i: usize) -> u32 {
        // Identity map: the arena's virtual address *is* its physical
        // address (entry.S); allocator frames live below 4 GiB, so the
        // u32 truncation cannot lose bits (UHCI pointers are 32-bit).
        (self.arena as u64 + (ARENA_TD + i * 16) as u64) as u32
    }

    fn setup_phys(&self) -> u32 {
        // Identity map, as `td_phys` — arena offset inside the frame.
        (self.arena as u64 + ARENA_SETUP as u64) as u32
    }

    fn data_phys(&self) -> u32 {
        // Identity map, as `td_phys` — arena offset inside the frame.
        (self.arena as u64 + ARENA_DATA as u64) as u32
    }

    fn qh(&self) -> *mut Qh {
        self.arena.cast()
    }

    /// Wait (bounded) for a frame boundary after the previous unlink —
    /// proof the controller is ticking and that no frame is still
    /// fetching the previous chain while we rewrite TDs. A boundary that
    /// already passed (normally during the shell's own idle) is free.
    fn wait_frame(&self) -> Result<(), &'static str> {
        self.wait_frame_inner(false)
    }

    /// Inline variant for arming the IF=1 asynchronous interrupt TD. It
    /// spins for at most one 1 ms frame in the common case, and only after
    /// a completed report or the one-time initial arm; steady NAK polls
    /// never call it. That keeps report re-arm latency below the shell's
    /// 10 ms cadence without reintroducing an idle busy loop.
    fn wait_frame_spin(&self) -> Result<(), &'static str> {
        self.wait_frame_inner(true)
    }

    fn wait_frame_inner(&self, spin: bool) -> Result<(), &'static str> {
        let start = self
            .last_unlink_frame
            .unwrap_or(reg_read(self.io, FRNUM) & 0x7FF);
        let mut wait = Wait::up_to(FRAME_US);
        loop {
            if reg_read(self.io, FRNUM) & 0x7FF != start {
                return Ok(());
            }
            if !wait.again() {
                return Err("frame counter not advancing (controller dead?)");
            }
            if !spin {
                // IF=0 degrades to the old bounded spin; IF=1 sleeps only
                // when the required boundary has not already passed.
                crate::power::idle();
            }
        }
    }

    /// Publish `specs` as one chain under the permanent QH. The caller
    /// owns the chain until it unlinks it with [`UsbKbd::unlink_specs`].
    ///
    /// # Safety contract
    /// Every `specs[i].buffer` must be DMA-capable memory this driver
    /// owns for `specs[i].len` bytes — all callers stage inside this
    /// arena frame. No other chain may be in flight.
    fn schedule_specs(&mut self, specs: &[TdSpec], spin_frame: bool) -> Result<(), &'static str> {
        if specs.is_empty() || specs.len() > MAX_TDS {
            return Err("bad transfer descriptor count");
        }
        // No in-flight fetch may overlap the TD writes below.
        if spin_frame {
            self.wait_frame_spin()?;
        } else {
            self.wait_frame()?;
        }

        let n = specs.len();
        for (i, s) in specs.iter().enumerate() {
            let link = if i + 1 < n {
                self.td_phys(i + 1)
            } else {
                LINK_TERM
            };
            let explen = if s.len == 0 {
                TD_EXPLEN_ZERO
            } else {
                (s.len as u32 - 1) & 0x7FF
            };
            let token = u32::from(s.pid)
                | (u32::from(s.addr & 0x7F) << 8)
                | (u32::from(s.ep & 0x0F) << 15)
                | ((s.toggle as u32) << 19)
                | (explen << TD_TOKEN_EXPLEN_SHIFT)
                | if self.low_speed { TD_LOW_SPEED } else { 0 };
            let td = Td {
                link,
                status: TD_ACTIVE | TD_CERR3,
                token,
                buffer: s.buffer,
            };
            // SAFETY: slot i < MAX_TDS inside the arena frame (`td_ptr`);
            // volatile because the device updates `status` by DMA and we
            // must observe it exactly as written.
            unsafe { write_volatile(self.td_ptr(i), td) };
        }
        // Descriptors must hit memory before the QH publishes them.
        fence(Ordering::SeqCst);

        // SAFETY: the QH lives at the arena base (16-byte aligned, as
        // QEMU's `link & ~0xf` fetch requires); element points at TD 0
        // (type bits 00 — its physical address is 16-aligned).
        unsafe {
            write_volatile(
                self.qh(),
                Qh {
                    // Preserve the horizontal chain to the next pipe: a
                    // keyboard TD write must not unlink the pointer QH.
                    link: self.chain_next,
                    element: self.td_phys(0),
                },
            )
        };
        fence(Ordering::SeqCst);
        Ok(())
    }

    /// Stop publishing the current chain and remember the unlink epoch.
    /// The next writer's frame barrier starts here, not at its entry.
    fn unlink_specs(&mut self) {
        // SAFETY: the QH is ours; restore its idle (terminated) state.
        unsafe {
            write_volatile(
                self.qh(),
                Qh {
                    link: self.chain_next,
                    element: LINK_TERM,
                },
            )
        };
        fence(Ordering::SeqCst);
        self.last_unlink_frame = Some(reg_read(self.io, FRNUM) & 0x7FF);
    }

    /// Schedule `specs`, poll the last TD to completion (bounded), then
    /// unlink. `allow_nak` returns [`Done::Nak`] while the device keeps
    /// NAKing (idle interrupt-IN); control transfers never NAK and wait
    /// it out.
    fn run_specs(&mut self, specs: &[TdSpec], allow_nak: bool) -> Result<Done, &'static str> {
        self.schedule_specs(specs, false)?;
        let done = self.wait_td(specs.len(), allow_nak);
        self.unlink_specs();
        done
    }

    /// Bounded poll of the chain's last TD: completion (checking the
    /// error bits of *every* TD on timeout — an early stall stops the
    /// chain, so later TDs would never run), or NAK when allowed.
    fn wait_td(&self, n: usize, allow_nak: bool) -> Result<Done, &'static str> {
        let deadline = crate::pit::ticks().saturating_add(TRANSFER_TICKS);
        let nak_deadline = crate::pit::ticks().saturating_add(NAK_TICKS);
        let nak_frame = reg_read(self.io, FRNUM) & 0x7FF;
        let mut spins = 0u32;
        loop {
            // SAFETY: our TD ring; `status` is device-owned DMA output
            // (volatile read — the e1000 descriptor-poll pattern).
            let st = unsafe { read_volatile(self.td_ptr(n - 1)) }.status;
            if st & TD_ACTIVE == 0 {
                if let Some(e) = td_error(st) {
                    return Err(e);
                }
                return Ok(Done::Complete);
            }
            if allow_nak && st & TD_NAK != 0 {
                // NAK with ACTIVE still set = the device is not ready
                // *yet*; the controller retries on the next frame. Only
                // give up after NAK_TICKS, never on the first NAK. The
                // frame-counter alternative is required with IF=0 (ring-3
                // key_read): PIT ticks stop, but UHCI frames do not.
                let frames = (reg_read(self.io, FRNUM) & 0x7FF).wrapping_sub(nak_frame) & 0x7FF;
                if crate::pit::ticks() >= nak_deadline || frames >= NAK_FRAMES {
                    return Ok(Done::Nak);
                }
            }
            if spins > POLL_LIMIT || crate::pit::ticks() >= deadline {
                // Diagnose the real culprit: a mid-chain error leaves
                // later TDs active forever.
                for i in 0..n {
                    // SAFETY: as above, read-only scan of our ring.
                    let st = unsafe { read_volatile(self.td_ptr(i)) }.status;
                    if st & TD_ACTIVE == 0
                        && let Some(e) = td_error(st)
                    {
                        return Err(e);
                    }
                }
                return Err("transfer never completed (schedule not running?)");
            }
            spins += 1;
            // Sleep, do not spin: this is the loop that burned ~40 ms
            // of CPU on every idle keyboard poll (the measured 89 %
            // duty on the real MacBook). The NAK deadline, the frame
            // fallback, the error scan and every error string are
            // unchanged — only the CPU cost of the wait is.
            crate::power::idle();
        }
    }

    /// Control transfer with a data stage (GET_DESCRIPTOR): SETUP →
    /// `out.len()` IN TDs split at `maxpkt0` → status OUT. Returns the
    /// bytes the device actually sent (a short read is *not* an error
    /// here — the parser refuses it downstream, fail-closed).
    fn control_in(&mut self, pkt: &[u8; 8], out: &mut [u8]) -> Result<usize, &'static str> {
        let mut specs = [TdSpec::NONE; MAX_TDS];
        let n = self.control_in_specs(pkt, out.len(), &mut specs)?;
        self.run_specs(&specs[..n], false)?;
        Ok(self.control_in_data(n, out))
    }

    /// Stage a control transfer that reads `len` bytes, and say how many TDs
    /// it takes. Nothing of this pipe may be in flight.
    fn control_in_specs(
        &mut self,
        pkt: &[u8; 8],
        len: usize,
        specs: &mut [TdSpec; MAX_TDS],
    ) -> Result<usize, &'static str> {
        if len == 0 || len > DATA_BUF_LEN {
            return Err("control-in buffer out of bounds");
        }
        let maxp = usize::from(self.maxpkt0);
        let n_data = len.div_ceil(maxp);
        if n_data + 2 > MAX_TDS {
            return Err("control-in needs too many TDs");
        }

        // SAFETY: staging area inside our arena frame; 8 ≤ DATA_BUF_LEN.
        unsafe {
            core::ptr::copy_nonoverlapping(pkt.as_ptr(), self.arena.add(ARENA_SETUP), 8);
        }

        specs[0] = TdSpec {
            addr: self.addr,
            ep: 0,
            pid: PID_SETUP,
            toggle: false,
            len: 8,
            buffer: self.setup_phys(),
        };
        let mut n = 1usize;
        let mut off = 0usize;
        while off < len {
            let chunk = core::cmp::min(maxp, len - off);
            specs[n] = TdSpec {
                addr: self.addr,
                ep: 0,
                pid: PID_IN,
                // Data stage starts at DATA1 (USB 2.0 §8.5.3), alternating.
                toggle: (n - 1).is_multiple_of(2),
                len: chunk,
                buffer: self.data_phys() + off as u32,
            };
            off += chunk;
            n += 1;
        }
        specs[n] = TdSpec {
            addr: self.addr,
            ep: 0,
            pid: PID_OUT,
            toggle: true, // status stage is always DATA1
            len: 0,
            buffer: self.setup_phys(),
        };
        Ok(n + 1)
    }

    /// What the device sent in a [`UsbKbd::control_in_specs`] transfer of `n`
    /// TDs that is complete and unlinked.
    fn control_in_data(&self, n: usize, out: &mut [u8]) -> usize {
        // Collect the real byte count (short packets are legal).
        let mut got = 0usize;
        for i in 1..n - 1 {
            // SAFETY: our TD ring, post-completion read.
            let st = unsafe { read_volatile(self.td_ptr(i)) }.status;
            got += actual_len(st);
        }
        let got = got.min(out.len()).min(DATA_BUF_LEN);
        // SAFETY: `got <= out.len()` and `got <= DATA_BUF_LEN`, so the copy stays
        // inside the arena's data area; the completion fence above
        // orders the device's DMA writes before this read.
        unsafe {
            core::ptr::copy_nonoverlapping(self.arena.add(ARENA_DATA), out.as_mut_ptr(), got);
        }
        got
    }

    /// Control transfer without a data stage (SET_ADDRESS /
    /// SET_CONFIGURATION / SET_IDLE / SET_PROTOCOL): SETUP → status IN.
    fn control_out(&mut self, pkt: &[u8; 8]) -> Result<(), &'static str> {
        let specs = self.control_out_specs(pkt);
        self.run_specs(&specs, false)?;
        Ok(())
    }

    /// Stage a control transfer without data. Nothing of this pipe may be in
    /// flight.
    fn control_out_specs(&mut self, pkt: &[u8; 8]) -> [TdSpec; 2] {
        // SAFETY: as `control_in` — staging inside our arena frame.
        unsafe {
            core::ptr::copy_nonoverlapping(pkt.as_ptr(), self.arena.add(ARENA_SETUP), 8);
        }
        [
            TdSpec {
                addr: self.addr,
                ep: 0,
                pid: PID_SETUP,
                toggle: false,
                len: 8,
                buffer: self.setup_phys(),
            },
            TdSpec {
                addr: self.addr,
                ep: 0,
                pid: PID_IN,
                toggle: true, // status stage is always DATA1
                len: 0,
                buffer: self.data_phys(),
            },
        ]
    }

    /// Control transfer **with** a data stage, host-to-device: the kernel's
    /// first downstream-write USB primitive (packet 47 §8 F1 — SET_REPORT,
    /// which `control_out`'s no-data frame cannot carry; the device would
    /// stall).
    ///
    /// Frame (USB 2.0 §8.5.3): SETUP at DATA0 → one or more OUT TDs chunked at
    /// `maxpkt0`, the first at **DATA1** and alternating → status IN
    /// (zero-length, DATA1, `buffer` = the data area). The data is staged in
    /// this pipe's own arena (`ARENA_DATA`), never the keyboard pipe's.
    ///
    /// Bounds and failure policy:
    /// - `data.len()` must be `1..=DATA_BUF_LEN`; `n_data + 2 <= MAX_TDS`.
    /// - Every attempt is one bounded `run_specs` (POLL_LIMIT + tick deadline
    ///   inside `wait_td`), so the retry loop can never spin.
    /// - A **stall** is definitive (the device refused the request); it is not
    ///   retried. Any other failure is transient and retried up to
    ///   [`CONTROL_WRITE_ATTEMPTS`] times, then returned — the caller degrades
    ///   the driver to disabled and never halts.
    fn control_write(&mut self, pkt: &[u8; 8], data: &[u8]) -> Result<(), &'static str> {
        if data.is_empty() || data.len() > DATA_BUF_LEN {
            return Err("control-write data stage out of bounds");
        }
        let maxp = usize::from(self.maxpkt0);
        let n_data = data.len().div_ceil(maxp);
        if n_data + 2 > MAX_TDS {
            return Err("control-write needs too many TDs");
        }
        // SAFETY: staging areas inside our arena frame: 8 bytes at
        // ARENA_SETUP and `data.len() <= DATA_BUF_LEN` at ARENA_DATA.
        unsafe {
            core::ptr::copy_nonoverlapping(pkt.as_ptr(), self.arena.add(ARENA_SETUP), 8);
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.arena.add(ARENA_DATA), data.len());
        }
        let mut specs = [TdSpec {
            addr: self.addr,
            ep: 0,
            pid: PID_SETUP,
            toggle: false,
            len: 8,
            buffer: 0,
        }; MAX_TDS];
        specs[0].buffer = self.setup_phys();
        let mut n = 1usize;
        let mut off = 0usize;
        while off < data.len() {
            let chunk = core::cmp::min(maxp, data.len() - off);
            specs[n] = TdSpec {
                addr: self.addr,
                ep: 0,
                pid: PID_OUT,
                // Data stage starts at DATA1 (USB 2.0 §8.5.3), alternating.
                toggle: (n - 1).is_multiple_of(2),
                len: chunk,
                buffer: self.data_phys() + off as u32,
            };
            off += chunk;
            n += 1;
        }
        specs[n] = TdSpec {
            addr: self.addr,
            ep: 0,
            pid: PID_IN,
            toggle: true, // status stage is always DATA1
            len: 0,
            buffer: self.data_phys(),
        };

        let mut attempt = 0u32;
        loop {
            match self.run_specs(&specs[..=n], false) {
                Ok(_) => return Ok(()),
                Err(why) => {
                    // A SETUP/data stall is the device refusing the request:
                    // retrying the same bytes cannot succeed.
                    // SAFETY: our TD ring, post-unlink, read-only scan.
                    let stalled = (0..=n)
                        .any(|i| unsafe { read_volatile(self.td_ptr(i)) }.status & TD_STALL != 0);
                    if stalled {
                        return Err("control write stalled");
                    }
                    attempt += 1;
                    if attempt >= CONTROL_WRITE_ATTEMPTS {
                        return Err(why);
                    }
                    serial_println!(
                        "usb: control write attempt {attempt} failed ({why}); retrying"
                    );
                }
            }
        }
    }

    /// The geyser mode switch (packet 47 §0(b); Linux `atp_geyser_init`,
    /// `appletouch.c:259-311`; the live capture's first two transfers):
    /// GET the 8-byte feature report 0x0300, force byte 0 to the vendor value,
    /// SET it back. `wIndex` is `ATP_GEYSER_MODE_REQUEST_INDEX = 0`, not the
    /// interface number.
    ///
    /// Runs on the trackpad pipe, through its own arena, **before any
    /// interrupt TD exists on that pipe** (the §1 wedge finding: a control
    /// transfer through the keyboard's arena left the keyboard enumerated but
    /// silent on the first hardware run).
    fn geyser_init(&mut self) -> Result<(), &'static str> {
        let mut mode = [0u8; 8];
        let got = self.control_in(
            &setup(0xA1, 0x01, GEYSER_MODE_VALUE, GEYSER_MODE_INDEX, 8),
            &mut mode,
        )?;
        if got != 8 {
            return Err("geyser mode read returned a short report");
        }
        // The capture writes the same eight bytes back with byte 0 = 0x04
        // (`04 05 00 00 00 00 00 00`); Linux sets `data[0]` unconditionally.
        mode[0] = GEYSER_MODE_VENDOR_VALUE;
        self.control_write(
            &setup(0x21, 0x09, GEYSER_MODE_VALUE, GEYSER_MODE_INDEX, 8),
            &mode,
        )
    }

    fn interrupt_spec(&self) -> TdSpec {
        TdSpec {
            addr: self.addr,
            ep: self.endpoint.address & 0x0F,
            pid: PID_IN,
            toggle: self.int_toggle,
            len: usize::from(self.endpoint.max_packet_size),
            buffer: self.data_phys(),
        }
    }

    /// Consume a completed interrupt TD after its QH has been unlinked.
    ///
    /// The report length is validated **by role** (packet 47 §8 F2): the
    /// keyboard must deliver exactly 8 bytes, a boot mouse 3 or 4, and the
    /// geyser trackpad exactly 64. A boot-role mismatch is an error (the pipe
    /// latches dead, as before); a geyser mismatch is *dropped with one
    /// diagnostic* and the pipe keeps running — a short raw report is a
    /// transport hiccup, not a reason to give up the pointer.
    fn finish_interrupt(&mut self, st: u32) -> Result<Option<Report>, &'static str> {
        if let Some(e) = td_error(st) {
            return Err(e);
        }
        let got = actual_len(st);
        match self.role {
            Role::Keyboard => {
                // HID 1.11 §7.1 fixes a boot keyboard report at 8 bytes.
                if got != usbwire::BOOT_REPORT_LEN {
                    return Err("interrupt transfer was not a boot report");
                }
                let mut report = [0u8; usbwire::BOOT_REPORT_LEN];
                // SAFETY: data staging inside the arena frame; `got == 8` ≤
                // DATA_BUF_LEN, and the inactive TD plus unlink order the DMA
                // writes before this read.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.arena.add(ARENA_DATA),
                        report.as_mut_ptr(),
                        got,
                    );
                }
                // Once per device: a record per report would put a disk write
                // behind every key and fill the log with one line.
                if self.last_report_len == 0 {
                    crate::logdisk::log(0xF5, b"usb: hid first report");
                }
                self.last_report_len = got;
                self.int_toggle = !self.int_toggle;
                Ok(Some(Report::Keyboard(report)))
            }
            Role::Pointer => {
                // A boot mouse report is 3 (buttons, X, Y) with an optional
                // wheel byte.
                let valid = (usbwire::BOOT_MOUSE_REPORT_LEN..=usbwire::BOOT_MOUSE_REPORT_LEN + 1)
                    .contains(&got);
                if !valid {
                    return Err("interrupt transfer was not a boot report");
                }
                let mut report = [0u8; usbwire::BOOT_MOUSE_REPORT_LEN + 1];
                // SAFETY: as above; `got <= 4` ≤ the buffer.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.arena.add(ARENA_DATA),
                        report.as_mut_ptr(),
                        got,
                    );
                }
                // Once per device: a record per report would put a disk write
                // behind every key and fill the log with one line.
                if self.last_report_len == 0 {
                    crate::logdisk::log(0xF5, b"usb: hid first report");
                }
                self.last_report_len = got;
                self.int_toggle = !self.int_toggle;
                Ok(Some(Report::Pointer(report)))
            }
            Role::Trackpad => {
                // A completed transfer consumes the endpoint's data toggle
                // whether or not the length is usable (USB 2.0 §8.6).
                self.int_toggle = !self.int_toggle;
                self.last_report_len = got;
                // Counted before the length check: a mismatched stream is
                // visible to `usbdebug` instead of looking like "no claim".
                // SAFETY: polled single-core record (no IRQ touches USB).
                unsafe {
                    TRACKPAD_STATS.reports = TRACKPAD_STATS.reports.saturating_add(1);
                    TRACKPAD_STATS.last_report_len = got as u16;
                }
                if got != usbwire::geyser::DATALEN {
                    // Dropped, never parsed; deliberately NOT written to the
                    // persistent log (the pad streams at ~200 Hz and this
                    // machine's disk is the bottleneck, D-37).
                    serial_println!(
                        "usb: trackpad report dropped ({got} bytes, expected {})",
                        usbwire::geyser::DATALEN
                    );
                    return Ok(None);
                }
                let mut report = [0u8; usbwire::geyser::DATALEN];
                // SAFETY: `got == DATALEN` and ARENA_DATA + 64 < 0x400; the
                // inactive TD plus unlink order the DMA writes before this
                // read (the `control_in` collection pattern).
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.arena.add(ARENA_DATA),
                        report.as_mut_ptr(),
                        got,
                    );
                }
                // No `0xF5` line here: at 200 Hz it would hammer the disk.
                Ok(Some(Report::Trackpad(report)))
            }
            Role::Consumer => {
                // As for the trackpad: the transfer used the toggle up.
                self.int_toggle = !self.int_toggle;
                self.last_report_len = got;
                let mut report = [0u8; CONSUMER_REPORT_MAX];
                if got > report.len() {
                    return Err("consumer report longer than a packet");
                }
                // SAFETY: `got <= 64`, the size of `report`, and ARENA_DATA + 64
                // is inside the arena frame; the inactive TD plus unlink order
                // the DMA writes before this read.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.arena.add(ARENA_DATA),
                        report.as_mut_ptr(),
                        got,
                    );
                }
                Ok(Some(Report::Consumer(report)))
            }
        }
    }

    /// Original inline interrupt wait, used by the boot proof, hardware
    /// diagnostics and every IF=0 call. If a shell-era asynchronous TD is
    /// still live, first retire that exact TD rather than overwriting
    /// device-owned memory. `NAK_FRAMES` therefore remains the ring-3
    /// bound whether or not the call path changed since the last poll.
    fn poll_interrupt_sync(&mut self) -> Result<Option<Report>, &'static str> {
        let outcome = if self.int_in_flight {
            let done = self.wait_td(1, true);
            self.unlink_specs();
            self.int_in_flight = false;
            done?
        } else {
            let spec = self.interrupt_spec();
            self.run_specs(core::slice::from_ref(&spec), true)?
        };
        // SAFETY: the chain is unlinked and the TD is no longer being
        // written by us; hardware may only have completed it by DMA.
        let st = unsafe { read_volatile(self.td_ptr(0)) }.status;
        self.last_status = st;
        match outcome {
            Done::Nak => Ok(None),
            Done::Complete => self.finish_interrupt(st),
        }
    }

    /// Arm the next nonblocking interrupt TD. Called before the first
    /// runtime poll and, crucially, immediately after each completed
    /// report is copied — not only after its scancodes drain. That leaves
    /// no multi-report window in which QEMU can overwrite an unseen report.
    fn arm_interrupt_async(&mut self) -> Result<(), &'static str> {
        let spec = self.interrupt_spec();
        self.schedule_specs(core::slice::from_ref(&spec), true)?;
        self.int_in_flight = true;
        self.int_nak_seen = false;
        self.int_frame = reg_read(self.io, FRNUM) & 0x7FF;
        self.int_deadline = crate::pit::ticks().saturating_add(TRANSFER_TICKS);
        self.int_stalled_frames = 0;
        self.int_stalled_frame = mmpolicy::STALLED_FRAME_NONE;
        Ok(())
    }

    /// Nonblocking runtime poll. The interrupt TD stays scheduled over an
    /// idle NAK, so each pass costs only volatile reads. The first NAK
    /// proves the schedule ran; before that, TRANSFER_TICKS (IF=1) or
    /// `STALLED_FRAME_LIMIT` distinct frames (IF=0, frozen PIT) is the
    /// cadence-independent liveness bound.
    /// Afterwards a frozen FRNUM fails the same way instead of accepting
    /// a stale NAK forever.
    ///
    /// This is used for **every** runtime poll, at IF=1 and IF=0: the
    /// synchronous wait spins ~40 ms per idle NAK, which is the D-49
    /// ring-3 CPU burn. Sync remains only for the boot proof and
    /// `poll_debug`, which call [`Self::poll_interrupt_sync`] directly.
    fn poll_interrupt_async(&mut self) -> Result<Option<Report>, &'static str> {
        if !self.int_in_flight {
            self.arm_interrupt_async()?;
        }

        let now = crate::pit::ticks();
        let frame = reg_read(self.io, FRNUM) & 0x7FF;
        // SAFETY: this TD remains device-owned while `int_in_flight` is
        // set; volatile read is the only CPU access to its DMA status.
        let st = unsafe { read_volatile(self.td_ptr(0)) }.status;
        self.last_status = st;

        if st & TD_ACTIVE == 0 {
            self.unlink_specs();
            self.int_in_flight = false;
            let report = self.finish_interrupt(st)?;
            // Re-arm before the report enters the pending queue. The
            // report owns a copy, so new DMA into ARENA_DATA cannot
            // clobber it while the decoder drains earlier scancodes.
            self.arm_interrupt_async()?;
            return Ok(report);
        }

        if !self.int_nak_seen {
            if st & TD_NAK != 0 {
                self.int_nak_seen = true;
                self.int_frame = frame;
                self.int_deadline = now.saturating_add(FRAME_TICKS);
                self.int_stalled_frames = 0;
                self.int_stalled_frame = mmpolicy::STALLED_FRAME_NONE;
                return Ok(None);
            }
            // The TD is active but neither complete nor NAKing: the
            // controller has not touched it. Count **distinct** frame values
            // so a burst of polls inside one 1 ms frame adds one step only
            // (layer-A F2); with IRQ0 armed the PIT deadline trips first.
            let (count, counted, stalled) = mmpolicy::stalled_frame_step(
                self.int_stalled_frames,
                self.int_stalled_frame,
                frame,
            );
            self.int_stalled_frames = count;
            self.int_stalled_frame = counted;
            if now >= self.int_deadline || stalled {
                self.unlink_specs();
                self.int_in_flight = false;
                return Err("transfer never completed (schedule not running?)");
            }
            return Ok(None); // armed; UHCI runs between polls
        }

        if frame != self.int_frame {
            self.int_frame = frame;
            self.int_deadline = now.saturating_add(FRAME_TICKS);
            self.int_stalled_frames = 0;
            self.int_stalled_frame = mmpolicy::STALLED_FRAME_NONE;
        } else if now >= self.int_deadline {
            // An idle NAKing device is normal; only the PIT deadline bounds
            // it. At ring-3 `IF=0` there is no wall clock, so the pipe stays
            // armed (input silence) instead of being latched dead by a
            // cadence-dependent poll count.
            self.unlink_specs();
            self.int_in_flight = false;
            return Err("frame counter not advancing (controller dead?)");
        }
        Ok(None) // ACTIVE|NAK: idle device, still scheduled
    }

    /// Runtime poll, always the nonblocking form (see
    /// [`Self::poll_interrupt_async`] for the if=0 rationale).
    fn poll_interrupt(&mut self) -> Result<Option<Report>, &'static str> {
        self.poll_interrupt_async()
    }

    /// Move a translated report into the pending byte queue (bounded:
    /// the newest bytes are dropped on overflow — never a partial
    /// transition, `usbwire` commits atomically).
    fn enqueue(&mut self, raw: &[u8; 8]) -> Result<(), &'static str> {
        let mut raw = *raw;
        for key in self.special.rewrite(&mut raw).into_iter().flatten() {
            media_key(key);
        }
        let report = parse_boot_report(&raw).map_err(|_| "malformed boot report")?;
        let mut buf = [0u8; Translator::MAX_BYTES];
        let n = self
            .translator
            .translate(&report, &mut buf)
            .map_err(|_| "translation buffer too small")?;
        let space = PENDING_LEN - self.pending_len;
        let take = core::cmp::min(n, space);
        self.pending[self.pending_len..self.pending_len + take].copy_from_slice(&buf[..take]);
        self.pending_len += take;
        Ok(())
    }

    /// Translated bytes to give to the decoder. A keyboard that failed gives
    /// none; one that was unplugged still lets go of its keys.
    fn has_bytes(&self) -> bool {
        (!self.dead || self.gone) && self.pending_pos < self.pending_len
    }

    /// Count a failed [`Self::pump`]. The next one starts a new transfer, so a
    /// glitch costs one report; only a device that keeps failing is given up.
    /// One that was unplugged did not fail: the next look at its port, a few
    /// ticks away, takes it out of use ([`hotplug`]).
    fn note_failure(&mut self) {
        let status = reg_read(self.io, PORTSC1 + 2 * self.port);
        // All ones: the controller itself does not answer, which is a fault.
        if status != u16::MAX && device_left(status & PORT_CCS != 0, status & PORT_CSC != 0) {
            return;
        }
        self.failures += 1;
        self.dead = self.failures >= MAX_FAILURES;
    }

    /// One pump step: while keyboard bytes are pending, drain those first;
    /// otherwise poll one interrupt-IN transfer and dispatch by role —
    /// keyboard reports translate into set-1 scancodes, pointer reports
    /// decode into the shared mouse queue (F1.5b; the geyser trackpad's
    /// raw-sensor decode lands with the parser wiring, packet 47 increment 3).
    /// Errors propagate (the caller counts them for this pipe only).
    fn pump(&mut self) -> Result<(), &'static str> {
        if self.role == Role::Keyboard && self.pending_pos < self.pending_len {
            return Ok(());
        }
        if self.role == Role::Keyboard {
            self.pending_pos = 0;
            self.pending_len = 0;
        }
        let Some(report) = self.poll_interrupt()? else {
            if self.int_nak_seen {
                self.failures = 0;
            }
            return Ok(()); // NAK: idle device
        };
        self.handle(report)?;
        self.failures = 0;
        Ok(())
    }

    /// Dispatch one report by role; see [`Self::pump`].
    fn handle(&mut self, report: Report) -> Result<(), &'static str> {
        match report {
            Report::Keyboard(raw) => self.enqueue(&raw),
            Report::Pointer(raw) => {
                let len = self.last_report_len.min(raw.len());
                let report =
                    parse_boot_mouse(&raw[..len]).map_err(|_| "malformed boot mouse report")?;
                self.inject_pointer(MouseEvent {
                    dx: i16::from(report.dx),
                    dy: i16::from(report.dy),
                    buttons: MouseButtons::from_bits(report.buttons),
                    // A boot report carries no overflow flag; the decoder
                    // never invents one.
                    overflow: false,
                })
            }
            // The geyser trackpad: the parser turns the raw sensor frame into
            // relative deltas and feeds the same shared queue. No runtime
            // clamp — the parser's own bounds are the bound.
            Report::Trackpad(raw) => match self.geyser.report(&raw) {
                Ok(Some(event)) => {
                    // SAFETY: polled single-core counter, read by `usbdebug`.
                    unsafe { TRACKPAD_STATS.events = TRACKPAD_STATS.events.saturating_add(1) };
                    self.inject_pointer(MouseEvent {
                        dx: event.dx,
                        dy: event.dy,
                        buttons: if event.left {
                            MouseButtons::from_bits(MouseButtons::LEFT)
                        } else {
                            MouseButtons::empty()
                        },
                        overflow: false,
                    })
                }
                // A base update, a still finger, or no button change: the
                // report was consumed, nothing to inject.
                Ok(None) => Ok(()),
                Err(_) => Err("malformed geyser report"),
            },
            // `Consumer::pump` reads that pipe; it never comes here.
            Report::Consumer(_) => Err("consumer report on another pipe"),
        }
    }

    /// Push one decoded pointer event into the shared queue and report a
    /// refusal. One diagnostic site for every pointer role: on a USB-only
    /// machine this is the pointer's only channel, so the loss must be
    /// observable (layer-A F3), never silent.
    fn inject_pointer(&mut self, event: MouseEvent) -> Result<(), &'static str> {
        let accepted = crate::mouse::inject_event(event);
        if !accepted {
            serial_println!("usb: pointer report dropped (mouse queue full)");
        }
        Ok(())
    }
}

impl Consumer {
    /// Poll once and carry out the keys that went down. It does not wait for
    /// the device.
    fn pump(&mut self) -> Result<(), &'static str> {
        let Some(report) = self.pipe.poll_interrupt()? else {
            if self.pipe.int_nak_seen {
                self.pipe.failures = 0;
            }
            return Ok(()); // no key changed
        };
        let Report::Consumer(raw) = report else {
            return Err("another report on the consumer pipe");
        };
        let length = self.pipe.last_report_len.min(raw.len());
        let keys = self
            .keys
            .decode(&raw[..length])
            .map_err(|_| "malformed consumer report")?;
        for key in keys.into_iter().flatten() {
            consumer_key(key);
        }
        self.pipe.failures = 0;
        Ok(())
    }
}

/// Runtime counters for the trackpad claim, read by the remote `usbdebug`
/// command. The hardware gate (packet 47 §3) must be able to tell "the
/// composite was never claimed" from "claimed, but the parser produced no
/// motion" without a serial console.
#[derive(Clone, Copy)]
struct TrackpadStats {
    claimed: bool,
    init_ok: bool,
    reports: u32,
    events: u32,
    last_report_len: u16,
}

static mut TRACKPAD_STATS: TrackpadStats = TrackpadStats {
    claimed: false,
    init_ok: false,
    reports: 0,
    events: 0,
    last_report_len: 0,
};

/// `(claimed, init_ok, reports, events, last_report_len)` for `usbdebug`.
pub fn trackpad_debug() -> (bool, bool, u32, u32, u16) {
    // SAFETY: written once at claim time and from the polled pump only
    // (single core, no IRQ handler touches USB — USBINTR stays 0).
    unsafe {
        let stats = TRACKPAD_STATS;
        (
            stats.claimed,
            stats.init_ok,
            stats.reports,
            stats.events,
            stats.last_report_len,
        )
    }
}

/// Last enumeration failure (hardware bring-up diagnostics): the
/// reason string plus how many UHCI controllers were tried. Read by
/// the ssh `usbdebug` command on machines with no serial port.
static mut LAST_ERROR: Option<&'static str> = None;
static mut UHCI_COUNT: u32 = 0;
/// The enumerated keyboard's identity (vid/pid/interface/endpoint) —
/// proves which device and which interrupt endpoint the poll uses.
static mut KBD_VID: u16 = 0;
static mut KBD_PID: u16 = 0;
static mut KBD_IFACE: u8 = 0;
static mut KBD_EP: u8 = 0;
static mut KBD_BINTERVAL: u8 = 0;
static mut KBD_MAXPKT: u16 = 0;
static mut KBD_MAXPKT0: u8 = 0;
static mut KBD_LOWSPEED: bool = false;
static mut KBD_ADDR: u8 = 0;

/// Remember the keyboard in use. `bus`: its address, endpoint 0's packet size
/// and whether it is a low-speed device.
fn note_keyboard(vid: u16, pid: u16, boot: &BootKeyboard, bus: (u8, u8, bool)) {
    // SAFETY: single core; only the boot path and then the one consumer of
    // `KBD` come here, and the readers copy the values out.
    unsafe {
        KBD_VID = vid;
        KBD_PID = pid;
        KBD_IFACE = boot.interface_number;
        KBD_EP = boot.endpoint.address;
        KBD_BINTERVAL = boot.endpoint.interval;
        KBD_MAXPKT = boot.endpoint.max_packet_size;
        (KBD_ADDR, KBD_MAXPKT0, KBD_LOWSPEED) = bus;
    }
}

/// `(max_packet_size, maxpkt0, low_speed, addr)` of the enumerated
/// keyboard, for the hardware diagnostic.
pub fn poll_params() -> (u16, u8, bool, u8) {
    // SAFETY: single core; written by `note_keyboard` only, by the consumer of `KBD`.
    unsafe { (KBD_MAXPKT, KBD_MAXPKT0, KBD_LOWSPEED, KBD_ADDR) }
}

/// `(vid, pid, interface_number, endpoint_address)` of the enumerated
/// keyboard, all zero when none was found.
pub fn keyboard_identity() -> (u16, u16, u8, u8, u8) {
    // SAFETY: single core; written by `note_keyboard` only, by the consumer of `KBD`.
    unsafe { (KBD_VID, KBD_PID, KBD_IFACE, KBD_EP, KBD_BINTERVAL) }
}
/// Raw PORTSC per probed port (max 8) plus the outcome:
/// 0 = nothing connected, 1 = not a boot keyboard, 2 = broken,
/// 3 = found, 4 = did not enable after reset. The values that tell a
/// serial-less machine why its keyboard never appears.
static mut PORT_SC: [u16; 8] = [0; 8];
static mut PORT_OUTCOME: [u8; 8] = [0; 8];
static mut PORT_N: usize = 0;

fn record_port(sc: u16, outcome: u8) {
    // SAFETY: boot-path record, single core, bounded by the array.
    unsafe {
        if PORT_N < 8 {
            PORT_SC[PORT_N] = sc;
            PORT_OUTCOME[PORT_N] = outcome;
            PORT_N += 1;
        }
    }
}

/// `(raw_status, outcome)` per probed port, for `usbdebug`.
pub fn port_debug() -> ([u16; 8], [u8; 8]) {
    // SAFETY: written once by `init` during boot, read-only afterwards.
    unsafe { (PORT_SC, PORT_OUTCOME) }
}

/// `(controllers_tried, keyboard_available, last_error)`.
pub fn debug_info() -> (u32, bool, Option<&'static str>) {
    // SAFETY: written once by `init` during boot, read-only afterwards.
    (
        unsafe { UHCI_COUNT },
        AVAILABLE.load(Ordering::Relaxed),
        unsafe { LAST_ERROR },
    )
}

/// Entry point (called from `kernel_main` right after `PCI_OK`).
///
/// - **No UHCI in the scan** → returns silently, printing nothing:
///   the QEMU default (before xtask added `-usb -device usb-kbd`) and
///   the smoke's marker chain stay untouched.
/// - **UHCI present** → full bring-up; a broken controller, or a UHCI
///   with no boot keyboard anywhere, is `FATAL: usb: …` + `halt()`
///   (present-but-broken fails closed, `e1000` discipline).
/// - **Success** → `USB_KBD_OK`, machine-checked by `cargo xtask smoke`
///   between `PCI_OK` and `E1000_OK`.
pub fn init(scan: &Scan) {
    let mut found_uhci = false;
    let mut in_use = false;
    let mut controllers = Vec::new();
    for dev in scan.devices.iter().flatten() {
        if dev.class != UHCI_CLASS || dev.subclass != UHCI_SUBCLASS || dev.prog_if != UHCI_PROG_IF {
            continue;
        }
        found_uhci = true;
        if in_use {
            // The boot has its keyboard or pointer and does not wait for the
            // other controllers' devices: they are looked at once it is over.
            match prepare(dev) {
                Ok(controller) => controllers.push(controller),
                Err(why) => serial_println!("usb: {} is not watched: {why}", dev.location),
            }
            continue;
        }
        // SAFETY: boot-path counter, single core.
        unsafe { UHCI_COUNT += 1 };
        serial_println!(
            "usb: UHCI at {} ({:04x}:{:04x})",
            dev.location,
            dev.vendor_id,
            dev.device_id
        );
        match bring_up(dev) {
            Ok((found, controller)) => {
                controllers.push(controller);
                if let Some(mut kbd) = found.keyboard {
                    // Boot-phase proof that the *interrupt* schedule runs
                    // too: QEMU's usb-kbd NAKs an idle endpoint (dev-hid.c
                    // `USB_RET_NAK`), which sets the TD's NAK bit — a live
                    // schedule, no key needed. A timeout or error here is
                    // present-but-broken: fail closed before the marker.
                    match kbd.poll_interrupt_sync() {
                        Ok(None) => {
                            serial_println!("usb: interrupt-IN NAKs at idle (schedule live)")
                        }
                        Ok(Some(Report::Keyboard(raw))) => {
                            // A key was already down at boot: translate it
                            // into the queue (the same path the shell drains).
                            if let Err(why) = kbd.enqueue(&raw) {
                                fatal(why);
                            }
                            serial_println!("usb: interrupt-IN delivered a boot report at idle");
                        }
                        Ok(Some(_)) => {
                            serial_println!("usb: keyboard pipe delivered a non-keyboard report");
                        }
                        Err(why) => fatal(why),
                    }
                    // SAFETY: single-threaded boot path; `AVAILABLE` gates
                    // every later access.
                    unsafe { *core::ptr::addr_of_mut!(KBD) = Some(kbd) };
                    AVAILABLE.store(true, Ordering::Relaxed);
                    serial_println!("USB_KBD_OK"); // machine-checked by `cargo xtask smoke`
                    in_use = true;
                }
                if let Some(mut pointer) = found.pointer {
                    // Prove the pointer pipe's schedule is live the same
                    // way (an idle HID endpoint NAKs). A pointer probe
                    // failure is soft: the cursor simply stays inert.
                    match pointer.poll_interrupt_sync() {
                        Ok(None) => {
                            serial_println!(
                                "usb: pointer interrupt-IN NAKs at idle (schedule live)"
                            )
                        }
                        Ok(Some(_)) => {
                            serial_println!("usb: pointer delivered a report at idle")
                        }
                        Err(why) => {
                            serial_println!("usb: pointer pipe failed its boot poll ({why})");
                            unsafe { LAST_ERROR = Some(why) };
                        }
                    }
                    // SAFETY: as `KBD` above — single-threaded boot path,
                    // polled only (USBINTR = 0).
                    unsafe { *core::ptr::addr_of_mut!(POINTER) = Some(pointer) };
                    POINTER_AVAILABLE.store(true, Ordering::Relaxed);
                    serial_println!("USB_MOUSE_OK");
                    in_use = true;
                }
                // Last, when the keyboard has proved to work and is in use:
                // whatever this device answers now, the boot goes on.
                if let Some(offer) = found.consumer
                    && let Some(controller) = controllers.last_mut()
                {
                    let consumer = claim_consumer(&mut controller.pipes, &offer);
                    // SAFETY: as `KBD` above — single-threaded boot path.
                    unsafe { *core::ptr::addr_of_mut!(CONSUMER) = consumer };
                }
                // Healthy controller, no HID device: try the next UHCI.
            }
            Err(why) => {
                // A controller/transfer failure must not strand the
                // machine: without a serial port the only way out is
                // the power button, so USB problems degrade to a
                // warning (the keyboard simply stays unavailable).
                // SAFETY: boot-path record, single core.
                unsafe { LAST_ERROR = Some(why) };
                serial_println!("usb: enumeration failed (continuing without a keyboard): {why}");
            }
        }
    }
    hotplug::watch(controllers);
    if found_uhci && !in_use {
        // Not fatal: a machine without a usable HID keyboard (e.g. the
        // MacBook during bring-up) must still reach the network/sshd.
        // The QEMU smoke's USB_KBD_OK still only appears when a
        // keyboard really enumerated.
        serial_println!("usb: no HID boot keyboard enumerated (continuing)");
    }
    // No UHCI at all: silent no-op (documented in the module header).
}

/// Poll one step of the USB HID pointer (F1.5b). Called from the ring-3
/// event pump *before* consuming the shared mouse queue, so a USB report
/// is queued before the pump drains it. A pipe that keeps failing is latched
/// dead with one line and leaves the keyboard untouched.
pub fn poll_pointer() {
    if !POINTER_AVAILABLE.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: one consumer at a time (see `KBD`), stored before `POINTER_AVAILABLE`
    // was set; `addr_of_mut!` avoids a direct reference to the `static mut`.
    let pointer = unsafe { (*core::ptr::addr_of_mut!(POINTER)).as_mut() };
    let Some(pointer) = pointer else {
        return;
    };
    if pointer.dead {
        return;
    }
    if let Err(why) = pointer.pump() {
        pointer.note_failure();
        if pointer.dead {
            serial_println!("usb: pointer disabled ({why})");
            crate::logdisk::log(0xF6, format!("usb: ptr dead: {why}").as_bytes());
        }
    }
}

/// Did `init` enumerate a USB HID pointer? The boot says when there is
/// none.
pub fn pointer_available() -> bool {
    POINTER_AVAILABLE.load(Ordering::Relaxed)
}

/// Are there translated bytes that [`next_scancode`] has not given yet?
pub fn bytes_waiting() -> bool {
    // SAFETY: as `poll`; read-only.
    AVAILABLE.load(Ordering::Relaxed)
        && unsafe { (*core::ptr::addr_of!(KBD)).as_ref() }.is_some_and(|kbd| kbd.has_bytes())
}

/// Pump one step of the USB keyboard (poll one interrupt-IN transfer
/// when the queue is empty). Called from `keyboard::poll_decoded`
/// *alongside* the i8042 path (module header: QEMU's dispatch is
/// unicast, so a keystroke arrives via exactly one of the two wires).
/// Repeated failures print one line and latch the keyboard off —
/// the boot already proved the path; a hot glitch must not `halt()`
/// the shell.
pub fn poll() {
    hotplug::step();
    if !AVAILABLE.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: one consumer at a time (see `KBD`), stored before
    // `AVAILABLE` was set; `addr_of_mut!` avoids a direct reference to
    // the `static mut`.
    let kbd = unsafe { (*core::ptr::addr_of_mut!(KBD)).as_mut() };
    let Some(kbd) = kbd else {
        return;
    };
    if kbd.dead {
        return;
    }
    if let Err(why) = kbd.pump() {
        kbd.note_failure();
        if kbd.dead {
            serial_println!("usb: keyboard disabled ({why})");
            crate::logdisk::log(0xF4, format!("usb: kbd dead: {why}").as_bytes());
        }
    }
}

/// Pump one step of the keyboard's consumer control, next to [`poll`]. One that
/// keeps failing is given up with one line; the keyboard is another pipe and
/// goes on.
pub fn poll_consumer() {
    // SAFETY: one consumer at a time (see `KBD`); `addr_of_mut!` avoids a
    // direct reference to the `static mut`.
    let consumer = unsafe { (*core::ptr::addr_of_mut!(CONSUMER)).as_mut() };
    let Some(consumer) = consumer.filter(|consumer| !consumer.pipe.dead) else {
        return;
    };
    if let Err(why) = consumer.pump() {
        consumer.pipe.note_failure();
        if consumer.pipe.dead {
            serial_println!("usb: consumer control disabled ({why})");
        }
    }
}

/// One-shot hardware diagnostic: poll the keyboard's interrupt pipe
/// `iters` times and report `(available, dead, nak, complete, first_error,
/// first_scancode)`. Distinguishes the three hardware realities — no
/// device (not available), a dead pipe (error latched), and a live pipe
/// that only ever NAKs (no reports even on keypress) — from a working
/// one (reports complete). Bounded by `iters`, no allocation.
pub fn poll_debug(iters: u32) -> (bool, bool, u32, u32, Option<&'static str>, Option<u8>, u32) {
    if !AVAILABLE.load(Ordering::Relaxed) {
        return (false, true, 0, 0, None, None, 0);
    }
    // SAFETY: as `poll` — one consumer at a time (see `KBD`).
    let kbd = unsafe { (*core::ptr::addr_of_mut!(KBD)).as_mut() };
    let Some(kbd) = kbd.filter(|kbd| !kbd.gone) else {
        return (true, true, 0, 0, None, None, 0);
    };
    let mut nak = 0u32;
    let mut complete = 0u32;
    let mut first_error = None;
    let mut first_byte = None;
    let mut first_status = 0u32;
    for i in 0..iters {
        match kbd.poll_interrupt_sync() {
            Ok(_) if i == 0 => first_status = kbd.last_status,
            Ok(None) => {
                if i == 0 {
                    first_status = kbd.last_status;
                }
                nak += 1;
            }
            Ok(Some(report)) => {
                if i == 0 {
                    first_status = kbd.last_status;
                }
                complete += 1;
                if let Report::Keyboard(raw) = report {
                    let _ = kbd.enqueue(&raw);
                }
                if first_byte.is_none() {
                    first_byte = next_scancode();
                }
                break; // a report arrived: the pipe works, stop here
            }
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
                break;
            }
        }
    }
    (
        true,
        kbd.dead,
        nak,
        complete,
        first_error,
        first_byte,
        first_status,
    )
}

/// Is the keyboard's interrupt pipe unavailable or latched dead?
/// Interactive apps use this to bail out of their input loop instead of
/// spinning forever on a machine with no other input path.
pub fn is_dead() -> bool {
    if !AVAILABLE.load(Ordering::Relaxed) {
        return true;
    }
    // SAFETY: as `poll` — single consumer, read-only.
    unsafe { (*core::ptr::addr_of!(KBD)).as_ref().is_none_or(|k| k.dead) }
}

/// Carry out one special key. It works the same in the shell and under any
/// ring-3 program, because it never reaches either of them. It does need
/// something to be reading the keyboard, which is what polls the device.
///
/// Volume and mute are recognised but do nothing: there is no audio driver
/// yet (issue #33, phase E). Eject waits for the ATAPI command (phase C).
fn media_key(key: MediaKey) {
    match key {
        MediaKey::BrightnessDown => crate::display::change_brightness(false),
        MediaKey::BrightnessUp => crate::display::change_brightness(true),
        MediaKey::Eject | MediaKey::Mute | MediaKey::VolumeDown | MediaKey::VolumeUp => {}
    }
}

/// A key of the consumer control. None has an action yet, only a line: eject
/// waits for the ATAPI command (issue #33, phase C), and volume and mute for an
/// audio driver (phase E). Brightness from here is not tried on any keyboard;
/// the MacBook's comes through [`media_key`].
fn consumer_key(key: MediaKey) {
    match key {
        MediaKey::Eject => {
            serial_println!("usb: consumer eject (no ATAPI path yet, phase C)");
        }
        MediaKey::BrightnessDown
        | MediaKey::BrightnessUp
        | MediaKey::Mute
        | MediaKey::VolumeDown
        | MediaKey::VolumeUp => serial_println!("usb: consumer {key:?} (no action yet)"),
    }
}

/// Pop one translated set-1 scancode byte for `keyboard.rs`'s
/// decoder. `None` = nothing pending this iteration (same contract as
/// the PS/2 byte feed).
pub fn next_scancode() -> Option<u8> {
    if !AVAILABLE.load(Ordering::Relaxed) {
        return None;
    }
    // SAFETY: as `poll` — one consumer at a time (see `KBD`).
    let kbd = unsafe { (*core::ptr::addr_of_mut!(KBD)).as_mut() }?;
    if !kbd.has_bytes() {
        return None;
    }
    let byte = kbd.pending[kbd.pending_pos];
    kbd.pending_pos += 1;
    Some(byte)
}
