//! Persistent bring-up log on the raw disk (not a filesystem).
//!
//! The MacBook has no serial port and the VGA is gone after a reset, so a
//! boot that fails before userland leaves no evidence. This module writes
//! small fixed-size records to a reserved gap near the end of the disk,
//! which Debian can read back with `dd` after the watchdog reboots.
//!
//! **Gateway**: writes only happen when the first sector of that region
//! carries [`HEADER_MAGIC`], provisioned once by `xtask provisionlog`.
//! Unprovisioned disks (every QEMU smoke image, an unmodified install)
//! are completely untouched — this is why the 30-marker smoke chain is
//! unchanged by this module.
//!
//! The transport driver stays in ring 0: the ICH7 has no IOMMU, so a
//! user process cannot safely own the DMA engine. Userland reaches the
//! log through `LogWrite`/`LogRead` (syscalls 28/29) implemented in
//! `userland/log.rs`; the formatting application is `user/logger`.

use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::ata;

/// Provisioned-region header, 16 bytes at [`base_lba`].
pub const HEADER_MAGIC: &[u8; 16] = b"REEMPLAZO-LOG-v1";
/// Per-record prefix (8 bytes), followed by seq/code/time/label.
pub const RECORD_MAGIC: &[u8; 8] = b"RLOGv1\0\0";
/// Distance from the disk's end to the provisioned region. On the
/// MacBook (234441648 sectors) this is LBA 234440708 — past the last
/// partition (sda3 ends at 234440703) and 907 sectors before the
/// backup GPT at 234441615, so neither Debian nor GRUB is disturbed.
pub const LOG_LBA_FROM_END: u32 = 940;
/// Region size including the header sector. Stops at base+899 =
/// 234441607, still before the backup GPT.
pub const LOG_SECTORS: u32 = 900;
/// The last ones, where no record goes: [`check_writing`] uses them.
const CHECK_SECTORS: u32 = 8;
/// Records that fit.
const RECORDS: u32 = LOG_SECTORS - 1 - CHECK_SECTORS;
/// ASCII label bytes in one record.
const LABEL_LEN: usize = 112;

/// Borrowed disk from `kernel_main`. Its stack slot outlives every call
/// here (kernel_main never returns), so this is valid for the whole boot.
static mut DISK: *const ata::Disk = core::ptr::null();
static mut ENABLED: bool = false;
static mut SEQ: u32 = 0;
/// Records were written since the last [`flush`].
static mut UNFLUSHED: bool = false;
/// Random per-boot tag; lets the host reader stop at the last record
/// of the current boot instead of showing stale sectors from an older
/// one (their sequence numbers restart at 0 too).
static mut BOOT_NONCE: u16 = 0;

fn read_at(lba: u32, buf: &mut [u8; 512]) -> bool {
    // SAFETY: single-core boot; the backend is set once by init and no
    // IRQ handler touches these statics.
    unsafe {
        if !DISK.is_null() {
            (&*DISK).read_sectors(lba, buf)
        } else {
            false
        }
    }
}

fn write_at(lba: u32, buf: &[u8; 512]) -> bool {
    // SAFETY: see `read_at`.
    unsafe {
        if !DISK.is_null() {
            (&*DISK).write_sectors(lba, buf)
        } else {
            false
        }
    }
}
/// Records captured before the disk is probed, replayed in order by `init`.
/// This is what makes a reset *before* the PCI scan diagnosable. `early(code)`
/// stores plain phase codes (replayed with the same `early phase` label as
/// always); `log()` itself captures labeled pre-disk records — e.g. the
/// framebuffer descriptor/outcome pairs from `fb::init`, which runs before any
/// transport is bound — so the replay keeps the boot's record order.
const EARLY_CAP: usize = 32;

#[derive(Clone, Copy)]
struct EarlyRecord {
    code: u8,
    len: u8,
    label: [u8; LABEL_LEN],
}

static mut EARLY: [EarlyRecord; EARLY_CAP] = [EarlyRecord {
    code: 0,
    len: 0,
    label: [0; LABEL_LEN],
}; EARLY_CAP];
static mut EARLY_LEN: usize = 0;

