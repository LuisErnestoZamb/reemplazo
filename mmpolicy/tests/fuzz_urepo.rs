//! Deterministic, seeded fuzz-style host tests for the urepo manifest parser
//! (`mmpolicy::urepo`, D-57: every parser gets its fuzz target).
//!
//! No external fuzz dependency: a xorshift64* PRNG drives fixed numbers of
//! inputs per test, mixing pure noise, mutations of a well-formed manifest,
//! a malformed-name zoo, duplicate-name storms, huge lines and embedded
//! NULs. The invariants are the fail-closed contract the kernel relies on:
//!
//! - **never panics** on any byte slice,
//! - an accepted manifest is fully validated: 1..=MAX entries, every name
//!   safe (non-empty, ≤100 bytes, ASCII `[A-Za-z0-9._-]`, not `.`/`..`/the
//!   manifest name), the ABI version exactly the expected one, no duplicate
//!   names, and no slot written past the count,
//! - **never a `Some` for garbage**: even when parsing refuses partway, every
//!   entry it did write was validated first,
//! - `manifest_find` only ever returns an entry whose name is the query, and
//!   `verify_manifest_against_files` accepts exactly the file list derived
//!   from a parsed manifest.

use mmpolicy::urepo::{
    MANIFEST_NAME, MAX_MANIFEST_ENTRIES, ManifestEntry, ManifestError, manifest_find,
    parse_manifest, verify_manifest_against_files,
};

/// The ABI version the fuzz inputs are parsed against (any value works:
/// the parser only compares against it).
const EXPECTED: u32 = 7;

// ---------------------------------------------------------------------------
// The deterministic PRNG and the panic-capturing runner
// ---------------------------------------------------------------------------

/// xorshift64* — deterministic and reproducible from one `u64` seed.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }

    fn below(&mut self, n: usize) -> usize {
        debug_assert!(n > 0);
        (self.next_u64() % n as u64) as usize
    }

    fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            *b = self.byte();
        }
    }
}

/// Run one parser call under `catch_unwind`; a panic is re-raised with the
/// seed, the iteration and the exact input so the failure reproduces.
fn catch<T>(seed: u64, iteration: usize, input: &[u8], f: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| String::from("<non-string panic payload>"));
            panic!(
                "manifest parser panicked: seed={seed:#018x} iteration={iteration} input={:?} panic={message}",
                String::from_utf8_lossy(input)
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Independent statement of the name rule
// ---------------------------------------------------------------------------

/// The name rule as the kernel's contract states it, re-implemented here so
/// a typo in the parser cannot cancel itself out against a copied helper.
fn is_valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 100 {
        return false;
    }
    if name == "." || name == ".." || name == MANIFEST_NAME {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn assert_valid_entry(entry: &ManifestEntry<'_>) {
    assert!(
        is_valid_name(entry.name),
        "an accepted entry carries an unsafe name {:?}",
        entry.name
    );
    assert_eq!(
        entry.abi_version, EXPECTED,
        "an accepted entry carries the wrong ABI version"
    );
}

// ---------------------------------------------------------------------------
// Input generators
// ---------------------------------------------------------------------------

/// Pure noise of a random length up to `max`.
fn noise(rng: &mut Rng, max: usize) -> Vec<u8> {
    let len = rng.below(max + 1);
    let mut v = vec![0u8; len];
    rng.fill(&mut v);
    v
}

/// A well-formed seed hit with a few random edits.
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut v = seed.to_vec();
    for _ in 0..1 + rng.below(4) {
        match rng.below(5) {
            0 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] = rng.byte();
            }
            1 => {
                let i = rng.below(v.len() + 1);
                v.insert(i, rng.byte());
            }
            2 if !v.is_empty() => {
                let i = rng.below(v.len());
                v.remove(i);
            }
            3 if !v.is_empty() => {
                let n = rng.below(v.len());
                v.truncate(n);
            }
            _ => {
                for _ in 0..rng.below(64) {
                    v.push(rng.byte());
                }
            }
        }
    }
    v
}

/// Field fragments that stress the line grammar: names, path shapes, the
/// manifest's own name, embedded NULs, decimal overflows and blank fields.
const FRAGMENTS: &[&[u8]] = &[
    b"a",
    b"hello.elf",
    b"../../etc/passwd",
    b"/absolute",
    b".",
    b"..",
    b"UREPO.MF",
    b"a b",
    b"na-me_1.bin",
    b"a\0b",
    b"",
    b"7",
    b"0",
    b"4294967296",
    b"18446744073709551616",
    b"abc",
    b"\x01",
    b"   ",
    b"\r",
];

/// A random multi-line manifest assembled from the fragment zoo.
fn zoo(rng: &mut Rng) -> Vec<u8> {
    let lines = 1 + rng.below(20);
    let mut v = Vec::new();
    for _ in 0..lines {
        let fields = rng.below(5);
        for field in 0..fields {
            if field > 0 {
                v.push(b' ');
            }
            let fragment = FRAGMENTS[rng.below(FRAGMENTS.len())];
            v.extend_from_slice(fragment);
        }
        v.extend_from_slice(if rng.below(4) == 0 { b"\r\n" } else { b"\n" });
    }
    v
}

/// A duplicate-name storm: the same well-formed line repeated.
fn duplicate_storm(rng: &mut Rng) -> Vec<u8> {
    let line = b"dup.bin 7 1\n";
    let mut v = Vec::new();
    for _ in 0..1 + rng.below(40) {
        v.extend_from_slice(line);
    }
    v
}

