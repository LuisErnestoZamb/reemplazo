//! Atheros AR5418 Wi-Fi driver — **staged** F1 probe (Stage A: identity only).
//!
//! The MacBook2,1's Wi-Fi is an Atheros AR5418 a/bgn, PCI `168c:0024`
//! (class `0280`, system ID `106b:0087`). QEMU does not emulate this chip,
//! so this driver silently does nothing on CI — the 27-marker smoke chain
//! stays untouched.
//!
//! ## Why the probe is deliberately small (issue #27)
//!
//! Hardware A/B on the real MacBook2,1: the boot chain is clean with the ath
//! probe absent and **hangs** with it present — and it still hung after
//! `7d2e356` fixed the BAR decode order, which rules out the address
//! arithmetic and points at the reset/EEPROM sequence inside
//! `ath_wire::probe::probe`. So the boot probe is **Stage A**:
//! `wire::probe::probe_identity_only` — PCI identity from config space, the
//! BAR0 decode and window bounds below, and exactly **one** MMIO read of the
//! read-only `AR_SREV` register. It takes no delay object and writes no device
//! register, and this file has no `Delay` implementation left to misuse, so
//! nothing on this path can wait on the hardware.
//!
//! The reset → EEPROM → MAC → bands steps stay in the crate (`probe`) for the
//! F1-completion milestone (ar5418-wire #27). The crate currently keeps the
//! per-step entry points (`power_on_reset`, `wake_and_clear_power_save`, etc.)
//! **private** — incremental public entry points (e.g. `pub fn stage_reset`)
//! are a prerequisite tracked in ar5418-wire #27. They are *not* called from
//! boot.
//!
//! ## Integration pattern
//!
//! - **Silent on absent**: `init(scan)` returns `false` when no AR5418 is
//!   present (QEMU), matching the `ata::probe` pattern.
//! - **Stage A marker**: `ATH_ID_OK` is printed (and recorded to the logdisk
//!   with code `0xED`) only when the PCI identity matches `168c:0024`.
//! - **Fail-closed**: probe failures print `ath: …` but do not halt the boot —
//!   a misidentified card becomes one log line, never a hung boot.
//!
//! ## Platform traits implementation
//!
//! - **PciConfig**: `read_u16`/`read_u32`/`write_u16` over the PCI config mechanism.
//!   Config space is dword-granular, so both 16-bit helpers work on the dword
//!   **containing** `offset`: the read shifts the requested half down, the write
//!   read-modify-writes only that half (mechanism #1 has no byte enables).
//! - **Mmio**: `read32`/`write32` over `read_volatile`/`write_volatile` on the
//!   BAR0-mapped physical address. The 4 GiB identity map (`entry.S`) covers it.
//! - **No Delay.** Stage A performs no timed wait, so the kernel implements no
//!   `ath_wire::platform::Delay`. The former uncalibrated spin loop is gone;
//!   the EEPROM/reset stage gets a real calibrated delay when it is gated in.

use crate::pci::{Scan, read32, write32};
use ath_wire as wire;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use pci::{Location, mem_bar_address};
use wire::rx::IrqOutcome;

// ---------------------------------------------------------------------------
// PCI constants
// ---------------------------------------------------------------------------

const ATHEROS_VENDOR: u16 = 0x168C;
const AR5418_DEVICE: u16 = 0x0024;

/// PCI command register bits (PCI Local Bus Spec).
const CMD_BUS_MASTER: u16 = 1 << 2;

/// PCI config space offsets: BAR0 is a **64-bit memory BAR**, so `0x10` holds
/// address bits 31:4 *and* the type/flags in bits 3:0, while `0x14` holds bits
/// 63:32. `pci::mem_bar_address` takes them in exactly this order — `(low,
/// high)` — the same decode `display.rs` performs for the GMA950's BAR0.
const PCI_COMMAND: u8 = 0x04;
const PCI_BAR0_LOW: u8 = 0x10;
const PCI_BAR0_HIGH: u8 = 0x14;

/// 4 GiB identity map boundary (entry.S maps first 4 GiB).
const IDENTITY_MAP_BOUND: u64 = 1u64 << 32;

/// The F1 identity probe reads only `AR_SREV` (0x0020). The crate's full
/// probe touches registers up to `AR_PHY_RX_CHAINMASK` (0x99A4), so the
/// 64 KiB window (0x1_0000) bounds the whole probe surface with margin.
const REGISTER_WINDOW: u64 = 0x1_0000;

