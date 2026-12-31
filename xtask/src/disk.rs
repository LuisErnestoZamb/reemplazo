use crate::mocks::{PUSH_OLD_OID, header_content_length};
use crate::repo_root;
use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;

#[cfg(test)]
use crate::checkout_hash;

/// Fixed installer-smoke disk size: 64 MiB is plenty for the installer
/// milestones (payload ≈1 MB) and cheap to (re)create every run — and
/// both images share it, so source and target differ only in content.
pub(crate) const DISK_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// Magic pattern at LBA0 of the installer smoke's *source* disk —
/// byte-identical to `MAGIC` in `kernel/src/ata.rs` (xtask cannot
/// depend on the `no_std` kernel crate, so the bytes are duplicated
/// here).
const DISK_MAGIC: &[u8] = b"reemplazo-disk-v1";

/// Magic pattern at LBA0 of the *target* disk (the blank image the
/// installer is allowed to wipe) — byte-identical to `TARGET_MAGIC` in
/// `kernel/src/ata.rs`. Deliberately different from [`DISK_MAGIC`]:
/// the kernel must never confuse source and target, and a second disk
/// **without** this marker is ignored by the installer (fail-closed —
/// see `kernel/src/install.rs`).
const TARGET_DISK_MAGIC: &[u8] = b"reemplazo-target-v1";

/// Byte offset of both probe magics inside LBA0 — byte-identical to
/// `MAGIC_OFFSET` in `kernel/src/ata.rs`. On the source, LBA0 is a
/// real FAT boot sector (0..3 jump, 3..10 OEM, 11..62 BPB, 510..512
/// `55 AA`), so the magic lives in the bootstrap area FAT never
/// parses; on the target, LBA0 is otherwise all zeros (no BPB, no
/// `55 AA` — never bootable).
const DISK_MAGIC_OFFSET: usize = 62;

