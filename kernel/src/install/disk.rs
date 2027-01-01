//! Disk layout, block adapters, installation, and GRUB commit writes.

use super::payload::{PayloadFile, qualify};
use super::payloads::{GRUB_BOOT_BYTES, GRUB_CORE_CAP, Payloads};
use super::*;
use crate::userland::apps;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use mmpolicy::apps::MAX_PATH;

/// p1 starts at 1 MiB and spans 1 MiB — the
/// `bios_grub` partition (1 MiB holds `core.img` ≈172 KB with margin; the
/// GRUB manual asks for ≥31 KiB, 1 MiB recommended).
const P1_FIRST_LBA: u64 = 2048;
const P1_LAST_LBA: u64 = 4095;
/// p2 starts at 2 MiB; its last LBA is *not* a constant here — it
/// comes from [`gptwire::usable_range`], the same function the writer
/// uses, so writer and installer cannot disagree.
pub(super) const P2_FIRST_LBA: u64 = 4096;
/// FAT16 ends at 65524 clusters of 32 KiB (just under 2 GiB); p2 stops at a
/// round number below that and the rest of a larger disk stays unallocated.
pub(super) const P2_MAX_SECTORS: u64 = 4_000_000;
/// p2 in the hybrid MBR: FAT16, found by sector number.
const P2_MBR_TYPE: u8 = 0x0E;
pub(super) const DRIVERS_TYPE: Guid = Guid::from_bytes(driver_wire::store::PARTITION_TYPE);
/// Refuse anything smaller than this: GPT's fixed layout needs 34
/// sectors of bookkeeping at each end, and p2 must reach FAT16's
/// 4085-cluster window at 512 B/cluster (≈4218 sectors). 16384
/// sectors (8 MiB) leaves comfortable margin; the smoke's target is
/// 64 MiB.
const MIN_TARGET_SECTORS: u64 = 16_384;
/// Cluster size floor for the installer's formats (see
/// `fat::FormatOpts::min_sectors_per_cluster`): 16 sectors = 8 KiB.
/// With a ~1.7 MB kernel in the payload, first-fit allocation probes
/// the FAT once per cluster — at 1 KiB clusters that is ~1700 scans
/// of a growing prefix (O(n²) sector reads, measured too slow for the
/// smoke budget), at 8 KiB clusters it is ~210.
pub(super) const MIN_SECTORS_PER_CLUSTER: u32 = 16;
/// Installed volume's label/id — fixed, so installs are
/// byte-reproducible (v1 stance, `gptwire`'s docs say the same about
/// the GUIDs).
pub(super) const VOLUME_LABEL: [u8; 11] = *b"REEMPLAZO  ";
pub(super) const VOLUME_ID: u32 = 0x2026_1122;
/// Fixed GUIDs (v1: deterministic; per-install randomness is future
/// work — documented in `gptwire`).
const DISK_GUID: Guid = Guid::from_bytes([0xA5; 16]);
const P1_UNIQUE_GUID: Guid = Guid::from_bytes([0xB1; 16]);
const P2_UNIQUE_GUID: Guid = Guid::from_bytes([0xB2; 16]);
const P3_UNIQUE_GUID: Guid = Guid::from_bytes([0xB3; 16]);
const P4_UNIQUE_GUID: Guid = Guid::from_bytes([0xB4; 16]);

/// `boot.img` field offsets — GRUB 2.12's
/// `include/grub/i386-pc/boot.h`:
/// `GRUB_BOOT_MACHINE_KERNEL_SECTOR = 0x5c` (kernel_sector +
/// kernel_sector_high: `grub-setup`'s `write_rootdev` stores an
/// *unaligned 64-bit* little-endian sector here),
/// `BOOT_DRIVE = 0x64`, `DRIVE_CHECK = 0x66`, `WINDOWS_NT_MAGIC =
/// 0x1b8`, `PART_START = 0x1be`, `PART_END = 0x1fe`, `BPB_START =
/// 0x03`, `BPB_END = 0x5a`.
const GRUB_KERNEL_SECTOR: usize = 0x5c;
const GRUB_BOOT_DRIVE: usize = 0x64;
const GRUB_DRIVE_CHECK: usize = 0x66;
const GRUB_NT_MAGIC: usize = 0x1b8;
const GRUB_PART_START: usize = 0x1be;
const GRUB_PART_END: usize = 0x1fe;
const GRUB_BPB_START: usize = 0x03;
const GRUB_BPB_END: usize = 0x5a;

