//! Pure PCI configuration-space logic: mechanism #1 address layout and
//! config-word field decoding (PCI Local Bus Spec, Config Mechanism #1).
//!
//! No I/O ports here — hardware access lives in the kernel's `pci` module
//! — so every function is host-testable.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

/// Vendor ID meaning "no device present" (PCI spec: FFFFh is invalid).
pub const NO_DEVICE_VENDOR: u16 = 0xFFFF;

/// Marvell Technology Group (pci.ids).
pub const MARVELL_VENDOR: u16 = 0x11AB;
/// Marvell 88E8053 PCI-E Gigabit Ethernet — the MacBook2,1 NIC driven by
/// Linux's `sky2` (pci.ids / linux sky2.c: `{ PCI_DEVICE(MARVELL, 0x4362) }`).
pub const SKY2_88E8053: u16 = 0x4362;

/// True for the one NIC this OS is ultimately built to drive.
pub fn is_sky2_target(vendor_id: u16, device_id: u16) -> bool {
    vendor_id == MARVELL_VENDOR && device_id == SKY2_88E8053
}

/// Intel (pci.ids) — QEMU's e1000 lives under this vendor.
pub const INTEL_VENDOR: u16 = 0x8086;
/// Intel 82540EM Gigabit Ethernet = QEMU's `e1000` device
/// (`E1000_DEV_ID_82540EM`, seen as `8086:100e` in our own PCI smoke scan).
pub const E1000_82540EM: u16 = 0x100E;

/// PCI command register (offset 0x04), bit 1: Memory Space Enable
/// (PCI Local Bus Spec).
pub const CMD_MEMORY_SPACE: u16 = 1 << 1;
/// PCI command register, bit 2: Bus Master Enable (needed for DMA).
pub const CMD_BUS_MASTER: u16 = 1 << 2;

/// Decode a *memory* base address from BAR0 (+ BAR1 when the BAR is
/// 64-bit). Per the PCI spec the low 4 bits of a memory BAR are flags
/// (bit0 space type, bits2:1 size, bit3 prefetchable) — Linux clears them
/// with `PCI_BASE_ADDRESS_MEM_MASK = ~0x0f`.
///
/// Returns `None` for I/O-space BARs (bit0 set) and unassigned BARs (0).
pub fn mem_bar_address(bar0: u32, bar1: u32) -> Option<u64> {
    if bar0 & 1 != 0 {
        return None; // I/O space BAR
    }
    let is_64bit = (bar0 >> 1) & 0b11 == 0b10; // bits2:1 == 0b10
    let low = u64::from(bar0 & !0xF);
    let addr = if is_64bit {
        low | (u64::from(bar1) << 32)
    } else {
        low
    };
    if addr == 0 {
        None // unassigned
    } else {
        Some(addr)
    }
}

/// A PCI bus:device.function address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub bus: u8,      // 0..=255
    pub device: u8,   // 0..=31
    pub function: u8, // 0..=7
}

impl core::fmt::Display for Location {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "{:02x}:{:02x}.{:x}",
            self.bus, self.device, self.function
        )
    }
}

/// Identity and classification of one function, decoded from config space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Device {
    pub location: Location,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
    pub header_type: u8,
}

impl core::fmt::Display for Device {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "{} {:04x}:{:04x} class {:02x}{:02x}",
            self.location, self.vendor_id, self.device_id, self.class, self.subclass
        )
    }
}

/// Configuration address (I/O port CF8) selecting dword `offset` of one
/// function. Per the PCI spec the low two bits of `offset` are forced to
/// 0 (dword granularity); out-of-range device/function fields are masked
/// rather than panicking — this value goes straight into a hardware
/// register.
pub fn config_address(loc: Location, offset: u8) -> u32 {
    0x8000_0000
        | (u32::from(loc.bus) << 16)
        | ((u32::from(loc.device) & 0x1F) << 11)
        | ((u32::from(loc.function) & 0x07) << 8)
        | u32::from(offset & 0xFC)
}

/// Vendor ID (config offset 0x00, low word).
pub fn vendor_id(id_word: u32) -> u16 {
    id_word as u16
}