/// Wrapping-sum checksum byte that follows each magic — duplicated
/// from `kernel/src/ata.rs`'s `magic_checksum` /
/// `target_magic_checksum`.
fn wrapping_sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Checksum after [`DISK_MAGIC`] (the source image's probe contract).
fn magic_checksum() -> u8 {
    wrapping_sum(DISK_MAGIC)
}

/// `/README.TXT`'s content — byte-identical to `README_EXPECTED` in
/// `kernel/src/fs/mod.rs` (host crates cannot depend on the kernel).
pub(crate) const README_CONTENT: &[u8] = b"reemplazo filesystem ok\n";

/// Fixed timestamp for `/README.TXT` (host-side, no RTC — a build
/// artifact stays byte-reproducible). Fields are FAT's own
/// (`fat::Stamp`, 1980..=2107 range).
const SOURCE_STAMP: fat::Stamp = fat::Stamp {
    year: 2026,
    month: 11,
    day: 21,
    hour: 0,
    minute: 0,
    second: 0,
};

// --- The installer layout, duplicated from `kernel/src/install.rs` ------
// (xtask cannot depend on the kernel; the GPT *types* come from the
// shared `gptwire` crate, only the numeric layout is re-stated here —
// the same duplication pattern as the probe magics above, and this
// test is exactly what catches the two sides drifting apart.)
const P1_FIRST_LBA: u64 = 2048; // bios_grub: 1 MiB @ 1 MiB
const P1_LAST_LBA: u64 = 4095;
const P2_FIRST_LBA: u64 = 4096; // data partition: rest of the disk

/// Create a 64 MiB raw disk image that is a valid **FAT16 volume**
/// (superfloppy layout: no partition table, the whole disk is the
/// volume) containing `/README.TXT`, with [`DISK_MAGIC`] + its checksum
/// at [`DISK_MAGIC_OFFSET`] in the boot sector — exactly the two-sided
/// contract `ata::probe` and `kernel/src/fs::prove` validate.
///
/// Formatting goes through `fat::format_fat16` — **the same
/// formatter the kernel's installer writes p2 with** (extracted from
/// this file in the I1 milestone; see `fat/src/format.rs`'s docs), so
/// this image is host-verified through the same reader/writer the
/// boot proof runs, before any VM starts. The image is built in
/// memory and written once; everything not explicitly written stays
/// zero.
pub(crate) fn write_disk_image(path: &Path) -> std::io::Result<()> {
    let img = MemImage::new(DISK_IMAGE_BYTES as usize);
    fat::format_fat16(
        &img,
        &fat::FormatOpts {
            label: b"REEMPLAZO  ",
            volume_id: 0x2026_1121,
            hidden_sectors: 0,
            // 4 KiB clusters: the source volume must hold the full
            // depth-1 git checkout (~114 files in 53 dirs; kernel/src
            // alone exceeds a 2 KiB-cluster directory's 32 entries and
            // `fat` does not grow directories — FS3 measured the
            // 4 KiB geometry as the fastest linear-first-fit size
            // that fits the tree).
            min_sectors_per_cluster: 8,
        },
    )
    .map_err(|e| std::io::Error::other(format!("fat::format_fat16: {e:?}")))?;

    // Probe magic in the boot sector's bootstrap area (the formatter
    // leaves 62.. zeroed; contract with `kernel/src/ata.rs`).
    let end = DISK_MAGIC_OFFSET + DISK_MAGIC.len();
    {
        let mut data = img.0.borrow_mut();
        data[DISK_MAGIC_OFFSET..end].copy_from_slice(DISK_MAGIC);
        data[end] = magic_checksum();
    }

    // `/README.TXT` through the crate's own writer — the formatter's
    // self-mount already proved the volume; this adds the file the
    // FS1 proof reads.
    {
        let fs = fat::Fat16::mount(&img)
            .map_err(|e| std::io::Error::other(format!("fat::mount: {e:?}")))?;
        fs.write_file("/README.TXT", README_CONTENT, SOURCE_STAMP)
            .map_err(|e| std::io::Error::other(format!("fat::write_file: {e:?}")))?;
    }
    std::fs::write(path, &*img.0.borrow())
}

/// Write the runtime-staged UREPO URL onto an existing FAT16 disk image
/// (D-56/packet 48). The URL is never committed; it is staged by the lane.
pub(crate) fn write_urepo_url(path: &Path, url: &str) -> std::io::Result<()> {
    let bytes = std::fs::read(path)?;
    let img = MemImage(std::cell::RefCell::new(bytes));
    let fs =
        fat::Fat16::mount(&img).map_err(|e| std::io::Error::other(format!("fat::mount: {e:?}")))?;
    fs.write_file("/UREPO.URL", url.as_bytes(), SOURCE_STAMP)
        .map_err(|e| std::io::Error::other(format!("fat::write_file: {e:?}")))?;
    std::fs::write(path, &*img.0.borrow())
}

// --- FAT16 geometry of the smoke disk ------------------------------------
//
// Fixed on purpose: `write_disk_image` writes these regions
// back-to-back (boot, FAT0, FAT1, root, data), and the kernel's
// `fs::prove` re-derives every offset from the BPB it reads back — so
// the two sides are a contract, not a coincidence. `FAT_CLUSTERS` is
// never written to the disk (FAT16 has no cluster-count field); the
// const asserts below pin the invariants the reader enforces.
const SECTOR_SIZE: usize = 512;
const FAT_RESERVED: u32 = 1;
const FAT_COUNT: u32 = 2;
const FAT_SECTORS: u32 = 64;
const FAT_ROOT_ENTRIES: u32 = 512;
const FAT_ROOT_SECTORS: u32 = FAT_ROOT_ENTRIES * 32 / SECTOR_SIZE as u32;
const FAT_SPC: u32 = 8; // sectors/cluster → 4 KiB clusters
const FAT_TOTAL_SECTORS: u32 = (DISK_IMAGE_BYTES / SECTOR_SIZE as u64) as u32;
const FAT_DATA_START: u32 = FAT_RESERVED + FAT_COUNT * FAT_SECTORS + FAT_ROOT_SECTORS;
const FAT_CLUSTERS: u32 = (FAT_TOTAL_SECTORS - FAT_DATA_START) / FAT_SPC;

/// The reader refuses volumes outside the FAT16 cluster window, and the
/// FAT must physically fit its reserved sectors — a geometry change
/// that breaks either fails the *build*, not a 40 s QEMU run.
const _: () = assert!(FAT_CLUSTERS >= 4085 && FAT_CLUSTERS <= 65524);
const _: () = assert!(FAT_CLUSTERS + 2 <= FAT_SECTORS * (SECTOR_SIZE as u32 / 2));

/// Cluster `/README.TXT` starts in (first data cluster).
const README_CLUSTER: u32 = 2;

/// Create a 64 MiB raw FAT16 volume (superfloppy layout: no partition
/// table, the whole disk is the volume) holding `files`.
///
/// `source_mark` decides whether the installer's source magic
/// ([`DISK_MAGIC`] + its checksum at [`DISK_MAGIC_OFFSET`]) is written
/// into the boot sector's bootstrap area. **Only a marked volume runs
/// the installer's proofs** (`ata::probe` filters on it), so the SSH
/// lane's volumes are built **unmarked**: they carry the key files, not
/// an installer source, and marking them would make both of the lane's
/// VMs run the git checkout/store/push proofs — two 1.8 MB pushes
/// against one serial mock. The BPB at 11..62 and `55 AA` at 510 are
/// spec-shaped either way, so the volume mounts without the marker.
pub(crate) fn write_fat16_image(
    path: &Path,
    files: &[(&str, &[u8])],
    source_mark: bool,
) -> std::io::Result<()> {
    use std::io::ErrorKind;
    if files.len() > FAT_ROOT_ENTRIES as usize {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "too many root entries for the fixed FAT16 root",
        ));
    }
    let cluster_bytes = FAT_SPC as usize * SECTOR_SIZE;
    let mut f = std::fs::File::create(path)?;
    f.set_len(DISK_IMAGE_BYTES)?; // sparse zeros first; the prefix is written below

    // Boot sector: a spec-shaped BPB (every field `fat::Fat16::mount`
    // validates is set here), magic in the bootstrap area.
    let mut boot = [0u8; SECTOR_SIZE];
    boot[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]); // jump over the BPB
    boot[3..11].copy_from_slice(b"MSDOS5.0"); // OEM name
    boot[11..13].copy_from_slice(&(SECTOR_SIZE as u16).to_le_bytes());
    boot[13] = FAT_SPC as u8;
    boot[14..16].copy_from_slice(&(FAT_RESERVED as u16).to_le_bytes());
    boot[16] = FAT_COUNT as u8;
    boot[17..19].copy_from_slice(&(FAT_ROOT_ENTRIES as u16).to_le_bytes());
    // total16 (19..21) stays 0: 131072 sectors needs the 32-bit field.
    boot[21] = 0xF8; // media descriptor (fixed disk)
    boot[22..24].copy_from_slice(&(FAT_SECTORS as u16).to_le_bytes());
    boot[24..26].copy_from_slice(&63u16.to_le_bytes()); // sectors/track
    boot[26..28].copy_from_slice(&255u16.to_le_bytes()); // heads
    // hidden (28..32) stays 0: the volume starts at LBA0.
    boot[32..36].copy_from_slice(&FAT_TOTAL_SECTORS.to_le_bytes());
    boot[36] = 0x80; // drive number
    boot[38] = 0x29; // extended boot signature → next three fields valid
    boot[39..43].copy_from_slice(&0x2026_1121u32.to_le_bytes()); // volume id
    boot[43..54].copy_from_slice(b"REEMPLAZO  ");
    boot[54..62].copy_from_slice(b"FAT16   ");
    if source_mark {
        boot[DISK_MAGIC_OFFSET..DISK_MAGIC_OFFSET + DISK_MAGIC.len()].copy_from_slice(DISK_MAGIC);
        boot[DISK_MAGIC_OFFSET + DISK_MAGIC.len()] = magic_checksum();
    }
    boot[510] = 0x55; // signature: the last thing `mount` checks
    boot[511] = 0xAA;
    f.write_all(&boot)?;

    // Two identical FATs: media/end-of-chain bookkeeping plus one
    // contiguous chain per file, in allocation order from cluster 2.
    let mut fat = vec![0u8; FAT_SECTORS as usize * SECTOR_SIZE];
    fat[0..2].copy_from_slice(&0xFFF8u16.to_le_bytes()); // cluster 0: media
    fat[2..4].copy_from_slice(&0xFFFFu16.to_le_bytes()); // cluster 1: reserved

    let mut root = vec![0u8; FAT_ROOT_SECTORS as usize * SECTOR_SIZE];
    let mut data: Vec<u8> = Vec::new();
    let mut next_cluster = README_CLUSTER;
    for (i, (name, content)) in files.iter().enumerate() {
        let (base, ext) = split_8_3(name)?;
        let clusters = content.len().max(1).div_ceil(cluster_bytes);
        let last = next_cluster as usize + clusters;
        if last > FAT_CLUSTERS as usize + 2 {
            return Err(std::io::Error::new(
                ErrorKind::InvalidInput,
                "files do not fit the FAT16 data region",
            ));
        }
        for c in 0..clusters {
            let cluster = next_cluster + c as u32;
            let value = if c + 1 == clusters {
                0xFFFFu16 // end of chain
            } else {
                (cluster + 1) as u16
            };
            let at = cluster as usize * 2;
            fat[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        let entry = &mut root[i * 32..i * 32 + 32];
        entry[0..8].copy_from_slice(&base);
        entry[8..11].copy_from_slice(&ext);
        entry[11] = 0x20; // archive
        entry[26..28].copy_from_slice(&(next_cluster as u16).to_le_bytes());
        entry[28..32].copy_from_slice(&(content.len() as u32).to_le_bytes());

        data.extend_from_slice(content);
        data.resize(data.len() + clusters * cluster_bytes - content.len(), 0);
        next_cluster += clusters as u32;
    }
    f.write_all(&fat)?;
    f.write_all(&fat)?;
    f.write_all(&root)?;
    f.write_all(&data)?;
    f.sync_all()?;
    Ok(())
}

/// Read one file out of a FAT16 disk image (host-side store reads —
/// the real-SSH push lane's "what did the guest actually write?" check,
/// through the same `fat` reader the kernel mounts with). The buffer is
/// bounded by `cap`; over it is an error, never a truncation.
pub(crate) fn read_disk_file(path: &Path, file: &str, cap: usize) -> std::io::Result<Vec<u8>> {
    let image = MemImage::from_vec(std::fs::read(path)?);
    let fs = fat::Fat16::mount(&image)
        .map_err(|e| std::io::Error::other(format!("fat::Fat16::mount: {e:?}")))?;
    let mut buf = vec![0u8; cap];
    let n = fs
        .read_file(file, &mut buf)
        .map_err(|e| std::io::Error::other(format!("read {file}: {e:?}")))?;
    buf.truncate(n);
    Ok(buf)
}

/// `"NAME.EXT"` → the fixed 8+3 bytes a FAT root entry holds (upper
/// case, space padded). Anything else is refused: this writer never
/// invents an LFN entry.
fn split_8_3(name: &str) -> std::io::Result<([u8; 8], [u8; 3])> {
    use std::io::ErrorKind;
    let (base, ext) = match name.split_once('.') {
        Some((base, ext)) => (base, ext),
        None => (name, ""),
    };
    if base.is_empty()
        || base.len() > 8
        || ext.len() > 3
        || base.contains('.')
        || !base.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            format!("{name} is not 8.3-encodable"),
        ));
    }
    let mut out_base = [b' '; 8];
    let mut out_ext = [b' '; 3];
    for (slot, byte) in out_base.iter_mut().zip(base.bytes()) {
        *slot = byte.to_ascii_uppercase();
    }
    for (slot, byte) in out_ext.iter_mut().zip(ext.bytes()) {
        *slot = byte.to_ascii_uppercase();
    }
    Ok((out_base, out_ext))
}

/// Create the 64 MiB **blank target** image: all zeros except the
/// wipe-marker [`TARGET_DISK_MAGIC`] + checksum at LBA0's bootstrap
/// area — no BPB, no `55 AA`, so it is never bootable, and it is
/// clearly *not* the source disk. The kernel's `ata::probe_target`
/// requires exactly this marker before the installer touches a disk
/// (fail-closed: an unmarked second disk is ignored, never wiped).
pub(crate) fn write_target_image(path: &Path) -> std::io::Result<()> {
    let mut img = vec![0u8; DISK_IMAGE_BYTES as usize];
    let end = DISK_MAGIC_OFFSET + TARGET_DISK_MAGIC.len();
    img[DISK_MAGIC_OFFSET..end].copy_from_slice(TARGET_DISK_MAGIC);
    img[end] = wrapping_sum(TARGET_DISK_MAGIC);
    std::fs::write(path, img)
}

/// In-memory disk image behind both block traits the repo's disk
/// crates speak — `fat::BlockDevice` (format/mount/copy/verify) and
/// `gptwire::Device` (GPT parse) — so every host-side check runs
/// through the same code paths the kernel runs, over plain bytes.
/// Interior mutability (`RefCell`) because both traits take `&self`
/// for writes (the kernel's adapter writes hardware through `&self`
/// too — same shape). Writes are plain bounds-checked copies.
pub(crate) struct MemImage(RefCell<Vec<u8>>);