/// Bring-up diagnostics exposed over SSH (`logstatus`): how many disks
/// were tried and why the last one was rejected. 0 = ok, 1 = LBA out of
/// range, 2 = sector read failed, 3 = magic mismatch, 4 = the region is
/// inside a partition (or the partition table cannot be read).
static mut PROBES: u32 = 0;
static mut LAST_FAIL: u8 = 0xFF;
static mut AHCI_SEEN: u32 = 0;
static mut IDE_SEEN: u32 = 0;

pub fn diagnostics() -> (u32, u8, u32, u32) {
    // SAFETY: single-core boot, these are written only during init.
    unsafe { (PROBES, LAST_FAIL, AHCI_SEEN, IDE_SEEN) }
}

pub fn note_disks(ahci: u32, ide: u32) {
    // SAFETY: see above.
    unsafe {
        AHCI_SEEN = ahci;
        IDE_SEEN = ide;
    }
}

/// Capture one pre-disk record. Drop-when-full: logging must never become a
/// boot failure path.
///
/// SAFETY: single-core boot, no other caller of these statics.
unsafe fn push_early(code: u8, label: &[u8]) {
    // SAFETY: see above — the edition-2024 lint requires the block even
    // inside an `unsafe fn`, which documents the same single-core contract.
    unsafe {
        if EARLY_LEN >= EARLY_CAP {
            return;
        }
        let slot = EARLY_LEN;
        EARLY[slot].code = code;
        let n = label.len().min(LABEL_LEN);
        EARLY[slot].label[..n].copy_from_slice(&label[..n]);
        EARLY[slot].len = n as u8;
        EARLY_LEN = slot + 1;
    }
}

/// Record a pre-disk phase code. Safe before `init`; replayed on it.
pub fn early(code: u8) {
    // SAFETY: single-core boot, no other caller of these statics.
    unsafe { push_early(code, b"early phase") };
}

/// Bind a probed disk. When this returns `true` the log keeps a pointer to
/// `disk`, which must then stay where it is for the whole boot.
pub fn init(disk: &ata::Disk) -> bool {
    // SAFETY: single-core boot; no IRQ handler touches these statics.
    unsafe { DISK = disk };
    let bound = init_sectors(disk);
    if !bound {
        // SAFETY: as above. The caller is free to drop a refused disk.
        unsafe { DISK = core::ptr::null() };
    }
    bound
}

/// Listing the AHCI disks takes their ports over, so the log goes on with the
/// new handle of its disk.
pub fn replace_handle(mut disks: impl Iterator<Item = &'static ata::Disk>) {
    let port = |disk: &ata::Disk| match disk {
        ata::Disk::Ahci(disk) => Some(disk.port()),
        _ => None,
    };
    // SAFETY: single-core boot; the old handle is still alive, see `DISK`.
    unsafe {
        let Some(old) = DISK.as_ref().and_then(port) else {
            return;
        };
        match disks.find(|disk| port(disk) == Some(old)) {
            Some(disk) => DISK = disk,
            None => {
                ENABLED = false;
                DISK = core::ptr::null();
            }
        }
    }
}

/// Enable logging only when the region carries the provisioning magic.
/// A failed read or missing magic leaves the module inert: no sector is
/// ever written.
fn init_sectors(disk: &ata::Disk) -> bool {
    unsafe { PROBES += 1 };
    let Some(base) = disk.sectors().checked_sub(LOG_LBA_FROM_END) else {
        unsafe { LAST_FAIL = 1 };
        return false;
    };
    let mut header = [0u8; 512];
    if !read_at(base, &mut header) {
        unsafe { LAST_FAIL = 2 };
        return false;
    }
    if &header[..16] != HEADER_MAGIC {
        unsafe { LAST_FAIL = 3 };
        return false;
    }
    if !region_is_unpartitioned(disk, base) {
        unsafe { LAST_FAIL = 4 };
        serial_println!("log: a partition covers the log region — logging off");
        return false;
    }
    unsafe {
        ENABLED = true;
        SEQ = 0;
        BOOT_NONCE = (crate::entropy::boot_entropy() ^ crate::clock::now_ms() as u32) as u16;
    }
    serial_println!("log: provisioned at LBA {base} on {}", disk.transport());
    log(0x01, b"log ready");
    // SAFETY: see the single-core contract above.
    unsafe {
        let n = EARLY_LEN;
        let records = core::ptr::addr_of!(EARLY);
        for i in 0..n {
            // Copy the record out first: `log` must not observe a torn read
            // of a shared static through the pointer.
            let record = (*records)[i];
            log(record.code, &record.label[..record.len as usize]);
        }
        EARLY_LEN = 0;
    }
    unsafe { LAST_FAIL = 0 };
    true
}

