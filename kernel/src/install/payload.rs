//! Payload-file naming and bounded POSIX ustar parsing.

/// Upper bound on files in `payload.tar` (I2) — the fixed array the
/// parser fills, so a hostile archive can never outgrow storage.
pub(super) const MAX_PAYLOAD_FILES: usize = 8;

/// One payload file: `name` is the archive's bare file name (no
/// leading `/` — [`qualify`] validates and prefixes it), `data` the
/// bytes to install (a stack slice offline, a `&'static` slice of
/// [`super::DOWNLOAD`] on the network path).
#[derive(Debug, Clone, Copy)]
pub(super) struct PayloadFile<'a> {
    pub(super) name: &'a str,
    pub(super) data: &'a [u8],
}

/// Turn a bare name into the absolute path FAT needs, validating
/// first: non-empty, ≤100 bytes (the tar name field), no `/` (v1
/// installs payload files at the volume root — subdirectories would
/// need `mkdir`, which `fat` does not have), ASCII only (the buffer
/// is bytes; FAT is ASCII). Refuses — never mangles.
pub(super) fn qualify<'a>(name: &str, out: &'a mut [u8; 101]) -> Result<&'a str, fat::Error> {
    if name.is_empty()
        || name.len() > 100
        || matches!(name, "." | "..")
        || !name.is_ascii()
        || name.bytes().any(|b| {
            matches!(
                b,
                0..=0x1f | b'"' | b'*' | b'/' | b':' | b'<' | b'>' | b'?' | b'\\' | b'|'
            )
        })
    {
        return Err(fat::Error::InvalidName);
    }
    out[0] = b'/';
    out[1..1 + name.len()].copy_from_slice(name.as_bytes());
    core::str::from_utf8(&out[..1 + name.len()]).map_err(|_| fat::Error::InvalidName)
}