/// Device ID (config offset 0x00, high word).
pub fn device_id(id_word: u32) -> u16 {
    (id_word >> 16) as u16
}

/// Class code (config offset 0x0B).
pub fn class_code(class_word: u32) -> u8 {
    (class_word >> 24) as u8
}

/// Subclass (config offset 0x0A).
pub fn subclass(class_word: u32) -> u8 {
    (class_word >> 16) as u8
}

/// Programming interface (config offset 0x09).
pub fn prog_if(class_word: u32) -> u8 {
    (class_word >> 8) as u8
}

/// Revision ID (config offset 0x08).
pub fn revision(class_word: u32) -> u8 {
    class_word as u8
}

/// Header type (config offset 0x0E); bit 7 = multi-function device.
pub fn header_type(header_word: u32) -> u8 {
    (header_word >> 16) as u8
}

/// Bit 7 of the header type: the device has functions beyond 0.
pub fn is_multifunction(header_type: u8) -> bool {
    header_type & 0x80 != 0
}

/// Base addresses of the memory BARs in `raw`, the six dwords at config
/// offsets 0x10..0x28.
///
/// Only the slots that are BARs for this header type are read: six on an
/// ordinary device (type 0), two on a PCI-to-PCI bridge (type 1, whose next
/// dwords are bus numbers and forwarding windows), none otherwise. The high
/// half of a 64-bit BAR is consumed with its low half. I/O BARs and unassigned
/// (zero) BARs are skipped.
pub fn memory_bars(header_type: u8, raw: [u32; 6]) -> impl Iterator<Item = u64> {
    let count = match header_type & 0x7F {
        0 => 6,
        1 => 2,
        _ => 0,
    };
    let mut slot = 0usize;
    core::iter::from_fn(move || {
        while slot < count {
            let low = raw[slot];
            slot += 1;
            let mut high = 0;
            if low & 0b111 == 0b100 && slot < count {
                high = raw[slot];
                slot += 1;
            }
            if let Some(base) = mem_bar_address(low, high) {
                return Some(base);
            }
        }
        None
    })
}

/// I/O ports of one channel of an IDE controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdeChannel {
    /// First port of the command block: data, then the task file.
    pub command: u16,
    /// Alternate status when read, device control when written.
    pub control: u16,
}

/// Ports of channel 0 or 1 of an IDE controller (class 01h, subclass 01h).
///
/// Bits 0 and 2 of the programming interface say whether each channel is in
/// native mode, where its two BARs give the ports, or at the fixed ISA ports
/// (PCI IDE Controller Specification 1.0). `None`: no such channel, or a
/// native one without I/O ports.
pub fn ide_channel(prog_if: u8, bars: [u32; 4], channel: usize) -> Option<IdeChannel> {
    let fixed = *[
        IdeChannel {
            command: 0x1F0,
            control: 0x3F6,
        },
        IdeChannel {
            command: 0x170,
            control: 0x376,
        },
    ]
    .get(channel)?;
    if prog_if & (1 << (2 * channel)) == 0 {
        return Some(fixed);
    }
    let port = |bar: u32, size: u32| {
        let base = u16::try_from(bar & !3).ok()?;
        (bar & 1 == 1 && base != 0 && u32::from(base) % size == 0).then_some(base)
    };
    Some(IdeChannel {
        command: port(bars[2 * channel], 8)?,
        // The register is the third byte of the four-byte control block.
        control: port(bars[2 * channel + 1], 4)? + 2,
    })
}

