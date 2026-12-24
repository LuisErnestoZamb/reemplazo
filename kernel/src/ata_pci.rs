//! PIO/LBA28 driver for the IDE controllers `ata.rs` does not reach.
//!
//! `ata.rs` hardcodes the ISA primary channel (0x1F0/0x3F6). A PCI IDE
//! controller can place its channels elsewhere, and the MacBook2,1's disk is
//! behind one that does: its SATA controller runs in IDE mode, not AHCI.
//!
//! ```text
//! 00:1f.2 IDE interface [0101] 8086:27c4 (rev 02) (prog-if 8f)
//!   Region 0: I/O ports at 20c8   <- command block (DATA..COMMAND)
//!   Region 1: I/O ports at 20ec   <- control block (register at +2)
//! ```
//!
//! [`probe_all`] looks at both channels of every IDE controller except that
//! primary one. QEMU has no controller in native mode, so its lanes exercise
//! this code on the secondary ISA channel; `pci::ide_channel` holds the part
//! that differs, and its tests.
//!
//! It uses the exact single-sector bounded-poll discipline of `ata.rs`: one
//! command per 512 bytes, no DMA, no IRQ. LBA28 reaches 128 GiB.

use pci::IdeChannel;

use crate::pci::Scan;
use crate::port::{inb, inw, outb, outw};

const POLL_LIMIT: u32 = 10_000_000;
const ST_ERR: u8 = 0x01;
const ST_DRQ: u8 = 0x08;
const ST_BSY: u8 = 0x80;
const CMD_IDENTIFY: u8 = 0xEC;
const CMD_READ: u8 = 0x20;
const CMD_WRITE: u8 = 0x30;

/// Boot-time snapshot for the SSH `logstatus` diagnostic: 0 =
/// nothing to report, 1 = BARs not I/O, 3 = zero capacity, 4 = bound successfully, 5 = BSY never cleared,
/// 6 = DRQ never asserted, 7 = IDENTIFY ERROR bit set.
pub(crate) fn diagnostics() -> (u8, u32, u32, u32, u8) {
    // SAFETY: single-core boot; written only by `probe` at boot.
    unsafe {
        let d = core::ptr::addr_of!(DIAG).read();
        (d.state, d.bar0, d.bar1, d.sectors, d.status)
    }
}

struct Diag {
    state: u8,
    bar0: u32,
    bar1: u32,
    sectors: u32,
    status: u8,
}

static mut DIAG: Diag = Diag {
    state: 0,
    bar0: 0,
    bar1: 0,
    sectors: 0,
    status: 0,
};

fn mark(state: u8, bar0: u32, bar1: u32, sectors: u32, status: u8) {
    // SAFETY: see `diagnostics`.
    unsafe {
        // The other units answer after the disk: neither may an empty one
        // hide its failure, nor anything hide its success.
        let now = core::ptr::addr_of!(DIAG).read().state;
        let empty = matches!(state, 5 | 6) && matches!(status, 0x00 | 0x7F | 0xFF);
        if state != 0 && state != 4 && (now == 4 || (now != 0 && empty)) {
            return;
        }
        core::ptr::addr_of_mut!(DIAG).write(Diag {
            state,
            bar0,
            bar1,
            sectors,
            status,
        });
    }
}

/// One disk on such a channel.
#[derive(Clone, Copy)]
pub(crate) struct PciIde {
    ports: IdeChannel,
    pub(crate) sectors: u32,
    unit: u8,
    /// Number in the disk's id, `pci-ide<index>`: four per controller.
    index: u8,
    /// Raw model string from IDENTIFY.
    model: [u8; 40],
}

impl PciIde {
    pub(crate) fn index(&self) -> u8 {
        self.index
    }

