//! `cargo xtask smoke-git-real` — the operator-authorized **real** push:
//! the kernel's G7 phase (`kernel/src/git_ssh.rs`) pushing a commit it
//! built to the target repository over SSH, then the host's independent
//! proof that the remote really carries it.
//!
//! # The secret boundary (D-35/D-41) — read this first
//!
//! The two credentials are **never** in this repository: the lane reads
//! them from the environment at runtime and fails closed when they are
//! absent:
//!
//! - `REALGIT_KEY` — path to the staged OpenSSH ed25519 private key
//!   (0600 outside the tree). The file is **deleted on every exit path**
//!   of this lane (success, failure, early refusal) by [`Cleanup`]; its
//!   bytes are copied into `disk.img` for the guest to use and that
//!   image is deleted too, so no key material outlives the run inside
//!   this checkout. The parsed seed is scrubbed from memory once
//!   written.
//! - `REALGIT_URL` — the SSH remote (`git@github.com:<owner>/<repo>.git`).
//!   It is **never printed**: not in a log line, not in an error, not in
//!   a commit. Every byte this lane prints that came from `git` on the
//!   host goes through [`redact`] first, which strips the URL and the
//!   repository path. Only object ids and ref names are reported.
//!
//! Absent either variable the lane exits **1** with an
//! "operator credentials not provided" line and does no work — no ISO,
//! no disk, no VM, no remote access.
//!
//! # What it runs
//!
//! 1. Parse the staged key with the **existing** `openssh-key-v1`
//!    parser (the same one `smoke-ssh` uses for `/CLIENT.BIN`), and
//!    cross-check that the seed derives the bundled public half.
//! 2. Validate the URL's shape (`git@github.com:` scp-like form, then
//!    the same `owner/repo.git` charset rules the kernel enforces on
//!    `PUSH.CFG`) — the path is staged onto the source volume, never
//!    logged.
//! 3. Build the ISO and a **marked** source volume (`README.TXT` +
//!    `/PUSH.KEY` + `/PUSH.CFG`), boot it, and require the boot chain
//!    through `GIT_STORE_OK` and the five new markers
//!    (`GIT_SSH_DIAL_OK` → `GIT_SSH_REPORT_OK`). `GIT_PUSH_OK` — the
//!    in-container mock push — is a **forbidden** string here: seeing
//!    it means the SSH config did not take and the lane proves nothing.
//! 4. Host-side acceptance, independent of the guest's claims:
//!    read the local head the guest wrote (`.git/refs/heads/main` in
//!    `disk.img`, through the host `fat` crate), then real
//!    `git ls-remote` against the remote with `GIT_SSH_COMMAND` pointed
//!    at the staged key, and require **the same 40 hex digits**; then a
//!    shallow clone into the scratch directory (outside the tree) and
//!    `git cat-file -t <sha>` must answer `commit`.
//!
//! The scratch directory lives beside the staged key (the approved temp
//! area), because a clone's `.git/config` contains the URL — it must
//! never be created inside this checkout.
//!
//! The run is the agent's single authorized network execution of this
//! lane (D-41); the operator may re-run it by re-staging the key.

use crate::disk;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Boot-phase budget: the install lane's own budget (this chain is
/// that lane's plus the real SSH push of a ~2 MiB pack).
const REAL_PUSH_TIMEOUT: Duration = crate::INSTALL_TIMEOUT;

/// The markers required, in emission order: the normal disk-backed
/// boot chain through the local store, then the five G7 markers.
const MARKERS: [&str; 27] = [
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "BLK_OK",
    "FAT_OK",
    "FS_WRITE_OK",
    "FS_TREE_OK",
    "E1000_OK",
    "NET_OK",
    "DHCP_OK",
    "DNS_OK",
    "TLS_OK",
    "HTTP_OK",
    "GIT_LSREMOTE_OK",
    "GIT_FETCH_OK",
    "GIT_CHECKOUT_OK",
    "GIT_STORE_OK",
    "GIT_SSH_DIAL_OK",
    "GIT_SSH_AUTH_OK",
    "GIT_SSH_ADVERT_OK",
    "GIT_SSH_PUSH_OK",
    "GIT_SSH_REPORT_OK",
];

/// Seeing the mock push's marker means the `PUSH.CFG` opt-in did not
/// take and the run proved only the old path.
const FORBIDDEN: [&str; 1] = ["GIT_PUSH_OK"];

/// The only accepted remote shape: GitHub's scp-like SSH syntax. The
/// host itself is public knowledge; the path after it is not printed.
const SSH_PREFIX: &str = "git@github.com:";

/// Everything this lane creates that must not survive it: the staged
/// key (from the operator), the source disk (it carries `/PUSH.KEY`)
/// and the scratch directory (a clone whose config names the remote).
/// `Drop` runs on **every** exit path, including the fail-closed
/// credential gate.
struct Cleanup {
    key: PathBuf,
    scratch: PathBuf,
    disk: Option<PathBuf>,
}

