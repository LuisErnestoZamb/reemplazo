//! Bounded POSIX ustar reading for the archives the kernel is handed: the
//! installer's `payload.tar` and the `apps` boot module.

/// One regular file of an archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The bare file name; [`parse`] refuses a path.
    pub name: &'a str,
    pub data: &'a [u8],
}

/// The refusal for bytes that never were an archive.
pub const NOT_USTAR: &str = "payload is not a ustar archive";

/// Parse a POSIX **ustar** archive in place, filling `files` with
/// slices of `archive`. Bounded and validated per header (the values
/// below were pinned against real `bsdtar --format ustar` output, see
/// docs/installer.md §8.4):
///
/// - a full 512-byte header must be inside the buffer, an all-zero
///   block ends the archive,
/// - the header checksum (6 octal digits + NUL + space at 148..156)
///   must match the byte sum with the field masked to spaces — both
///   the unsigned and the historical signed variant are accepted,
/// - magic `ustar\0` or `ustar ` (POSIX/GNU),
/// - type `0`/NUL = file (recorded), `5` = directory (skipped — the
///   payload is flat), anything else (pax/GNU extensions) refused,
/// - size is octal, its data range must fit inside the archive,
/// - the name is 1..=100 bytes of printable ASCII with no `/` and an
///   empty `prefix` field (v1 installs at the volume root only),
/// - at most `files.len()` files.
///
/// Returns the file count, `0` for an archive that ends before its first file.
pub fn parse<'a>(archive: &'a [u8], files: &mut [Entry<'a>]) -> Result<usize, &'static str> {
    let mut offset = 0usize;
    let mut count = 0usize;
    loop {
        let Some(header) = archive.get(offset..offset + 512) else {
            // Ran out of buffer without a zero block: accept a clean
            // exact end once at least one file was seen (some tools
            // omit the trailing blocks), refuse everything else.
            if count == 0 {
                return Err(NOT_USTAR);
            }
            return Ok(count);
        };
        if header.iter().all(|&b| b == 0) {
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
                *slot = Entry {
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
