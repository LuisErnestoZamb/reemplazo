//! Offline payload assembly and guided/boot install entry points.

use super::*;

/// Byte cap per *offline* payload file — the stack buffer [`prove`]
/// reads into. Bigger files are *refused* (`fat::Error::BufferTooSmall`),
/// never truncated, so a lying directory entry can't overrun anything.
/// (The network path has its own bound: [`DOWNLOAD_CAP`].)
const PAYLOAD_CAP: usize = 4096;
const OLD_START_BYTES: usize = disk::P2_FIRST_LBA as usize * 512;
/// The offline payload: read from the source volume (FS1 proven these
/// exact bytes), written to p2, read back byte-exact. Names carry no
/// leading `/` — [`qualify`] adds it (and validates) at use.
const PAYLOAD: [&str; 2] = ["README.TXT", "RESULT.TXT"];

/// Why assembling the offline payload file list failed. Kept separate
/// from [`fatal`] so the boot proof can print exactly what it always
/// printed while the shell's guided `install` reports the same refusal
/// as a soft error (return to the prompt, nothing written).
#[derive(Debug, Clone, Copy)]
enum OfflineError {
    /// The ISO carried no `payload` module — without the kernel image
    /// the installed disk would not boot, so the install is refused
    /// before the first write.
    NoKernel,
    /// The source volume refused to mount, or a payload file could not
    /// be read (bounded by [`PAYLOAD_CAP`]: too big is refused, never
    /// truncated).
    Fat(fat::Error),
}

/// The offline payload file list — `/README.TXT` + `/RESULT.TXT` read
/// from the source volume (the FS1 machinery, bounded by
/// [`PAYLOAD_CAP`]) and `/KERNEL.ELF` from the ISO's `payload` module
/// (I1b: the running kernel's own ELF bytes, so the installed disk
/// boots standalone even offline).
///
/// Shared by [`prove`] (boot) and [`guided_install`] (shell), so both
/// install the same files. Refusals are returned, not printed: [`prove`]
/// turns them into the `FATAL: install: …` + halt it always had, the
/// shell into a line and a fresh prompt.
fn offline_files<'a>(
    source: &ata::Disk,
    payloads: &Payloads,
    readme: &'a mut [u8; PAYLOAD_CAP],
    result: &'a mut [u8; PAYLOAD_CAP],
) -> Result<[PayloadFile<'a>; 3], OfflineError> {
    let kernel = payloads.kernel_image().ok_or(OfflineError::NoKernel)?;

    let src_disk = BlockDisk::new(source);
    let src_fs = match fat::Fat16::mount(&src_disk) {
        Ok(fs) => fs,
        Err(e) => return Err(OfflineError::Fat(e)),
    };
    let n_readme = read_named(&src_fs, PAYLOAD[0], readme).map_err(OfflineError::Fat)?;
    let n_result = read_named(&src_fs, PAYLOAD[1], result).map_err(OfflineError::Fat)?;
    // The reads are done; the buffers are handed to the returned list
    // for its whole lifetime (the caller keeps them alive on its stack
    // for exactly as long as `files` lives).
    let readme: &'a [u8] = readme;
    let result: &'a [u8] = result;
    Ok([
        PayloadFile {
            name: PAYLOAD[0],
            data: &readme[..n_readme],
        },
        PayloadFile {
            name: PAYLOAD[1],
            data: &result[..n_result],
        },
        PayloadFile {
            // 8.3, uppercase: the path core.img's embedded config opens.
            name: "KERNEL.ELF",
            data: kernel,
        },
    ])
}

/// Offline install (I1): read the payload from the source volume, add
/// the ISO's `payload` module as `/KERNEL.ELF`, run [`install_payload`],
/// print `INST_OK`. Silent without a marked target disk; `FATAL:` +
/// `halt()` on any failure with one.
pub(crate) fn prove(source: &ata::Disk, target: Option<&ata::Disk>, payloads: &Payloads) {
    let Some(target) = prepare_target(target) else {
        return; // no (marked) target disk → zero output, boot continues
    };
    let mut first = [0u8; PAYLOAD_CAP];
    let mut second = [0u8; PAYLOAD_CAP];
    let files = match offline_files(source, payloads, &mut first, &mut second) {
        Ok(files) => files,
        // Same two refusals, same messages and same order as before
        // this was factored out (the module check came first).
        Err(OfflineError::NoKernel) => {
            fatal_msg("payload module missing (installed disk would not boot)")
        }
        Err(OfflineError::Fat(e)) => fatal(e),
    };

    install_payload(target, &files, payloads);
    serial_println!("INST_OK"); // machine-checked by `cargo xtask smoke-install`
}

/// The bytes of a disk that say which disk it is: the boot sector and the GPT
/// header, whose checksum covers the partitions.
pub(crate) const SHOWN_BYTES: usize = 1024;

/// Why a disk may be erased.
#[derive(Clone, Copy)]
pub(crate) enum Permit<'a> {
    /// It carries the wipe marker.
    Marked,
    /// The person allowed it on the install screen (D-62). These are its first
    /// bytes when the screen listed it.
    #[cfg_attr(feature = "temporary-install", allow(dead_code))]
    Shown(&'a [u8; SHOWN_BYTES]),
}