/// Whether no partition reaches into the log region. The magic alone cannot
/// tell: it survives a partition that later grew over it, and logging would
/// then overwrite that partition's files.
fn region_is_unpartitioned(disk: &ata::Disk, base: u32) -> bool {
    let end = base + LOG_SECTORS - 1;
    let mut mbr = [0u8; 512];
    if !disk.read_sectors(0, &mut mbr) {
        return false;
    }
    if mbr[510..] != [0x55, 0xAA] {
        return true; // no partition table at all
    }
    let mut entries = mbr[446..510].as_chunks::<16>().0.iter();
    if entries.clone().any(|entry| entry[4] == 0xEE) {
        return gptwire::read(&crate::install::GptDev(disk)).is_ok_and(|gpt| {
            gpt.partitions()
                .iter()
                .all(|p| p.last_lba < u64::from(base) || p.first_lba > u64::from(end))
        });
    }
    entries.all(|entry| {
        let word = |at: usize| {
            u64::from(u32::from_le_bytes([
                entry[at],
                entry[at + 1],
                entry[at + 2],
                entry[at + 3],
            ]))
        };
        let (first, count) = (word(8), word(12));
        entry[4] == 0 || first + count <= u64::from(base) || first > u64::from(end)
    })
}

/// Write something else on the last sectors of `disk`'s log region, read it
/// back, and restore them. It writes nowhere else, and nothing at all without
/// the region's header.
pub fn check_writing(disk: &ata::Disk) -> Result<(), &'static str> {
    const BYTES: usize = CHECK_SECTORS as usize * 512;
    let base = disk
        .sectors()
        .checked_sub(LOG_LBA_FROM_END)
        .ok_or("the disk is too small for a log region")?;
    let mut old = alloc::vec![0u8; BYTES];
    if !disk.read_sectors(base, &mut old[..512]) {
        return Err("the log region cannot be read");
    }
    if old[..16] != *HEADER_MAGIC || !region_is_unpartitioned(disk, base) {
        return Err("no log region on this disk, nothing was written");
    }
    let first = base + LOG_SECTORS - CHECK_SECTORS;
    if !disk.read_sectors(first, &mut old) {
        return Err("the log region cannot be read");
    }
    // Different from the old one in every byte, and between sectors.
    let new: alloc::vec::Vec<u8> = (old.iter().enumerate())
        .map(|(at, byte)| byte ^ (1 + (at / 512 + at % 251) as u8 % 255))
        .collect();
    let mut seen = alloc::vec![0u8; BYTES];
    let mut put = |data: &[u8]| {
        disk.write_sectors(first, data)
            && disk.flush()
            && disk.read_sectors(first, &mut seen)
            && seen == data
    };
    let written = put(&new);
    if !put(&old) {
        return Err("the last sectors of the log region were not restored");
    }
    if !written {
        return Err("the disk did not keep what was written");
    }
    Ok(())
}

/// Push the last records out of the drive's cache. The reset at 0xCF9 cuts
/// the power, which would lose them.
pub fn flush() {
    if ata::is_busy() {
        return;
    }
    // SAFETY: single-core; see `read_at`.
    unsafe {
        if !core::mem::take(&mut *core::ptr::addr_of_mut!(UNFLUSHED)) {
            return;
        }
        if !DISK.is_null() {
            (&*DISK).flush();
        }
    }
}

pub fn enabled() -> bool {
    unsafe { ENABLED }
}

/// Number of records accepted by the disk so far. Used by the SSH
/// bring-up probe to report the log state without a serial port.
pub fn count() -> u32 {
    unsafe { SEQ }
}

