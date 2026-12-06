//! Pure manifest parser for the D-56 userland-repository payload (packet 48).
//!
//! A fetched `payload.tar` carries one manifest text file (`UREPO.MF`) that
//! binds every artifact to the ABI version it was built against. The kernel
//! refuses the whole payload on any mismatch, malformed line, missing manifest,
//! or duplicate/unknown entry — fail-closed, loud (D-56, AGENTS.md).
//!
//! Host-testable (D-12): the kernel never builds for the host, so the parser
//! lives here and the kernel calls it.

/// The manifest file name inside the payload tar.
pub const MANIFEST_NAME: &str = "UREPO.MF";

/// Maximum manifest entries we accept (bounded by the tar file cap).
pub const MAX_MANIFEST_ENTRIES: usize = 16;

/// One parsed manifest line: `name abi-version len`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManifestEntry<'a> {
    pub name: &'a str,
    pub abi_version: u32,
    pub len: u64,
}

/// Why a manifest (or its use) was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestError {
    /// The manifest file is missing from the payload.
    Missing,
    /// The manifest is empty or contains no valid entries.
    Empty,
    /// A line is not `name abi-version len` (wrong field count / shape).
    MalformedLine,
    /// The name field is empty, too long, or carries unsafe bytes.
    BadName,
    /// The abi-version field is not a decimal u32.
    BadVersion,
    /// The len field is not a decimal u64.
    BadLen,
    /// The abi-version does not match the running kernel's ABI_VERSION.
    VersionMismatch,
    /// The same name appears more than once.
    DuplicateName,
    /// More entries than the bound allows.
    TooManyEntries,
    /// A payload file is not declared in the manifest.
    UndeclaredFile,
    /// A manifest entry names a file not present in the payload.
    MissingFile,
    /// The manifest's len does not match the payload file's actual size.
    SizeMismatch,
}

/// Parse a manifest's bytes against `expected_version`.
///
/// Accepts LF and CRLF line endings; ignores a single trailing newline and
/// blank lines nowhere (a blank line is malformed — fail-closed).
/// Every entry's `abi_version` must equal `expected_version`.
pub fn parse_manifest<'a>(
    bytes: &'a [u8],
    expected_version: u32,
    out: &mut [Option<ManifestEntry<'a>>; MAX_MANIFEST_ENTRIES],
) -> Result<usize, ManifestError> {
    // A manifest must be UTF-8 text; refuse otherwise.
    let text = core::str::from_utf8(bytes).map_err(|_| ManifestError::MalformedLine)?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text.is_empty() {
        return Err(ManifestError::Empty);
    }

    let mut count = 0usize;
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            return Err(ManifestError::MalformedLine);
        }
        if count >= MAX_MANIFEST_ENTRIES {
            return Err(ManifestError::TooManyEntries);
        }

        // Exactly three space-separated fields: name abi-version len.
        let mut parts = line.split(' ');
        let name = parts.next().ok_or(ManifestError::MalformedLine)?;
        let ver_str = parts.next().ok_or(ManifestError::MalformedLine)?;
        let len_str = parts.next().ok_or(ManifestError::MalformedLine)?;
        if parts.next().is_some() {
            return Err(ManifestError::MalformedLine);
        }

        if !valid_name(name) {
            return Err(ManifestError::BadName);
        }
        let abi_version = parse_u32(ver_str).ok_or(ManifestError::BadVersion)?;
        let len = parse_u64(len_str).ok_or(ManifestError::BadLen)?;
        if abi_version != expected_version {
            return Err(ManifestError::VersionMismatch);
        }

        // No duplicate names (case-sensitive: tar names are case-sensitive).
        for slot in out.iter().take(count) {
            if let Some(prev) = slot {
                if prev.name == name {
                    return Err(ManifestError::DuplicateName);
                }
            }
        }

        out[count] = Some(ManifestEntry {
            name,
            abi_version,
            len,
        });
        count += 1;
    }

    if count == 0 {
        return Err(ManifestError::Empty);
    }
    Ok(count)
}

/// Look up a name in a parsed manifest.
pub fn manifest_find<'a>(
    entries: &[Option<ManifestEntry<'a>>; MAX_MANIFEST_ENTRIES],
    count: usize,
    name: &str,
) -> Option<ManifestEntry<'a>> {
    let mut i = 0usize;
    while i < count {
        if let Some(e) = entries[i] {
            if e.name == name {
                return Some(e);
            }
        }
        i += 1;
    }
    None
}

