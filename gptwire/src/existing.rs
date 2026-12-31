//! Find a partition by its name, and make sure that it holds nothing. This
//! file only reads.

use super::*;
use crate::add::{PER_SECTOR, for_sectors};

/// `Linux filesystem data`, the type `8300` of `sgdisk`:
/// `0FC63DAF-8483-4772-8E79-3D69D8477DE4`.
pub const TYPE_LINUX: Guid = Guid([
    0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4,
]);

/// The sectors at the start of a partition that [`empty_named`] wants blank:
/// every signature in [`SIGNATURES`] is there, and any other of its kind.
pub const BLANK_SECTORS: u64 = 2048;

/// Sector, place in it, bytes, and whose they are.
const SIGNATURES: [(u64, usize, &[u8], &str); 7] = [
    (0, 0, b"LUKS\xBA\xBE", "LUKS"),
    (0, 0, b"XFSB", "XFS"),
    (0, 510, &[0x55, 0xAA], "FAT, NTFS or a boot sector"),
    (1, 0, b"LABELONE", "LVM"),
    (2, 56, &[0x53, 0xEF], "ext2, ext3 or ext4"),
    (7, 502, b"SWAPSPACE2", "swap"),
    (128, 64, b"_BHRfS_M", "btrfs"),
];

/// An entry that is in the table, with the number that Linux and GRUB use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Existing {
    pub number: u32,
    pub type_guid: Guid,
    pub first_lba: u64,
    pub last_lba: u64,
}

/// Why [`empty_named`] gives no partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfit {
    /// The table, or a sector of the partition, does not read well.
    Disk(Error),
    /// No partition has that name.
    Missing,
    /// More than one has it, so the name does not say which.
    Repeated,
    /// It is not of [`TYPE_LINUX`].
    Type,
    /// It starts like this kind of filesystem.
    Filesystem(&'static str),
    /// Something else is in this sector of it, counted from its start.
    NotEmpty(u64),
}

/// The only partition of `dev` whose name is exactly `name`. `gpt` is the place
/// for the table, as in [`read_into`].
pub fn named<D: Device + ?Sized>(dev: &D, gpt: &mut Gpt, name: &str) -> Result<Existing, Unfit> {
    read_into(dev, gpt).map_err(Unfit::Disk)?;
    let header = read_header(dev, 1).map_err(Unfit::Disk)?;
    let mut found = None;
    let mut repeated = false;
    for_sectors(dev, &header, |index, sector, used| {
        let slots = sector[..used].as_chunks::<ENTRY_BYTES>().0;
        for (at, slot) in slots.iter().enumerate() {
            let entry = parse_entry(slot, header.first_usable, header.last_usable)?;
            // The name is after the attributes; `Partition::name` is not.
            let units = slot[56..].as_chunks::<2>().0;
            if entry.is_empty() || !is_name(units, name) {
                continue;
            }
            repeated |= found.is_some();
            found = Some(Existing {
                number: (index * PER_SECTOR + at + 1) as u32,
                type_guid: entry.type_guid,
                first_lba: entry.first_lba,
                last_lba: entry.last_lba,
            });
        }
        Ok(())
    })
    .map_err(Unfit::Disk)?;
    if repeated {
        return Err(Unfit::Repeated);
    }
    found.ok_or(Unfit::Missing)
}

/// All 36 units count: the name, and then zeros.
fn is_name(units: &[[u8; 2]], name: &str) -> bool {
    name.len() <= units.len()
        && name.is_ascii()
        && units.iter().enumerate().all(|(at, unit)| {
            let want = name.as_bytes().get(at).copied().unwrap_or(0);
            u16::from_le_bytes(*unit) == u16::from(want)
        })
}

/// [`named`], when it is of [`TYPE_LINUX`] and its first [`BLANK_SECTORS`] are
/// all zeros. What a deleted partition left further on does not matter.
pub fn empty_named<D: Device + ?Sized>(
    dev: &D,
    gpt: &mut Gpt,
    name: &str,
) -> Result<Existing, Unfit> {
    let part = named(dev, gpt, name)?;
    if part.type_guid != TYPE_LINUX {
        return Err(Unfit::Type);
    }
    let mut used = None;
    for at in 0..BLANK_SECTORS.min(part.last_lba - part.first_lba + 1) {
        let mut sector = [0u8; SECTOR as usize];
        lba_bytes(part.first_lba + at)
            .and_then(|offset| dev.read_at(offset, &mut sector))
            .map_err(Unfit::Disk)?;
        if sector == [0; SECTOR as usize] {
            continue;
        }
        for (place, from, bytes, whose) in SIGNATURES {
            if place == at && sector[from..].starts_with(bytes) {
                return Err(Unfit::Filesystem(whose));
            }
        }
        used = used.or(Some(at));
    }
    match used {
        Some(at) => Err(Unfit::NotEmpty(at)),
        None => Ok(part),
    }
}
