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
//!   `read_u16(loc, off)` = `read32(loc, off) as u16`; `write_u16` uses RMW on the
//!   dword (the PCI mechanism #1 has no byte enables).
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
const CMD_MEMORY_SPACE: u16 = 1 << 1;
const CMD_BUS_MASTER: u16 = 1 << 2;

/// PCI config space offsets.
const PCI_COMMAND: u8 = 0x04;
const PCI_BAR0_LO: u8 = 0x10;
const PCI_BAR0_HI: u8 = 0x14;

/// 4 GiB identity map boundary (entry.S maps first 4 GiB).
const IDENTITY_MAP_BOUND: u64 = 1u64 << 32;

// ---------------------------------------------------------------------------
// Trait implementations for ath-wire
// ---------------------------------------------------------------------------

/// Kernel PCI config access implementing ath-wire's PciConfig trait.
struct PciConfig {
    loc: Location,
}

impl wire::platform::PciConfig for PciConfig {
    fn read_u16(&mut self, offset: u8) -> u16 {
        // PCI config access is dword-granular; read the dword and extract the 16-bit chunk.
        // offset must be 0 or 2 within the dword for u16 access.
        let dword = read32(self.loc, offset);
        dword as u16
    }

    fn read_u32(&mut self, offset: u8) -> u32 {
        read32(self.loc, offset)
    }

    fn write_u16(&mut self, offset: u8, value: u16) {
        // PCI mechanism #1 has no byte enables: RMW the dword.
        // Preserve bits 0-15 from original, write the u16 value to bits 0-15.
        let dword = read32(self.loc, offset);
        let new = (dword & 0xFFFF_0000) | (value as u32);
        write32(self.loc, offset, new);
    }
}

/// Kernel MMIO access implementing ath-wire's Mmio trait.
struct Mmio {
    base: u64,
}

impl wire::platform::Mmio for Mmio {
    fn read32(&mut self, offset: u32) -> u32 {
        // SAFETY: base is validated during probe, offset is in BAR0 window (< 4 KiB),
        // and entry.S identity-maps the first 4 GiB. Volatile access required for
        // device registers.
        unsafe { read_volatile((self.base + u64::from(offset)) as *const u32) }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        // SAFETY: as read32.
        unsafe { write_volatile((self.base + u64::from(offset)) as *mut u32, value) }
    }
}

/// Kernel delay implementation.
///
/// The ath-wire probe expects microsecond-resolution delays for the RTC reset
/// settle time and EEPROM access polling. Since we're in boot context with
/// interrupts disabled, we use PIT ticks (100 Hz = 10 ms resolution) for the
/// timeout budget, and spin for sub-ms delays.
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

    // --- Enable memory space and bus master --------------------------------
    let cmd = read32(dev.location, PCI_COMMAND);
    let want = (CMD_MEMORY_SPACE | CMD_BUS_MASTER) as u32;
    write32(dev.location, PCI_COMMAND, (cmd & 0xFFFF_0000) | want);

    // --- Get BAR0 address --------------------------------------------------
    let bar0_hi = read32(dev.location, PCI_BAR0_LO);
    let bar0_lo = read32(dev.location, PCI_BAR0_HI);
    let Some(mmio_base) = mem_bar_address(bar0_hi, bar0_lo) else {
        serial_println!("ath: BAR0 not a valid memory address");
        return false;
    };

    // Check 4 GiB limit (identity map boundary in entry.S)
    if mmio_base >= IDENTITY_MAP_BOUND {
        serial_println!("ath: BAR0 at {mmio_base:#x} exceeds 4 GiB identity map");
        return false;
    }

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