/// Append one 512-byte record. `code` is a stable phase id; `label` is a
/// short ASCII tag. Truncates the label and silently stops at capacity —
/// logging must never become a boot failure path.
fn log_base() -> Option<u32> {
    // SAFETY: single-core boot; backend set once by init.
    unsafe {
        let sectors = if !DISK.is_null() {
            (&*DISK).sectors()
        } else {
            0
        };
        sectors.checked_sub(LOG_LBA_FROM_END)
    }
}

/// Records of the timer tick, which must not use the disk: a system call may be
/// in the middle of a command. [`write_deferred`] writes them. When there are
/// more, the newest are dropped.
const DEFERRED_CAP: usize = 8;
static mut DEFERRED: [EarlyRecord; DEFERRED_CAP] = [EarlyRecord {
    code: 0,
    len: 0,
    label: [0; LABEL_LEN],
}; DEFERRED_CAP];
static DEFERRED_LEN: AtomicUsize = AtomicUsize::new(0);

fn defer(code: u8, label: &[u8]) {
    let slot = DEFERRED_LEN.load(Relaxed);
    let len = label.len().min(LABEL_LEN);
    // SAFETY: the timer tick, with interrupts off on the one processor.
    // `write_deferred` copies a record out before it lets interrupts in.
    let deferred = unsafe { &mut *core::ptr::addr_of_mut!(DEFERRED) };
    if let Some(record) = deferred.get_mut(slot) {
        record.code = code;
        record.len = len as u8;
        record.label[..len].copy_from_slice(&label[..len]);
        DEFERRED_LEN.store(slot + 1, Relaxed);
    }
}

/// Write what the timer tick logged. In a system call, with interrupts off.
pub fn write_deferred() {
    if ata::is_busy() {
        return;
    }
    for slot in 0..DEFERRED_LEN.load(Relaxed) {
        // SAFETY: slots below the length are complete, and the tick only
        // writes at and above it.
        let record = unsafe { (*core::ptr::addr_of!(DEFERRED))[slot] };
        log(record.code, &record.label[..usize::from(record.len)]);
    }
    DEFERRED_LEN.store(0, Relaxed);
}

pub fn log(code: u8, label: &[u8]) {
    if crate::tick_stack::active() || ata::is_busy() {
        defer(code, label);
        return;
    }
    if !unsafe { ENABLED } {
        // Pre-disk record: capture it so the provision-time replay below
        // keeps the boot's record order (e.g. `fb::init` runs before any
        // transport is bound). Drop-when-full; nothing is written to disk
        // unless the region is later found provisioned.
        // SAFETY: single-core boot, no other caller of these statics.
        unsafe { push_early(code, label) };
        return;
    }
    let Some(base) = log_base() else {
        return;
    };
    let seq = unsafe { SEQ };
    if seq >= RECORDS {
        return;
    }
    let mut buf = [0u8; 512];
    buf[..8].copy_from_slice(RECORD_MAGIC);
    buf[8..12].copy_from_slice(&seq.to_le_bytes());
    buf[10..12].copy_from_slice(&unsafe { BOOT_NONCE }.to_le_bytes());
    buf[12] = code;
    let now = crate::clock::now_ms().to_le_bytes();
    buf[16..24].copy_from_slice(&now[..8]);
    let n = label.len().min(LABEL_LEN);
    buf[24..24 + n].copy_from_slice(&label[..n]);
    // Nobody else runs while the disk writes it: they may log too.
    if crate::userland::turn::alone(|| write_at(base + 1 + seq, &buf)) {
        // SAFETY: single-core boot, no other user of these statics.
        unsafe {
            SEQ += 1;
            UNFLUSHED = true;
        }
    } else {
        // The driver has tried everything, and nobody runs meanwhile: a disk
        // that fails must not cost that again for the next record.
        // SAFETY: as above.
        unsafe { ENABLED = false };
        serial_println!("log: the disk did not take a record — logging off");
    }
}

/// Read record `seq` into `out` (caller passes 512 bytes). Returns false
/// when the log is off, the index is out of range or the disk read fails.
pub fn read(seq: u32, out: &mut [u8; 512]) -> bool {
    if !unsafe { ENABLED } || seq >= RECORDS {
        return false;
    }
    let Some(base) = log_base() else {
        return false;
    };
    if !read_at(base + 1 + seq, out) {
        return false;
    }
    &out[..8] == RECORD_MAGIC
}
