//! Atheros AR5418 Wi-Fi driver — F1 probe (PCI identity → EEPROM/MAC).
//!
//! The MacBook2,1's Wi-Fi is an Atheros AR5418 a/bgn, PCI `168c:0024`
//! (class `0280`, system ID `106b:0087`). QEMU does not emulate this chip,
//! so this driver silently does nothing on CI — the 27-marker smoke chain
//! stays untouched.
//!
//! ## Integration pattern
//!
//! - **Silent on absent**: `init(scan)` returns `false` when no AR5418 is
//!   present (QEMU), matching the `ata::probe` pattern.
//! - **F1 marker**: success prints a full `DeviceInfo` line via `serial_println!`
//!   and records it to the logdisk (`logdisk::log` with code `0xED`).
//! - **Fail-closed**: probe failures print `ath: probe failed: {err}` but do not
//!   halt the boot — a wedged controller becomes one log line, never a hung boot.
//!
//! ## Platform traits implementation
//!
//! - **PciConfig**: `read_u16`/`read_u32`/`write_u16` over the PCI config mechanism.
//!   Config space is dword-granular, so both 16-bit helpers work on the dword
//!   **containing** `offset`: the read shifts the requested half down, the write
//!   read-modify-writes only that half (mechanism #1 has no byte enables).
//! - **Mmio**: `read32`/`write32` over `read_volatile`/`write_volatile` on the
//!   BAR0-mapped physical address. The 4 GiB identity map (`entry.S`) covers it.
//! - **Delay**: uses a simple spin loop calibrated against the PIT's 100 Hz tick.
//!   The probe's bounded loops use timeouts, so imprecise delays are acceptable.

use crate::pci::{Scan, read32, write32};
use ath_wire as wire;
use core::ptr::{read_volatile, write_volatile};
use pci::{Location, mem_bar_address};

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

/// Every register the F1 probe touches lies below 0x10000 (`AR_PHY_CHIP_ID`,
/// 0x9818, is the highest), so the *whole* window — not just the base — has to
/// sit inside the identity map.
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

/// Kernel delay implementation.
///
/// The ath-wire probe expects microsecond-resolution delays for the RTC reset
/// settle time and EEPROM access polling. This is a plain `spin_loop` busy
/// wait — deliberately *uncalibrated*: the probe's waits are all bounded by
/// their own microsecond budgets (iterations per delay are capped), so a
/// slower or faster host only changes how conservative each budget is.
struct Delay;

impl wire::platform::Delay for Delay {
    fn delay_us(&mut self, micros: u32) {
        // Simple spin loop: for 10 us delays, we spin approximately
        // micros * 100 iterations. This is imprecise but bounded by
        // the timeout checks in the probe implementation.
        for _ in 0..micros.saturating_mul(100) {
            core::hint::spin_loop();
        }
    }
}

// ---------------------------------------------------------------------------
// Glue driver
// ---------------------------------------------------------------------------

/// Probe and initialize the AR5418 Wi-Fi device.
///
/// This implements the F1 milestone: PCI identity → SREV → power-on reset →
/// EEPROM read → MAC address validation → bands/channels. Prints a `DeviceInfo`
/// line on success and records it to logdisk; silent on missing device (QEMU).
/// Returns `true` on successful probe, `false` otherwise.
pub fn init(scan: &Scan) -> bool {
    let dev = match scan.find(ATHEROS_VENDOR, AR5418_DEVICE) {
        Some(d) => d,
        None => return false, // No AR5418 present → QEMU neutrality
    };

    serial_println!("ath: found at {}", dev.location);

    // --- Decode BAR0 *before* enabling anything ----------------------------
    // Memory decoding is only switched on by `wire::probe::probe` (through
    // `enable_memory_and_bus_master`), i.e. after this window is proven
    // usable. Enabling it first would leave a firmware-unassigned BAR (base 0)
    // decoding address 0 on a device we never validated — the real-hardware
    // failure this order rules out.
    //
    // BAR0 is 64-bit: `0x10` is the low dword (address 31:4, type/flags in
    // 3:0), `0x14` the high dword (address 63:32). `mem_bar_address` takes
    // them as (low, high) — display.rs decodes the GMA950's BAR0 the same way.
    let bar0_low = read32(dev.location, PCI_BAR0_LOW);
    let bar0_high = read32(dev.location, PCI_BAR0_HIGH);
    let Some(mmio_base) = mem_bar_address(bar0_low, bar0_high) else {
        serial_println!(
            "ath: BAR0 is not a usable memory BAR (raw low={bar0_low:#010x} high={bar0_high:#010x})"
        );
        return false;
    };

    // The whole register window — not just the base — must be inside the 4 GiB
    // identity map; a base near the boundary would fault on the first MMIO
    // read past it.
    if mmio_base >= IDENTITY_MAP_BOUND
        || mmio_base.saturating_add(REGISTER_WINDOW) > IDENTITY_MAP_BOUND
    {
        serial_println!("ath: BAR0 at {mmio_base:#x} (+64 KiB) exceeds the 4 GiB identity map");
        return false;
    }

    // The MacBook has no serial port: this line is the only record of what the
    // firmware assigned, and it lands in the persistent log.
    serial_println!("ath: BAR0 low={bar0_low:#010x} high={bar0_high:#010x} base={mmio_base:#010x}");

    // --- Run the F1 probe --------------------------------------------------
    let mut pci = PciConfig { loc: dev.location };
    let mut mmio = Mmio { base: mmio_base };
    let mut delay = Delay;

    let config = wire::probe::ProbeConfig::default();

    match wire::probe::probe(&mut pci, &mut mmio, &mut delay, &config) {
        Ok(info) => {
            // Success! Print full info and log it.
            serial_println!("ath: {}", info);
            let line = alloc::format!("{}", info);
            let mut tag = [0u8; 112];
            let n = line.len().min(112);
            tag[..n].copy_from_slice(line.as_bytes());
            crate::logdisk::log(0xED, &tag[..n]);
            true
        }
        Err(e) => {
            // Fail-closed: print error but don't halt.
            serial_println!("ath: probe failed: {e}");
            false
        }
    }
}