/// `core.img`'s first sector is GRUB's `diskboot.S`: the block list
/// starts at `512 - sizeof(grub_boot_blocklist)` = **500** and grows
/// *downward*; each entry is `{ u64 start; u16 len; u16 segment }`
/// (absolute disk LBA, sector count, load segment) and a zero-length
/// entry terminates it. The entry before the first one is at 488..500.
/// The default entry's segment is
/// `(GRUB_BOOT_I386_PC_KERNEL_SEG + 0x20) = 0x820` — the value
/// `grub-setup`'s `bl.current_segment` starts from and `diskboot.S`
/// expects to load the rest of core at `0x8200`.
const GRUB_BLOCKLIST: usize = 500;
const GRUB_BLOCKLIST_TERM: usize = 488;
const GRUB_BLOCKLIST_SEGMENT: u16 = 0x0820;

/// The desktop on the installed disk, where its GRUB looks for it.
pub(super) const DESKTOP_FILE: &str = "DESKTOP.ELF";

/// Read-back scratch for [`install_payload`]'s byte-exact verify — a
/// second buffer because the network path's *source* bytes live in
/// [`DOWNLOAD`] and must survive the comparison (the offline path
/// could use its stack buffers, but one uniform `verify` parameter
/// keeps the proof identical for both). The largest program fits too.
pub(super) static mut VERIFY: [u8; DOWNLOAD_CAP] = [0; DOWNLOAD_CAP];

struct TableCell(UnsafeCell<gptwire::Gpt>);

// SAFETY: only `with_table` makes a reference to it, and `TABLE_TAKEN` lets
// one caller at a time have it.
unsafe impl Sync for TableCell {}

static TABLE: TableCell = TableCell(UnsafeCell::new(gptwire::Gpt::empty()));
static TABLE_TAKEN: AtomicBool = AtomicBool::new(false);

/// Run `f` with a place for a partition table, which is 15 KiB: with several of
/// them, the temporary install (issue #96) went past the end of the boot stack.
/// `None`, and `f` does not run, inside another call.
pub(super) fn with_table<R>(f: impl FnOnce(&mut gptwire::Gpt) -> R) -> Option<R> {
    if TABLE_TAKEN.swap(true, Ordering::Acquire) {
        return None;
    }
    // SAFETY: `TABLE_TAKEN` was false, so no other reference is alive, and it
    // stays true until `f` ends. The reference cannot leave `f`: its lifetime
    // is in no part of `R`.
    let result = f(unsafe { &mut *TABLE.0.get() });
    TABLE_TAKEN.store(false, Ordering::Release);
    Some(result)
}

/// Read the table of `disk`, check it all, and give it to `f`.
pub(crate) fn read_table<R>(
    disk: &ata::Disk,
    f: impl FnOnce(&gptwire::Gpt) -> R,
) -> Result<R, gptwire::Error> {
    with_table(|gpt| gptwire::read_into(&GptDev(disk), gpt).map(|()| f(gpt)))
        .unwrap_or(Err(gptwire::Error::Read))
}

/// Whole-disk adapter for `gptwire` — sector reads/writes straight
/// through the ATA driver, same contract as `fs::AtaDisk` (aligned
/// whole sectors, range-checked against IDENTIFY capacity on *both*
/// ends: this adapter checks the request, `Drive::*_sectors` re-checks
/// it device-side).
pub(crate) struct GptDev<'a>(pub(crate) &'a ata::Disk);

impl gptwire::Device for GptDev<'_> {
    fn size_bytes(&self) -> u64 {
        u64::from(self.0.sectors()) * 512
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), gptwire::Error> {
        if !offset.is_multiple_of(512) || buf.is_empty() || !buf.len().is_multiple_of(512) {
            return Err(gptwire::Error::OutOfRange);
        }
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or(gptwire::Error::OutOfRange)?;
        if end > self.size_bytes() {
            return Err(gptwire::Error::OutOfRange);
        }
        let lba = u32::try_from(offset / 512).map_err(|_| gptwire::Error::OutOfRange)?;
        if self.0.read_sectors(lba, buf) {
            Ok(())
        } else {
            Err(gptwire::Error::Read)
        }
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), gptwire::Error> {
        if !offset.is_multiple_of(512) || buf.is_empty() || !buf.len().is_multiple_of(512) {
            return Err(gptwire::Error::OutOfRange);
        }
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or(gptwire::Error::OutOfRange)?;
        if end > self.size_bytes() {
            return Err(gptwire::Error::OutOfRange);
        }
        let lba = u32::try_from(offset / 512).map_err(|_| gptwire::Error::OutOfRange)?;
        if self.0.write_sectors(lba, buf) {
            Ok(())
        } else {
            Err(gptwire::Error::Write)
        }
    }
}

