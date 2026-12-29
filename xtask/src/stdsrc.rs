//! `cargo xtask stdsrc` — S0 of the std port (issue #78): the patched
//! `rust-src` is a reproducible product, never an edit to the installed
//! toolchain.
//!
//! The preparer that makes the tree is `user/stdpal/prepare-sysroot.sh` in the
//! userland checkout (D-56). It copies the pinned nightly's `library/` and
//! applies the sorted patch series under `user/stdpal/target/`. This task runs
//! that preparer **twice** and digests the generated `library/` tree after each
//! run. The two runs must print the same path and produce the same digest, or
//! the task fails. The digest covers, in byte order of the relative path, every
//! file's path, its executable bit, its length and its SHA-256, so an added,
//! removed, renamed or edited file, or a mode change, moves it.
//!
//! The task writes the full manifest to `target/stdsrc/manifest.txt` so two
//! checkouts can be compared line by line. It is host-only: no VM, no
//! container, no network.

use super::*;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;

/// The preparer, relative to the userland root.
const PREPARER: &str = "user/stdpal/prepare-sysroot.sh";
/// The patched `library/` the preparer must print, relative to the userland root.
const PATCHED_LIBRARY: &str = "user/stdpal/target/stdpal/rust-src/library";

/// One file of the generated tree, as the manifest records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) path: String,
    pub(crate) executable: bool,
    pub(crate) len: u64,
    pub(crate) sha256: String,
}

/// One preparer run: where its tree is, what it holds, and its digest.
#[derive(Debug)]
pub(crate) struct Build {
    pub(crate) library: PathBuf,
    pub(crate) entries: Vec<Entry>,
    pub(crate) digest: String,
}

/// Runs the preparer twice and checks that both runs agree.
pub(crate) fn stdsrc(root: &Path) -> bool {
    match report(root) {
        Ok(line) => {
            println!("{line}");
            true
        }
        Err(error) => {
            eprintln!("STDSRC_FAILED: {error}");
            false
        }
    }
}

/// Does the work of [`stdsrc`] and returns its `STDSRC_REPRO_OK` line.
pub(crate) fn report(root: &Path) -> Result<String, String> {
    let uroot = crate::lane_common::userland_root(root)?;
    let first = prepare_once(&uroot)?;
    let second = prepare_once(&uroot)?;
    check_repeatable(&first, &second)?;

    let manifest = render_manifest(&first.entries);
    let manifest_path = root.join("target/stdsrc/manifest.txt");
    write_manifest(&manifest_path, &manifest)?;

    let bytes: u64 = first.entries.iter().map(|entry| entry.len).sum();
    Ok(format!(
        "STDSRC_REPRO_OK digest={} files={} bytes={} library={} manifest={}",
        first.digest,
        first.entries.len(),
        bytes,
        first.library.display(),
        manifest_path.display()
    ))
}

