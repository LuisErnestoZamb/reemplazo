//! The list of devices without a driver (§ 1).

use core::fmt::Write;

use crate::{ARCH, DRIVER_ABI};

/// What the service takes in one request.
pub const MAX_DEVICES: usize = 32;
/// Room for the largest body [`body`] writes.
pub const BODY_CAP: usize = 7 * 1024;

/// What a PCI device says it is. Nothing in it tells two equal ones apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PciId {
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
}

impl PciId {
    pub const BYTES: usize = 12;

    pub fn to_bytes(self) -> [u8; Self::BYTES] {
        let [a, b] = self.vendor.to_be_bytes();
        let [c, d] = self.device.to_be_bytes();
        let [e, f] = self.subsystem_vendor.to_be_bytes();
        let [g, h] = self.subsystem.to_be_bytes();
        let (i, j) = (self.class, self.subclass);
        [a, b, c, d, e, f, g, h, i, j, self.prog_if, self.revision]
    }
}

/// Fixed room for text; writing past it is an error.
struct Out<'a> {
    bytes: &'a mut [u8],
    len: usize,
}

impl Write for Out<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len + text.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(core::fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Write the request's body into `out`. `None` when the service would refuse
/// it: no devices, too many, or a `version` that is not a plain word.
pub fn body(devices: &[PciId], version: &str, out: &mut [u8]) -> Option<usize> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+');
    if !(1..=MAX_DEVICES).contains(&devices.len())
        || !(1..=32).contains(&version.len())
        || !version.bytes().all(plain)
    {
        return None;
    }
    let mut out = Out { bytes: out, len: 0 };
    write!(
        out,
        r#"{{"schema":1,"system":{{"version":"{version}","arch":"{ARCH}","driver_abi":{DRIVER_ABI}}},"devices":["#
    )
    .ok()?;
    for (at, id) in devices.iter().enumerate() {
        let comma = if at == 0 { "" } else { "," };
        write!(
            out,
            concat!(
                r#"{}{{"bus":"pci","vendor_id":"{:04x}","device_id":"{:04x}","#,
                r#""subsystem_vendor_id":"{:04x}","subsystem_id":"{:04x}","#,
                r#""class":"{:02x}","subclass":"{:02x}","prog_if":"{:02x}","revision":"{:02x}"}}"#
            ),
            comma,
            id.vendor,
            id.device,
            id.subsystem_vendor,
            id.subsystem,
            id.class,
            id.subclass,
            id.prog_if,
            id.revision
        )
        .ok()?;
    }
    out.write_str("]}").ok()?;
    Some(out.len)
}

#[cfg(test)]
pub(crate) const AUDIO: PciId = PciId {
    vendor: 0x8086,
    device: 0x27d8,
    subsystem_vendor: 0x106b,
    subsystem: 0x2200,
    class: 4,
    subclass: 3,
    prog_if: 0,
    revision: 2,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_documents_example_is_written_as_it_stands() {
        let mut out = [0; BODY_CAP];
        let len = body(&[AUDIO], "0.4.0", &mut out).unwrap();
        let sent: serde_json::Value = serde_json::from_slice(&out[..len]).unwrap();
        let want = serde_json::json!({
            "schema": 1,
            "system": { "version": "0.4.0", "arch": "x86_64", "driver_abi": 1 },
            "devices": [
                { "bus": "pci", "vendor_id": "8086", "device_id": "27d8",
                  "subsystem_vendor_id": "106b", "subsystem_id": "2200",
                  "class": "04", "subclass": "03", "prog_if": "00", "revision": "02" }
            ]
        });
        assert_eq!(sent, want);
    }

    #[test]
    fn a_full_list_fits_and_one_more_is_refused() {
        let mut out = [0; BODY_CAP];
        let len = body(&[AUDIO; MAX_DEVICES], &"9".repeat(32), &mut out).unwrap();
        let sent: serde_json::Value = serde_json::from_slice(&out[..len]).unwrap();
        assert_eq!(sent["devices"].as_array().unwrap().len(), MAX_DEVICES);
        assert!(body(&[AUDIO; MAX_DEVICES + 1], "1", &mut out).is_none());
        assert!(body(&[], "1", &mut out).is_none());
        assert!(body(&[AUDIO], "1", &mut out[..100]).is_none());
        for version in ["", "1\"", "a b", &"9".repeat(33)] {
            assert!(body(&[AUDIO], version, &mut out).is_none());
        }
    }
}