/// First port of channel 0's or 1's bus-master registers, for DMA. The
/// controller has them if bit 7 of its programming interface says so; BAR4
/// gives 16 ports, half for each channel, also when the rest is at ISA ports.
pub fn ide_bus_master(prog_if: u8, bar4: u32, channel: usize) -> Option<u16> {
    let base = u16::try_from(bar4 & !3).ok()?;
    (prog_if & 0x80 != 0 && bar4 & 1 == 1 && base != 0 && base.is_multiple_of(16) && channel < 2)
        .then_some(base + 8 * channel as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bars(header_type: u8, raw: [u32; 6]) -> std::vec::Vec<u64> {
        memory_bars(header_type, raw).collect()
    }

    /// The MacBook2,1's bridge 00:1c.1: 0x20 is its forwarding window, which
    /// contains the AR5418 behind it. Read as a BAR it "overlapped" the card.
    #[test]
    fn a_bridge_window_is_not_a_bar() {
        let raw = [0, 0, 0x0002_0200, 0x0000_2020, 0xD010_D010, 0x0001_FFF1];
        assert!(bars(0x01, raw).is_empty());
        assert!(
            bars(0x81, raw).is_empty(),
            "the multifunction bit is ignored"
        );
        assert!(bars(0x02, raw).is_empty(), "CardBus has no BARs we decode");
    }

    #[test]
    fn memory_bars_skip_io_and_pair_64_bit_halves() {
        let raw = [0xD010_0004, 0x0000_0001, 0x0000_1801, 0xD044_5400, 0, 0x8];
        assert_eq!(bars(0x80, raw), [0x1_D010_0000, 0xD044_5400]);
        // A bridge's own two BARs still count.
        assert_eq!(
            bars(0x01, [0xD000_0000, 0xD100_0000, 7, 7, 7, 7]),
            [0xD000_0000, 0xD100_0000]
        );
        // A 64-bit type in the last slot has no high half to read.
        assert_eq!(bars(0x00, [0, 0, 0, 0, 0, 0xD020_0004]), [0xD020_0000]);
    }
    use std::string::ToString;

    #[test]
    fn config_address_minimal() {
        let loc = Location {
            bus: 0,
            device: 0,
            function: 0,
        };
        assert_eq!(config_address(loc, 0), 0x8000_0000);
    }

    #[test]
    fn config_address_field_layout() {
        // bus=1 (bits 16..23), device=2 (bits 11..15), function=3
        // (bits 8..10), offset=0x10 (bits 2..7), enable bit 31.
        let loc = Location {
            bus: 1,
            device: 2,
            function: 3,
        };
        assert_eq!(config_address(loc, 0x10), 0x8001_1310);
    }

    #[test]
    fn config_address_masks_offset_and_bad_fields() {
        // Offset is dword-granular: 0x07 → 0x04 (bits 0..1 cleared).
        let loc = Location {
            bus: 0,
            device: 0,
            function: 0,
        };
        assert_eq!(config_address(loc, 0x07), 0x8000_0004);
        // Out-of-range device (32+) and function (8+) are masked, never
        // allowed to bleed into neighbouring fields or panic.
        let bad = Location {
            bus: 0,
            device: 0xFF,
            function: 0xFF,
        };
        assert_eq!(config_address(bad, 0), 0x8000_FF00); // dev 31, fn 7
    }

    #[test]
    fn id_word_fields() {
        let word = 0x1234_5678;
        assert_eq!(vendor_id(word), 0x5678);
        assert_eq!(device_id(word), 0x1234);
        assert_eq!(NO_DEVICE_VENDOR, 0xFFFF);
    }

    #[test]
    fn class_word_fields() {
        // offset 8: revision=0x01, prog_if=0xEF, subclass=0xCD, class=0xAB
        let word = 0xAB_CD_EF_01;
        assert_eq!(class_code(word), 0xAB);
        assert_eq!(subclass(word), 0xCD);
        assert_eq!(prog_if(word), 0xEF);
        assert_eq!(revision(word), 0x01);
    }

    #[test]
    fn header_word_fields() {
        // offset 0x0C: header type lives at byte 2 (bits 16..23).
        let multifunction = 0x0080_0000;
        assert_eq!(header_type(multifunction), 0x80);
        assert!(is_multifunction(header_type(multifunction)));
        assert!(!is_multifunction(header_type(0x0000_0000)));
    }

    #[test]
    fn display_formats() {
        let loc = Location {
            bus: 0x1A,
            device: 0x0B,
            function: 0x02,
        };
        assert_eq!(loc.to_string(), "1a:0b.2");
        let dev = Device {
            location: loc,
            vendor_id: MARVELL_VENDOR,
            device_id: SKY2_88E8053,
            class: 0x02,
            subclass: 0x00,
            prog_if: 0x00,
            revision: 0x11,
            header_type: 0x00,
        };
        assert_eq!(dev.to_string(), "1a:0b.2 11ab:4362 class 0200");
        assert!(is_sky2_target(MARVELL_VENDOR, SKY2_88E8053));
        assert!(!is_sky2_target(0x8086, 0x1237)); // QEMU host bridge
    }

    #[test]
    fn mem_bar_decoding() {
        // I/O-space BAR (bit0 set) → rejected.
        assert_eq!(mem_bar_address(0x0000_C001, 0), None);
        // Unassigned memory BAR → rejected.
        assert_eq!(mem_bar_address(0, 0), None);
        // 32-bit memory BAR: flags in low 4 bits are masked off.
        assert_eq!(mem_bar_address(0xFEB8_0000, 0xDEAD_BEEF), Some(0xFEB8_0000));
        // Prefetchable flag (bit3) also masked.
        assert_eq!(mem_bar_address(0xFEB8_0008, 0), Some(0xFEB8_0000));
        // 64-bit memory BAR (bits2:1 == 0b10): high dword joins in.
        assert_eq!(
            mem_bar_address(0xFEB8_0004, 0x0000_0001),
            Some(0x0000_0001_FEB8_0000)
        );
    }

    #[test]
    fn command_bits_and_ids() {
        assert_eq!(CMD_MEMORY_SPACE, 0x2);
        assert_eq!(CMD_BUS_MASTER, 0x4);
        assert_eq!(INTEL_VENDOR, 0x8086);
        assert_eq!(E1000_82540EM, 0x100E);
    }

    #[test]
    fn ide_ports_follow_the_mode_of_each_channel() {
        // The MacBook2,1's disk controller, 8086:27c4: both channels native.
        let bars = [0x20C9, 0x20ED, 0x20C1, 0x20E9];
        let at = |command, control| Some(IdeChannel { command, control });
        assert_eq!(ide_channel(0x8F, bars, 0), at(0x20C8, 0x20EE));
        assert_eq!(ide_channel(0x8F, bars, 1), at(0x20C0, 0x20EA));
        // Fixed ports: the BARs do not count.
        assert_eq!(ide_channel(0x80, [0; 4], 0), at(0x1F0, 0x3F6));
        assert_eq!(ide_channel(0x8A, bars, 1), at(0x170, 0x376));
        // One channel of each kind.
        assert_eq!(ide_channel(0x81, bars, 0), at(0x20C8, 0x20EE));
        assert_eq!(ide_channel(0x81, bars, 1), at(0x170, 0x376));
        assert_eq!(ide_channel(0x8F, bars, 2), None);
    }

    #[test]
    fn a_native_ide_channel_without_io_ports_is_refused() {
        for bars in [
            [0, 0x20ED, 0, 0],                // unassigned
            [0x20C9, 0, 0, 0],                // control block missing
            [0x20C8, 0x20ED, 0, 0],           // memory BAR
            [0x1_20C9, 0x20ED, 0, 0],         // beyond the 16-bit port space
            [0x20CD, 0x20ED, 0, 0],           // misaligned command block
            [0xFFFF_FFFF, 0xFFFF_FFFF, 0, 0], // absent device
        ] {
            assert_eq!(ide_channel(0x85, bars, 0), None, "{bars:x?}");
        }
    }

    #[test]
    fn dma_registers_are_half_of_bar4_for_each_channel() {
        // The MacBook2,1 (native ports) and QEMU's PIIX3 (ISA ports).
        assert_eq!(ide_bus_master(0x8F, 0x20A1, 0), Some(0x20A0));
        assert_eq!(ide_bus_master(0x80, 0xC041, 1), Some(0xC048));
        for (prog_if, bar4, channel) in [
            (0x0F, 0x20A1, 0),      // no bus master
            (0x8F, 0x0001, 0),      // unassigned
            (0x8F, 0x20A0, 0),      // memory BAR
            (0x8F, 0x20A9, 0),      // misaligned
            (0x8F, 0x0001_20A1, 0), // beyond the 16-bit port space
            (0x8F, 0xFFFF_FFFF, 0), // absent device
            (0x8F, 0x20A1, 2),
        ] {
            assert_eq!(ide_bus_master(prog_if, bar4, channel), None);
        }
    }
}