/// Runs the preparer once and digests the tree it printed.
fn prepare_once(uroot: &Path) -> Result<Build, String> {
    let script = uroot.join(PREPARER);
    if !script.is_file() {
        return Err(format!("missing preparer: {}", script.display()));
    }
    let output = Command::new("sh")
        .arg(&script)
        .current_dir(uroot.join("user/stdpal"))
        .output()
        .map_err(|error| format!("cannot run {}: {error}", script.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} exited with {}:\n{}",
            script.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    let printed = String::from_utf8(output.stdout)
        .map_err(|_| "the preparer printed a non-UTF-8 path".to_string())?;
    let library = PathBuf::from(printed.trim_end_matches('\n'));
    let expected = uroot.join(PATCHED_LIBRARY);
    if library != expected {
        return Err(format!(
            "the preparer printed {}, expected {}",
            library.display(),
            expected.display()
        ));
    }
    let entries = scan_tree(&library)?;
    let digest = sha256_hex(render_manifest(&entries).as_bytes());
    Ok(Build {
        library,
        entries,
        digest,
    })
}

/// The reproducibility gate: the same path and the same digest, twice.
pub(crate) fn check_repeatable(first: &Build, second: &Build) -> Result<(), String> {
    if first.library != second.library {
        return Err(format!(
            "the two runs printed different trees: {} and {}",
            first.library.display(),
            second.library.display()
        ));
    }
    if first.digest != second.digest {
        return Err(format!(
            "the two runs of the same preparer disagree: {} then {}",
            first.digest, second.digest
        ));
    }
    Ok(())
}

/// Walks `library` and returns its files sorted by relative path.
///
/// A symlink, or any entry that is neither a file nor a directory, is an
/// error: following it would make the digest depend on what lies outside the
/// tree, and a link cannot be hashed by its content.
pub(crate) fn scan_tree(library: &Path) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    collect(library, library, &mut entries)?;
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<Entry>) -> Result<(), String> {
    let listing = std::fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
    for item in listing {
        let item = item.map_err(|error| format!("cannot list {}: {error}", dir.display()))?;
        let path = item.path();
        let kind = item
            .file_type()
            .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
        if kind.is_dir() {
            collect(root, &path, out)?;
        } else if kind.is_file() {
            out.push(file_entry(root, &path)?);
        } else {
            return Err(format!(
                "{} is neither a regular file nor a directory (links are refused)",
                path.display()
            ));
        }
    }
    Ok(())
}

fn file_entry(root: &Path, path: &Path) -> Result<Entry, String> {
    let relative = relative_path(root, path)?;
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(Entry {
        path: relative,
        executable: metadata.permissions().mode() & 0o111 != 0,
        len: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
    })
}

/// A path relative to `root`, with `/` as the separator on every host.
fn relative_path(root: &Path, path: &Path) -> Result<String, String> {
    let stripped = path
        .strip_prefix(root)
        .map_err(|_| format!("{} is outside {}", path.display(), root.display()))?;
    let mut parts = Vec::new();
    for component in stripped.components() {
        let text = component
            .as_os_str()
            .to_str()
            .ok_or_else(|| format!("{} is not valid UTF-8", path.display()))?;
        parts.push(text);
    }
    Ok(parts.join("/"))
}

