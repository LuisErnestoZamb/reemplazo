//! Payload-file naming and checks; the ustar parser is `mmpolicy::ustar`.

/// Upper bound on files in `payload.tar` (I2) — the fixed array the
/// parser fills, so a hostile archive can never outgrow storage.
pub(super) const MAX_PAYLOAD_FILES: usize = 8;

/// One payload file: `name` is the archive's bare file name (no
/// leading `/` — [`qualify`] validates and prefixes it), `data` the
/// bytes to install (a stack slice offline, a `&'static` slice of
/// [`super::DOWNLOAD`] on the network path).
pub(super) type PayloadFile<'a> = mmpolicy::ustar::Entry<'a>;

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

/// The files of a downloaded `payload.tar` ([`mmpolicy::ustar::parse`]). One
/// without any file is refused: there would be nothing to install.
pub(super) fn parse_tar(
    archive: &'static [u8],
    files: &mut [PayloadFile<'static>],
) -> Result<usize, &'static str> {
    match mmpolicy::ustar::parse(archive, files)? {
        0 => Err(mmpolicy::ustar::NOT_USTAR),
        count => Ok(count),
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