/// One GPT partition (a byte window) as a `fat::BlockDevice`: byte
/// offsets are partition-relative, every range checked against the
/// window with `fat::checked_end` before the LBA is computed (and the
/// drive re-checks against IDENTIFY capacity, `Drive::*_sectors`'
/// bound).
pub(crate) struct Part<'a>(
    &'a ata::Disk,
    /* first byte */ u64,
    /* bytes */ u64,
);

impl fat::BlockDevice for Part<'_> {
    fn size_bytes(&self) -> u64 {
        self.2
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), fat::Error> {
        if !offset.is_multiple_of(512) || buf.is_empty() || !buf.len().is_multiple_of(512) {
            return Err(fat::Error::OutOfRange);
        }
        fat::checked_end(self.2, offset, buf.len())?;
        let abs = self.1.checked_add(offset).ok_or(fat::Error::OutOfRange)?;
        let lba = u32::try_from(abs / 512).map_err(|_| fat::Error::OutOfRange)?;
        // A program that was killed while it loads does not read the rest.
        if !crate::userland::turn::dying() && self.0.read_sectors(lba, buf) {
            Ok(())
        } else {
            Err(fat::Error::Read)
        }
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), fat::Error> {
        if !offset.is_multiple_of(512) || buf.is_empty() || !buf.len().is_multiple_of(512) {
            return Err(fat::Error::OutOfRange);
        }
        fat::checked_end(self.2, offset, buf.len())?;
        let abs = self.1.checked_add(offset).ok_or(fat::Error::OutOfRange)?;
        let lba = u32::try_from(abs / 512).map_err(|_| fat::Error::OutOfRange)?;
        if self.0.write_sectors(lba, buf) {
            Ok(())
        } else {
            Err(fat::Error::Write)
        }
    }
}

/// The window describing p2 on `target` — one value built from the
/// validated GPT and reused for format, copy and verify (so all three
/// steps address the *same* byte range by construction).
pub(super) fn p2_window(target: &ata::Disk, first_lba: u64, last_lba: u64) -> Part<'_> {
    let bytes = (last_lba - first_lba + 1) * 512;
    Part(target, first_lba * 512, bytes)
}

/// The partition an installed system starts from (p2) on `disk`.
pub(crate) fn system_partition(disk: &ata::Disk) -> Option<Part<'_>> {
    #[cfg(feature = "temporary-install")]
    if let Some(parts) = super::beside::own_parts(disk) {
        let (first, last) = parts.system;
        return Some(p2_window(disk, u64::from(first), u64::from(last)));
    }
    let (first, last) = read_table(disk, |gpt| {
        let mut parts = gpt.partitions().iter();
        let p2 = parts.find(|p| p.type_guid == TYPE_BASIC_DATA)?;
        Some((p2.first_lba, p2.last_lba))
    })
    .ok()??;
    Some(p2_window(disk, first, last))
}

/// Capacity check shared by every install path (the boot proofs and the
/// shell's guided builtins): the layout needs GPT's fixed bookkeeping at
/// both ends and p2 must reach FAT16's cluster window — see
/// [`MIN_TARGET_SECTORS`]. Returns the refusal message instead of
/// printing it, so the boot proofs turn it into `FATAL:` + halt (via
/// [`prepare`]) and the shell prints it and returns to the prompt.
pub(super) fn check_size(target: &ata::Disk) -> Result<(), alloc::string::String> {
    let total = u64::from(target.sectors());
    if total < MIN_TARGET_SECTORS {
        return Err(alloc::format!(
            "target too small ({total} sectors, need {MIN_TARGET_SECTORS})"
        ));
    }
    p2_geometry(target).map(drop)
}