impl Cleanup {
    fn new(key: PathBuf) -> Self {
        // Beside the staged key: the approved temp area, never the
        // repository tree (the clone below would write the URL into
        // `.git/config`).
        let scratch = key
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir)
            .join("realgit-scratch");
        Self {
            key,
            scratch,
            disk: None,
        }
    }

    fn track_disk(&mut self, disk: PathBuf) {
        self.disk = Some(disk);
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.key);
        if let Some(disk) = &self.disk {
            let _ = std::fs::remove_file(disk);
        }
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

/// Strip every secret substring from host output before it is printed.
/// The URL contains the repository path, so the URL goes first and the
/// path then catches anything left (a git error quoting only the path).
fn redact(text: &str, url: &str, repo: &str) -> String {
    let text = text.replace(url, "<remote>");
    text.replace(repo, "<repo-path>")
}

/// The lane. `false` (exit 1) on every refusal; `true` only when the
/// guest pushed **and** the host proved the remote carries it.
pub(crate) fn smoke_git_real(root: &Path) -> bool {
    // ---- 1. The credential gate (fail closed, no partial work) -------
    let Some(key_env) = std::env::var_os("REALGIT_KEY") else {
        eprintln!("smoke-git-real: operator credentials not provided (REALGIT_KEY is unset)");
        return false;
    };
    let mut cleanup = Cleanup::new(PathBuf::from(key_env));
    let url = match std::env::var("REALGIT_URL") {
        Ok(url) => url,
        Err(_) => {
            eprintln!(
                "smoke-git-real: operator credentials not provided (REALGIT_URL is unset); the staged key is deleted on exit"
            );
            return false;
        }
    };

    // ---- 2. The key: parse with the existing openssh-key-v1 reader ---
    let mut raw = match std::fs::read(&cleanup.key) {
        Ok(raw) => raw,
        Err(e) => {
            eprintln!("smoke-git-real: cannot read the staged key file: {e}");
            return false;
        }
    };
    let parsed = crate::parse_openssh_ed25519(&raw);
    raw.fill(0); // key material: scrub before the Vec is dropped
    drop(raw);
    let (mut seed, public) = match parsed {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!(
                "smoke-git-real: the staged key is not an unencrypted openssh ed25519 private key: {e}"
            );
            return false;
        }
    };
    // The same math the kernel client and sshd do: the seed must
    // derive the public half the file bundles.
    if ed25519_dalek::SigningKey::from_bytes(&seed)
        .verifying_key()
        .to_bytes()
        != public
    {
        eprintln!("smoke-git-real: staged key: seed does not derive the bundled public key");
        return false;
    }

    // ---- 3. The remote's shape (never its contents) -------------------
    let Some(repo) = url.strip_prefix(SSH_PREFIX) else {
        eprintln!(
            "smoke-git-real: REALGIT_URL has an unsupported shape (expected {SSH_PREFIX}<owner>/<repo>.git)"
        );
        return false;
    };
    if let Err(reason) = validate_repo(repo.as_bytes()) {
        eprintln!("smoke-git-real: REALGIT_URL repository path rejected: {reason}");
        return false;
    }

    // ---- 4. The ISO and the source volume -----------------------------
    if !crate::iso(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let disk = iso_dir.join("disk.img");
    cleanup.track_disk(disk.clone());
    let files: [(&str, &[u8]); 3] = [
        ("README.TXT", disk::README_CONTENT),
        ("PUSH.KEY", &seed),
        ("PUSH.CFG", repo.as_bytes()),
    ];
    if let Err(e) = disk::write_fat16_image(&disk, &files, true) {
        eprintln!("smoke-git-real: cannot create {}: {e}", disk.display());
        return false;
    }
    seed.fill(0); // written to the volume; nothing else needs it
    println!(
        "smoke-git-real: source volume written ({}-byte repository path staged)",
        repo.len()
    );

    // ---- 5. The guest's push ------------------------------------------
    if !crate::boot_assert(
        root,
        "smoke-git-real",
        &MARKERS,
        &FORBIDDEN,
        &[],
        REAL_PUSH_TIMEOUT,
        &[disk.as_path()],
        &[],
        false,
    ) {
        return false;
    }

    // ---- 6. Host-side acceptance (the real proof) ----------------------
    let local_head = match disk::read_disk_file(&disk, "/.git/refs/heads/main", 4096) {
        Ok(bytes) => match hex40(bytes.as_slice()) {
            Some(sha) => sha,
            None => {
                eprintln!("smoke-git-real: the guest's local head is not 40 hex digits");
                return false;
            }
        },
        Err(e) => {
            eprintln!("smoke-git-real: cannot read the guest's local head from disk.img: {e}");
            return false;
        }
    };
    if let Err(e) = std::fs::create_dir_all(&cleanup.scratch) {
        eprintln!("smoke-git-real: cannot create the scratch directory: {e}");
        return false;
    }
    let known_hosts = cleanup.scratch.join("known_hosts");
    let ssh_command = format!(
        "ssh -i \"{}\" -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=\"{}\"",
        cleanup.key.display(),
        known_hosts.display()
    );

    // 6a. `git ls-remote <url> refs/heads/main` must answer with the
    //     same sha the guest committed to.
    let remote_head = match git_run(
        root,
        &url,
        repo,
        &ssh_command,
        &["ls-remote", url.as_str(), "refs/heads/main"],
    ) {
        Ok(stdout) => {
            let line = stdout.lines().next().unwrap_or_default();
            let sha = line.split_whitespace().next().unwrap_or_default();
            match hex40(sha.as_bytes()) {
                Some(sha) => sha,
                None => {
                    eprintln!("smoke-git-real: remote did not advertise a 40-hex refs/heads/main");
                    return false;
                }
            }
        }
        Err(e) => {
            eprintln!("smoke-git-real: git ls-remote failed: {e}");
            return false;
        }
    };
    if remote_head != local_head {
        eprintln!(
            "smoke-git-real: FAIL — remote head {remote_head} != the pushed commit {local_head}"
        );
        return false;
    }
    println!("smoke-git-real: remote refs/heads/main = {remote_head} (matches the pushed commit)");

    // 6b. A real clone must be able to read the pushed object. The
    //     clone lives in the scratch directory — **outside** the tree,
    //     because its `.git/config` records the URL.
    if let Err(e) = git_run(
        &cleanup.scratch,
        &url,
        repo,
        &ssh_command,
        &["clone", "--depth", "1", "--quiet", url.as_str(), "clone"],
    ) {
        eprintln!("smoke-git-real: git clone failed: {e}");
        return false;
    }
    match git_run(
        &cleanup.scratch,
        &url,
        repo,
        &ssh_command,
        &["-C", "clone", "cat-file", "-t", &local_head],
    ) {
        Ok(kind) if kind.trim() == "commit" => {}
        Ok(kind) => {
            eprintln!(
                "smoke-git-real: cat-file -t {local_head} answered {:?}, not \"commit\"",
                kind.trim()
            );
            return false;
        }
        Err(e) => {
            eprintln!("smoke-git-real: git cat-file failed: {e}");
            return false;
        }
    }
    println!("smoke-git-real: host git cat-file -t {local_head} = commit");

    println!(
        "smoke-git-real: PASS — the kernel pushed refs/heads/main {local_head}; \
         remote head matches and a fresh clone carries the commit"
    );
    true
}