/// Verify that every payload file (except the manifest itself) is declared in
/// the manifest with a matching length, and every manifest entry exists in the
/// payload. `files` is a slice of (name, len) pairs.
pub fn verify_manifest_against_files<'a>(
    entries: &[Option<ManifestEntry<'a>>; MAX_MANIFEST_ENTRIES],
    count: usize,
    files: &[(&str, usize)],
) -> Result<(), ManifestError> {
    // Each real file must be declared with matching size.
    for (name, len) in files.iter().copied() {
        if name == MANIFEST_NAME {
            continue;
        }
        let entry = manifest_find(entries, count, name).ok_or(ManifestError::UndeclaredFile)?;
        if entry.len != len as u64 {
            return Err(ManifestError::SizeMismatch);
        }
    }
    // Each manifest entry must exist in the payload.
    let mut i = 0usize;
    while i < count {
        if let Some(e) = entries[i] {
            if e.name == MANIFEST_NAME {
                // manifest must not declare itself oddly; ignore name collision
                // by treating it as bad name was already prevented, but be strict:
                return Err(ManifestError::BadName);
            }
            let mut found = false;
            for (name, _) in files.iter().copied() {
                if name == e.name {
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(ManifestError::MissingFile);
            }
        }
        i += 1;
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 100 {
        return false;
    }
    if name == "." || name == ".." || name == MANIFEST_NAME {
        return false;
    }
    // Safe printable ASCII only: no path separators, spaces, or control chars.
    name.bytes().all(|b| {
        matches!(
            b,
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_'
        )
    })
}

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 10 {
        return None;
    }
    let mut v: u32 = 0;
    for &b in s.as_bytes() {
        if !(b'0'..=b'9').contains(&b) {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(v)
}

fn parse_u64(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 20 {
        return None;
    }
    let mut v: u64 = 0;
    for &b in s.as_bytes() {
        if !(b'0'..=b'9').contains(&b) {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_entries() -> [Option<ManifestEntry<'static>>; MAX_MANIFEST_ENTRIES] {
        [None; MAX_MANIFEST_ENTRIES]
    }

    #[test]
    fn well_formed_manifest_parses() {
        let mut out = empty_entries();
        let n = parse_manifest(b"hello.elf 1 12345\n", 1, &mut out).unwrap();
        assert_eq!(n, 1);
        let e = out[0].unwrap();
        assert_eq!(e.name, "hello.elf");
        assert_eq!(e.abi_version, 1);
        assert_eq!(e.len, 12345);
    }

    #[test]
    fn wrong_version_refused() {
        let mut out = empty_entries();
        let err = parse_manifest(b"hello.elf 2 12345\n", 1, &mut out).unwrap_err();
        assert_eq!(err, ManifestError::VersionMismatch);
    }

    #[test]
    fn malformed_line_refused() {
        let mut out = empty_entries();
        assert_eq!(
            parse_manifest(b"hello.elf 1\n", 1, &mut out).unwrap_err(),
            ManifestError::MalformedLine
        );
        assert_eq!(
            parse_manifest(b"hello.elf 1 2 3\n", 1, &mut out).unwrap_err(),
            ManifestError::MalformedLine
        );
        // A lone newline is an empty manifest (no entries) — refused fail-closed.
        assert_eq!(
            parse_manifest(b"\n", 1, &mut out).unwrap_err(),
            ManifestError::Empty
        );
        // Garbage line.
        assert_eq!(
            parse_manifest(b"garbage\n", 1, &mut out).unwrap_err(),
            ManifestError::MalformedLine
        );
    }

    #[test]
    fn missing_empty_refused() {
        let mut out = empty_entries();
        assert_eq!(
            parse_manifest(b"", 1, &mut out).unwrap_err(),
            ManifestError::Empty
        );
    }

    #[test]
    fn bad_name_refused() {
        let mut out = empty_entries();
        assert_eq!(
            parse_manifest(b"/hello.elf 1 1\n", 1, &mut out).unwrap_err(),
            ManifestError::BadName
        );
        assert_eq!(
            parse_manifest(b"../x 1 1\n", 1, &mut out).unwrap_err(),
            ManifestError::BadName
        );
    }

    #[test]
    fn duplicate_name_refused() {
        let mut out = empty_entries();
        let err = parse_manifest(b"hello.elf 1 1\nhello.elf 1 2\n", 1, &mut out).unwrap_err();
        assert_eq!(err, ManifestError::DuplicateName);
    }

    #[test]
    fn verify_against_files_catches_mismatch_and_missing() {
        let mut out = empty_entries();
        let n = parse_manifest(b"hello.elf 1 5\n", 1, &mut out).unwrap();
        // size mismatch
        let err = verify_manifest_against_files(&out, n, &[("hello.elf", 4)]).unwrap_err();
        assert_eq!(err, ManifestError::SizeMismatch);
        // undeclared file
        let err =
            verify_manifest_against_files(&out, n, &[("hello.elf", 5), ("extra", 1)]).unwrap_err();
        assert_eq!(err, ManifestError::UndeclaredFile);
        // missing file
        let err = verify_manifest_against_files(&out, n, &[]).unwrap_err();
        assert_eq!(err, ManifestError::MissingFile);
        // ok
        verify_manifest_against_files(&out, n, &[("hello.elf", 5)]).unwrap();
    }

    #[test]
    fn manifest_name_constant_is_stable() {
        assert_eq!(MANIFEST_NAME, "UREPO.MF");
    }
}