// ---------------------------------------------------------------------------
// Trait implementations for ath-wire
// ---------------------------------------------------------------------------

/// Kernel PCI config access implementing ath-wire's PciConfig trait.
struct PciConfig {
    loc: Location,
}

impl wire::platform::PciConfig for PciConfig {
    fn read_u16(&mut self, offset: u8) -> u16 {
        // Config access is dword-granular: read the dword *containing* the
        // offset and shift the requested half down (offset 0x06 is the high
        // half of the register at 0x04).
        let aligned = offset & !3;
        let shift = u32::from(offset & 2) * 8;
        (read32(self.loc, aligned) >> shift) as u16
    }

    fn read_u32(&mut self, offset: u8) -> u32 {
        read32(self.loc, offset)
    }

    fn write_u16(&mut self, offset: u8, value: u16) {
        // PCI mechanism #1 has no byte enables: read-modify-write the dword
        // that *contains* `offset`, replacing only its 16 bits. Writing the low
        // half unconditionally would make `write_u16(0x06, ..)` clobber 0x04.
        let aligned = offset & !3;
        let shift = u32::from(offset & 2) * 8;
        let mask = 0x0000_FFFFu32 << shift;
        // F1 performs no DMA: the command register's bus-master bit stays clear
        // until F2 allocates the RX rings, so an unquiesced device can never
        // master the bus on our behalf.
        let value = if aligned == PCI_COMMAND {
            value & !CMD_BUS_MASTER
        } else {
            value
        };
        let old = read32(self.loc, aligned);
        let new = (old & !mask) | (u32::from(value) << shift);
        write32(self.loc, aligned, new);
    }

    fn write_u32(&mut self, offset: u8, value: u32) {
        // PCI mechanism #1 has no byte enables: the crate's `pci::write_u16`
        // helper performs its own RMW and hands this method dword-ALIGNED
        // offsets only (ar5418-wire pci.rs:139 at rev 55a86a1), so a u32
        // write is one config-space dword store. The command-register dword
        // arrives through exactly that helper (the crate's RMW of the status
        // half at 0x06), so the same bus-master guard as `write_u16` applies
        // here: F1 performs no DMA, and the bit stays clear until F2.
        let aligned = offset & !3;
        let value = if aligned == PCI_COMMAND {
            value & !u32::from(CMD_BUS_MASTER)
        } else {
            value
        };
        write32(self.loc, aligned, value);
    }
}

/// Kernel MMIO access implementing ath-wire's Mmio trait.
struct Mmio {
    base: u64,
}

impl wire::platform::Mmio for Mmio {
    fn read32(&mut self, offset: u32) -> u32 {
        // Refuse anything outside the validated 64 KiB register window: the
        // base was proven to end below the 4 GiB identity-map boundary, so an
        // in-window offset can never dereference unmapped memory.
        if u64::from(offset) >= REGISTER_WINDOW {
            return u32::MAX; // outside the window → an unusable register value
        }
        // SAFETY: `base` was decoded from BAR0 and bounded by `init` (whole
        // window below 4 GiB), `offset < REGISTER_WINDOW`, and entry.S
        // identity-maps the first 4 GiB. Volatile: device registers.
        unsafe { read_volatile((self.base + u64::from(offset)) as *const u32) }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        if u64::from(offset) >= REGISTER_WINDOW {
            return; // never write outside the validated window
        }
        // SAFETY: as read32.
        unsafe { write_volatile((self.base + u64::from(offset)) as *mut u32, value) }
    }
}

// ---------------------------------------------------------------------------
// Glue driver
// ---------------------------------------------------------------------------

