//! EHCI (USB 2.0) inventory: read-only on purpose.
//!
//! The MacBook has `00:1d.7 EHCI [0c03/20]` beside four UHCI controllers. We
//! have no high-speed driver, and a controller reset would need the BIOS
//! handoff first and could take ports away from the UHCI keyboard. So this
//! reads what the controller says and leaves it exactly as firmware left it.
//! Silent when no controller exists.

use crate::pci::Scan;

const CLASS: u8 = 0x0C;
const SUBCLASS: u8 = 0x03;
const PROG_IF: u8 = 0x20;

/// Capability registers, at the BAR: CAPLENGTH (byte 0) and HCSPARAMS.
const CAPLENGTH: usize = 0x00;
const HCSPARAMS: usize = 0x04;
/// Operational registers, at the BAR **plus CAPLENGTH** (EHCI 1.0 §2.3).
const CONFIGFLAG: usize = 0x40;
const PORTSC_BASE: usize = 0x44;

/// Read one controller register.
///
/// # Safety
/// `base + offset` must lie in an identity-mapped, decoded memory BAR.
unsafe fn read32(base: usize, offset: usize) -> u32 {
    // SAFETY: the caller guarantees the mapping; volatile device register.
    unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
}

fn report(text: &str, code: u8) {
    let bytes = text.as_bytes();
    crate::logdisk::log(code, &bytes[..bytes.len().min(112)]);
    serial_println!("{}", text);
}

/// Log the controller's ports. Writes nothing to the device.
pub(crate) fn inspect(scan: &Scan) {
    let Some(dev) = scan
        .devices
        .iter()
        .flatten()
        .find(|d| d.class == CLASS && d.subclass == SUBCLASS && d.prog_if == PROG_IF)
    else {
        return;
    };
    let decoding = crate::pci::read32(dev.location, 0x04) & u32::from(pci::CMD_MEMORY_SPACE) != 0;
    let bar = pci::mem_bar_address(crate::pci::read32(dev.location, 0x10), 0);
    let (true, Some(base)) = (decoding, bar) else {
        report("ehci: memory window off, not inspected", 0xEA);
        return;
    };
    let base = base as usize; // a 32-bit BAR: inside the 4 GiB identity map

    // SAFETY: a decoded 32-bit memory BAR, identity-mapped. Every offset is
    // below 0x100 + 0x44 + 15 * 4, inside the controller's 1 KiB window.
    unsafe {
        let caps = read32(base, CAPLENGTH);
        let operational = (caps & 0xFF) as usize;
        if caps == u32::MAX || operational < 0x0C {
            report("ehci: capability registers unreadable", 0xEA);
            return;
        }
        let ports = read32(base, HCSPARAMS) & 0x0F;
        let owned = read32(base + operational, CONFIGFLAG) & 1 != 0;
        for port in 0..ports {
            let status = read32(base + operational, PORTSC_BASE + port as usize * 4);
            if status & 1 != 0 {
                report(
                    &alloc::format!("ehci port {port}: connected, PORTSC={status:#x}"),
                    0xE9,
                );
            }
        }
        report(
            &alloc::format!(
                "ehci at {base:#x}: {ports} ports, routed to {}, no driver",
                if owned { "ehci" } else { "uhci" }
            ),
            0xEA,
        );
    }
}