/// Run `git <args…>` in `cwd` with the key-wielding `GIT_SSH_COMMAND`,
/// returning stdout, or a **redacted** error description. The URL may be
/// inside `args` (git needs it); it is never echoed by us — errors go
/// through [`redact`] first.
fn git_run(
    cwd: &Path,
    url: &str,
    repo: &str,
    ssh_command: &str,
    args: &[&str],
) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .env("GIT_SSH_COMMAND", ssh_command)
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !output.status.success() {
        return Err(redact(&String::from_utf8_lossy(&output.stderr), url, repo));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 40 ASCII hex digits (git's object ids are lowercase; `git ls-remote`
/// prints them lowercase) → the lowercase string.
fn hex40(bytes: &[u8]) -> Option<String> {
    let bytes = bytes
        .strip_suffix(b"\n")
        .unwrap_or(bytes)
        .strip_suffix(b"\r")
        .unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.len() != 40 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(text.to_ascii_lowercase())
}

/// Mirror the kernel's `keyfile::validate_repo` rules (same charset,
/// same segment checks) so a path the kernel would refuse never reaches
/// the volume in the first place.
fn validate_repo(raw: &[u8]) -> Result<(), &'static str> {
    let line = raw.strip_suffix(b"\n").unwrap_or(raw).trim_ascii();
    if line.is_empty() {
        return Err("empty");
    }
    if line.len() > 200 {
        return Err("longer than the path bound");
    }
    let mut segments = 1usize;
    let mut start = 0usize;
    for (i, &b) in line.iter().enumerate() {
        if b != b'/' {
            if !matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_') {
                return Err("outside [A-Za-z0-9._/-]");
            }
            continue;
        }
        check_segment(&line[start..i])?;
        segments += 1;
        start = i + 1;
    }
    check_segment(&line[start..])?;
    if segments < 2 {
        return Err("no owner/repo separator");
    }
    Ok(())
}

fn check_segment(segment: &[u8]) -> Result<(), &'static str> {
    if segment.is_empty() {
        return Err("empty path segment");
    }
    if segment == b"." || segment == b".." {
        return Err("'.' or '..' segment");
    }
    Ok(())
}