/// Probe the AR5418 and prove its PCI identity (Stage A of F1).
///
/// PCI identity → BAR0 decode → window bounds → **one** read-only `AR_SREV`
/// read. Prints `ath: identified …` and mints `ATH_ID_OK` (plus the `0xED`
/// logdisk record) only when the PCI identity matches `168c:0024`; silent on
/// missing device (QEMU).
///
/// Deliberately does **not** call `wire::probe::probe`: its reset and
/// bit-banged EEPROM steps are what hang real silicon (issue #27) and belong
/// to the separately gated F1-completion step. Returns `true` when the
/// identity was proven.
pub fn init(scan: &Scan) -> bool {
    let dev = match scan.find(ATHEROS_VENDOR, AR5418_DEVICE) {
        Some(d) => d,
        None => return false, // No AR5418 present → QEMU neutrality
    };

    serial_println!("ath: found at {}", dev.location);

    // --- Decode BAR0 *before* enabling anything ----------------------------
    // Memory decoding is only switched on by `probe_identity_only` (through
    // `enable_memory_space`), i.e. after this window is proven usable.
    // Enabling it first would leave a firmware-unassigned BAR (base 0)
    // decoding address 0 on a device we never validated — the real-hardware
    // failure this order rules out.
    //
    // BAR0 is 64-bit: `0x10` is the low dword (address 31:4, type/flags in
    // 3:0), `0x14` the high dword (address 63:32). `mem_bar_address` takes
    // them as (low, high) — display.rs decodes the GMA950's BAR0 the same way.
    let bar0_low = read32(dev.location, PCI_BAR0_LOW);
    let bar0_high = read32(dev.location, PCI_BAR0_HIGH);
    let Some(mmio_base) = mem_bar_address(bar0_low, bar0_high) else {
        let msg = alloc::format!(
            "ath: BAR0 is not a usable memory BAR (raw low={bar0_low:#010x} high={bar0_high:#010x})"
        );
        crate::logdisk::log(0xED, msg.as_bytes());
        return false;
    };

    // The whole register window — not just the base — must be inside the 4 GiB
    // identity map; a base near the boundary would fault on the first MMIO
    // read past it.
    if mmio_base >= IDENTITY_MAP_BOUND
        || mmio_base.saturating_add(REGISTER_WINDOW) > IDENTITY_MAP_BOUND
    {
        let msg =
            alloc::format!("ath: BAR0 at {mmio_base:#x} (+64 KiB) exceeds the 4 GiB identity map");
        crate::logdisk::log(0xED, msg.as_bytes());
        return false;
    }

    // Refuse the window if it overlaps any other memory BAR in the PCI scan.
    // Overlapping decode windows would corrupt both devices' MMIO.
    let this_start = mmio_base;
    let this_end = mmio_base.saturating_add(REGISTER_WINDOW);
    for other in scan.devices.iter().flatten() {
        if other.location == dev.location {
            continue;
        }
        // Check BAR0-BAR5 of the other device
        for bar_off in [0x10u8, 0x14, 0x18, 0x1C, 0x20, 0x24] {
            let other_low = read32(other.location, bar_off);
            // Only memory BARs (bit 0 = 0) with non-zero base
            if other_low & 1 == 0 && other_low != 0 {
                let other_high = if bar_off + 4 <= 0x24 {
                    read32(other.location, bar_off + 4)
                } else {
                    0
                };
                if let Some(other_base) = mem_bar_address(other_low, other_high) {
                    let other_size = 0x1_0000u64; // conservative: assume 64 KiB minimum
                    let other_end = other_base.saturating_add(other_size);
                    if this_start < other_end && other_base < this_end {
                        let msg = alloc::format!(
                            "ath: BAR0 window {this_start:#x}-{this_end:#x} overlaps {:04x}:{:04x} BAR at {other_base:#x}-{other_end:#x}",
                            other.vendor_id,
                            other.device_id
                        );
                        crate::logdisk::log(0xED, msg.as_bytes());
                        return false;
                    }
                }
            }
        }
    }

    // This line is recorded to the persistent log (code 0xED); the MacBook has
    // no serial port, so serial_println is only a mirror.
    let bar_log = alloc::format!(
        "ath: BAR0 low={bar0_low:#010x} high={bar0_high:#010x} base={mmio_base:#010x}"
    );
    crate::logdisk::log(0xED, bar_log.as_bytes());
    serial_println!("{}", bar_log);

    // --- Stage A: identity only --------------------------------------------
    // No delay object exists on this path: `probe_identity_only` takes
    // (pci, mmio) and performs the single `AR_SREV` read, so nothing below
    // this line can wait on — or write to — the hardware.
    let mut pci = PciConfig { loc: dev.location };
    let mut mmio = Mmio { base: mmio_base };

    match wire::probe::probe_identity_only(&mut pci, &mut mmio) {
        Ok(id) if id.is_target() && id.raw_srev != u32::MAX => {
            serial_println!(
                "ath: identified {} rev={} BAR0={mmio_base:#010x} srev={:#010x}",
                id.pci,
                id.pci.revision,
                id.raw_srev
            );
            // Stage A stops here: EEPROM/reset/MAC/bands are a later,
            // separately gated step (ar5418-wire #27 F1-completion).
            serial_println!("ath: Stage A only; EEPROM/reset/MAC not run (gated)");
            let line = alloc::format!("{id} bar0={mmio_base:#x}");
            let mut tag = [0u8; 112];
            let n = line.len().min(112);
            tag[..n].copy_from_slice(line.as_bytes());
            crate::logdisk::log(0xED, &tag[..n]);
            serial_println!("ATH_ID_OK");
            true
        }
        Ok(id) if id.is_target() => {
            // raw_srev == u32::MAX means BAR not decoding (all-ones read);
            // crate tolerates this by design but we don't mint the marker.
            let msg = alloc::format!(
                "ath: identity matched but raw_srev=0xFFFFFFFF (BAR not decoding), BAR0={mmio_base:#010x}"
            );
            crate::logdisk::log(0xED, msg.as_bytes());
            serial_println!("{}", msg);
            false
        }
        Ok(id) => {
            // `scan.find` already matched; a differing identity here means the
            // config space moved under us. No marker.
            let msg = alloc::format!("ath: identity mismatch after scan match ({})", id.pci);
            crate::logdisk::log(0xED, msg.as_bytes());
            serial_println!("{}", msg);
            false
        }
        Err(e) => {
            // Fail-closed: log the error but don't halt.
            let msg = alloc::format!("ath: identity probe failed: {e}");
            crate::logdisk::log(0xED, msg.as_bytes());
            serial_println!("{}", msg);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Shared-IRQ consumer — ar5418-wire #10, kernel half
// ---------------------------------------------------------------------------
//
// The AR5418's IRQ line is shared with the rest of the chipset, so the
// kernel-side ISR (wired up when the F2 RX ring lands, ar5418-wire #27)
// calls `RxRing::handle_interrupt` and hands the result to
// [`consume_irq_result`] — the crate composes the register-level logic
// (`#![forbid(unsafe_code)]`), the kernel owns the dispatch decision
// (ar5418-wire rx.rs:819-820 at rev 55a86a1). The contract per outcome:
//
// - `Fatal { cause }`: the crate has ALREADY silenced the line
//   (`kill_interrupts`) and acked the latched causes (`ack_sync`,
//   ar9002_mac.c:204-205 — rx.rs:864-867). The kernel's duty is the reset
//   decision: "The caller must reset the chip — deciding to reset stays
//   with the kernel, which owns the chip" (rx.rs:253-255). The crate's
//   reset sequence is what hangs real silicon (issue #27) and stays behind
//   the F1-completion gate, so the fail-closed action available today is to
//   mark the device DEAD: the cause can neither re-assert the line (enables
//   killed) nor reach a second empty `Handled` (rx.rs:246-249), and nothing
//   downstream touches the device again. The chip reset hooks into the
//   F1-completion gate when it lands.
// - `SyncAcked { cause }`: the crate acked the non-fatal DEFAULT causes
//   WITHOUT killing the enables (rx.rs:869-883, ar9002_mac.c:199-205) —
//   killing here would brick a working device until an external reset.
//   The kernel counts the pass and reports the bits; the line stays armed.
// - `Error::RxInterruptNotEnabled`: the ISR was dispatched on a
//   polling-configured ring — a kernel misconfiguration. The crate refused
//   before touching any register (rx.rs:831-833), so the kernel must not
//   ack either (acking a polling-owned line would double-deliver frames
//   the poll loop also owns — exactly what the error prevents). Clean bail.
//
// Log volume: `Fatal` is terminal (one logdisk write — the cause cannot
// re-assert after kill+ack); the recurring paths (`SyncAcked`, refusals)
// print on the serial console and bump counters only, because logdisk is
// synchronous ATA I/O and the refusals in particular can re-fire
// unboundedly while nothing was acked (bounded to the first
// [`REFUSED_LOG_CAP`]).

/// Bounded console-log budget for refused ISR results: the first N, then
/// the counter alone (the crate did not ack a refused dispatch, so a broken
/// dispatcher would re-fire the line unboundedly).
const REFUSED_LOG_CAP: u32 = 8;

/// The kernel's decision for one `RxRing::handle_interrupt` result.
///
/// Every variant of `IrqOutcome` and the two kernel-relevant error shapes
/// are matched explicitly — no catch-all, so a new crate outcome fails the
/// build here instead of being silently swallowed.
#[allow(dead_code)] // consumed by the shared-IRQ dispatcher when the F2 ring lands (ar5418-wire #10/#27)
pub(crate) enum AthIrqAction {
    /// The pending causes are not this chip's (or the spurious all-ones
    /// read): report the line unhandled to the IRQ dispatcher. Nothing was
    /// acked and the ring was untouched (ar5418-wire rx.rs:777-779).
    NotOurs,
    /// RX work was serviced within the ISR budget. `more_pending` hands the
    /// leftovers to the kernel's bounded poll fallback
    /// (ar5418-wire rx.rs:210-211) — never a second in-IRQ drain
    /// (`MAX_ISR_DESCRIPTORS`, rx.rs:191-197, bounds the handler's time).
    Handled { more_pending: bool },
    /// Non-fatal sync causes were acked by the crate without a kill
    /// (ar9002_mac.c:199-205 semantics); the line stays armed. Counted and
    /// reported; no dead marking.
    SyncAcked { cause: u32 },
    /// A fatal sync cause: the crate killed the enables and acked
    /// (rx.rs:864-867); the kernel marked the device dead and reported the
    /// cause. The chip reset is the F1-completion gate's business
    /// (ar5418-wire #27) — until it lands, dead is the fail-closed state.
    Fatal { cause: u32 },
    /// The crate refused the dispatch or the drain failed after the ack:
    /// the kernel takes no register action, logs (bounded) and counts.
    Refused,
}

/// Latched once a fatal sync cause marked the device dead. Ring bring-up
/// (F2) and any later ath register access must check this and refuse to
/// touch a dead device.
static DEVICE_DEAD: AtomicBool = AtomicBool::new(false);

/// `SyncAcked` passes: non-fatal sync causes acked without a kill.
static SYNC_ACKED_PASSES: AtomicU32 = AtomicU32::new(0);

/// Refused ISR results (`RxInterruptNotEnabled`, `RxNotStarted`, drain
/// errors after the ack).
static REFUSED_RESULTS: AtomicU32 = AtomicU32::new(0);

/// True once a fatal sync cause marked the device dead. Fail-closed gate
/// for every later ath register access.
#[allow(dead_code)] // read by the F2 ring bring-up when it lands (ar5418-wire #27)
pub(crate) fn device_dead() -> bool {
    DEVICE_DEAD.load(Ordering::Relaxed)
}

/// `(sync-acked passes, refused results)` — the ISR-path counters for
/// diagnostics, mirroring the D-53 driver-boundary counter pattern.
#[allow(dead_code)] // read by the future ath diagnostics line (F2, ar5418-wire #27)
pub(crate) fn irq_passes() -> (u32, u32) {
    (
        SYNC_ACKED_PASSES.load(Ordering::Relaxed),
        REFUSED_RESULTS.load(Ordering::Relaxed),
    )
}

/// `(sync-cause mask, name)` table for the console report.
const FATAL_SYNC_BITS: &[(u32, &str)] = &[
    (wire::regs::AR_INTR_SYNC_HOST1_FATAL, "host1-fatal"),
    (wire::regs::AR_INTR_SYNC_HOST1_PERR, "host1-perr"),
    (
        wire::regs::AR_INTR_SYNC_RADM_CPL_TIMEOUT,
        "radm-cpl-timeout",
    ),
];

const NONFATAL_SYNC_BITS: &[(u32, &str)] = &[
    (wire::regs::AR_INTR_SYNC_LOCAL_TIMEOUT, "local-timeout"),
    (
        wire::regs::AR_INTR_SYNC_MAC_SLEEP_ACCESS,
        "mac-sleep-access",
    ),
    (wire::regs::AR_INTR_SYNC_RADM_CPL_EP, "radm-cpl-ep"),
    (
        wire::regs::AR_INTR_SYNC_RADM_CPL_DLLP_ABORT,
        "radm-cpl-dllp-abort",
    ),
    (
        wire::regs::AR_INTR_SYNC_RADM_CPL_TLP_ABORT,
        "radm-cpl-tlp-abort",
    ),
    (
        wire::regs::AR_INTR_SYNC_RADM_CPL_ECRC_ERR,
        "radm-cpl-ecrc-err",
    ),
];

/// Name the latched bits of `cause` from `(mask, name)` table `bits`
/// (`"none"` when nothing latched matches the table).
fn cause_names(cause: u32, bits: &[(u32, &str)]) -> alloc::string::String {
    let mut names = alloc::string::String::new();
    for &(mask, name) in bits {
        if cause & mask == mask {
            if !names.is_empty() {
                names.push('|');
            }
            names.push_str(name);
        }
    }
    if names.is_empty() {
        names.push_str("none");
    }
    names
}

/// Consume one `RxRing::handle_interrupt` result: report it, take the
/// kernel-side action the crate's contract requires (see the section
/// comment above) and hand the dispatcher the decision. No register access
/// happens here — the crate performed every ack/kill the outcome implies
/// before returning.
#[allow(dead_code)] // consumed by the shared-IRQ dispatcher when the F2 ring lands (ar5418-wire #10/#27)
pub(crate) fn consume_irq_result(result: Result<IrqOutcome, wire::error::Error>) -> AthIrqAction {
    match result {
        Ok(outcome) => match outcome {
            IrqOutcome::NotOurs => AthIrqAction::NotOurs,
            IrqOutcome::Handled(drain) => AthIrqAction::Handled {
                more_pending: drain.more_pending,
            },
            IrqOutcome::SyncAcked { cause } => {
                // The crate acked the non-fatal causes WITHOUT killing the
                // enables (ar5418-wire rx.rs:869-883, ar9002_mac.c:199-205):
                // killing here would brick a working device until an
                // external reset. Count the pass and report the acked bits
                // (upstream only logs a local timeout, ar9002_mac.c:199-202).
                // The line stays armed — no dead marking, no AR_ISR write
                // (no async MAC_IRQ was pending alongside).
                let passes = SYNC_ACKED_PASSES.fetch_add(1, Ordering::Relaxed);
                let names = cause_names(cause, NONFATAL_SYNC_BITS);
                serial_println!(
                    "ath: sync cause acked, line stays armed: {names} ({cause:#010x}) pass #{passes}"
                );
                AthIrqAction::SyncAcked { cause }
            }
            IrqOutcome::Fatal { cause } => {
                // The crate already killed the enables and acked the latched
                // causes BEFORE returning (ar5418-wire rx.rs:864-867) — the
                // kernel must not re-kill or re-ack. The caller's duty is the
                // reset decision (rx.rs:253-255); the crate's reset sequence
                // hangs real silicon (issue #27) and stays behind the
                // F1-completion gate, so the fail-closed action today is to
                // mark the device dead and report the cause loudly.
                DEVICE_DEAD.store(true, Ordering::Relaxed);
                let names = cause_names(cause, FATAL_SYNC_BITS);
                serial_println!("ath: FATAL sync cause {names} ({cause:#010x})");
                serial_println!(
                    "ath: device marked dead; ath-wire killed the enables and acked the causes (rx.rs:864-867); chip reset stays behind the F1-completion gate (ar5418-wire #27)"
                );
                let line = alloc::format!(
                    "ath: FATAL sync cause {names} ({cause:#010x}); device marked dead; reset deferred (ar5418-wire #27)"
                );
                crate::logdisk::log(0xED, line.as_bytes());
                AthIrqAction::Fatal { cause }
            }
        },
        Err(wire::error::Error::RxInterruptNotEnabled) => {
            // The ISR was dispatched on a ring configured for polling — a
            // kernel misconfiguration (ar5418-wire error.rs:66-70,
            // rx.rs:765-771). The crate refused BEFORE touching any register
            // (rx.rs:831-833): nothing was acked, so the kernel must not ack
            // either — acking a polling-owned line would double-deliver
            // frames the poll loop also owns, exactly what this error
            // prevents. Clean bail (no panic, no halt), logged for the
            // first REFUSED_LOG_CAP dispatches only.
            let n = REFUSED_RESULTS.fetch_add(1, Ordering::Relaxed);
            if n < REFUSED_LOG_CAP {
                serial_println!(
                    "ath: ISR dispatched on a polling-configured ring (RxInterruptNotEnabled); refusing, count {n}"
                );
            }
            AthIrqAction::Refused
        }
        Err(other) => {
            // Every other error keeps the kernel out of the register file:
            // RxNotStarted means `start` never programmed the interrupt
            // state (rx.rs:834-840); a drain error (e.g. DmaShortRead)
            // propagated AFTER the crate acked the serviced causes
            // (rx.rs:816-818), so retrying from the kernel cannot livelock
            // on the same cause. Log and count; the ring's own RxStats
            // carry the RX-side detail.
            let n = REFUSED_RESULTS.fetch_add(1, Ordering::Relaxed);
            if n < REFUSED_LOG_CAP {
                serial_println!("ath: ISR result refused: {other} (count {n})");
            }
            AthIrqAction::Refused
        }
    }
}