impl MemImage {
    fn new(len: usize) -> Self {
        Self(RefCell::new(vec![0u8; len]))
    }

    pub(crate) fn from_vec(data: Vec<u8>) -> Self {
        Self(RefCell::new(data))
    }

    fn len(&self) -> u64 {
        self.0.borrow().len() as u64
    }

    /// Copy `[offset, offset+len)` out of the image, `None` when the
    /// range is outside it (the bounds stay checked here, like every
    /// block adapter's).
    pub(crate) fn range(&self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let data = self.0.borrow();
        let start = usize::try_from(offset).ok()?;
        let end = start.checked_add(len)?;
        data.get(start..end).map(<[u8]>::to_vec)
    }
}

/// The one range check both adapters share: aligned whole sectors,
/// non-empty, inside `size`.
fn sector_range_ok(offset: u64, len: usize, size: u64) -> Result<u64, ()> {
    if !offset.is_multiple_of(512) || len == 0 || !len.is_multiple_of(512) {
        return Err(());
    }
    offset
        .checked_add(len as u64)
        .filter(|&end| end <= size)
        .ok_or(())
}

impl fat::BlockDevice for MemImage {
    fn size_bytes(&self) -> u64 {
        self.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), fat::Error> {
        sector_range_ok(offset, buf.len(), self.len()).map_err(|_| fat::Error::OutOfRange)?;
        let data = self.0.borrow();
        buf.copy_from_slice(&data[offset as usize..offset as usize + buf.len()]);
        Ok(())
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), fat::Error> {
        sector_range_ok(offset, buf.len(), self.len()).map_err(|_| fat::Error::OutOfRange)?;
        let mut data = self.0.borrow_mut();
        data[offset as usize..offset as usize + buf.len()].copy_from_slice(buf);
        Ok(())
    }
}

impl gptwire::Device for MemImage {
    fn size_bytes(&self) -> u64 {
        self.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), gptwire::Error> {
        sector_range_ok(offset, buf.len(), self.len()).map_err(|_| gptwire::Error::OutOfRange)?;
        let data = self.0.borrow();
        buf.copy_from_slice(&data[offset as usize..offset as usize + buf.len()]);
        Ok(())
    }

    /// Only for the image: the verifiers have a copy of what is on the disk.
    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), gptwire::Error> {
        sector_range_ok(offset, buf.len(), self.len()).map_err(|_| gptwire::Error::OutOfRange)?;
        let at = offset as usize;
        self.0.borrow_mut()[at..at + buf.len()].copy_from_slice(buf);
        Ok(())
    }
}

/// Write a disk that only has a files' partition, with `entries` on it: absolute
/// paths, a folder before what is in it, and `None` for a folder. The kernel lists
/// them in this order.
pub(crate) fn write_files_image(
    path: &Path,
    entries: &[(&str, Option<&[u8]>)],
) -> Result<(), String> {
    const FIRST: u64 = 2048;
    let image = MemImage::new(DISK_IMAGE_BYTES as usize);
    let part = gptwire::Partition::new(
        filestore::PARTITION_TYPE,
        gptwire::Guid::from_bytes([1; 16]),
        FIRST,
        FIRST + u64::from(filestore::PARTITION_SECTORS) - 1,
    );
    gptwire::write(&image, gptwire::Guid::from_bytes([2; 16]), &[part])
        .map_err(|e| format!("GPT: {e:?}"))?;
    std::fs::write(path, &*image.0.borrow())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;

    let part = FilesPart::open(path)?;
    let mut buf = Box::new([0u8; filestore::RECORD_BYTES]);
    let mut store = filestore::Store::mount(&part, &mut buf, |_, _| {});
    for (slot, (name, data)) in entries.iter().enumerate() {
        let (kind, data) = match data {
            Some(data) => (filestore::Kind::File, *data),
            None => (filestore::Kind::Dir, &[][..]),
        };
        buf.get_mut(filestore::SECTOR..filestore::SECTOR + data.len())
            .ok_or_else(|| format!("{name} is too large"))?
            .copy_from_slice(data);
        if !store.save(&part, &mut buf, slot, kind, name.as_bytes(), data.len()) {
            return Err(format!("cannot save {name}"));
        }
    }
    Ok(())
}

/// A disk with a Debian, small, but with the partitions and the hybrid boot
/// sector of the MacBook2,1's, after `tools/files-partition.sh`: the end of the
/// swap is the files' partition, still full of what was swapped out. Returns
/// the image and that partition's bytes.
pub(crate) fn debian_image() -> Result<(Vec<u8>, std::ops::Range<usize>), gptwire::Error> {
    const SWAP: u64 = 100_352;
    let end = DISK_IMAGE_BYTES / 512 - 2048;
    let files = end - u64::from(filestore::PARTITION_SECTORS);
    let linux = |first: u8| {
        gptwire::Guid::from_bytes([
            first, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47,
            0x7D, 0xE4,
        ])
    };
    let part =
        |number: u8, kind, first, last| gptwire::Partition::new(kind, linux(number), first, last);
    let swap_type = gptwire::Guid::from_bytes([
        0x6D, 0xFD, 0x57, 0x06, 0xAB, 0xA4, 0xC4, 0x43, 0x84, 0xE5, 0x09, 0x33, 0xC8, 0x4B, 0x4F,
        0x4F,
    ]);
    let image = MemImage::from_vec(
        (0..DISK_IMAGE_BYTES as usize)
            .map(|at| (at % 251) as u8 + 1)
            .collect(),
    );
    let parts = [
        part(1, gptwire::TYPE_BIOS_GRUB, 2048, 4095),
        part(2, linux(0xAF), 4096, SWAP - 1),
        part(3, swap_type, SWAP, files - 1),
        part(4, filestore::PARTITION_TYPE, files, end - 1),
    ];
    gptwire::write(&image, linux(0), &parts)?;
    let mut bytes = image.0.into_inner();
    // The boot sector's own table still has the swap as it was.
    for (at, (active, kind, first, count)) in [
        (0, 0xEE, 1, 4095),
        (0x80, 0x83, 4096, SWAP - 4096),
        (0, 0x82, SWAP, end - SWAP),
    ]
    .into_iter()
    .enumerate()
    {
        let entry = &mut bytes[446 + 16 * at..][..16];
        entry[0] = active;
        entry[4] = kind;
        entry[8..12].copy_from_slice(&(first as u32).to_le_bytes());
        entry[12..].copy_from_slice(&(count as u32).to_le_bytes());
    }
    Ok((bytes, files as usize * 512..end as usize * 512))
}

/// One partition (a byte window) of a [`MemImage`], as a read-only
/// `fat::BlockDevice` — the host verifier's p2 mount.
pub(crate) struct PartSlice<'a>(
    pub(crate) &'a MemImage,
    /* first byte */ pub(crate) u64,
    /* bytes */ pub(crate) u64,
);

impl fat::BlockDevice for PartSlice<'_> {
    fn size_bytes(&self) -> u64 {
        self.2
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), fat::Error> {
        if !offset.is_multiple_of(512) || buf.is_empty() || !buf.len().is_multiple_of(512) {
            return Err(fat::Error::OutOfRange);
        }
        fat::checked_end(self.2, offset, buf.len())?;
        let abs = self.1.checked_add(offset).ok_or(fat::Error::OutOfRange)?;
        self.0.read_at(abs, buf)
    }
}

