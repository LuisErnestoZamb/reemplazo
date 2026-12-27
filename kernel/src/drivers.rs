//! Optional-device bring-up, and which devices a driver has proven to work.

use core::sync::atomic::{AtomicU32, Ordering};

use driver_wire::request::PciId;

use crate::pci::Scan;

/// `vendor << 16 | device` of the network card in use; 0 while there is none.
static NIC: AtomicU32 = AtomicU32::new(0);

/// Record the network card. Call it only after its driver came up, which both
/// NIC drivers do by proving the device (sky2 also waits for the link).
pub(crate) fn nic_is_up(kind: &str) {
    let id = match kind {
        "e1000" => 0x8086_100E,
        "sky2" => 0x11AB_4362,
        _ => return,
    };
    NIC.store(id, Ordering::Relaxed);
}

/// The card stopped working: from now on it counts as one without a driver.
pub(crate) fn nic_is_off() {
    NIC.store(0, Ordering::Relaxed);
}

/// True only for a device that a driver brought up in this boot, one in this
/// kernel or one that was loaded.
/// The AR5418 is not here: its identity probe is not a working driver (#27).
pub(crate) fn covers(dev: &pci::Device) -> bool {
    let id = u32::from(dev.vendor_id) << 16 | u32::from(dev.device_id);
    id == NIC.load(Ordering::Relaxed) || crate::driver_host::drives(dev.location)
}

/// True for a device this kernel cannot drive. Bridges and performance
/// counters run without a driver.
pub(crate) fn is_missing(dev: &pci::Device) -> bool {
    let (_, needs_driver) = crate::hwdetect::classify(dev);
    needs_driver && !covers(dev) && !matches!(dev.class, 0x06 | 0x11)
}

/// What the driver service needs to know about a device. `None` for the few
/// (CardBus bridges) that have no subsystem ids where the others do.
pub(crate) fn service_id(dev: &pci::Device) -> Option<PciId> {
    if dev.header_type & 0x7F != 0 {
        return None;
    }
    let subsystem = crate::pci::read32(dev.location, 0x2C);
    Some(PciId {
        vendor: dev.vendor_id,
        device: dev.device_id,
        subsystem_vendor: pci::vendor_id(subsystem),
        subsystem: pci::device_id(subsystem),
        class: dev.class,
        subclass: dev.subclass,
        prog_if: dev.prog_if,
        revision: dev.revision,
    })
}

/// Look at every optional device. Absent hardware means no output.
pub(crate) fn init(scan: &Scan) {
    crate::ehci::inspect(scan);
    crate::ath::init(scan);
}