    /// Sanitized model string; see `ata::Drive::model_name`.
    pub(crate) fn model_name<'a>(&self, out: &'a mut [u8; 40]) -> &'a str {
        crate::ata::sanitize_model(&self.model, out)
    }

    fn data(&self) -> u16 {
        self.ports.command
    }
    fn count(&self) -> u16 {
        self.ports.command + 2
    }
    fn lba_low(&self) -> u16 {
        self.ports.command + 3
    }
    fn lba_mid(&self) -> u16 {
        self.ports.command + 4
    }
    fn lba_high(&self) -> u16 {
        self.ports.command + 5
    }
    fn drive_head(&self) -> u16 {
        self.ports.command + 6
    }
    fn status(&self) -> u16 {
        self.ports.command + 7
    }
    fn command(&self) -> u16 {
        self.ports.command + 7
    }
    fn alt_status(&self) -> u16 {
        self.ports.control
    }

    fn wait_bsy_clear(&self) -> bool {
        let mut spins = 0u32;
        loop {
            // SAFETY: PCI BAR I/O port, read-only; single-core boot.
            let status = unsafe { inb(self.status()) };
            if status == 0x00 || status == 0xFF {
                return false;
            }
            if status & ST_BSY == 0 {
                return true;
            }
            spins += 1;
            if spins > POLL_LIMIT {
                return false;
            }
            core::hint::spin_loop();
        }
    }

    fn wait_drq(&self) -> bool {
        let mut spins = 0u32;
        loop {
            // SAFETY: see `wait_bsy_clear`.
            let status = unsafe { inb(self.status()) };
            if status == 0x00 || status == 0xFF {
                return false;
            }
            if status & ST_BSY == 0 {
                if status & ST_ERR != 0 {
                    return false;
                }
                if status & ST_DRQ != 0 {
                    return true;
                }
            }
            spins += 1;
            if spins > POLL_LIMIT {
                return false;
            }
            core::hint::spin_loop();
        }
    }

    fn wait_drq_clear(&self) -> bool {
        let mut spins = 0u32;
        loop {
            // SAFETY: see `wait_bsy_clear`.
            let status = unsafe { inb(self.status()) };
            if status == 0x00 || status == 0xFF {
                return false;
            }
            if status & ST_BSY == 0 && status & ST_DRQ == 0 {
                return status & ST_ERR == 0;
            }
            spins += 1;
            if spins > POLL_LIMIT {
                return false;
            }
            core::hint::spin_loop();
        }
    }

    fn select(&self, lba: u32) {
        // SAFETY: PCI BAR I/O ports; drive select then four alternate
        // status reads give the required >=400 ns settle time.
        unsafe {
            outb(
                self.drive_head(),
                0xE0 | (self.unit << 4) | (((lba >> 24) as u8) & 0x0F),
            );
            for _ in 0..4 {
                let _ = inb(self.alt_status());
            }
        }
    }

    /// Read one or more 512-byte sectors. Exactly one command per sector.
    ///
    /// `#[inline(never)]`: a row of the stack budget gate
    /// (`xtask/src/stack_budget.rs`), which needs its symbol.
    #[inline(never)]
    pub(crate) fn read_sectors(&self, lba: u32, buf: &mut [u8]) -> bool {
        let count = buf.len() / 512;
        if self.sectors == 0
            || buf.is_empty()
            || !buf.len().is_multiple_of(512)
            || u64::from(lba) + count as u64 > u64::from(self.sectors.min(1 << 28))
        {
            return false;
        }
        for i in 0..count {
            let sector_lba = lba + i as u32;
            let Some(sector) = buf.get_mut(i * 512..i * 512 + 512) else {
                return false;
            };
            self.select(sector_lba);
            if !self.wait_bsy_clear() {
                return false;
            }
            // SAFETY: register widths match ATA; bounded polls; no IRQ.
            unsafe {
                outb(self.count(), 1);
                outb(self.lba_low(), sector_lba as u8);
                outb(self.lba_mid(), (sector_lba >> 8) as u8);
                outb(self.lba_high(), (sector_lba >> 16) as u8);
                outb(self.command(), CMD_READ);
                if !self.wait_drq() {
                    return false;
                }
                let (pairs, _) = sector.as_chunks_mut::<2>();
                for pair in pairs {
                    let word = inw(self.data());
                    pair[0] = word as u8;
                    pair[1] = (word >> 8) as u8;
                }
                // ERR after the last word means the transfer failed.
                if inb(self.status()) & ST_ERR != 0 {
                    return false;
                }
            }
        }
        true
    }

    /// `FLUSH CACHE`: `true` once the drive's write cache is on the platters.
    pub(crate) fn flush(&self) -> bool {
        self.select(0);
        if self.sectors == 0 || !self.wait_bsy_clear() {
            return false;
        }
        // SAFETY: PCI BAR I/O ports, as in `select`; the alternate-status
        // reads give the drive 400 ns to raise BSY.
        unsafe {
            outb(self.command(), crate::ata::CMD_FLUSH_CACHE);
            for _ in 0..4 {
                let _ = inb(self.alt_status());
            }
        }
        self.wait_drq_clear()
    }

    /// Write one or more sectors, with the same one-command-per-sector
    /// and bounded-poll discipline as the legacy driver.
    pub(crate) fn write_sectors(&self, lba: u32, buf: &[u8]) -> bool {
        let count = buf.len() / 512;
        if self.sectors == 0
            || buf.is_empty()
            || !buf.len().is_multiple_of(512)
            || u64::from(lba) + count as u64 > u64::from(self.sectors.min(1 << 28))
        {
            return false;
        }
        for i in 0..count {
            let sector_lba = lba + i as u32;
            let Some(sector) = buf.get(i * 512..i * 512 + 512) else {
                return false;
            };
            self.select(sector_lba);
            if !self.wait_bsy_clear() {
                return false;
            }
            // SAFETY: see `read_sectors`.
            unsafe {
                outb(self.count(), 1);
                outb(self.lba_low(), sector_lba as u8);
                outb(self.lba_mid(), (sector_lba >> 8) as u8);
                outb(self.lba_high(), (sector_lba >> 16) as u8);
                outb(self.command(), CMD_WRITE);
                if !self.wait_drq() {
                    return false;
                }
                let (pairs, _) = sector.as_chunks::<2>();
                for pair in pairs {
                    outw(self.data(), u16::from_le_bytes([pair[0], pair[1]]));
                }
                // The drive needs 400 ns to raise BSY; until then the status
                // still describes the moment before.
                for _ in 0..4 {
                    let _ = inb(self.alt_status());
                }
                if !self.wait_drq_clear() {
                    return false;
                }
            }
        }
        true
    }
}