/// G6 host-side proof of the **pushed pack**. The in-container mock captured
/// the bytes the guest actually
/// uploaded (`push-capture.bin`); this function:
///
/// 1. frames the captured HTTP request (`POST /git-receive-pack`,
///    `Content-Length` exact) and parses the v0 command section with
///    `git-pktline` — one `<old> <new> refs/heads/main\0report-status`
///    command (the advertised placeholder as `old`, checked), a flush,
///    then the pack;
/// 2. decodes the pack with `git-pack` (independent of the encoder: the
///    trailer SHA-1 and every object id are re-derived) and requires it
///    to hold **exactly** the local commit's reachable graph — commit,
///    trees, blobs — with the commit's `parent` equal to `.git/shallow`'s
///    fetched head, cross-checked against the `.git` the guest wrote on
///    the source volume (read here through the host `fat` crate);
/// 3. hands the same bytes to **real host git**: `git index-pack
///    --strict`, `cat-file -t/-p` on the pushed commit and `ls-tree -r`
///    (whose line count must equal the pack's path count). That is the
///    independent implementation check the G4 agent used with `git fsck`
///    — a `fsck` here would report the fetched head as a missing parent,
///    which is exactly what a push omits (the server has it).
pub(crate) fn verify_pushed_pack(root: &Path, disk: &Path) -> bool {
    fn fail(msg: impl std::fmt::Display) -> bool {
        eprintln!("smoke-install: push verify failed: {msg}");
        false
    }

    let capture_path = root.join("target/iso-root/push-capture.bin");
    let capture = match std::fs::read(&capture_path) {
        Ok(bytes) => bytes,
        Err(e) => return fail(format_args!("cannot read {}: {e}", capture_path.display())),
    };
    let Some(sep) = capture.windows(4).position(|w| w == b"\r\n\r\n") else {
        return fail("the captured upload has no HTTP head terminator");
    };
    let head = &capture[..sep];
    let body = &capture[sep + 4..];
    if !head.starts_with(b"POST /git-receive-pack HTTP/1.1") {
        return fail("the captured request is not POST /git-receive-pack");
    }
    match header_content_length(head) {
        Some(len) if len == body.len() => {}
        Some(len) => {
            return fail(format_args!(
                "Content-Length {len} but {} body byte(s) were captured",
                body.len()
            ));
        }
        None => return fail("the captured request has no Content-Length"),
    }

    // --- command section (pkt-lines) --------------------------------
    let mut pos = 0usize;
    let command = match git_pktline::decode(body.get(pos..).unwrap_or_default()) {
        git_pktline::Step::Done {
            consumed,
            pkt: git_pktline::Pkt::Data(line),
        } => {
            pos += consumed;
            line
        }
        other => return fail(format_args!("command pkt-line not found: {other:?}")),
    };
    match git_pktline::decode(body.get(pos..).unwrap_or_default()) {
        git_pktline::Step::Done {
            consumed,
            pkt: git_pktline::Pkt::Flush,
        } => pos += consumed,
        other => {
            return fail(format_args!(
                "command section does not end in a flush: {other:?}"
            ));
        }
    }
    let Some(sp1) = command.iter().position(|&b| b == b' ') else {
        return fail("command line has no first separator");
    };
    let Some(old_hex) = command.get(..sp1) else {
        return fail("command line object id truncated");
    };
    let Some(rest) = command.get(sp1 + 1..) else {
        return fail("command line object id truncated");
    };
    let Some(sp2) = rest.iter().position(|&b| b == b' ') else {
        return fail("command line has no second separator");
    };
    let Some(new_hex) = rest.get(..sp2) else {
        return fail("command line new id truncated");
    };
    let Some(tail) = rest.get(sp2 + 1..) else {
        return fail("command line ref truncated");
    };
    let Some(nul) = tail.iter().position(|&b| b == 0) else {
        return fail("command line has no capability NUL");
    };
    let (Some(name), Some(caps)) = (tail.get(..nul), tail.get(nul + 1..)) else {
        return fail("command line ref/caps truncated");
    };
    if old_hex != PUSH_OLD_OID.as_bytes() {
        return fail("command `old` is not the advertised placeholder");
    }
    if name != b"refs/heads/main" {
        return fail("command does not push refs/heads/main");
    }
    if caps.strip_suffix(b"\n").unwrap_or(caps) != b"report-status" {
        return fail("command does not ask for report-status");
    }
    let new_oid = match git_store::parse_oid(new_hex) {
        Ok(oid) => oid,
        Err(_) => return fail("command `new` is not a 40-hex object id"),
    };

    // --- the pack ---------------------------------------------------
    let pack = body.get(pos..).unwrap_or_default();
    if !pack.starts_with(git_pack::PACK_MAGIC.as_slice()) {
        return fail("the body after the flush is not a packfile");
    }
    let (objects, index) = match git_pack::decode_with_index(pack) {
        Ok(decoded) => decoded,
        Err(e) => return fail(format_args!("git-pack refused the pushed pack: {e:?}")),
    };
    if objects.len() != index.len() {
        return fail("the pack index does not cover every object");
    }
    let mut by_oid: std::collections::BTreeMap<[u8; 20], &git_pack::Object> =
        std::collections::BTreeMap::new();
    for object in &objects {
        if by_oid.insert(object.oid(), object).is_some() {
            return fail("the pushed pack holds a duplicate object id");
        }
    }

    // --- the store the guest wrote, read independently --------------
    let image = match std::fs::read(disk) {
        Ok(bytes) => MemImage::from_vec(bytes),
        Err(e) => return fail(format_args!("cannot read {}: {e}", disk.display())),
    };
    let fs = match fat::Fat16::mount(&image) {
        Ok(fs) => fs,
        Err(e) => return fail(format_args!("source volume does not mount: {e:?}")),
    };
    let mut buf = vec![0u8; 64 * 1024];
    let n = match fs.read_file("/.git/refs/heads/main", &mut buf) {
        Ok(n) => n,
        Err(e) => return fail(format_args!("/.git/refs/heads/main: {e:?}")),
    };
    let ref_oid = match git_store::parse_ref(&buf[..n]) {
        Ok(oid) => oid,
        Err(_) => return fail("/.git/refs/heads/main is not a 40-hex ref"),
    };
    if ref_oid != new_oid {
        return fail(format_args!(
            "command `new` {} is not the local ref {}",
            hex40(&new_oid),
            hex40(&ref_oid)
        ));
    }
    let n = match fs.read_file("/.git/shallow", &mut buf) {
        Ok(n) => n,
        Err(e) => return fail(format_args!("/.git/shallow: {e:?}")),
    };
    let base_oid = match git_store::parse_ref(&buf[..n]) {
        Ok(oid) => oid,
        Err(_) => return fail("/.git/shallow is not a 40-hex ref"),
    };
    // The advertised head itself, as the guest stored it (a zlib loose
    // object). It is *not* in the pack — a push omits what the server
    // already has — but seeding it lets real `git index-pack --strict`
    // run its connectivity check against server-like state instead of
    // failing on exactly that correct omission.
    let mut loose_path = Vec::from(&b"/.git/"[..]);
    loose_path.extend_from_slice(&git_store::loose_path(&base_oid));
    let loose_path = match std::str::from_utf8(&loose_path) {
        Ok(path) => path.to_string(),
        Err(_) => return fail("loose object path is not ASCII"),
    };
    let n = match fs.read_file(&loose_path, &mut buf) {
        Ok(n) => n,
        Err(e) => return fail(format_args!("{loose_path}: {e:?}")),
    };
    let base_object = buf[..n].to_vec();

    // --- exact reachable set ---------------------------------------
    let Some(commit) = by_oid.get(&new_oid) else {
        return fail("the pushed pack does not contain the local commit");
    };
    if commit.kind != git_pack::Kind::Commit {
        return fail("the local ref object is not a commit");
    }
    if !commit_parent_is(&commit.data, &base_oid) {
        return fail("the pushed commit's parent is not the shallow boundary");
    }
    let root_tree = match git_pack::parse_commit_tree(&commit.data) {
        Ok(tree) => tree,
        Err(e) => return fail(format_args!("pushed commit refused: {e:?}")),
    };
    let TreeWalkStats {
        mut reachable,
        trees,
        blobs,
        paths,
    } = match walk_pushed_tree(&by_oid, root_tree) {
        Ok(stats) => stats,
        Err(e) => return fail(e),
    };
    reachable.insert(new_oid, git_pack::Kind::Commit);
    if reachable.len() != objects.len() {
        return fail(format_args!(
            "pack holds {} object(s) but only {} are reachable from the pushed commit",
            objects.len(),
            reachable.len()
        ));
    }
    for (oid, kind) in &reachable {
        match by_oid.get(oid) {
            Some(object) if object.kind == *kind => {}
            Some(_) => return fail("a reachable object has the wrong type in the pack"),
            None => return fail("a reachable object is missing from the pack"),
        }
    }
    println!(
        "smoke-install: push pack ok — {} object(s) reachable from {}, \
         pack {} B (1 commit, {} tree(s), {} blob(s) at {} path(s), parent {} = .git/shallow)",
        objects.len(),
        hex40(&new_oid),
        pack.len(),
        trees,
        blobs,
        paths,
        hex40(&base_oid),
    );

    // --- independent implementation: real host git ------------------
    let commit_hex = hex40(&new_oid);
    let tree_hex = hex40(&root_tree);
    let base_hex = hex40(&base_oid);
    if !host_git_accepts_pack(
        root,
        pack,
        &commit_hex,
        &tree_hex,
        paths,
        &base_oid,
        &base_object,
    ) {
        return false;
    }
    println!(
        "smoke-install: host git accepted the pushed pack (index-pack --strict with the \
         advertised head {base_hex} seeded as the shallow boundary, cat-file commit \
         {commit_hex}, ls-tree -r {tree_hex} = {paths} path(s))"
    );
    true
}