/// One line per file: `<mode> <len> <sha256> <path>`. The digest of the tree
/// is the SHA-256 of this text, so the text is the whole contract.
pub(crate) fn render_manifest(entries: &[Entry]) -> String {
    let mut text = String::new();
    for entry in entries {
        let mode = if entry.executable { "755" } else { "644" };
        // Writing to a String cannot fail.
        let _ = writeln!(text, "{mode} {} {} {}", entry.len, entry.sha256, entry.path);
    }
    text
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn write_manifest(path: &Path, manifest: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    std::fs::write(path, manifest)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "xtask-stdsrc-{}-{name}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create scratch dir");
            Self(path)
        }

        fn write(&self, relative: &str, bytes: &[u8]) {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            std::fs::write(path, bytes).expect("write file");
        }

        fn digest(&self) -> String {
            let entries = scan_tree(&self.0).expect("scan the scratch tree");
            sha256_hex(render_manifest(&entries).as_bytes())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample(name: &str) -> Scratch {
        let scratch = Scratch::new(name);
        scratch.write("std/src/lib.rs", b"pub fn a() {}\n");
        scratch.write("std/src/sys/alloc/mod.rs", b"// alloc\n");
        scratch.write("core/src/lib.rs", b"pub fn b() {}\n");
        scratch.write("Cargo.lock", b"version = 4\n");
        scratch
    }

    #[test]
    fn digest_is_the_same_for_the_same_tree() {
        let first = sample("same-a");
        let second = sample("same-b");
        assert_eq!(first.digest(), second.digest());
    }

    #[test]
    fn digest_does_not_depend_on_creation_order() {
        let forward = Scratch::new("order-forward");
        forward.write("a.txt", b"a");
        forward.write("b/c.txt", b"c");
        let backward = Scratch::new("order-backward");
        backward.write("b/c.txt", b"c");
        backward.write("a.txt", b"a");
        assert_eq!(forward.digest(), backward.digest());
    }

    #[test]
    fn a_one_byte_edit_moves_the_digest() {
        let original = sample("edit-original");
        let edited = sample("edit-edited");
        edited.write("std/src/lib.rs", b"pub fn a() { }\n");
        assert_ne!(original.digest(), edited.digest());
    }

    #[test]
    fn an_added_file_moves_the_digest() {
        let original = sample("add-original");
        let added = sample("add-added");
        added.write("std/src/extra.rs", b"");
        assert_ne!(original.digest(), added.digest());
    }

    #[test]
    fn a_renamed_file_moves_the_digest_even_with_the_same_bytes() {
        let original = sample("rename-original");
        let renamed = Scratch::new("rename-renamed");
        renamed.write("std/src/lib2.rs", b"pub fn a() {}\n");
        renamed.write("std/src/sys/alloc/mod.rs", b"// alloc\n");
        renamed.write("core/src/lib.rs", b"pub fn b() {}\n");
        renamed.write("Cargo.lock", b"version = 4\n");
        assert_ne!(original.digest(), renamed.digest());
    }

    #[test]
    fn the_executable_bit_moves_the_digest() {
        let plain = sample("mode-plain");
        let executable = sample("mode-exec");
        let path = executable.0.join("core/src/lib.rs");
        let mut permissions = std::fs::metadata(&path).expect("stat").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("chmod");
        assert_ne!(plain.digest(), executable.digest());
    }

    #[test]
    fn a_symlink_is_refused() {
        let scratch = sample("symlink");
        std::os::unix::fs::symlink(scratch.0.join("Cargo.lock"), scratch.0.join("link.lock"))
            .expect("create symlink");
        let error = scan_tree(&scratch.0).expect_err("a symlink must not be hashed");
        assert!(error.contains("links are refused"), "{error}");
    }

    #[test]
    fn manifest_lines_are_sorted_by_relative_path_with_forward_slashes() {
        let scratch = sample("layout");
        let entries = scan_tree(&scratch.0).expect("scan");
        let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "Cargo.lock",
                "core/src/lib.rs",
                "std/src/lib.rs",
                "std/src/sys/alloc/mod.rs",
            ]
        );
        let manifest = render_manifest(&entries);
        assert!(manifest.starts_with("644 12 "), "{manifest}");
        assert!(
            manifest.contains(" std/src/sys/alloc/mod.rs\n"),
            "{manifest}"
        );
    }

    #[test]
    fn repeatable_runs_with_the_same_path_and_digest_pass() {
        let build = |digest: &str| Build {
            library: PathBuf::from("/tmp/x/library"),
            entries: Vec::new(),
            digest: digest.to_string(),
        };
        assert!(check_repeatable(&build("abc"), &build("abc")).is_ok());
    }

    #[test]
    fn two_runs_that_disagree_fail_the_gate() {
        let build = |digest: &str| Build {
            library: PathBuf::from("/tmp/x/library"),
            entries: Vec::new(),
            digest: digest.to_string(),
        };
        let error = check_repeatable(&build("abc"), &build("abd"))
            .expect_err("different digests must fail");
        assert!(error.contains("disagree"), "{error}");
    }

    #[test]
    fn two_runs_with_different_paths_fail_the_gate() {
        let build = |path: &str| Build {
            library: PathBuf::from(path),
            entries: Vec::new(),
            digest: "abc".to_string(),
        };
        assert!(check_repeatable(&build("/a/library"), &build("/b/library")).is_err());
    }

    #[test]
    fn the_preparer_and_patched_path_are_the_pinned_locations() {
        assert_eq!(PREPARER, "user/stdpal/prepare-sysroot.sh");
        assert_eq!(
            PATCHED_LIBRARY,
            "user/stdpal/target/stdpal/rust-src/library"
        );
    }
}