/// `IDENTIFY DEVICE`: `None` unless a real ATA disk answers.
///
/// There is no software reset. The firmware leaves the channel idle, and a
/// reset would disturb the other disk on it, which may hold the log.
fn identify(ports: IdeChannel, unit: u8, index: u8) -> Option<PciIde> {
    let mut disk = PciIde {
        ports,
        sectors: 0,
        unit,
        index,
        model: [b' '; 40],
    };
    let (command, control) = (u32::from(ports.command), u32::from(ports.control));
    disk.select(0);
    // SAFETY: the channel's own I/O ports; single core, polling only.
    let words = unsafe {
        if !disk.wait_bsy_clear() {
            mark(5, command, control, 0, inb(disk.status()));
            return None;
        }
        outb(disk.command(), CMD_IDENTIFY);
        for _ in 0..4 {
            let _ = inb(disk.alt_status());
        }
        if !disk.wait_drq() {
            mark(6, command, control, 0, inb(disk.status()));
            return None;
        }
        let mut words = [0u16; 256];
        for word in &mut words {
            *word = inw(disk.data());
        }
        let status = inb(disk.status());
        if status & ST_ERR != 0 {
            mark(7, command, control, 0, status);
            return None;
        }
        words
    };
    if words[0] & 0x8000 != 0 {
        return None;
    }
    disk.sectors = u32::from(words[60]) | (u32::from(words[61]) << 16);
    if disk.sectors == 0 {
        mark(3, command, control, 0, 0);
        return None;
    }
    for (pair, word) in disk
        .model
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(&words[27..47])
    {
        *pair = word.to_be_bytes();
    }
    mark(4, command, control, disk.sectors, 0);
    Some(disk)
}

/// Every disk that answers on a channel `ata.rs` does not drive. Read-only,
/// and silent when there is none.
pub(crate) fn probe_all(scan: &Scan) -> alloc::vec::Vec<PciIde> {
    let mut found = alloc::vec::Vec::new();
    mark(0, 0, 0, 0, 0);
    let controllers = scan
        .devices
        .iter()
        .flatten()
        .filter(|dev| (dev.class, dev.subclass) == (0x01, 0x01));
    for (number, dev) in controllers.enumerate() {
        // Firmware normally leaves the I/O decode on.
        let command = crate::pci::read32(dev.location, 0x04);
        if command & 1 == 0 {
            // The upper half is the status register, cleared by writing ones.
            crate::pci::write32(dev.location, 0x04, (command & 0xFFFF) | 1);
        }
        let bars = [0x10, 0x14, 0x18, 0x1C].map(|at| crate::pci::read32(dev.location, at));
        for channel in 0..2u8 {
            let Some(ports) = pci::ide_channel(dev.prog_if, bars, usize::from(channel)) else {
                mark(1, bars[0], bars[1], 0, 0);
                continue;
            };
            if ports.command == crate::ata::PRIMARY_COMMAND {
                continue;
            }
            for unit in 0..2u8 {
                let index = number as u8 * 4 + channel * 2 + unit;
                found.extend(identify(ports, unit, index));
            }
        }
    }
    found
}