/// Object and path counts from a pushed commit's root tree. `reachable`,
/// `trees` and `blobs` count unique objects, while `paths` counts leaf
/// entry occurrences, exactly as `git ls-tree -r` does.
struct TreeWalkStats {
    reachable: std::collections::BTreeMap<[u8; 20], git_pack::Kind>,
    trees: usize,
    blobs: usize,
    paths: usize,
}

/// Walk every tree entry occurrence, but retain each reachable object only
/// once: a shared subtree is one pack object reached from multiple paths.
fn walk_pushed_tree(
    by_oid: &std::collections::BTreeMap<[u8; 20], &git_pack::Object>,
    root_tree: [u8; 20],
) -> Result<TreeWalkStats, String> {
    let mut reachable = std::collections::BTreeMap::new();
    reachable.insert(root_tree, git_pack::Kind::Tree);
    let mut pending = vec![root_tree];
    let mut paths = 0usize;
    while let Some(tree_oid) = pending.pop() {
        let Some(tree) = by_oid.get(&tree_oid) else {
            return Err(format!(
                "tree {} is missing from the pack",
                hex40(&tree_oid)
            ));
        };
        if tree.kind != git_pack::Kind::Tree {
            return Err(format!("{} is not a tree", hex40(&tree_oid)));
        }
        let mut offset = 0usize;
        while offset < tree.data.len() {
            let (entry, consumed) = match git_pack::parse_tree_entry(&tree.data[offset..]) {
                Ok(parsed) => parsed,
                Err(e) => return Err(format!("pushed tree refused: {e:?}")),
            };
            offset = match offset.checked_add(consumed) {
                Some(next) => next,
                None => return Err("tree entry offset overflow".into()),
            };
            match entry.mode {
                git_pack::EntryMode::Tree => {
                    reachable.entry(entry.oid).or_insert(git_pack::Kind::Tree);
                    pending.push(entry.oid);
                }
                git_pack::EntryMode::Blob
                | git_pack::EntryMode::Executable
                | git_pack::EntryMode::Symlink => {
                    reachable.entry(entry.oid).or_insert(git_pack::Kind::Blob);
                    paths += 1;
                }
                // The store skips gitlinks (their commit is not in a
                // shallow fetch); one appearing in the pushed pack is a
                // graph this proof cannot vouch for.
                git_pack::EntryMode::Gitlink => {
                    return Err("the pushed tree names a gitlink".into());
                }
            }
        }
    }
    let trees = reachable
        .values()
        .filter(|kind| **kind == git_pack::Kind::Tree)
        .count();
    let blobs = reachable
        .values()
        .filter(|kind| **kind == git_pack::Kind::Blob)
        .count();
    Ok(TreeWalkStats {
        reachable,
        trees,
        blobs,
        paths,
    })
}

/// Lowercase hex of an object id (host-side reporting).
fn hex40(oid: &[u8; 20]) -> String {
    String::from_utf8_lossy(&git_store::hex_oid(oid)).into_owned()
}

/// True when a commit object's second line is exactly `parent <oid>`
/// (git's commit format: `tree`, then zero or more `parent` lines).
fn commit_parent_is(data: &[u8], parent: &[u8; 20]) -> bool {
    let mut lines = data.split(|&b| b == b'\n');
    let _tree = lines.next();
    let Some(line) = lines.next() else {
        return false;
    };
    let Some(hex) = line.strip_prefix(b"parent ") else {
        return false;
    };
    match git_store::parse_oid(hex) {
        Ok(oid) => oid == *parent,
        Err(_) => false,
    }
}