/// The guided shell `install <device> yes` builtin:
/// the *same* [`install_payload`] the boot proofs run — GPT →
/// format p2 → copy → byte-exact re-read → GRUB last — reached through
/// a fail-soft pre-flight instead of `FATAL:` + halt:
///
/// 1. capacity ([`check_size`]),
/// 2. the installer ISO's modules (`grubpayload` for GRUB's boot code,
///    `payload` for `/KERNEL.ELF`) — without them the installed disk
///    would not boot, so the request is refused *before* any write,
/// 3. the source volume, when one is attached: [`offline_files`] reads
///    the same `/README.TXT` + `/RESULT.TXT` [`prove`] copies; with no
///    source (the real-hardware case: DVD ISO + empty disk) only
///    `/KERNEL.ELF` goes to p2, which is all the boot path needs.
///
/// Every refusal here is an `Err` the shell prints and returns from —
/// the builtin never halts the machine. Once [`install_payload`] starts
/// writing, a disk failure stays `FATAL:` + halt exactly like the boot
/// proof: a half-written target must never look like a success (`permit`
/// already guaranteed the disk *may* be written).
pub(crate) fn guided_install(
    target: &ata::Disk,
    permit: Permit<'_>,
    payloads: &Payloads,
    source: Option<&ata::Disk>,
) -> Result<(), alloc::string::String> {
    check_size(target)?;
    if payloads.grub().is_none() {
        return Err(alloc::string::String::from(
            "no GRUB artifacts captured (boot the installer ISO, not the installed system)",
        ));
    }

    let before = old_start(target)?;
    // Read again: the disk may have been changed for another since it was
    // listed. Nothing marks a disk that was allowed on the screen: a refusal
    // below has to leave it as it was.
    match permit {
        Permit::Marked => {
            if !before.first_chunk().is_some_and(ata::has_target_magic) {
                return Err("the disk no longer has the wipe marker".into());
            }
        }
        Permit::Shown(start) => {
            if before.first_chunk() != Some(start) {
                return Err("the disk is not the one that was listed".into());
            }
        }
    }
    let mut first = [0u8; PAYLOAD_CAP];
    let mut second = [0u8; PAYLOAD_CAP];
    let mut files = [PayloadFile {
        name: "",
        data: &[],
    }; 4];
    // The first one written, because by then the disk no longer has it.
    files[0] = PayloadFile {
        name: "OLDSTART.BIN",
        data: &before,
    };
    let count = match source {
        Some(source) => match offline_files(source, payloads, &mut first, &mut second) {
            Ok(list) => {
                files[1..].copy_from_slice(&list);
                files.len()
            }
            Err(OfflineError::NoKernel) => {
                return Err(alloc::string::String::from(
                    "payload module missing (installed disk would not boot)",
                ));
            }
            Err(OfflineError::Fat(e)) => return Err(source_error(e)),
        },
        None => {
            // No source volume: the kernel image alone makes the disk
            // bootable (I1b's early GRUB config only opens /KERNEL.ELF).
            let Some(kernel) = payloads.kernel_image() else {
                return Err(alloc::string::String::from(
                    "payload module missing (boot the installer ISO, not the installed system)",
                ));
            };
            files[1] = PayloadFile {
                name: "KERNEL.ELF",
                data: kernel,
            };
            2
        }
    };

    let files = &files[..count];
    check_room(target, files, payloads)?;
    install_payload(target, files, payloads);
    Ok(())
}

/// The disk's start, up to where the new system's files go: the old boot
/// sector, partition table and boot loader. It stays on the installed disk, so
/// that partitions the installer did not reach can be found again.
pub(super) fn old_start(target: &ata::Disk) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
    let mut bytes = alloc::vec::Vec::new();
    bytes
        .try_reserve_exact(OLD_START_BYTES)
        .map_err(|_| "not enough memory to keep the old partition table")?;
    bytes.resize(OLD_START_BYTES, 0);
    for (i, chunk) in bytes.chunks_mut(64 * 1024).enumerate() {
        if !target.read_sectors((i * 128) as u32, chunk) {
            return Err("cannot read the old partition table".into());
        }
    }
    Ok(bytes)
}

/// A source-volume refusal as the shell prints it — the two cases a
/// user can actually fix get plain text, everything else keeps the
/// `fat::Error` name (fail-closed, no guessing).
fn source_error(e: fat::Error) -> alloc::string::String {
    match e {
        fat::Error::NotFound => alloc::string::String::from(
            "source volume is missing README.TXT or RESULT.TXT — refusing a partial install",
        ),
        fat::Error::BufferTooSmall => alloc::string::String::from(
            "a payload file on the source volume is larger than the install bound",
        ),
        other => alloc::format!("source volume refused: {other:?}"),
    }
}

/// Read `name` (bare, [`qualify`]-prefixed) from a mounted volume
/// into `buf` — the offline path's bounded source read.
fn read_named(
    fs: &fat::Fat16<'_, BlockDisk<'_>>,
    name: &str,
    buf: &mut [u8],
) -> Result<usize, fat::Error> {
    let mut path = [0u8; 101];
    let path = qualify(name, &mut path)?;
    fs.read_file(path, buf)
}