/// A very long line (the parser must scan it without allocating by size).
fn huge_line(rng: &mut Rng) -> Vec<u8> {
    let mut v = vec![b'a'; 4096 + rng.below(1024)];
    v.extend_from_slice(b" 7 1\n");
    v
}

// ---------------------------------------------------------------------------
// parse_manifest
// ---------------------------------------------------------------------------

#[test]
fn fuzz_manifest_parse_never_panics_and_never_accepts_garbage() {
    const SEED: u64 = 0x5EED_0201_0000_0201;
    let mut rng = Rng::new(SEED);
    const VALID: &[u8] = b"hello.elf 7 5\nlib.bin 7 0\n";
    for iteration in 0..20_000 {
        let input = match iteration % 5 {
            0 => noise(&mut rng, 512),
            1 => mutate(&mut rng, VALID),
            2 => zoo(&mut rng),
            3 => duplicate_storm(&mut rng),
            _ => huge_line(&mut rng),
        };
        let mut out: [Option<ManifestEntry<'_>>; MAX_MANIFEST_ENTRIES] =
            [None; MAX_MANIFEST_ENTRIES];
        let result = catch(SEED, iteration, &input, || {
            parse_manifest(&input, EXPECTED, &mut out)
        });
        if let Ok(count) = result {
            assert!((1..=MAX_MANIFEST_ENTRIES).contains(&count), "count {count}");
            for (i, slot) in out[..count].iter().enumerate() {
                let entry = slot.expect("every slot below the count is filled");
                assert_valid_entry(&entry);
                // No duplicate names, by the independent scan.
                for previous in &out[..i] {
                    assert_ne!(
                        previous.expect("filled").name,
                        entry.name,
                        "a duplicate name was accepted"
                    );
                }
            }
            assert!(
                out[count..].iter().all(Option::is_none),
                "a slot past the count was written"
            );
        }
        // Whether Ok or Err, anything the parser wrote passed validation
        // first: there is never a `Some` holding garbage.
        for entry in out.iter().flatten() {
            assert_valid_entry(entry);
        }
    }
}

// ---------------------------------------------------------------------------
// manifest_find / verify_manifest_against_files
// ---------------------------------------------------------------------------

/// A random printable name (valid UTF-8 by construction).
fn random_name(rng: &mut Rng) -> String {
    const CHARS: &[u8] = b"abcXYZ019._-/\0";
    let len = rng.below(40);
    let mut name = String::with_capacity(len);
    for _ in 0..len {
        name.push(CHARS[rng.below(CHARS.len())] as char);
    }
    name
}

#[test]
fn fuzz_manifest_lookup_and_verification_never_panic() {
    const SEED: u64 = 0x5EED_0202_0000_0202;
    let mut rng = Rng::new(SEED);
    const VALID: &[u8] = b"alpha.bin 7 3\nbeta.elf 7 0\n";
    for iteration in 0..20_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 256)
        } else {
            mutate(&mut rng, VALID)
        };
        let mut out: [Option<ManifestEntry<'_>>; MAX_MANIFEST_ENTRIES] =
            [None; MAX_MANIFEST_ENTRIES];
        let parsed = catch(SEED, iteration, &input, || {
            parse_manifest(&input, EXPECTED, &mut out)
        });
        // Only a count the parser produced is a valid argument (the function
        // indexes `entries[..count]` by contract).
        let count = parsed.unwrap_or(0);

        // Lookup: half against a real entry's name, half against noise.
        let query = if count > 0 && rng.below(2) == 0 {
            out[rng.below(count)].expect("filled").name.to_string()
        } else {
            random_name(&mut rng)
        };
        if let Some(found) = manifest_find(&out, count, &query) {
            assert_eq!(found.name, query);
        }

        // Random file lists: never a panic, whatever they contain.
        let mut files: Vec<(String, usize)> = Vec::new();
        for _ in 0..rng.below(8) {
            let name = if count > 0 && rng.below(2) == 0 {
                out[rng.below(count)].expect("filled").name.to_string()
            } else if rng.below(4) == 0 {
                MANIFEST_NAME.to_string()
            } else {
                random_name(&mut rng)
            };
            files.push((name, rng.below(64)));
        }
        let refs: Vec<(&str, usize)> = files.iter().map(|(n, l)| (n.as_str(), *l)).collect();
        let _ = verify_manifest_against_files(&out, count, &refs);

        if let Ok(count) = parsed {
            // The exact file list derived from the manifest is accepted.
            let exact: Vec<(&str, usize)> = out[..count]
                .iter()
                .flatten()
                .map(|entry| (entry.name, entry.len as usize))
                .collect();
            assert_eq!(
                verify_manifest_against_files(&out, count, &exact),
                Ok(()),
                "a manifest's own file list must verify"
            );
            // One wrong length is a size mismatch, never a silent pass.
            let mut wrong = exact;
            wrong[0].1 = wrong[0].1.wrapping_add(1);
            assert_eq!(
                verify_manifest_against_files(&out, count, &wrong),
                Err(ManifestError::SizeMismatch)
            );
            // A missing file is refused too.
            assert_eq!(
                verify_manifest_against_files(&out, count, &[]),
                Err(ManifestError::MissingFile)
            );
        }
    }
}