/// Hand the pushed pack to **real host `git`** in a throwaway bare repo:
/// `index-pack --strict` (pack checksum, object hashes, link and
/// connectivity checks), `cat-file -t/-p` on the pushed commit (type +
/// tree line) and `ls-tree -r` (whose line count must equal the pack's
/// path count).
///
/// The pack's parent commit is deliberately absent — it is the server's
/// own head, which a push never resends. To let `--strict`'s
/// connectivity check pass **for the right reason**, the advertised head
/// (`base`, read from the guest's own `.git/objects` as its zlib bytes)
/// is seeded as a loose object and named in `$GIT_DIR/shallow`: exactly
/// the state a real server is in (it has the old head, and this clone is
/// shallow there), so the check proves the pushed pack completes that
/// graph rather than merely decoding.
fn host_git_accepts_pack(
    root: &Path,
    pack: &[u8],
    commit_hex: &str,
    tree_hex: &str,
    paths: usize,
    base: &[u8; 20],
    base_object: &[u8],
) -> bool {
    fn fail(msg: impl std::fmt::Display) -> bool {
        eprintln!("smoke-install: host git check failed: {msg}");
        false
    }
    let dir = root.join("target/push-check");
    let _ = std::fs::remove_dir_all(&dir);
    let run = |args: &[&str]| -> Result<std::process::Output, std::io::Error> {
        Command::new("git")
            .arg("--git-dir")
            .arg(&dir)
            .args(args)
            .output()
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(format_args!("cannot create {}: {e}", dir.display()));
    }
    match Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&dir)
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            return fail(format_args!(
                "git init failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Err(e) => return fail(format_args!("cannot run git: {e}")),
    }
    let pack_dir = dir.join("objects/pack");
    if let Err(e) = std::fs::create_dir_all(&pack_dir) {
        return fail(format_args!("cannot create {}: {e}", pack_dir.display()));
    }
    // Seed the server's advertised head + the shallow boundary (see the
    // function docs). The bytes are the guest's own zlib loose object,
    // copied verbatim — git's loose-object layout.
    let base_hex = hex40(base);
    let Some((prefix, suffix)) = base_hex.split_at_checked(2) else {
        return fail("object id is too short");
    };
    let loose_dir = dir.join("objects").join(prefix);
    if let Err(e) = std::fs::create_dir_all(&loose_dir) {
        return fail(format_args!("cannot create {}: {e}", loose_dir.display()));
    }
    if let Err(e) = std::fs::write(loose_dir.join(suffix), base_object) {
        return fail(format_args!("cannot seed the advertised head: {e}"));
    }
    if let Err(e) = std::fs::write(dir.join("shallow"), format!("{base_hex}\n")) {
        return fail(format_args!("cannot write the shallow boundary: {e}"));
    }
    let pack_path = pack_dir.join("pack-reemplazo.pack");
    if let Err(e) = std::fs::write(&pack_path, pack) {
        return fail(format_args!("cannot write the pack: {e}"));
    }
    let pack_arg = pack_path.display().to_string();
    match run(&["index-pack", "--strict", &pack_arg]) {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            return fail(format_args!(
                "git index-pack --strict refused the pack: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Err(e) => return fail(format_args!("cannot run git index-pack: {e}")),
    }
    match run(&["cat-file", "-t", commit_hex]) {
        Ok(out) if out.status.success() && out.stdout.trim_ascii() == b"commit" => {}
        Ok(out) => {
            return fail(format_args!(
                "git cat-file -t {commit_hex} did not answer `commit` ({} {})",
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Err(e) => return fail(format_args!("cannot run git cat-file: {e}")),
    }
    match run(&["cat-file", "-p", commit_hex]) {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            if !text.lines().any(|line| line == format!("tree {tree_hex}")) {
                return fail("git cat-file -p does not name the pushed tree");
            }
        }
        Ok(out) => {
            return fail(format_args!(
                "git cat-file -p failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Err(e) => return fail(format_args!("cannot run git cat-file: {e}")),
    }
    match run(&["ls-tree", "-r", commit_hex]) {
        Ok(out) if out.status.success() => {
            let lines = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count();
            if lines != paths {
                return fail(format_args!(
                    "git ls-tree -r lists {lines} path(s), the pack's trees hold {paths}"
                ));
            }
        }
        Ok(out) => {
            return fail(format_args!(
                "git ls-tree -r failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Err(e) => return fail(format_args!("cannot run git ls-tree: {e}")),
    }
    let _ = std::fs::remove_dir_all(&dir);
    true
}

/// `/APPS` on the system partition has the programs of `archive`, byte by byte,
/// and nothing else. Returns how many.
pub(crate) fn installed_programs<D: fat::BlockDevice>(
    fs: &fat::Fat16<'_, D>,
    archive: &[u8],
) -> Result<usize, String> {
    use mmpolicy::apps;
    let programs = apps::read_archive(archive)?;
    let mut found = Vec::new();
    match fs.read_dir(apps::DIR, |item| found.push(item)) {
        Err(fat::Error::NotFound) if programs.is_empty() => return Ok(0),
        result => result.map_err(|e| format!("{}: {e:?}", apps::DIR))?,
    }
    for item in &found {
        let known = apps::Name::from_short(&item.short).and_then(|name| programs.find(name));
        if known.is_none() {
            let name = String::from_utf8_lossy(&item.short);
            return Err(format!("{} has {name:?}, not in the image", apps::DIR));
        }
    }
    for (name, want) in programs.iter() {
        let mut path = [0; apps::MAX_PATH];
        let path = name.path(&mut path);
        let mut got = vec![0; want.len()];
        match fs.read_file(path, &mut got) {
            Ok(n) if n == want.len() && got == want => {}
            Ok(n) => return Err(format!("{path} differs ({n} bytes read)")),
            Err(e) => return Err(format!("{path}: {e:?}")),
        }
    }
    Ok(found.len())
}

/// Host-side verification of `target.img` after the VM passed —
/// asserted after QEMU exits. Parses the
/// GPT with `gptwire` (independent of the kernel process that wrote
/// it — a different process, and the kernel's own write already had
/// to survive `gptwire::read` *inside the guest* first), checks the
/// p1/p2 layout the installer promised, mounts p2 through `fat` and
/// requires both payload files byte-exact. `fixtures`: the source volume's
/// README has to be there too. Returns `false` (with a
/// reason) on any mismatch.
pub(crate) fn verify_installed_image(path: &Path, fixtures: bool) -> bool {
    fn fail(msg: impl core::fmt::Display) -> bool {
        eprintln!("smoke-install: host verify failed: {msg}");
        false
    }

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => return fail(format_args!("cannot read {}: {e}", path.display())),
    };
    let img = MemImage::from_vec(data);
    let gpt = match gptwire::read(&img) {
        Ok(g) => g,
        Err(e) => return fail(format_args!("target GPT: {e:?}")),
    };
    let Some((_, last_usable)) = gptwire::usable_range(img.len()) else {
        return fail("target too small for the fixed GPT layout");
    };
    let partitions = gpt.partitions();
    if partitions.len() != 4 {
        return fail(format_args!(
            "expected 4 partitions, found {}",
            partitions.len()
        ));
    }
    let p1 = partitions
        .iter()
        .find(|p| p.type_guid == gptwire::TYPE_BIOS_GRUB);
    let p2 = partitions
        .iter()
        .find(|p| p.type_guid == gptwire::TYPE_BASIC_DATA);
    let p3 = partitions
        .iter()
        .find(|p| p.type_guid == filestore::PARTITION_TYPE);
    let p4 = partitions
        .iter()
        .find(|p| p.type_guid == gptwire::Guid::from_bytes(driver_wire::store::PARTITION_TYPE));
    let (Some(p1), Some(p2), Some(p3), Some(p4)) = (p1, p2, p3, p4) else {
        return fail("bios_grub / basic-data / files / drivers partition missing");
    };
    if (p1.first_lba, p1.last_lba) != (P1_FIRST_LBA, P1_LAST_LBA) {
        return fail(format_args!("p1 is {}..{}", p1.first_lba, p1.last_lba));
    }
    if p2.first_lba != P2_FIRST_LBA {
        return fail(format_args!("p2 is {}..{}", p2.first_lba, p2.last_lba));
    }
    let files = u64::from(filestore::PARTITION_SECTORS);
    let drivers = u64::from(driver_wire::store::SMALL_SECTORS);
    // On this small disk p2 takes all it can, up to a whole MiB before p3.
    if p3.first_lba != (last_usable + 1 - files - drivers) / 2048 * 2048
        || p3.first_lba != p2.last_lba + 1
        || p3.last_lba - p3.first_lba + 1 != files
    {
        return fail(format_args!("p3 is {}..{}", p3.first_lba, p3.last_lba));
    }
    if p4.first_lba != p3.last_lba + 1 || p4.last_lba - p4.first_lba + 1 != drivers {
        return fail(format_args!("p4 is {}..{}", p4.first_lba, p4.last_lba));
    }

    // Mount p2 and require the network installer's final state
    // byte-exact: the payload README, and the installed kernel
    // against the **built kernel binary** on this host — ground truth
    // a corrupted download the guest could not detect still fails.
    let part = PartSlice(
        &img,
        p2.first_lba * 512,
        (p2.last_lba - p2.first_lba + 1) * 512,
    );
    let fs = match fat::Fat16::mount(&part) {
        Ok(fs) => fs,
        Err(e) => return fail(format_args!("p2 does not mount as FAT16: {e:?}")),
    };
    if fixtures {
        let mut buf = [0u8; 64];
        let n = match fs.read_file("/README.TXT", &mut buf) {
            Ok(n) => n,
            Err(e) => return fail(format_args!("/README.TXT: {e:?}")),
        };
        if n != README_CONTENT.len() || buf[..n] != *README_CONTENT {
            return fail(format_args!(
                "/README.TXT read back {n} bytes, expected exactly {}",
                README_CONTENT.len()
            ));
        }
    }
    let built = match std::fs::read(repo_root().join("target/x86_64-unknown-none/release/kernel")) {
        Ok(bytes) => bytes,
        Err(e) => return fail(format_args!("cannot read the built kernel: {e}")),
    };
    let mut buf = vec![0u8; built.len()];
    let n = match fs.read_file("/KERNEL.ELF", &mut buf) {
        Ok(n) => n,
        Err(e) => return fail(format_args!("/KERNEL.ELF: {e:?}")),
    };
    if n != built.len() || buf[..n] != built[..] {
        return fail(format_args!(
            "/KERNEL.ELF read back {n} bytes, expected the built kernel's {}",
            built.len()
        ));
    }
    // An ISO with the desktop installs it as well.
    let desktop = repo_root().join("target/iso-root/boot/desktop.elf");
    if desktop.exists() {
        let Ok(want) = std::fs::read(&desktop) else {
            return fail(format_args!("cannot read {}", desktop.display()));
        };
        let mut got = vec![0u8; want.len()];
        match fs.read_file("/DESKTOP.ELF", &mut got) {
            Ok(n) if n == want.len() && got == want => {}
            Ok(n) => return fail(format_args!("/DESKTOP.ELF differs ({n} bytes read)")),
            Err(e) => return fail(format_args!("/DESKTOP.ELF: {e:?}")),
        }
    }
    // And the programs its desktop opens: these files, no other one.
    let archive = repo_root().join("target/iso-root/boot/apps.tar");
    if archive.exists() {
        let checked = std::fs::read(&archive)
            .map_err(|e| format!("cannot read {}: {e}", archive.display()))
            .and_then(|tar| installed_programs(&fs, &tar));
        match checked {
            Ok(count) => println!("smoke-install: /APPS has the image's {count} programs"),
            Err(e) => return fail(e),
        }
    }
    // I1b: the disk is *bootable*, not merely populated — LBA0 must be
    // the patched GRUB boot.img and p1 must hold core.img (compared
    // against the ISO-build artifact byte-for-byte, with the same block
    // list the kernel computes; see `verify_grub_image`).
    if let Err(e) = verify_grub_image(&img, p1.first_lba, p2) {
        return fail(e);
    }
    println!(
        "smoke-install: host verify ok — GPT + FAT16 p2 + installed kernel byte-exact ({} B) \
         + GRUB boot.img/core.img on LBA0/p1",
        built.len()
    );
    true
}

/// The start of the disk as it was before the install, kept on the new system.
pub(crate) fn old_start(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let img = MemImage::from_vec(data);
    let gpt = gptwire::read(&img).map_err(|e| format!("GPT: {e:?}"))?;
    let p2 = gpt
        .partitions()
        .iter()
        .find(|p| p.type_guid == gptwire::TYPE_BASIC_DATA)
        .ok_or("no system partition")?;
    let part = PartSlice(
        &img,
        p2.first_lba * 512,
        (p2.last_lba - p2.first_lba + 1) * 512,
    );
    let fs = fat::Fat16::mount(&part).map_err(|e| format!("p2: {e:?}"))?;
    let mut out = vec![0u8; P2_FIRST_LBA as usize * 512];
    let n = fs
        .read_file("/OLDSTART.BIN", &mut out)
        .map_err(|e| format!("/OLDSTART.BIN: {e:?}"))?;
    out.truncate(n);
    Ok(out)
}

/// The files' partition of an installed image, for `filestore`, or the one for
/// drivers.
pub(crate) struct FilesPart {
    path: std::path::PathBuf,
    first: u64,
}

impl FilesPart {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        Self::find(path, filestore::PARTITION_TYPE.to_bytes()).map(|(part, _)| part)
    }

    /// The partition for drivers, and its sectors, for `driver_wire::store`.
    pub(crate) fn drivers(path: &Path) -> Result<(Self, u32), String> {
        Self::find(path, driver_wire::store::PARTITION_TYPE)
    }

    fn find(path: &Path, kind: [u8; 16]) -> Result<(Self, u32), String> {
        let data =
            std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let gpt = gptwire::read(&MemImage::from_vec(data)).map_err(|e| format!("GPT: {e:?}"))?;
        let part = gpt
            .partitions()
            .iter()
            .find(|p| p.type_guid.to_bytes() == kind)
            .ok_or("the disk has no such partition")?;
        let sectors = u32::try_from(part.last_lba - part.first_lba + 1)
            .map_err(|_| "the partition is too large")?;
        let first = part.first_lba;
        let path = path.into();
        Ok((Self { path, first }, sectors))
    }

    fn at(&self, sector: u32) -> std::io::Result<std::fs::File> {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)?;
        file.seek(SeekFrom::Start((self.first + u64::from(sector)) * 512))?;
        Ok(file)
    }

    /// Every file on it.
    pub(crate) fn files(&self) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut buf = Box::new([0u8; filestore::RECORD_BYTES]);
        filestore::Store::mount(self, &mut buf, |_, record| {
            files.insert(
                String::from_utf8_lossy(record.path).into_owned(),
                record.data.to_vec(),
            );
        });
        files
    }

    /// What the system keeps of the account, as `driver_wire::record` has it.
    pub(crate) fn session(&self) -> Option<Vec<u8>> {
        let mut buf = Box::new([0u8; filestore::RECORD_BYTES]);
        filestore::load_session(self, &mut buf).map(<[u8]>::to_vec)
    }

    pub(crate) fn save_session(&self, session: &[u8]) -> Result<(), String> {
        let mut buf = Box::new([0u8; filestore::RECORD_BYTES]);
        filestore::save_session(self, &mut buf, session)
            .then_some(())
            .ok_or("cannot save a session on the disk".into())
    }

    /// Cut the power in the middle of saving `path`.
    pub(crate) fn cut_save(&self, path: &str) -> Result<(), String> {
        struct Cut<'a>(&'a FilesPart);
        impl filestore::Disk for Cut<'_> {
            fn read(&self, sector: u32, out: &mut [u8]) -> bool {
                self.0.read(sector, out)
            }
            fn write(&self, sector: u32, data: &[u8]) -> bool {
                self.0.write(sector, &data[..filestore::SECTOR]);
                false
            }
            fn flush(&self) -> bool {
                false
            }
        }
        let mut buf = Box::new([0u8; filestore::RECORD_BYTES]);
        let mut slot = None;
        let mut store = filestore::Store::mount(self, &mut buf, |at, record| {
            if record.path == path.as_bytes() {
                slot = Some(at);
            }
        });
        let slot = slot.ok_or_else(|| format!("{path} is not on the disk"))?;
        buf[filestore::SECTOR..].fill(b'?');
        let kind = filestore::Kind::File;
        if store.save(&Cut(self), &mut buf, slot, kind, path.as_bytes(), 900) {
            return Err("the interrupted save went through".into());
        }
        Ok(())
    }
}

impl filestore::Disk for FilesPart {
    fn read(&self, sector: u32, out: &mut [u8]) -> bool {
        self.at(sector).and_then(|mut f| f.read_exact(out)).is_ok()
    }

    fn write(&self, sector: u32, data: &[u8]) -> bool {
        self.at(sector).and_then(|mut f| f.write_all(data)).is_ok()
    }

    fn flush(&self) -> bool {
        true
    }
}

/// Host-side proof of I1b's **bootability bytes**:
/// rebuild what the kernel's `install_grub` must have written
/// from the ISO-build artifacts (`target/iso-root/boot/grubpayload.bin`
/// = `boot.img ‖ core.img`, produced by `grub-mkimage` in the tools
/// image) and compare it with the image on disk:
///
/// - LBA0: the artifact's `boot.img` with the BPB + NT-magic/partition
///   area preserved from the image itself, `kernel_sector` =
///   p1's first LBA (unaligned u64 LE at 0x5c), `boot_drive = 0xFF`,
///   and the hard-disk drive-check workaround (`0x66..0x68` = `nop;
///   nop`) — `grub-setup`'s exact patch set.
/// - p1: `core.img` padded to whole sectors with the block list at
///   488..512 patched (`term`, `start = p1_first + 1`, `len =
///   sectors - 1`, `segment = 0x820`) — the contiguous-embedding block
///   list `grub-setup` emits for a `bios_grub` partition.
/// - The partition table is a hybrid one, written out here byte by byte: `0xEE`
///   up to p2, then p2 active.
pub(crate) fn verify_grub_image(
    img: &MemImage,
    p1_first: u64,
    p2: &gptwire::Partition,
) -> Result<(), String> {
    const BOOT_BYTES: usize = 512;
    const CORE_CAP: usize = 1 << 20;
    let path = repo_root().join("target/iso-root/boot/grubpayload.bin");
    let artifact =
        std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if artifact.len() < 2 * BOOT_BYTES || artifact.len() > BOOT_BYTES + CORE_CAP {
        return Err(format!(
            "grubpayload.bin is {} B, outside the 1 KiB..=1 MiB+512 B contract",
            artifact.len()
        ));
    }
    let (boot_art, core_art) = artifact.split_at(BOOT_BYTES);
    let core_sectors = core_art.len().div_ceil(BOOT_BYTES);
    let rest = core_sectors
        .checked_sub(1)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or("core.img block-list length does not fit u16")?;

    // --- LBA0: patched boot.img ---
    let mbr = img.range(0, BOOT_BYTES).ok_or("LBA0 out of range")?;
    let mut expected = boot_art.to_vec();
    expected[0x03..0x5a].copy_from_slice(&mbr[0x03..0x5a]);
    expected[0x1b8..0x1fe].copy_from_slice(&mbr[0x1b8..0x1fe]);
    expected[0x5c..0x64].copy_from_slice(&p1_first.to_le_bytes());
    expected[0x64] = 0xFF;
    expected[0x66] = 0x90;
    expected[0x67] = 0x90;
    if mbr != expected {
        return Err("LBA0 is not the patched GRUB boot.img".into());
    }
    let word = |n: u64| (n as u32).to_le_bytes();
    let table = [
        [0, 0, 1, 0],
        [0xEE, 0xFE, 0xFF, 0xFF],
        word(1),
        word(p2.first_lba - 1),
        [0x80, 0xFE, 0xFF, 0xFF],
        [0x0E, 0xFE, 0xFF, 0xFF],
        word(p2.first_lba),
        word(p2.last_lba - p2.first_lba + 1),
    ]
    .concat();
    if mbr[0x1be..0x1de] != table[..] || mbr[0x1de..0x1fe] != [0; 32] {
        return Err("LBA0 does not mark p2 as the partition to start from".into());
    }
    if mbr[510..512] != [0x55, 0xAA] {
        return Err("LBA0 has no boot signature".into());
    }

    // --- p1: patched core.img, whole sectors ---
    let mut core = core_art.to_vec();
    core.resize(core_sectors * BOOT_BYTES, 0);
    core[488..500].fill(0); // block-list terminator
    core[500..508].copy_from_slice(&(p1_first + 1).to_le_bytes());
    core[508..510].copy_from_slice(&rest.to_le_bytes());
    core[510..512].copy_from_slice(&0x0820u16.to_le_bytes());
    let on_disk = img
        .range(p1_first * BOOT_BYTES as u64, core.len())
        .ok_or("p1 (bios_grub) is outside the image")?;
    if on_disk != core {
        return Err("p1 does not hold the patched GRUB core.img".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_programs_are_the_images_and_no_other() {
        let elf = [&b"\x7fELF"[..], &[7; 9000]].concat();
        let archive = crate::apps::archive(&[("DRIVERS", elf.clone())]).unwrap();

        let img = MemImage::new(DISK_IMAGE_BYTES as usize);
        let options = fat::FormatOpts {
            label: b"REEMPLAZO  ",
            volume_id: 1,
            hidden_sectors: 0,
            min_sectors_per_cluster: 16,
        };
        fat::format_fat16(&img, &options).unwrap();
        let fs = fat::Fat16::mount(&img).unwrap();
        assert!(installed_programs(&fs, &archive).is_err(), "no directory");
        fs.write_file_all("/APPS/DRIVERS.ELF", &elf, SOURCE_STAMP)
            .unwrap();
        assert_eq!(installed_programs(&fs, &archive), Ok(1));
        fs.write_file("/APPS/DRIVERS.ELF", &elf[..9000], SOURCE_STAMP)
            .unwrap();
        assert!(installed_programs(&fs, &archive).is_err(), "cut short");
        fs.write_file("/APPS/DRIVERS.ELF", &elf, SOURCE_STAMP)
            .unwrap();
        fs.write_file("/APPS/TESTAPP.ELF", &elf, SOURCE_STAMP)
            .unwrap();
        assert!(installed_programs(&fs, &archive).is_err(), "one more");
    }

    /// Host-side proof of the formatter↔reader contract, before any VM
    /// runs: the image `write_disk_image` emits must mount through the
    /// same `fat` crate the kernel uses and yield `/README.TXT`
    /// byte-for-byte, with the probe magic inside the boot-code area
    /// and the FAT signature where `mount` looks for it.
    #[test]
    fn disk_image_is_a_readable_fat16_volume() {
        let path = std::env::temp_dir().join(format!(
            "reemplazo-fs1-{:016x}.img",
            checkout_hash(&repo_root())
        ));
        write_disk_image(&path).expect("disk image written");
        let data = std::fs::read(&path).expect("disk image readable");
        assert_eq!(data.len() as u64, DISK_IMAGE_BYTES);

        struct Slice<'a>(&'a [u8]);
        impl fat::BlockDevice for Slice<'_> {
            fn size_bytes(&self) -> u64 {
                self.0.len() as u64
            }
            fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), fat::Error> {
                if !offset.is_multiple_of(512) || buf.is_empty() || !buf.len().is_multiple_of(512) {
                    return Err(fat::Error::OutOfRange);
                }
                let end = offset
                    .checked_add(buf.len() as u64)
                    .ok_or(fat::Error::OutOfRange)?;
                if end > self.0.len() as u64 {
                    return Err(fat::Error::OutOfRange);
                }
                let start = offset as usize;
                buf.copy_from_slice(&self.0[start..start + buf.len()]);
                Ok(())
            }
        }

        let dev = Slice(&data);
        let fs = fat::Fat16::mount(&dev).expect("image mounts as FAT16");
        let mut buf = [0u8; 64];
        let n = fs.read_file("/README.TXT", &mut buf).expect("README.TXT");
        assert_eq!(&buf[..n], README_CONTENT);

        // The probe contract: magic + checksum in the bootstrap area,
        // BPB untouched, signature at the end of the sector.
        let end = DISK_MAGIC_OFFSET + DISK_MAGIC.len();
        assert_eq!(&data[DISK_MAGIC_OFFSET..end], DISK_MAGIC);
        assert_eq!(data[end], magic_checksum());
        assert_eq!(&data[0..11], b"\xEB<\x90MSDOS5.0");
        assert_eq!(data[510], 0x55);
        assert_eq!(data[511], 0xAA);
    }

    /// The SSH lane's volumes are **ordinary** volumes: no source magic,
    /// but still a spec-shaped FAT16 volume that mounts and serves its
    /// files. The kernel reads the sshd/probe key files from such a
    /// volume (a real MacBook's boot disk has no marker either), and the
    /// absence of the magic is what keeps the installer proofs — and
    /// their two 1.8 MB pushes — out of the SSH lane.
    #[test]
    fn an_unmarked_fat16_volume_mounts_and_carries_no_source_magic() {
        let path = std::env::temp_dir().join(format!(
            "reemplazo-unmarked-{:016x}.img",
            checkout_hash(&repo_root())
        ));
        write_fat16_image(&path, &[("README.TXT", README_CONTENT)], false)
            .expect("unmarked image written");
        let data = std::fs::read(&path).expect("unmarked image readable");
        assert_eq!(data.len() as u64, DISK_IMAGE_BYTES);

        struct Slice<'a>(&'a [u8]);
        impl fat::BlockDevice for Slice<'_> {
            fn size_bytes(&self) -> u64 {
                self.0.len() as u64
            }
            fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), fat::Error> {
                if !offset.is_multiple_of(512) || buf.is_empty() || !buf.len().is_multiple_of(512) {
                    return Err(fat::Error::OutOfRange);
                }
                let end = offset
                    .checked_add(buf.len() as u64)
                    .ok_or(fat::Error::OutOfRange)?;
                if end > self.0.len() as u64 {
                    return Err(fat::Error::OutOfRange);
                }
                let start = offset as usize;
                buf.copy_from_slice(&self.0[start..start + buf.len()]);
                Ok(())
            }
        }

        // The volume still mounts: the BPB and the signature are
        // spec-shaped without the marker.
        let dev = Slice(&data);
        let fs = fat::Fat16::mount(&dev).expect("unmarked image mounts as FAT16");
        let mut buf = [0u8; 64];
        let n = fs.read_file("/README.TXT", &mut buf).expect("README.TXT");
        assert_eq!(&buf[..n], README_CONTENT);

        // …and it carries **no** source magic: `ata::probe` filters on
        // it, so its absence is what keeps the installer proofs out.
        let end = DISK_MAGIC_OFFSET + DISK_MAGIC.len();
        assert_ne!(&data[DISK_MAGIC_OFFSET..end], DISK_MAGIC);
        assert_ne!(data[end], magic_checksum());
        // The spec-shaped parts are untouched.
        assert_eq!(&data[0..11], b"\xEB<\x90MSDOS5.0");
        assert_eq!(data[510], 0x55);
        assert_eq!(data[511], 0xAA);
    }

    /// The target image's contract with `kernel/src/ata.rs`
    /// `probe_target` (installer I1): the wipe marker + its checksum
    /// at offset 62, **no** `55 AA` (never bootable), byte-different
    /// from the source magic at the same offset, and blank zeros
    /// everywhere else — a disk that is provably empty until the
    /// installer writes it.
    #[test]
    fn target_image_carries_only_the_wipe_marker() {
        let path = std::env::temp_dir().join(format!(
            "reemplazo-i1-target-{:016x}.img",
            checkout_hash(&repo_root())
        ));
        write_target_image(&path).expect("target image written");
        let data = std::fs::read(&path).expect("target image readable");
        let _ = std::fs::remove_file(&path);
        assert_eq!(data.len() as u64, DISK_IMAGE_BYTES);

        let end = DISK_MAGIC_OFFSET + TARGET_DISK_MAGIC.len();
        assert_eq!(&data[DISK_MAGIC_OFFSET..end], TARGET_DISK_MAGIC);
        assert_eq!(data[end], wrapping_sum(TARGET_DISK_MAGIC));

        // Not the source magic (the kernel must tell them apart).
        assert_ne!(
            &data[DISK_MAGIC_OFFSET..DISK_MAGIC_OFFSET + DISK_MAGIC.len()],
            DISK_MAGIC
        );
        // Not bootable: no FAT signature, no BPB, blank everywhere else.
        assert_eq!(&data[510..512], &[0x00, 0x00]);
        assert!(data[..DISK_MAGIC_OFFSET].iter().all(|&b| b == 0));
        assert!(data[end + 1..].iter().all(|&b| b == 0));
    }

    /// `git ls-tree -r` counts leaf entry occurrences, not unique subtree
    /// objects: two directories may name the same tree OID, and every path
    /// below both directories must be counted even though the pack stores
    /// that subtree and its blob only once.
    #[test]
    fn shared_subtree_counts_each_path_but_each_object_once() {
        fn entry(mode: &[u8], name: &[u8], oid: &[u8; 20]) -> Vec<u8> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(mode);
            bytes.push(b' ');
            bytes.extend_from_slice(name);
            bytes.push(0);
            bytes.extend_from_slice(oid);
            bytes
        }

        let blob = git_pack::Object {
            kind: git_pack::Kind::Blob,
            data: b"shared contents\n".to_vec(),
        };
        let shared_tree = git_pack::Object {
            kind: git_pack::Kind::Tree,
            data: entry(b"100644", b"file.txt", &blob.oid()),
        };
        let mut root_data = entry(b"40000", b"one", &shared_tree.oid());
        root_data.extend_from_slice(&entry(b"40000", b"two", &shared_tree.oid()));
        let root_tree = git_pack::Object {
            kind: git_pack::Kind::Tree,
            data: root_data,
        };
        let by_oid = std::collections::BTreeMap::from([
            (root_tree.oid(), &root_tree),
            (shared_tree.oid(), &shared_tree),
            (blob.oid(), &blob),
        ]);

        let stats = walk_pushed_tree(&by_oid, root_tree.oid()).expect("shared subtree walks");
        assert_eq!(stats.trees, 2);
        assert_eq!(stats.blobs, 1);
        assert_eq!(stats.paths, 2);
        assert_eq!(stats.reachable.len(), 3);
    }
}