/// The layout p2 will have, worked out on paper: a refusal after the GPT write
/// would leave the disk with neither its old table nor a system.
fn p2_geometry(target: &ata::Disk) -> Result<fat::Geometry, alloc::string::String> {
    let p2 = p2_last_lba(u64::from(target.sectors()))
        .and_then(|last| u32::try_from(last + 1 - P2_FIRST_LBA).ok())
        .ok_or_else(|| alloc::string::String::from("target cannot hold the p1+p2 layout"))?;
    fat::geometry_with(p2, MIN_SECTORS_PER_CLUSTER)
        .map_err(|e| alloc::format!("p2 cannot be FAT16: {e:?}"))
}

/// Refuse, before any write, a disk where `files`, the desktop and the programs
/// do not fit.
pub(super) fn check_room(
    target: &ata::Disk,
    files: &[PayloadFile<'_>],
    payloads: &Payloads,
) -> Result<(), alloc::string::String> {
    fits(p2_geometry(target)?, files, payloads)
}

/// The same for a volume of any size.
pub(super) fn fits(
    geometry: fat::Geometry,
    files: &[PayloadFile<'_>],
    payloads: &Payloads,
) -> Result<(), alloc::string::String> {
    let cluster = geometry.sectors_per_cluster as usize * 512;
    let needed: usize = files
        .iter()
        .map(|file| file.data.len())
        .chain(payloads.desktop_image().map(<[u8]>::len))
        .chain(apps::archived().map(|(_, data)| data.len()))
        .chain(mmpolicy::apps::directory_bytes(apps::archived().count()))
        .map(|len| len.div_ceil(cluster))
        .sum();
    if needed > geometry.clusters as usize {
        return Err("the system does not fit on this disk".into());
    }
    Ok(())
}

/// Sectors of p3, the user's files, on a disk of `total` sectors. Its size says
/// how many files there can be.
fn p3_sectors(total: u64) -> u64 {
    u64::from(filestore::partition_sectors(total))
}

/// Sectors of p4, the downloaded drivers, on a disk of `total` sectors.
fn p4_sectors(total: u64) -> u64 {
    use driver_wire::store::{LARGE_DISK_SECTORS, LARGE_SECTORS, SMALL_SECTORS};
    u64::from(if total >= LARGE_DISK_SECTORS {
        LARGE_SECTORS
    } else {
        SMALL_SECTORS
    })
}

/// Last sector of p2 on a disk of `total` sectors. p3, the user's files, comes
/// right after it on a whole MiB, and then p4: at the end of the usable area,
/// or where p2 reaches [`P2_MAX_SECTORS`] on a larger disk.
fn p2_last_lba(total: u64) -> Option<u64> {
    let (_, last_usable) = gptwire::usable_range(total * 512)?;
    let p3 = (last_usable + 1)
        .checked_sub(p3_sectors(total) + p4_sectors(total))?
        .min(P2_FIRST_LBA + P2_MAX_SECTORS)
        / 2048
        * 2048;
    (p3 > P2_FIRST_LBA).then(|| p3 - 1)
}

/// [`check_size`] plus the one target report line the boot proofs print
/// before any write (byte-identical to I1/I2's output). Fail-closed: a
/// too-small target is `Err`, never a guess.
pub(super) fn prepare(target: &ata::Disk) -> Result<(), alloc::string::String> {
    check_size(target)?;
    let total = u64::from(target.sectors());
    let mut name_buf = [0u8; 40];
    let model = target.model_name(&mut name_buf);
    serial_println!(
        "install: target {transport} '{model}' {total} sectors ({} MiB)",
        total / 2048,
        transport = target.transport()
    );
    Ok(())
}

/// Validate the install target (shared by [`prove`] and [`netprove`]):
/// the marked second disk, big enough for the layout. `None`
/// (silently — the caller returns without a word) when there is no
/// marked target; `FATAL:` + halt when one exists but is too small to
/// install onto. The probing itself happens **once in `kernel_main`**
/// (before the offline install rewrites LBA0 and erases the marker) —
/// this function only checks and reports.
pub(super) fn prepare_target(target: Option<&ata::Disk>) -> Option<&ata::Disk> {
    let target = target?;
    if let Err(e) = prepare(target) {
        fatal_msg(&e);
    }
    Some(target)
}

/// The shared install: GPT → format p2 → copy `files` → byte-exact
/// re-read → GRUB boot code last (the commit point). Any failure with a
/// target present is `FATAL: install:` + halt — both markers stand on
/// this one path, so `INST_OK` and `NETINST_OK` assert identical disk
/// work (including an identical, bootable GRUB installation).
pub(super) fn install_payload(target: &ata::Disk, files: &[PayloadFile<'_>], payloads: &Payloads) {
    // --- Step 1: GPT ---
    let total = u64::from(target.sectors());
    let Some(p2_last) = p2_last_lba(total) else {
        fatal_msg("target cannot hold the p1+p2 layout");
    };
    let layout = [
        match Partition::new(TYPE_BIOS_GRUB, P1_UNIQUE_GUID, P1_FIRST_LBA, P1_LAST_LBA)
            .with_name(b"BIOSGRUB")
        {
            Ok(p) => p,
            Err(e) => fatal(e),
        },
        match Partition::new(TYPE_BASIC_DATA, P2_UNIQUE_GUID, P2_FIRST_LBA, p2_last)
            .with_name(b"REEMPLAZO")
        {
            Ok(p) => p,
            Err(e) => fatal(e),
        },
        match Partition::new(
            filestore::PARTITION_TYPE,
            P3_UNIQUE_GUID,
            p2_last + 1,
            p2_last + p3_sectors(total),
        )
        .with_name(b"FILES")
        {
            Ok(p) => p,
            Err(e) => fatal(e),
        },
        match Partition::new(
            DRIVERS_TYPE,
            P4_UNIQUE_GUID,
            p2_last + p3_sectors(total) + 1,
            p2_last + p3_sectors(total) + p4_sectors(total),
        )
        .with_name(b"DRIVERS")
        {
            Ok(p) => p,
            Err(e) => fatal(e),
        },
    ];
    let dev = GptDev(target);
    if let Err(e) = gptwire::write(&dev, DISK_GUID, &layout) {
        fatal(e);
    }
    // Re-read through the adversarially-tested parser: the marker
    // asserts the *device's* state, not our intent.
    let gpt = match gptwire::read(&dev) {
        Ok(g) => g,
        Err(e) => fatal(e),
    };
    let p2 = gpt
        .partitions()
        .iter()
        .find(|p| p.type_guid == TYPE_BASIC_DATA)
        .copied();
    let Some(p2) = p2 else {
        fatal_msg("p2 missing from the freshly written GPT");
    };
    if p2.first_lba != P2_FIRST_LBA || p2.last_lba != p2_last {
        fatal_msg("p2 bounds on disk differ from the layout");
    }
    serial_println!(
        "install: GPT ok ({} partitions, p2 {}..{})",
        gpt.partitions().len(),
        p2.first_lba,
        p2.last_lba
    );

    // --- Step 2: format p2 as FAT16 (shared formatter) ---
    let part = p2_window(target, p2.first_lba, p2.last_lba);
    let hidden = match u32::try_from(p2.first_lba) {
        Ok(h) => h,
        Err(_) => fatal_msg("p2 start does not fit the BPB hidden-sectors field"),
    };
    let geo = match fat::format_fat16(
        &part,
        &fat::FormatOpts {
            label: &VOLUME_LABEL,
            volume_id: VOLUME_ID,
            hidden_sectors: hidden,
            // 8 KiB clusters: quarters the writer's first-fit FAT
            // probes per allocated cluster — what keeps the ~1.7 MB
            // kernel payload's chain growth inside the smoke budget
            // (module docs, `MIN_SECTORS_PER_CLUSTER`).
            min_sectors_per_cluster: MIN_SECTORS_PER_CLUSTER,
        },
    ) {
        Ok(g) => g,
        Err(e) => fatal(e),
    };
    serial_println!(
        "install: FAT16 formatted ({} clusters x {} B)",
        geo.clusters,
        geo.sectors_per_cluster * 512
    );

    let files_sectors = filestore::partition_sectors(total);
    if !u32::try_from(p2_last + 1)
        .is_ok_and(|first| crate::userland::storage::format(target, first, files_sectors))
    {
        fatal_msg("writing the empty store for the user's files");
    }
    if !u32::try_from(p2_last + p3_sectors(total) + 1)
        .is_ok_and(|first| crate::userland::driver_work::format(target, first))
    {
        fatal_msg("writing the empty table of drivers");
    }

    // The desktop goes with whatever kernel is installed, unless the payload
    // brings its own. The ISO's GRUB is built to start it (`DESKTOP_EARLY_CFG`).
    let desktop = payloads
        .desktop_image()
        .filter(|_| {
            !files
                .iter()
                .any(|file| file.name.eq_ignore_ascii_case(DESKTOP_FILE))
        })
        .map(|data| PayloadFile {
            name: DESKTOP_FILE,
            data,
        });
    let files = || files.iter().chain(&desktop);

    // --- Step 3: copy the payload (one fresh mount, write-through) ---
    {
        let dst = match fat::Fat16::mount(&part) {
            Ok(fs) => fs,
            Err(e) => fatal(e),
        };
        let stamp = stamp();
        for file in files() {
            let mut path = [0u8; 101];
            let path = match qualify(file.name, &mut path) {
                Ok(p) => p,
                Err(e) => fatal(e),
            };
            if let Err(e) = dst.write_file(path, file.data, stamp) {
                fatal(e);
            }
        }
        for (name, data) in apps::archived() {
            let mut path = [0; MAX_PATH];
            // It also makes the directory, with the first one.
            if let Err(e) = dst.write_file_all(name.path(&mut path), data, stamp) {
                fatal(e);
            }
        }
    }
    serial_println!(
        "install: copied {} files",
        files().count() + apps::archived().count()
    );

    // --- Step 4: re-mount p2 from scratch, read back byte-exact ---
    // Fresh `Part` + fresh `fat::Fat16`: no state from the writes
    // survives, so the read-back can only come from the device (the
    // FS2 proof shape, applied to the installed volume). `verify` is
    // the caller's scratch — big enough for its own files by
    // construction (offline: 4 KiB files; network: ≤ DOWNLOAD_CAP).
    let verify_part = p2_window(target, p2.first_lba, p2.last_lba);
    let vfs = match fat::Fat16::mount(&verify_part) {
        Ok(fs) => fs,
        Err(e) => fatal(e),
    };
    let verify = |path: &str, data: &[u8]| {
        if data.len() > VERIFY_LEN {
            fatal_msg("verify scratch smaller than a payload file");
        }
        // SAFETY: single-use static (module note); bounded by the
        // length check above, and only ever read back through `vfs`.
        let scratch = unsafe { &mut *addr_of_mut!(VERIFY) };
        let n = match vfs.read_file(path, scratch) {
            Ok(n) => n,
            Err(e) => fatal(e),
        };
        if n != data.len() || scratch[..n] != *data {
            serial_println!(
                "FATAL: install: {} read back {} bytes, expected exactly {}",
                path,
                n,
                data.len()
            );
            crate::halt();
        }
    };
    for file in files() {
        let mut path = [0u8; 101];
        match qualify(file.name, &mut path) {
            Ok(path) => verify(path, file.data),
            Err(e) => fatal(e),
        }
    }
    for (name, data) in apps::archived() {
        verify(name.path(&mut [0; MAX_PATH]), data);
    }

    // --- Step 5: GRUB boot code (I1b) — the commit point, last ---
    install_grub(target, payloads);
    // The user may switch the machine off as soon as it says it is done.
    if !target.flush() {
        serial_println!("FATAL: install: the disk did not confirm its last writes");
        crate::halt();
    }
}

/// Write GRUB's `boot.img` + `core.img` onto the freshly installed
/// target, replicating `grub-bios-setup`'s BIOS-on-GPT sequence:
///
/// 1. **`core.img` → p1 (`bios_grub`, LBA 2048), whole.** The first
///    sector is GRUB's `diskboot`; its block list is *recomputed* here
///    (never trusted from the artifact): the range is contiguous, so one
///    entry `{ start = p1_first + 1, len = core_sectors - 1,
///    segment = 0x820 }` plus the zero terminator is exactly what
///    `grub-setup` emits for a contiguous embedding, and the same
///    position `grub-setup` patches (`core_img + 512 - 12`).
/// 2. **`boot.img` → LBA0.** Preserve what `grub-setup` preserves — the
///    DOS BPB area (`0x03..0x5a`) and the Windows-NT magic + disk
///    signature (`0x1b8..0x1be`) — then make the partition table a hybrid
///    one ([`gptwire::hybrid_records`]) with p2 active, patch
///    `GRUB_BOOT_MACHINE_KERNEL_SECTOR` (unaligned u64 LE) with p1's
///    first LBA, force `boot_drive = 0xFF`, and apply the hard-disk
///    drive-check workaround (`0x66..0x68` = `nop; nop`) exactly as
///    `grub-setup` does for a non-floppy destination.
/// 3. **Read both back** and compare byte-exact, then require the
///    GPT, found through the `0xEE` record, to parse — the marker
///    asserts the device, not our intent.
///
/// The installed `core.img` embeds an early config that searches for
/// `/KERNEL.ELF` and boots it with `multiboot2` (the
/// configs are `GRUB_EARLY_CFG` and `DESKTOP_EARLY_CFG` in
/// `xtask/src/build.rs`), so p2 needs no `/boot/grub` directory at all.
fn install_grub(target: &ata::Disk, payloads: &Payloads) {
    let Some(p2_last) = p2_last_lba(u64::from(target.sectors())) else {
        fatal_msg("p2 does not fit the boot sector's table");
    };
    let written = write_grub(
        target,
        payloads,
        (P1_FIRST_LBA, P1_LAST_LBA),
        (P2_FIRST_LBA, p2_last),
    );
    if let Err(e) = written {
        fatal_msg(e);
    }
}

/// [`install_grub`] with the first and last sector of the `bios_grub` partition
/// and of the one to start from.
pub(super) fn write_grub(
    target: &ata::Disk,
    payloads: &Payloads,
    (p1_first, p1_last): (u64, u64),
    (p2_first, p2_last): (u64, u64),
) -> Result<(), &'static str> {
    let (boot, core) = checked_grub(payloads, p1_last - p1_first + 1)?;
    let Some(records) = gptwire::hybrid_records(p2_first, p2_last, P2_MBR_TYPE) else {
        return Err("p2 does not fit the boot sector's table");
    };
    let core_sectors = core.len().div_ceil(512);
    // `len` counts the sectors after the first; p1's 2048 sectors keep
    // this far below u16::MAX (see `checked_grub`).
    let rest = match u16::try_from(core_sectors - 1) {
        Ok(n) => n,
        Err(_) => return Err("grubpayload: core.img block list too long"),
    };

    // (1) core.img: first sector patched, the rest written as-is.
    let mut first = [0u8; 512];
    first.copy_from_slice(&core[..512]);
    first[GRUB_BLOCKLIST_TERM..GRUB_BLOCKLIST].fill(0); // terminator
    first[GRUB_BLOCKLIST..GRUB_BLOCKLIST + 8].copy_from_slice(&(p1_first + 1).to_le_bytes());
    first[GRUB_BLOCKLIST + 8..GRUB_BLOCKLIST + 10].copy_from_slice(&rest.to_le_bytes());
    first[GRUB_BLOCKLIST + 10..GRUB_BLOCKLIST + 12]
        .copy_from_slice(&GRUB_BLOCKLIST_SEGMENT.to_le_bytes());
    if !write_sectors_at(target, p1_first, &first) {
        return Err("writing core.img's first sector to p1");
    }
    let body = &core[512..];
    let full = body.len() / 512 * 512;
    if full > 0 && !write_sectors_at(target, p1_first + 1, &body[..full]) {
        return Err("writing core.img to p1");
    }
    let tail = &body[full..];
    if !tail.is_empty() {
        let mut pad = [0u8; 512];
        pad[..tail.len()].copy_from_slice(tail);
        if !write_sectors_at(target, p1_first + 1 + (full / 512) as u64, &pad) {
            return Err("writing core.img's tail to p1");
        }
    }

    // (2) boot.img → LBA0, preserving what grub-setup preserves.
    let mut mbr = [0u8; 512];
    if !target.read_sectors(0, &mut mbr) {
        return Err("reading LBA0 before writing boot.img");
    }
    let mut out = [0u8; 512];
    out.copy_from_slice(boot);
    out[GRUB_BPB_START..GRUB_BPB_END].copy_from_slice(&mbr[GRUB_BPB_START..GRUB_BPB_END]);
    out[GRUB_NT_MAGIC..GRUB_PART_START].copy_from_slice(&mbr[GRUB_NT_MAGIC..GRUB_PART_START]);
    out[GRUB_PART_START..GRUB_PART_END].copy_from_slice(&records);
    out[GRUB_KERNEL_SECTOR..GRUB_KERNEL_SECTOR + 8].copy_from_slice(&p1_first.to_le_bytes());
    out[GRUB_BOOT_DRIVE] = 0xFF;
    out[GRUB_DRIVE_CHECK] = 0x90; // nop out the jmp → run the hard-disk
    out[GRUB_DRIVE_CHECK + 1] = 0x90; // drive-number workaround
    if !target.write_sectors(0, &out) {
        return Err("writing boot.img to LBA0");
    }

    // (3) Read back: LBA0 byte-exact, p1's first sector byte-exact, and
    // the GPT still found behind the new table.
    let mut check = [0u8; 512];
    if !target.read_sectors(0, &mut check) || check != out {
        return Err("boot.img read back from LBA0 differs");
    }
    if read_table(target, |_| ()).is_err() {
        return Err("the GPT is no longer found after boot.img");
    }
    let mut check_core = [0u8; 512];
    if !read_sector_at(target, p1_first, &mut check_core) || check_core != first {
        return Err("core.img's first sector read back from p1 differs");
    }
    serial_println!(
        "install: GRUB on disk (boot.img {} B at LBA0, core.img {} B at LBA {})",
        GRUB_BOOT_BYTES,
        core.len(),
        p1_first
    );
    Ok(())
}

/// GRUB's two images, looked at before anything is written: they are what they
/// should be, and `core.img` fits a partition of `p1_sectors`.
pub(super) fn checked_grub(
    payloads: &Payloads,
    p1_sectors: u64,
) -> Result<(&'static [u8], &'static [u8]), &'static str> {
    let Some((boot, core)) = payloads.grub() else {
        return Err("grubpayload module missing (ISO built without GRUB artifacts?)");
    };
    if boot.len() != GRUB_BOOT_BYTES
        || boot.first() != Some(&0xEB)
        || boot.get(510..512) != Some(&[0x55, 0xAA][..])
    {
        return Err("grubpayload: boot.img is not a GRUB MBR sector");
    }
    // Non-empty, fits p1, and is really GRUB's diskboot sector: the
    // block-list terminator + default segment are fixed artifacts.
    if core.len() < 2 * 512 || core.len() > GRUB_CORE_CAP {
        return Err("grubpayload: core.img size out of range");
    }
    if core[GRUB_BLOCKLIST_TERM..GRUB_BLOCKLIST] != [0u8; 12] {
        return Err("grubpayload: core.img has no block-list terminator");
    }
    if core[510..512] != GRUB_BLOCKLIST_SEGMENT.to_le_bytes() {
        return Err("grubpayload: core.img is not a diskboot image");
    }
    let core_sectors = core.len().div_ceil(512);
    if core_sectors as u64 > p1_sectors || core_sectors < 2 {
        return Err("grubpayload: core.img does not fit the bios_grub partition");
    }
    Ok((boot, core))
}

pub(super) fn read_sector_at(target: &ata::Disk, lba: u64, out: &mut [u8; 512]) -> bool {
    u32::try_from(lba).is_ok_and(|lba| target.read_sectors(lba, out))
}

/// Write whole sectors at `lba` in ≤256-sector commands (the ATA
/// driver's documented per-command bound), range-checked first.
fn write_sectors_at(target: &ata::Disk, lba: u64, bytes: &[u8]) -> bool {
    const CHUNK: usize = 256 * 512;
    if bytes.is_empty() || !bytes.len().is_multiple_of(512) {
        return false;
    }
    let mut off = 0usize;
    while off < bytes.len() {
        let n = (bytes.len() - off).min(CHUNK);
        let Ok(lba) = u32::try_from(lba + (off / 512) as u64) else {
            return false;
        };
        if !target.write_sectors(lba, &bytes[off..off + n]) {
            return false;
        }
        off += n;
    }
    true
}

/// Length of the [`VERIFY`] scratch, checked against every payload
/// file before the read-back (a file bigger than the scratch is a
/// `FATAL`, never a truncated "pass").
pub(super) const VERIFY_LEN: usize = DOWNLOAD_CAP;
const _: () = assert!(VERIFY_LEN >= mmpolicy::apps::APP_FILE_CAP);

/// Fail-closed: name the refusal and stop the machine, so a broken
/// install can never look like a passing smoke.
pub(super) fn fatal(e: impl core::fmt::Debug) -> ! {
    serial_println!("FATAL: install: {:?}", e);
    crate::halt()
}

/// Same, for preformatted messages (constants only — no disk data).
pub(super) fn fatal_msg(msg: &str) -> ! {
    serial_println!("FATAL: install: {}", msg);
    crate::halt()
}