/// Validate the complete payload before GPT/FAT writes begin. FAT names
/// are case-insensitive, so the archive's `kernel.elf` and GRUB's
/// `/KERNEL.ELF` are the same required boot file; case-variant duplicates
/// are rejected rather than overwritten and discovered during read-back.
pub(super) fn preflight(files: &[PayloadFile<'_>]) -> Result<(), &'static str> {
    let mut has_kernel = false;
    for (index, file) in files.iter().enumerate() {
        let mut path = [0u8; 101];
        qualify(file.name, &mut path).map_err(|_| "payload file name is not valid for FAT")?;
        if files[..index]
            .iter()
            .any(|previous| previous.name.eq_ignore_ascii_case(file.name))
        {
            return Err("payload contains duplicate file names");
        }
        if file.name.eq_ignore_ascii_case("KERNEL.ELF") {
            if file.data.is_empty() {
                return Err("netinstall: payload has no nonempty /KERNEL.ELF");
            }
            has_kernel = true;
        }
    }
    if !has_kernel {
        return Err("netinstall: payload has no nonempty /KERNEL.ELF");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ustar walking (docs/installer.md §6.1)
// ---------------------------------------------------------------------------

/// Parse a POSIX **ustar** archive in place, filling `files` with
/// slices of `archive`. Bounded and validated per header (the values
/// below were pinned against real `bsdtar --format ustar` output, see
/// docs/installer.md §8.4):
///
/// - a full 512-byte header must be inside the buffer, an all-zero
///   block ends the archive (≥1 file required),
/// - the header checksum (6 octal digits + NUL + space at 148..156)
///   must match the byte sum with the field masked to spaces — both
///   the unsigned and the historical signed variant are accepted,
/// - magic `ustar\0` or `ustar ` (POSIX/GNU),
/// - type `0`/NUL = file (recorded), `5` = directory (skipped — the
///   payload is flat), anything else (pax/GNU extensions) refused,
/// - size is octal, its data range must fit inside the archive,
/// - the name is 1..=100 bytes of printable ASCII with no `/` and an
///   empty `prefix` field (v1 installs at the volume root only),
/// - at most [`MAX_PAYLOAD_FILES`] files.
///
/// Returns the file count.
pub(super) fn parse_tar(
    archive: &'static [u8],
    files: &mut [PayloadFile<'static>],
) -> Result<usize, &'static str> {
    let mut offset = 0usize;
    let mut count = 0usize;
    loop {
        let Some(header) = archive.get(offset..offset + 512) else {
            // Ran out of buffer without a zero block: accept a clean
            // exact end once at least one file was seen (some tools
            // omit the trailing blocks), refuse everything else.
            if count == 0 {
                return Err("payload is not a ustar archive");
            }
            return Ok(count);
        };
        if header.iter().all(|&b| b == 0) {
            if count == 0 {
                return Err("payload is not a ustar archive");
            }
            return Ok(count);
        }

        // Checksum: sum with bytes 148..156 counted as spaces; accept
        // the unsigned sum or the historical signed variant.
        let declared = octal(&header[148..156]).map_err(|_| "bad header checksum field")?;
        let (mut unsigned, mut signed) = (0u64, 0i64);
        for (i, &byte) in header.iter().enumerate() {
            let byte = if (148..156).contains(&i) { b' ' } else { byte };
            unsigned = unsigned.wrapping_add(u64::from(byte));
            signed = signed.wrapping_add(i64::from(byte as i8));
        }
        if declared != unsigned && declared != signed as u64 {
            return Err("header checksum mismatch");
        }

        // Magic: POSIX `ustar\0` or GNU `ustar `.
        let magic = header.get(257..263).ok_or("truncated header")?;
        if magic != b"ustar\0" && magic != b"ustar " {
            return Err("not a ustar header");
        }

        let size = octal(&header[124..136]).map_err(|_| "bad size field")?;
        let typeflag = header[156];
        let data_start = offset + 512;
        let data_len = usize::try_from(size).map_err(|_| "entry size does not fit")?;
        let data_end = data_start
            .checked_add(data_len)
            .ok_or("entry data overflows the archive")?;
        if data_end > archive.len() {
            return Err("entry data runs past the end of the payload");
        }

        match typeflag {
            b'0' | 0 => {
                // Name: up to the first NUL in bytes 0..100.
                let field = header.get(0..100).ok_or("truncated header")?;
                let len = field.iter().position(|&b| b == 0).unwrap_or(100);
                if len == 0 {
                    return Err("file entry with an empty name");
                }
                let name_bytes = field.get(..len).ok_or("truncated name")?;
                if name_bytes
                    .iter()
                    .any(|&b| !(0x21..=0x7E).contains(&b) || b == b'/')
                {
                    return Err("payload file name is not printable ASCII without a path");
                }
                // `prefix` (345..500): non-empty means a path we do
                // not install — refuse instead of guessing.
                if header.get(345).is_some_and(|&b| b != 0) {
                    return Err("prefixed (subdirectory) payload names are unsupported");
                }
                let name = core::str::from_utf8(name_bytes).map_err(|_| "bad file name")?;
                let slot = files
                    .get_mut(count)
                    .ok_or("payload carries more files than the bound allows")?;
                // SAFETY: `name` and `data` borrow the `'static`
                // archive the caller passed (a slice of the DOWNLOAD
                // static) — they outlive every use here.
                *slot = PayloadFile {
                    name,
                    data: &archive[data_start..data_end],
                };
                count += 1;
            }
            b'5' => { /* directory entry: skipped (flat payload) */ }
            _ => return Err("unsupported payload entry type (pax/GNU extensions)"),
        }

        // Next header: data padded up to a 512-byte boundary.
        let padded = data_len.checked_add(511).ok_or("entry size overflows")? / 512 * 512;
        offset = data_start
            .checked_add(padded)
            .ok_or("archive offset overflows")?;
    }
}

/// The D-56 manifest file name carried inside a userland payload tar.
pub(super) const UREPO_MANIFEST_NAME: &str = mmpolicy::urepo::MANIFEST_NAME;

/// Validate the D-56 UREPO manifest carried in the payload (packet 48).
/// Fail-closed: missing manifest, wrong ABI version, malformed line,
/// size mismatch, or undeclared file all refuse the whole payload.
pub(super) fn validate_urepo_manifest(
    files: &[PayloadFile<'static>],
    count: usize,
    expected_version: u32,
) -> Result<(), &'static str> {
    use mmpolicy::urepo::{self, ManifestError};
    // Find the manifest file.
    let mut manifest_bytes: Option<&[u8]> = None;
    for f in files.iter().take(count) {
        if f.name == UREPO_MANIFEST_NAME {
            manifest_bytes = Some(f.data);
            break;
        }
    }
    let manifest_bytes = manifest_bytes.ok_or("urepo: payload is missing UREPO.MF manifest")?;

    let mut entries = [None; urepo::MAX_MANIFEST_ENTRIES];
    let n =
        urepo::parse_manifest(manifest_bytes, expected_version, &mut entries).map_err(
            |e| match e {
                ManifestError::Missing => "urepo: payload is missing UREPO.MF manifest",
                ManifestError::Empty => "urepo: manifest is empty",
                ManifestError::MalformedLine => "urepo: manifest line is malformed",
                ManifestError::BadName => "urepo: manifest carries an invalid name",
                ManifestError::BadVersion => "urepo: manifest version is not a decimal u32",
                ManifestError::BadLen => "urepo: manifest length is not a decimal u64",
                ManifestError::VersionMismatch => "urepo: ABI version mismatch (refusing payload)",
                ManifestError::DuplicateName => "urepo: manifest declares a name twice",
                ManifestError::TooManyEntries => "urepo: manifest has too many entries",
                ManifestError::UndeclaredFile => {
                    "urepo: payload carries a file not declared in the manifest"
                }
                ManifestError::MissingFile => {
                    "urepo: manifest names a file missing from the payload"
                }
                ManifestError::SizeMismatch => {
                    "urepo: manifest length does not match the payload file"
                }
            },
        )?;

    // Build the (name, len) list excluding the manifest itself.
    let mut pairs: [(&str, usize); MAX_PAYLOAD_FILES] = [("", 0); MAX_PAYLOAD_FILES];
    let mut pcount = 0usize;
    for f in files.iter().take(count) {
        if f.name == UREPO_MANIFEST_NAME {
            continue;
        }
        if pcount >= MAX_PAYLOAD_FILES {
            return Err("urepo: too many payload files");
        }
        pairs[pcount] = (f.name, f.data.len());
        pcount += 1;
    }
    urepo::verify_manifest_against_files(&entries, n, &pairs[..pcount]).map_err(|e| match e {
        ManifestError::UndeclaredFile => {
            "urepo: payload carries a file not declared in the manifest"
        }
        ManifestError::MissingFile => "urepo: manifest names a file missing from the payload",
        ManifestError::SizeMismatch => "urepo: manifest length does not match the payload file",
        ManifestError::BadName => "urepo: manifest carries an invalid name",
        _ => "urepo: manifest validation refused",
    })?;
    Ok(())
}

/// Find a payload file by name.
pub(super) fn find_file<'a>(
    files: &[PayloadFile<'a>],
    count: usize,
    name: &str,
) -> Option<PayloadFile<'a>> {
    for f in files.iter().take(count) {
        if f.name == name {
            return Some(*f);
        }
    }
    None
}

/// Parse an octal field (up to 8 bytes: digits, then NUL/space
/// terminators; leading spaces allowed) with checked arithmetic —
/// overflow or a non-octal byte is refused, an all-terminator field
/// is refused (`seen_digit`).
fn octal(field: &[u8]) -> Result<u64, ()> {
    let mut value = 0u64;
    let mut seen_digit = false;
    for &byte in field {
        match byte {
            b'0'..=b'7' => {
                value = value.checked_mul(8).ok_or(())?;
                value = value.checked_add(u64::from(byte - b'0')).ok_or(())?;
                seen_digit = true;
            }
            b' ' | 0 => {
                if seen_digit {
                    break; // terminator after the digits
                }
                // leading padding — keep going
            }
            _ => return Err(()),
        }
    }
    if !seen_digit {
        return Err(());
    }
    Ok(value)
}
