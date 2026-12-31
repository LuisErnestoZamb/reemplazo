use super::*;

/// Rustflags for every ring-3 cargo invocation. The first three flags mirror
/// `.cargo/config.toml`'s effective target rustflags (the environment variable
/// replaces, rather than extends, that config); `code-model=large` is scoped to
/// ring 3 because its ELFs are linked at USER_BASE = 0x8000_0000_0000.
const RING3_RUSTFLAGS: &str = concat!(
    "-C target-cpu=x86-64 ",
    "-C relocation-model=static ",
    "--cfg curve25519_dalek_backend=\"serial\" ",
    "-C code-model=large"
);

/// Standalone ring-3 workspaces compiled by the host gate, as
/// `(directory, optional binary)`. `Some(binary)` requires that ELF; `None`
/// is a library-only crate and requires no ELF. `user/hello` is already
/// covered by the root workspace's cross-clippy pass; `user/stdpal` has its
/// own nightly/sysroot toolchain contract. The host test at the end of this
/// file pins both exclusions against the actual `user/` directory.
const RING3_GATE_CRATES: &[(&str, Option<&str>)] = &[
    ("shell", Some("user-shell")),
    ("edit", Some("user-edit")),
    ("logger", Some("user-logger")),
    ("net", Some("user-net")),
    ("git", Some("user-git")),
    ("desktop", Some("user-desktop")),
    ("app", None),
    ("drivers", Some("user-drivers")),
    ("testapp", Some("user-testapp")),
    ("stdhello", Some("user-stdhello")),
    ("sshd", Some("user-sshd")),
    ("gpui", None),
];

/// Pre-existing formatting drift that H2 may not repair because `user/**` is
/// outside its file scope. This is formatting-only: `user/git` remains in
/// [`RING3_GATE_CRATES`] and is compiled by every host check.
///
/// Drift-scoped (H2b): the exclusion holds ONLY while every listed Rust source
/// file still matches its recorded upstream git blob hash AND no unlisted
/// `*.rs` source file has appeared in the crate (excluding `target/`). Any
/// local drift — a changed hash, a missing file, an extra `.rs` file, or a
/// hash-object failure — re-enables the fmt gate for that crate, so the
/// exclusion can never silently mask new formatting debt. The baseline is a
/// `git hash-object` blob hash (content-only, index-independent).
type Ring3FmtExclusion = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

const RING3_FMT_EXCLUSIONS: &[Ring3FmtExclusion] = &[
    // Empty since the user/git ARGV_BASE correction (64 KiB stack): that
    // crate was formatted wholesale, ending the pre-existing drift this
    // exclusion existed for. Re-adding an entry requires a whole-crate
    // blob baseline plus updating the pin test below.
];

fn ring3_elf_path(target_dir: &Path, binary: &str) -> PathBuf {
    target_dir.join("x86_64-unknown-none/release").join(binary)
}

/// Resolve the userland source root (vendored copy or sibling checkout).
fn userland_src(root: &Path) -> Option<PathBuf> {
    match super::lane_common::userland_root(root) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("xtask userland: {e}");
            None
        }
    }
}

/// Run the shared ring-3 cargo invocation. `target_dir` is explicit because
/// `user/hello` belongs to the root workspace while every standalone crate
/// must use its own crate-local target directory.
fn run_ring3_build(root: &Path, crate_dir: &str, target_dir: &Path) -> bool {
    run_ring3_build_with(root, crate_dir, target_dir, &[])
}

fn run_ring3_build_with(root: &Path, crate_dir: &str, target_dir: &Path, more: &[&str]) -> bool {
    // Prefer the resolved userland root (vendor copy / sibling repo, D-56).
    // Fall back to the in-tree layout for scratch/temp roots used by tests.
    let manifest = if let Some(uroot) = userland_src(root) {
        let m = uroot.join("user").join(crate_dir).join("Cargo.toml");
        if m.is_file() {
            m
        } else {
            root.join("user").join(crate_dir).join("Cargo.toml")
        }
    } else {
        root.join("user").join(crate_dir).join("Cargo.toml")
    };
    if !manifest.is_file() {
        eprintln!(
            "xtask ring-3 crate user/{crate_dir}: missing manifest {}",
            manifest.display()
        );
        return false;
    }
    let status = Command::new("cargo")
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .args(["--release", "--target", "x86_64-unknown-none"])
        .args(more)
        .env("RUSTFLAGS", RING3_RUSTFLAGS)
        .env("CARGO_TARGET_DIR", target_dir)
        .current_dir(root)
        .status();
    match status {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("xtask ring-3 crate user/{crate_dir}: cargo build failed with {status}");
            false
        }
        Err(error) => {
            eprintln!("xtask ring-3 crate user/{crate_dir}: cannot run cargo: {error}");
            false
        }
    }
}

/// Fail-loud artifact contract for one built ring-3 binary: the ELF must
/// exist, be non-empty, and start with `\x7fELF` magic. Returns its size in
/// bytes. This closes the H2b hole where a clippy-only gate (or a build that
/// silently produced no usable link artifact) could pass.
fn verify_ring3_elf(crate_dir: &str, elf: &Path) -> Option<u64> {
    if !elf.is_file() {
        eprintln!(
            "xtask ring-3 crate user/{crate_dir}: cargo succeeded but no ELF exists at {}",
            elf.display()
        );
        return None;
    }
    let bytes = match std::fs::read(elf) {
        Ok(b) => b,
        Err(e) => {
            eprintln!(
                "xtask ring-3 crate user/{crate_dir}: cannot read produced ELF {}: {e}",
                elf.display()
            );
            return None;
        }
    };
    if bytes.is_empty() {
        eprintln!(
            "xtask ring-3 crate user/{crate_dir}: produced ELF {} is empty",
            elf.display()
        );
        return None;
    }
    if bytes.len() < 4 || &bytes[..4] != b"\x7fELF" {
        eprintln!(
            "xtask ring-3 crate user/{crate_dir}: produced ELF {} is not an ELF (bad magic)",
            elf.display()
        );
        return None;
    }
    Some(bytes.len() as u64)
}

/// Build one ring-3 binary and return the artifact that cargo actually
/// produced, after [`verify_ring3_elf`] accepted it.
fn build_ring3(root: &Path, crate_dir: &str, binary: &str, target_dir: &Path) -> Option<PathBuf> {
    if !run_ring3_build(root, crate_dir, target_dir) {
        return None;
    }
    let elf = ring3_elf_path(target_dir, binary);
    let size = verify_ring3_elf(crate_dir, &elf)?;
    println!(
        "xtask ring-3 crate user/{crate_dir}: built {} ({size} B, ELF magic ok)",
        elf.display()
    );
    Some(elf)
}

/// Build a library-only ring-3 crate. Successful compilation is the complete
/// artifact contract: unlike [`build_ring3`], no ELF is demanded.
fn build_ring3_library(root: &Path, crate_dir: &str, target_dir: &Path) -> bool {
    if !run_ring3_build(root, crate_dir, target_dir) {
        return false;
    }
    println!("xtask ring-3 crate user/{crate_dir}: built library (no ELF required)");
    true
}

fn build_ring3_gate_crate(
    root: &Path,
    crate_dir: &str,
    binary: Option<&str>,
    target_dir: &Path,
) -> bool {
    match binary {
        Some(binary) => build_ring3(root, crate_dir, binary, target_dir).is_some(),
        None => build_ring3_library(root, crate_dir, target_dir),
    }
}

/// Collect `*.rs` file paths under `dir`, recursively, skipping any directory
/// named `target` (build artifacts). Returned paths are sorted and relative to
/// `dir` using `/` separators so they compare stably against the baseline.
fn collect_rs_sources(dir: &Path) -> Result<Vec<String>, String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir)
            .map_err(|e| format!("cannot read dir {}: {e}", dir.display()))?;
        let mut entries: Vec<_> = entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("cannot read dir entry in {}: {e}", dir.display()))?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if name == "target" {
                    continue;
                }
                walk(base, &path, out)?;
            } else if path.is_file() && name.ends_with(".rs") {
                let rel = path
                    .strip_prefix(base)
                    .map_err(|e| format!("cannot strip prefix {}: {e}", path.display()))?;
                let rel = rel.to_string_lossy().replace('\\', "/");
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// Returns `true` only when the crate's Rust sources match the recorded drift
/// baseline exactly. Any mismatch/extra/missing source or tooling failure
/// returns `false` so the caller re-enables the fmt gate (fail-closed for the
/// exclusion, which means the gate runs).
fn ring3_fmt_exclusion_holds(root: &Path, crate_dir: &str, baseline: &[(&str, &str)]) -> bool {
    let Some(uroot) = userland_src(root) else {
        return false;
    };
    let crate_root = uroot.join("user").join(crate_dir);

    // 1) Every baselined file must exist and hash to the recorded blob.
    for &(rel, expected) in baseline {
        let path = crate_root.join(rel);
        let out = match Command::new("git")
            .args(["hash-object", "--"])
            .arg(&path)
            .current_dir(root)
            .output()
        {
            Ok(out) if out.status.success() => out,
            Ok(out) => {
                eprintln!(
                    "xtask check: ring-3 crate user/{crate_dir}: fmt exclusion baseline: \
                     `git hash-object {}` failed with {}: {}",
                    path.display(),
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                return false;
            }
            Err(error) => {
                eprintln!(
                    "xtask check: ring-3 crate user/{crate_dir}: fmt exclusion baseline: \
                     cannot run git hash-object: {error}"
                );
                return false;
            }
        };
        let actual = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if actual != expected {
            eprintln!(
                "xtask check: ring-3 crate user/{crate_dir}: fmt exclusion baseline drift \
                 in {rel} (expected {expected}, got {actual}); re-enabling fmt gate"
            );
            return false;
        }
    }

    // 2) No unlisted *.rs source may exist (a new file is drift).
    let current = match collect_rs_sources(&crate_root) {
        Ok(v) => v,
        Err(e) => {
            eprintln!(
                "xtask check: ring-3 crate user/{crate_dir}: fmt exclusion baseline: {e}; \
                 re-enabling fmt gate"
            );
            return false;
        }
    };
    let mut expected_files: Vec<&str> = baseline.iter().map(|(rel, _)| *rel).collect();
    expected_files.sort();
    if current != expected_files {
        eprintln!(
            "xtask check: ring-3 crate user/{crate_dir}: fmt exclusion baseline drift \
             in source file set (expected {:?}, got {:?}); re-enabling fmt gate",
            expected_files, current
        );
        return false;
    }
    true
}

fn check_ring3_format(root: &Path) -> bool {
    let Some(uroot) = userland_src(root) else {
        return false;
    };
    for &(crate_dir, _) in RING3_GATE_CRATES {
        if let Some((_, reason, baseline)) = RING3_FMT_EXCLUSIONS
            .iter()
            .find(|(excluded, _, _)| *excluded == crate_dir)
        {
            if ring3_fmt_exclusion_holds(root, crate_dir, baseline) {
                println!(
                    "xtask check: ring-3 crate user/{crate_dir}: fmt excluded \
                     (baseline matches): {reason}"
                );
                continue;
            }
            println!(
                "xtask check: ring-3 crate user/{crate_dir}: fmt exclusion no longer applies \
                 (local drift vs recorded baseline); running fmt gate"
            );
            // fall through to the real fmt check
        }
        let directory = uroot.join("user").join(crate_dir);
        match Command::new("cargo")
            .args(["fmt", "--check"])
            .current_dir(&directory)
            .status()
        {
            Ok(status) if status.success() => {}
            Ok(status) => {
                eprintln!(
                    "xtask check: ring-3 crate user/{crate_dir}: cargo fmt --check failed with {status}"
                );
                return false;
            }
            Err(error) => {
                eprintln!(
                    "xtask check: ring-3 crate user/{crate_dir}: cannot run cargo fmt in {}: {error}",
                    directory.display()
                );
                return false;
            }
        }
    }
    true
}

fn check_ring3_builds(root: &Path) -> bool {
    let Some(uroot) = userland_src(root) else {
        return false;
    };
    for &(crate_dir, binary) in RING3_GATE_CRATES {
        let target_dir = uroot.join("user").join(crate_dir).join("target");
        if !build_ring3_gate_crate(root, crate_dir, binary, &target_dir) {
            eprintln!("xtask check: ring-3 crate user/{crate_dir}: build failed");
            return false;
        }
    }
    // H2b: `user/hello` is clippied in the host gate but clippy emits no ELF,
    // so a broken link would pass `check`. Build it here (same manifest
    // resolution as other ring-3 crates) and require a verified ELF. The target
    // dir matches `build_user()` (root target dir) so the artifact lands at the
    // expected path the gate asserts on.
    let hello_target = root.join("target");
    if build_ring3(root, "hello", "user-hello", &hello_target).is_none() {
        eprintln!("xtask check: ring-3 crate user/hello: build/link verification failed");
        return false;
    }
    true
}

pub(crate) fn check(root: &Path) -> bool {
    // Host crates (xtask, mbi, net, …) and kernel are linted separately: the
    // kernel is no_std and only valid for x86_64-unknown-none, never host.
    sh(root, "cargo", &["fmt", "--all", "--check"])
        && check_ring3_format(root)
        && sh(
            root,
            "cargo",
            &[
                "clippy",
                "-p",
                "xtask",
                "-p",
                "ahci-wire",
                "-p",
                "aiwire",
                "-p",
                "driver-load",
                "-p",
                "driver-wire",
                "-p",
                "git-pktline",
                "-p",
                "ssh-wire",
                "-p",
                "editorbuf",
                "-p",
                "usbwire",
                "-p",
                "sky2-wire",
                "-p",
                "mbi",
                "-p",
                "mmpolicy",
                "-p",
                "net",
                "-p",
                "pci",
                "-p",
                "rtc",
                "-p",
                "fat",
                "-p",
                "fdtable",
                "-p",
                "proctable",
                "-p",
                "socktable",
                "-p",
                "git-pack",
                "-p",
                "gptwire",
                "-p",
                "filestore",
                "-p",
                "ide-wire",
                "-p",
                "git-store",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        )
        && sh(
            root,
            "cargo",
            &[
                "clippy",
                "-p",
                "kernel",
                "--release",
                "--target",
                "x86_64-unknown-none",
                "--",
                "-D",
                "warnings",
            ],
        )
        && lint_lane_kernel(root)
        && lint_temporary_kernel(root)
        // D-56: `user-hello` lives in the userland workspace (root workspace
        // member there) — the ring-3 cross-clippy pass must run in ITS
        // workspace, not the kernel's (where the package no longer resolves).
        && userland_src(root)
            .map(|uroot| {
                sh(
                    &uroot,
                    "cargo",
                    &[
                        "clippy",
                        "-p",
                        "user-hello",
                        "--release",
                        "--target",
                        "x86_64-unknown-none",
                        "--",
                        "-D",
                        "warnings",
                    ],
                )
            })
            .unwrap_or(false)
        && sh(
            root,
            "cargo",
            &[
                "test",
                "-p",
                "xtask",
                "-p",
                "ahci-wire",
                "-p",
                "aiwire",
                "-p",
                "driver-load",
                "-p",
                "driver-wire",
                "-p",
                "git-pktline",
                "-p",
                "ssh-wire",
                "-p",
                "editorbuf",
                "-p",
                "usbwire",
                "-p",
                "sky2-wire",
                "-p",
                "mbi",
                "-p",
                "mmpolicy",
                "-p",
                "net",
                "-p",
                "pci",
                "-p",
                "rtc",
                "-p",
                "fat",
                "-p",
                "fdtable",
                "-p",
                "proctable",
                "-p",
                "socktable",
                "-p",
                "git-pack",
                "-p",
                "gptwire",
                "-p",
                "filestore",
                "-p",
                "ide-wire",
                "-p",
                "git-store",
            ],
        )
        && check_ring3_builds(root)
        && driver_module::check(root)
        && build_temporary_kernel(root)
        && stack_budget::temporary_stack_budget(root)
        && build_kernel(root)
        && stdhello_test::kernel_isa_scan(root)
        && stack_budget::release_stack_budget(root)
    // The kernel ISA scan runs on the **cross-built** artifact only,
    // right after `build_kernel` produced it (never on a host build:
    // the kernel is no_std and only valid for x86_64-unknown-none).
    // The scanner itself is the single ISA implementation in
    // stdhello_test.rs; the wiring is pinned by its host test.
    // The stack budget gate reads the same release artifact: its frames
    // and call edges are measured from the binary, never transcribed
    // (D1b's F2-2), so a real codegen regression cannot pass it.
}

/// TEMPORARY (issue #96): build the kernel of [`iso_temporary`], in the place of
/// the other one.
fn build_temporary_kernel(root: &Path) -> bool {
    let args = "build -p kernel --release --target x86_64-unknown-none \
                --features temporary-install";
    sh(root, "cargo", &args.split_whitespace().collect::<Vec<_>>())
}

/// TEMPORARY (issue #96): lint the kernel of [`iso_temporary`].
fn lint_temporary_kernel(root: &Path) -> bool {
    let args = "clippy -p kernel --release --target x86_64-unknown-none \
                --features temporary-install -- -D warnings";
    sh(root, "cargo", &args.split_whitespace().collect::<Vec<_>>())
}

/// Lint the kernel of the lanes that sign in ([`super::account_mock`]). Any
/// certificate and any key do for that.
fn lint_lane_kernel(root: &Path) -> bool {
    let no_key = root.join("target/no-driver-key");
    if let Err(e) = std::fs::write(&no_key, [0; 32]) {
        eprintln!("xtask: cannot write {}: {e}", no_key.display());
        return false;
    }
    let linted = Command::new("cargo")
        .args(["clippy", "-p", "kernel", "--release"])
        .args(["--target", "x86_64-unknown-none"])
        .args(["--features", "lane-account"])
        .args(["--", "-D", "warnings"])
        .env(
            "REEMPLAZO_LANE_ROOT",
            root.join("kernel/src/gts_root_r4.der"),
        )
        .env("REEMPLAZO_LANE_DRIVER_KEY", no_key)
        .current_dir(root)
        .status();
    linted.is_ok_and(|status| status.success())
}

pub(crate) fn build_kernel(root: &Path) -> bool {
    sh(
        root,
        "cargo",
        &[
            "build",
            "-p",
            "kernel",
            "--release",
            "--target",
            "x86_64-unknown-none",
        ],
    )
}

/// Cross-compile the first userland ELF and stage it at
/// `target/iso-root/boot/hello.elf`. The integrator adds the
/// `module2 /boot/hello.elf hello` line to the **new smoke-user** GRUB
/// config; this command deliberately does not touch the existing
/// `iso()`/`smoke*` paths, so their ISOs stay byte-identical.
pub(crate) fn build_user(root: &Path) -> bool {
    // The root member deliberately keeps the root target directory. The shared
    // invocation owns the large code model: setting it globally changed the
    // kernel's codegen (2.4 -> 3.6 MiB) and broke boot.
    let Some(elf) = build_ring3(root, "hello", "user-hello", &root.join("target")) else {
        return false;
    };
    let boot = root.join("target/iso-root/boot");
    if let Err(e) = std::fs::create_dir_all(&boot) {
        eprintln!("xtask user: cannot create {}: {e}", boot.display());
        return false;
    }
    let dest = boot.join("hello.elf");
    if let Err(e) = std::fs::copy(&elf, &dest) {
        eprintln!(
            "xtask user: cannot copy {} → {}: {e}",
            elf.display(),
            dest.display()
        );
        return false;
    }
    println!("xtask user: {} → {}", elf.display(), dest.display());
    true
}

/// Hito 5: cross-compile `user-net` in its own tiny workspace and target
/// directory. `stage_net_module` copies the returned ELF into the ISO under
/// the multiboot module name `hello`, the one name the kernel's U1 loader
/// captures today. This ELF carries the hito-3 console preamble and the
/// hito-4 FS/editor proofs as well as the network proof, so the existing
/// `USER_CONSOLE_OK`/`USER_SHELL_OK`/`USER_FS_OK`/`USER_EDITOR_OK` markers
/// keep working.
fn build_user_net(root: &Path) -> Option<PathBuf> {
    let uroot = userland_src(root)?;
    build_ring3(root, "net", "user-net", &uroot.join("user/net/target"))
}

/// Cross-compile the SSH server in its own workspace. Every image with remote
/// access carries this ELF as the multiboot2 module `sshd3` (the kernel matches
/// the module command line, not the file name).
///
/// The loader (`kernel/src/userland/elf.rs`) is the fail-closed validator:
/// multi-`PT_LOAD`, `.bss`-carrying images are accepted, `W|X` is refused.
/// This helper only bounds the size against the module cap so a runaway link
/// fails in `xtask` instead of inside the boot.
pub(crate) fn build_user_sshd(root: &Path) -> Option<PathBuf> {
    let uroot = userland_src(root)?;
    let elf = build_ring3(root, "sshd", "user-sshd", &uroot.join("user/sshd/target"))?;
    let len = std::fs::metadata(&elf).ok()?.len();
    if len > HELLO_MODULE_CAP {
        eprintln!(
            "xtask sshd3: {} is {len} B, above the {HELLO_MODULE_CAP} B module cap",
            elf.display()
        );
        return None;
    }
    println!("xtask sshd3: built {} ({len} B)", elf.display());
    Some(elf)
}

/// Build the desktop in its own workspace. Its target dir
/// is deliberately crate-local (the demo staging rule), and its ELF is
/// validated before it can become a boot module.
fn build_user_desktop(root: &Path) -> Option<PathBuf> {
    let uroot = userland_src(root)?;
    let elf = build_ring3(
        root,
        "desktop",
        "user-desktop",
        &uroot.join("user/desktop/target"),
    )?;
    let bytes = match std::fs::read(&elf) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask desktop: cannot read {}: {e}", elf.display());
            return None;
        }
    };
    if let Err(e) = super::desktop::validate_user_elf(&bytes) {
        eprintln!("xtask desktop: invalid user ELF {}: {e}", elf.display());
        return None;
    }
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask desktop: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return None;
    }
    println!("xtask desktop: built and validated {}", elf.display());
    Some(elf)
}

/// Build the hito-6 parent/child executable in its own workspace and target
/// directory. Reusing the desktop's strict ELF validator enforces the same
/// seeded-static contract: exactly one writable, fully file-backed PT_LOAD
/// and no non-empty NOBITS/.bss section for the U1 loader to trip over.
fn build_user_git(root: &Path) -> Option<PathBuf> {
    let uroot = userland_src(root)?;
    let elf = build_ring3(root, "git", "user-git", &uroot.join("user/git/target"))?;
    let bytes = match std::fs::read(&elf) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask user-git: cannot read {}: {e}", elf.display());
            return None;
        }
    };
    if let Err(e) = super::desktop::validate_user_elf(&bytes) {
        eprintln!("xtask user-git: invalid user ELF {}: {e}", elf.display());
        return None;
    }
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask user-git: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return None;
    }
    println!("xtask user-git: built and validated {}", elf.display());
    Some(elf)
}

/// Build the ALLOC_P0 ring-3 ELF (`user/stdhello`) in its own workspace.
///
/// Same baseline flags as every other user ELF in this repo
/// (`target-cpu=x86-64`, `relocation-model=static`, `code-model=large`) —
/// never `target-cpu=native`: the 2007 MacBook's Merom would SIGILL on
/// anything above x86-64-v1, and `code-model=large` is scoped to *this*
/// cargo invocation because `USER_BASE` (512 GiB) is outside the signed
/// 32-bit absolute relocation range.
///
/// The ELF is validated with the desktop's strict contract before it can
/// become a boot module: exactly one writable, fully file-backed `PT_LOAD`,
/// no NOBITS/.bss state, and the entry point inside an executable load.
/// That is the same shape the kernel's loader (`kernel/src/userland/elf.rs`)
/// accepts, so no kernel change is needed to boot it.
fn build_user_stdhello(root: &Path) -> Option<PathBuf> {
    let uroot = userland_src(root)?;
    let elf = build_ring3(
        root,
        "stdhello",
        "user-stdhello",
        &uroot.join("user/stdhello/target"),
    )?;
    let bytes = match std::fs::read(&elf) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask stdhello: cannot read {}: {e}", elf.display());
            return None;
        }
    };
    if let Err(e) = super::desktop::validate_user_elf(&bytes) {
        eprintln!("xtask stdhello: invalid user ELF {}: {e}", elf.display());
        return None;
    }
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask stdhello: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return None;
    }
    println!("xtask stdhello: built and validated {}", elf.display());
    Some(elf)
}

/// Where the ALLOC_P0 ELF is built. The lane's ISA scan reads this exact
/// file, so the scanned bytes are the bytes that get staged.
pub(crate) fn stdhello_elf_path(root: &Path) -> PathBuf {
    let uroot =
        super::lane_common::userland_root(root).unwrap_or_else(|_| root.join("vendor/userland"));
    ring3_elf_path(&uroot.join("user/stdhello/target"), "user-stdhello")
}

/// Hito 5 counterpart of [`stage_hello_module`]: stage the `user-net` ELF
/// as the `hello` multiboot module for the dedicated `smoke-user` ISO.
/// Reuses the existing capture path in `kernel/src/userland/module.rs`, so
/// no kernel loader change is needed to run the network process. The
/// module carries U3/U4 proofs too because U1 still has one capture slot.
fn stage_net_module(elf: &Path, iso_root: &Path, cfg_path: &Path) -> bool {
    let bytes = match std::fs::read(elf) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask user-net: cannot read {}: {e}", elf.display());
            return false;
        }
    };
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask user-net: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return false;
    }
    if let Err(e) = std::fs::write(iso_root.join("boot/hello.elf"), bytes) {
        eprintln!("xtask user-net: cannot write boot/hello.elf: {e}");
        return false;
    }
    let cfg = match std::fs::read_to_string(cfg_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("xtask user-net: cannot read {}: {e}", cfg_path.display());
            return false;
        }
    };
    if cfg.contains("module2 /boot/hello.elf hello") {
        return true;
    }
    let cfg = cfg.replacen(
        "    boot\n",
        "    module2 /boot/hello.elf hello\n    boot\n",
        1,
    );
    if !cfg.contains("module2 /boot/hello.elf hello") {
        eprintln!("xtask user-net: base grub.cfg has no boot insertion point");
        return false;
    }
    if let Err(e) = std::fs::write(cfg_path, cfg) {
        eprintln!("xtask user-net: cannot write {}: {e}", cfg_path.display());
        return false;
    }
    true
}

/// The early config embedded **inside `core.img`** (`grub-mkimage -c`)
/// — this is what boots the *installed* disk:
///
/// - `search --no-floppy --file /KERNEL.ELF --set=root` finds the FAT16
///   partition by content, so the installed system does not depend on
///   the BIOS/GRUB drive number or on `(hd0,gpt2)` being the right one
///   (the `-p` prefix baked below still sets that as the fallback root
///   in `grub_set_prefix_and_root`, so even a failed search leaves a
///   working root on a single-disk machine);
/// - `multiboot2 /KERNEL.ELF` loads the kernel the installer wrote;
/// - `boot` transfers control (the `boot` command is a dependency of
///   `multiboot2.mod` in GRUB's `moddep.lst`, so it is in core).
///
/// The config runs from `grub_main` *after* the embedded modules are
/// loaded and after `root`/`prefix` are set (GRUB 2.12
/// `grub-core/kern/main.c`), which is why these commands exist.
const GRUB_EARLY_CFG: &str = "\
search --no-floppy --file /KERNEL.ELF --set=root
multiboot2 /KERNEL.ELF
boot
";

/// The same for a disk installed from the user ISO, which starts the desktop.
/// The kernel takes the `desktop` and `account` flags from a module's name and
/// never reads that module, so the one file serves for all. `account` asks for
/// a signed-in account before the tabs (issue #35).
const DESKTOP_EARLY_CFG: &str = "\
search --no-floppy --file /KERNEL.ELF --set=root
multiboot2 /KERNEL.ELF
module2 /DESKTOP.ELF hello
module2 /DESKTOP.ELF desktop
module2 /DESKTOP.ELF account
boot
";

/// Build the I1b artifacts in the tools image, the exact commands
/// `grub-install` would use to obtain them:
///
/// - `grub-mkimage -O i386-pc` builds `core.img` for the BIOS platform
///   with the boot-critical modules only (`biosdisk` to read the disk,
///   `part_gpt` + `fat` to find p2, `multiboot2` to load our kernel,
///   `normal` for the command machinery, `search` + `search_fs_file`
///   for the embedded config), prefix `(hd0,gpt2)/boot/grub` (the
///   single-disk default the early config's `search` self-heals), and
///   the early config embedded;
/// - `boot.img` is copied verbatim from `grub-pc-bin`
///   (`/usr/lib/grub/i386-pc/boot.img`, 512 B); the *installer* patches
///   its LBA field and partition table later (the kernel's
///   `install_grub`) — the artifact on the ISO is the pristine one;
/// - both are concatenated as `grubpayload.bin` = `boot.img ‖ core.img`
///   (the documented module layout; the kernel splits at 512 B). The
///   1 MiB check is the `bios_grub` bound: a `core.img` that no longer
///   fits p1 must fail the ISO build, not the install.
const GRUB_ARTIFACTS_SH: &str = "\
set -e
grub-mkimage -O i386-pc -o /work/boot/core.img \
    -p '(hd0,gpt2)/boot/grub' -c /work/boot/early.cfg \
    biosdisk part_gpt fat multiboot2 normal search search_fs_file $EXTRA_MODULES
cp /usr/lib/grub/i386-pc/boot.img /work/boot/boot.img
core=$(wc -c < /work/boot/core.img)
[ \"$core\" -le 1048576 ]
cat /work/boot/boot.img /work/boot/core.img > /work/boot/grubpayload.bin
ls -l /work/boot/boot.img /work/boot/core.img /work/boot/grubpayload.bin
";

pub(crate) fn iso(root: &Path) -> bool {
    iso_inner(root, false, false, false, false)
}

/// Dedicated ISO for the F0 flag-boot netinstall proof (packet 51, shape A).
/// Builds through `iso_inner_ex` with the `netinstall` flag, which makes the
/// netinstall menuentry the default (`set default=1`) **before** grub-mkrescue
/// assembles the image, so the normal ISO's own default entry stays untouched.
/// The netinstall entry is the same second menuentry carried by the template.
///
/// Until 2026-12-08 this rewrote the staged `target/iso-root/boot/grub/grub.cfg`
/// *after* `iso()` returned — i.e. after grub-mkrescue had already copied the
/// tree into `os.iso`. The booted image kept `set default=0`, ran the ordinary
/// entry's full proof chain and printed `NETINST_OK`, so the `install.flag`
/// branch (whose `NETINSTALL_MODE_OK` the lane asserts) never ran.
pub(crate) fn iso_netinstall(root: &Path) -> bool {
    iso_inner_ex(
        root, false, false, false, false, None, false, false, false, true,
    )
}

/// Dedicated ISO whose one GRUB entry is `reemplazo-desktop` and whose
/// `hello` module is the actual standalone `user-desktop` ELF.
pub(crate) fn iso_desktop(root: &Path) -> bool {
    iso_desktop_with(root, LANE_PROGRAMS)
}

/// A program of an image: its name in the menu, its crate and its binary.
type ImageProgram = (&'static str, &'static str, &'static str);

/// What the desktop can open on the image for people, and on the lanes'
/// (issue #42).
const USER_PROGRAMS: &[ImageProgram] = &[("DRIVERS", "drivers", "user-drivers")];
const LANE_PROGRAMS: &[ImageProgram] = &[
    ("DRIVERS", "drivers", "user-drivers"),
    // The same one, under a name that the desktop's menu does not leave out.
    ("DEVICES", "drivers", "user-drivers"),
    ("TESTAPP", "testapp", "user-testapp"),
];
const TESTAPP: usize = 2;
/// What a desktop with the feature `lane-drivers` says when it starts.
const LISTS_DRIVERS: &str = "lane: the menu lists DRIVERS";

fn iso_desktop_with(root: &Path, programs: &[ImageProgram]) -> bool {
    iso_inner_ex(
        root,
        false,
        false,
        false,
        false,
        Some(programs),
        false,
        false,
        false,
        false,
    )
}

/// The lanes' desktop ISO with more programs: for each of the menu's `titles`
/// that it has not, a copy of TESTAPP.
pub(crate) fn iso_desktop_with_copies(root: &Path, titles: &[&str]) -> bool {
    let Some(uroot) = userland_src(root) else {
        return false;
    };
    let mut elves = Vec::new();
    for (_, dir, binary) in LANE_PROGRAMS {
        let target = uroot.join("user").join(dir).join("target");
        let Some(elf) = build_ring3(root, dir, binary, &target) else {
            return false;
        };
        elves.push(elf);
    }
    let names: Vec<_> = titles.iter().map(|title| title.to_uppercase()).collect();
    let files: Vec<_> = names
        .iter()
        .map(|name| {
            let own = LANE_PROGRAMS.iter().position(|(own, ..)| own == name);
            (name.as_str(), elves[own.unwrap_or(TESTAPP)].as_path())
        })
        .collect();
    super::apps::stage(root, &files) && repack_iso(root)
}

/// Build `programs` and put them into the ISO's tree, before it is packed.
fn stage_programs(root: &Path, programs: &[ImageProgram]) -> bool {
    let Some(uroot) = userland_src(root) else {
        return false;
    };
    let mut built = Vec::new();
    for &(name, dir, binary) in programs {
        let target = uroot.join("user").join(dir).join("target");
        let Some(elf) = build_ring3(root, dir, binary, &target) else {
            return false;
        };
        built.push((name, elf));
    }
    let staged: Vec<_> = built.iter().map(|(n, elf)| (*n, elf.as_path())).collect();
    super::apps::stage(root, &staged)
}

/// Turn the ISO in `target/iso-root` into the same one with the lanes' kernel,
/// which signs in to [`super::account_mock`]. `target/reemplazo.iso` stays as it
/// is.
pub(crate) fn iso_with_lane_kernel(root: &Path) -> bool {
    super::account_mock::stage_lane_kernel(root) && repack_iso(root)
}

/// Undo [`iso_with_lane_kernel`].
pub(crate) fn iso_with_ordinary_kernel(root: &Path) -> bool {
    if !build_kernel(root) {
        return false;
    }
    let built = root.join("target/x86_64-unknown-none/release/kernel");
    if let Err(e) = std::fs::copy(built, root.join("target/iso-root/boot/kernel.elf")) {
        eprintln!("xtask: cannot put the ordinary kernel in the ISO: {e}");
        return false;
    }
    repack_iso(root)
}

/// Turn the user ISO in `target/iso-root` into the same one with the lanes'
/// programs. `target/reemplazo.iso` stays as it is.
pub(crate) fn iso_user_with_lane_programs(root: &Path) -> bool {
    stage_programs(root, LANE_PROGRAMS) && repack_iso(root)
}

/// The same for `smoke-drivers`: with a desktop that lists DRIVERS, and without
/// DEVICES. It is built apart, so the desktop for people stays as it is.
pub(crate) fn iso_user_with_drivers_tab(root: &Path) -> bool {
    let target = root.join("target/lane-drivers");
    if !run_ring3_build_with(root, "desktop", &target, &["--features", "lane-drivers"]) {
        return false;
    }
    let elf = ring3_elf_path(&target, "user-desktop");
    if verify_ring3_elf("desktop", &elf).is_none() {
        return false;
    }
    let staged = std::fs::read(&elf).and_then(|bytes| {
        let has = bytes
            .windows(LISTS_DRIVERS.len())
            .any(|w| w == LISTS_DRIVERS.as_bytes());
        if !has {
            return Err(std::io::Error::other(
                "cargo left the desktop for people there",
            ));
        }
        std::fs::write(root.join("target/iso-root/boot/desktop.elf"), bytes)
    });
    if let Err(e) = staged {
        eprintln!("xtask: the desktop that lists DRIVERS: {e}");
        return false;
    }
    stage_programs(root, &[LANE_PROGRAMS[0], LANE_PROGRAMS[TESTAPP]]) && repack_iso(root)
}

/// The image for people has its programs, and nothing of the lanes' ones.
fn only_user_programs(iso: &[u8]) -> Result<(), String> {
    let has = |text: &str| iso.windows(text.len()).any(|w| w == text.as_bytes());
    for &(name, ..) in USER_PROGRAMS {
        if !has(&format!("{name}.ELF")) {
            return Err(format!("{name}.ELF is not in the user ISO"));
        }
    }
    for test in ["TESTAPP.ELF", "testapp: ", "DEVICES.ELF", LISTS_DRIVERS] {
        if has(test) {
            return Err(format!(
                "the user ISO has something of the lanes' ({test:?})"
            ));
        }
    }
    Ok(())
}

/// The image for people gives nobody remote access: its menu loads only these
/// modules, and the tree has none of the others' files.
fn no_remote_access(cfg: &str, iso: &[u8]) -> Result<(), String> {
    const KNOWN: [&str; 7] = [
        "grubpayload",
        "payload",
        "hello",
        "desktop",
        "apps",
        "account",
        "setup",
    ];
    let mut modules = 0;
    for line in cfg.lines().filter(|line| line.contains("module")) {
        let [command, _, name] = line.split_whitespace().collect::<Vec<_>>()[..] else {
            return Err(format!("the user ISO's menu has the line {line:?}"));
        };
        if command != "module2" || !KNOWN.contains(&name) {
            return Err(format!("the user ISO's menu loads {name:?}"));
        }
        modules += 1;
    }
    if modules == 0 {
        return Err("the user ISO's menu loads no module".into());
    }
    // As ISO 9660 and Rock Ridge write them, and a line of the service itself.
    for service in [
        "SSHD.BIN",
        "sshd.bin",
        "SSHD3.ELF",
        "sshd3.elf",
        "SSHD_ACCEPT_OK",
    ] {
        if iso.windows(service.len()).any(|w| w == service.as_bytes()) {
            return Err(format!("the user ISO has remote access ({service:?})"));
        }
    }
    Ok(())
}

/// TEMPORARY (issue #96): what the kernel with `temporary-install` says.
const TEMPORARY_READY: &str = "TEMPORARY_INSTALL_READY";

/// The image for people installs on a whole disk only.
fn no_temporary_install(iso: &[u8]) -> Result<(), String> {
    let has = |text: &str| iso.windows(text.len()).any(|w| w == text.as_bytes());
    if has(TEMPORARY_READY) {
        return Err("the user ISO has the temporary install beside Debian".into());
    }
    Ok(())
}

/// TEMPORARY (issue #96): `core.img` of the temporary install. The menu is a
/// file that the installer writes, so that the rollback removes it with the
/// partition.
const TEMPORARY_EARLY_CFG: &str = "\
search --no-floppy --file /ROLLBACK.TXT --set=root
normal ($root)/GRUB.CFG
";
/// `ext2` reads the ext4 with Debian's `/boot`; the others are what that menu
/// runs. No other image has them.
const TEMPORARY_MODULES: &str = "EXTRA_MODULES=vbe ext2 configfile regexp test";

/// TEMPORARY (issue #96): `cargo xtask iso-temporary`, the user ISO whose
/// install screen puts the system beside Debian, as
/// `target/reemplazo-temporary.iso`. For the operator's own computer, until the
/// permanent install is decided.
pub(crate) fn iso_temporary(root: &Path) -> bool {
    if !iso_user(root) || !build_temporary_kernel(root) {
        return false;
    }
    let boot = root.join("target/iso-root/boot");
    let cfg_path = boot.join("grub/grub.cfg");
    let staged = std::fs::read(root.join("target/x86_64-unknown-none/release/kernel"))
        .map_err(|e| e.to_string())
        .and_then(|elf| {
            if no_temporary_install(&elf).is_ok() {
                return Err("cargo left the kernel for people there".into());
            }
            std::fs::write(boot.join("kernel.elf"), elf).map_err(|e| e.to_string())
        })
        .and_then(|()| std::fs::read_to_string(&cfg_path).map_err(|e| e.to_string()))
        .and_then(|cfg| temporary_grub_config(&cfg))
        .and_then(|cfg| std::fs::write(&cfg_path, cfg).map_err(|e| e.to_string()));
    if let Err(e) = staged {
        eprintln!("xtask: the temporary ISO: {e}");
        return false;
    }
    if !grub_artifacts(root, TEMPORARY_EARLY_CFG, TEMPORARY_MODULES) || !repack_iso(root) {
        return false;
    }
    let out = root.join("target/reemplazo-temporary.iso");
    if let Err(e) = std::fs::copy(root.join("target/iso-root/os.iso"), &out) {
        eprintln!("xtask: cannot write {}: {e}", out.display());
        return false;
    }
    println!("iso-temporary: {}", out.display());
    true
}

fn temporary_grub_config(user: &str) -> Result<String, String> {
    let title = "menuentry \"Instalar reemplazo en el disco\" {";
    if user.matches(title).count() != 1 {
        return Err("the user ISO's menu has no install entry".into());
    }
    Ok(user.replace(
        title,
        "# TEMPORARY (issue #96): beside Debian, to be able to go back.\n\
         menuentry \"Instalar reemplazo TEMPORALMENTE junto a Debian\" {",
    ))
}

/// `cargo xtask iso-user`: the ISO for people, apart from the test ones, as
/// `target/reemplazo.iso`. Its menu starts the desktop or the install screen,
/// and a disk installed from it starts the desktop.
pub(crate) fn iso_user(root: &Path) -> bool {
    if !iso_desktop_with(root, USER_PROGRAMS) {
        return false;
    }
    let boot = root.join("target/iso-root/boot");
    let cfg_path = boot.join("grub/grub.cfg");
    let written = std::fs::read_to_string(&cfg_path)
        .map_err(|e| e.to_string())
        .and_then(|cfg| super::desktop::user_grub_config(&cfg))
        .and_then(|cfg| std::fs::write(&cfg_path, cfg).map_err(|e| e.to_string()))
        .and_then(|()| {
            std::fs::write(boot.join("setup.flag"), b"setup").map_err(|e| e.to_string())
        });
    if let Err(e) = written {
        eprintln!("xtask: the user ISO's boot menu: {e}");
        return false;
    }
    if !repack_iso(root) {
        return false;
    }
    let iso = root.join("target/iso-root/os.iso");
    let checked = std::fs::read(&iso)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            only_user_programs(&bytes)?;
            let cfg = std::fs::read_to_string(&cfg_path).map_err(|e| e.to_string())?;
            no_remote_access(&cfg, &bytes)?;
            no_temporary_install(&bytes)?;
            super::account_mock::for_people(root, &bytes)
        });
    if let Err(e) = checked {
        eprintln!("xtask: {}: {e}", iso.display());
        return false;
    }
    let out = root.join("target/reemplazo.iso");
    if let Err(e) = std::fs::copy(&iso, &out) {
        eprintln!("xtask: cannot write {}: {e}", out.display());
        return false;
    }
    println!("iso-user: {}", out.display());
    true
}

/// Dedicated kernel-compositor ISO. Only the exact `wm` module argument opts
/// into the WM boot path; the ordinary ISO and all of its assertions stay put.
pub(crate) fn iso_wm(root: &Path) -> bool {
    iso_inner_ex(
        root, false, false, false, false, None, false, true, false, false,
    )
}

/// Hito 6: stage the actual `user-git` ELF in the loader's one `hello`
/// slot. `Spawn("/GIT.ELF")` then reloads this same captured image into a
/// second address space; no VFS launcher redesign or second module is needed.
/// The existing direct ring-3 (`desktop` flag) lane registers the user network
/// stack without running unrelated internet proofs; the staged image is still
/// exclusively user-git, not user-desktop.
pub(crate) fn iso_git(root: &Path) -> bool {
    iso_inner_ex(
        root, false, false, false, false, None, true, false, false, false,
    )
}

/// Dedicated ALLOC_P0 ISO: the real `user/stdhello` ELF in the loader's one
/// `hello` module slot, plus the `demo` flag that keeps the boot chain free
/// of every internet proof (no network, no credentials, no mocks).
///
/// The staged-module mechanism is the established one: GRUB loads the ELF as
/// the multiboot2 module `hello`, and the kernel captures it into its own
/// 4 MiB static before the frame allocator exists
/// (`kernel/src/userland/module.rs`), exactly like `smoke-user`'s `user-net`
/// image and the desktop's `user-desktop` image.
pub(crate) fn iso_stdhello(root: &Path) -> bool {
    iso_inner_ex(
        root, false, false, true, false, None, false, false, true, false,
    )
}

/// Hard cap on the `hello` module: the kernel's capture buffer is 4 MiB
/// (`kernel/src/userland/module.rs::HELLO_MODULE_CAP`). Keep both in sync.
const HELLO_MODULE_CAP: u64 = 4 * 1024 * 1024;

/// Pre-staged fallbacks for the integrator's legacy `hello` path. The real
/// cargo artifact is deliberately absent: its path comes from [`build_ring3`]
/// instead of being recomputed here.
// Retained for `xtask user` / the integrator: hito 3's smoke-user stages
// the shell instead, but the U1 hello path is still a supported build.
#[allow(dead_code)]
const HELLO_SOURCES: &[&str] = &[
    "user/hello/hello.elf",
    "target/iso-root/boot/hello.elf",
    "target/iso-root/hello.elf",
];

/// First existing path for the userland `hello` build, preferring the artifact
/// returned by the shared builder over the legacy pre-staged fallbacks.
#[allow(dead_code)]
fn hello_source(root: &Path, built: &Path) -> Option<std::path::PathBuf> {
    std::iter::once(built.to_path_buf())
        .chain(HELLO_SOURCES.iter().map(|src| root.join(src)))
        .find(|path| path.is_file())
}

/// Copy the `hello` ELF into the ISO and add `module2 /boot/hello.elf hello`
/// to GRUB's config (the name is the module's command line, matched by the
/// kernel before its frame allocator exists). Missing binary → silent
/// no-op; present but too large → loud ISO-build failure.
#[allow(dead_code)]
fn stage_hello_module(root: &Path, built: &Path, iso_root: &Path, cfg_path: &Path) {
    let Some(relative) = hello_source(root, built) else {
        eprintln!("xtask: no user hello ELF found; skipping ELF_OK module");
        return;
    };
    let bytes = match std::fs::read(&relative) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask: cannot read {}: {e}", relative.display());
            return;
        }
    };
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask: user hello ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return;
    }
    if let Err(e) = std::fs::write(iso_root.join("boot/hello.elf"), bytes) {
        eprintln!("xtask: cannot write boot/hello.elf: {e}");
        return;
    }
    let cfg = match std::fs::read_to_string(cfg_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("xtask: cannot read {}: {e}", cfg_path.display());
            return;
        }
    };
    if cfg.contains("module2 /boot/hello.elf hello") {
        return;
    }
    let cfg = cfg.replacen(
        "    boot\n",
        "    module2 /boot/hello.elf hello\n    boot\n",
        1,
    );
    if let Err(e) = std::fs::write(cfg_path, cfg) {
        eprintln!("xtask: cannot write {}: {e}", cfg_path.display());
    }
}

/// [`iso`] with the hardware bring-up module: when `hwtest` is set,
/// the ISO carries `boot/sshd.bin` (one keypair: host seed ‖ the
/// authorized client's raw public key) and the GRUB config loads it
/// as the multiboot2 module `sshd`, which switches the kernel into
/// `crate::hwtest` (static address, sshd, no smoke chain).
pub(crate) fn iso_inner(
    root: &Path,
    hwtest: bool,
    user_mode: bool,
    demo: bool,
    shell: bool,
) -> bool {
    iso_inner_ex(
        root, hwtest, user_mode, demo, shell, None, false, false, false, false,
    )
}

#[allow(clippy::too_many_arguments)]
fn iso_inner_ex(
    root: &Path,
    hwtest: bool,
    user_mode: bool,
    demo: bool,
    shell: bool,
    desktop: Option<&[ImageProgram]>,
    git: bool,
    wm: bool,
    stdhello: bool,
    netinstall: bool,
) -> bool {
    if !build_kernel(root) {
        return false;
    }
    // U1: build/stage the userland ELF only in the dedicated smoke-user
    // ISO. The standard smoke/install/ssh/hwtest ISOs stay byte-identical
    // (no hello module -> no ELF_OK -> original marker chains).
    // Hito 5: the smoke-user ISO runs the network process under the
    // existing `hello` module name (the U1 loader's one capture slot). Its
    // ELF also carries the hito-3 console and hito-4 FS/editor proofs, so
    // every earlier marker group stays in the chain.
    let net_elf = if user_mode {
        match build_user_net(root) {
            Some(elf) => Some(elf),
            None => return false,
        }
    } else {
        None
    };
    let desktop_elf = if desktop.is_some() {
        match build_user_desktop(root) {
            Some(elf) => Some(elf),
            None => return false,
        }
    } else {
        None
    };
    let git_elf = if git {
        match build_user_git(root) {
            Some(elf) => Some(elf),
            None => return false,
        }
    } else {
        None
    };
    let kernel = root.join("target/x86_64-unknown-none/release/kernel");
    let iso_root = root.join("target/iso-root");
    let _ = std::fs::remove_dir_all(&iso_root);
    let boot_dir = iso_root.join("boot/grub");
    if let Err(e) = std::fs::create_dir_all(&boot_dir) {
        eprintln!("xtask: cannot create {}: {e}", boot_dir.display());
        return false;
    }
    if let Err(e) = std::fs::copy(&kernel, iso_root.join("boot/kernel.elf")) {
        eprintln!("xtask: cannot copy {}: {e}", kernel.display());
        return false;
    }
    if let Err(e) = std::fs::copy(
        root.join("iso/boot/grub/grub.cfg"),
        boot_dir.join("grub.cfg"),
    ) {
        eprintln!("xtask: cannot copy grub.cfg: {e}");
        return false;
    }

    if hwtest {
        // Keys + module: one keypair serves as the host key and the
        // authorized client key (self-signed bring-up setup).
        let mut client_seed = [0u8; 32];
        let mut server_seed = [0u8; 32];
        let mut authorized = Vec::new();
        if let Err(e) = generate_ssh_smoke_keys(
            &iso_root,
            &mut client_seed,
            &mut server_seed,
            &mut authorized,
        ) {
            eprintln!("xtask hwtest: cannot write the sshd keys: {e}");
            return false;
        }
        let key_file = iso_root.join(INTEROP_KEY_FILE);
        let raw_key = match std::fs::read(&key_file) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!("xtask hwtest: cannot read {}: {e}", key_file.display());
                return false;
            }
        };
        let (seed, public) = match parse_openssh_ed25519(&raw_key) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("xtask hwtest: cannot parse {}: {e}", key_file.display());
                return false;
            }
        };
        let mut module = [0u8; 64];
        module[..32].copy_from_slice(&seed);
        module[32..].copy_from_slice(&public);
        let module_path = iso_root.join("boot/sshd.bin");
        if let Err(e) = std::fs::write(&module_path, module) {
            eprintln!("xtask hwtest: cannot write {}: {e}", module_path.display());
            return false;
        }
        // Load it as the multiboot2 module `sshd` (the kernel matches
        // the command line, not the file name).
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask hwtest: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        let cfg = cfg.replacen(
            "    boot\n",
            "    module2 /boot/sshd.bin sshd\n    boot\n",
            1,
        );
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask hwtest: cannot write {}: {e}", cfg_path.display());
            return false;
        }
        if !crate::lane_ssh::stage_sshd3(root, &iso_root) {
            return false;
        }
    }
    // U1: stage the first userland ELF as multiboot2 module `hello`.
    // `m-userland-elf` owns `user/hello/`; until that binary lands this is
    // a silent no-op, so diskless/installed-system boots keep their marker
    // chains. With the ELF present the kernel's ELF_OK proof runs after
    // SHELL_OK (the module is captured before `memory::init`).
    if let Some(elf) = net_elf
        && !stage_net_module(&elf, &iso_root, &boot_dir.join("grub.cfg"))
    {
        return false;
    }
    if let Some(elf) = git_elf {
        if let Err(e) = std::fs::copy(&elf, iso_root.join("boot/hello.elf")) {
            eprintln!("xtask user-git: cannot stage {}: {e}", elf.display());
            return false;
        }
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask user-git: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        if let Err(e) = std::fs::write(iso_root.join("boot/desktop.flag"), b"desktop") {
            eprintln!("xtask user-git: cannot write direct-user boot flag: {e}");
            return false;
        }
        let cfg = cfg.replacen(
            "    boot\n",
            "    module2 /boot/hello.elf hello\n    module2 /boot/desktop.flag desktop\n    boot\n",
            1,
        );
        if !cfg.contains("module2 /boot/hello.elf hello")
            || !cfg.contains("module2 /boot/desktop.flag desktop")
        {
            eprintln!("xtask user-git: base grub.cfg has no boot insertion point");
            return false;
        }
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask user-git: cannot write {}: {e}", cfg_path.display());
            return false;
        }
    }
    if let Some(elf) = desktop_elf {
        if let Err(e) = std::fs::copy(&elf, iso_root.join("boot/desktop.elf")) {
            eprintln!("xtask desktop: cannot stage {}: {e}", elf.display());
            return false;
        }
        if let Err(e) = std::fs::write(iso_root.join("boot/desktop.flag"), b"desktop") {
            eprintln!("xtask desktop: cannot write desktop.flag: {e}");
            return false;
        }
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask desktop: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        let cfg = match super::desktop::desktop_grub_config(&cfg) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask desktop: {e}");
                return false;
            }
        };
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask desktop: cannot write {}: {e}", cfg_path.display());
            return false;
        }
        if !stage_programs(root, desktop.unwrap_or_default()) {
            return false;
        }
    }
    if demo {
        if stdhello {
            // ALLOC_P0 lane: the real `user/stdhello` ELF in the loader's
            // one `hello` slot. The staged-module mechanism is the
            // established one — GRUB loads the ELF as the multiboot2 module
            // `hello` and the kernel captures it into its own 4 MiB static
            // before the frame allocator exists
            // (`kernel/src/userland/module.rs`), exactly like `smoke-user`'s
            // `user-net` image and the desktop's `user-desktop` image.
            let Some(elf) = build_user_stdhello(root) else {
                return false;
            };
            if let Err(e) = std::fs::copy(&elf, iso_root.join("boot/hello.elf")) {
                eprintln!("xtask stdhello: cannot stage {}: {e}", elf.display());
                return false;
            }
            let cfg_path = boot_dir.join("grub.cfg");
            let cfg = match std::fs::read_to_string(&cfg_path) {
                Ok(cfg) => cfg,
                Err(e) => {
                    eprintln!("xtask stdhello: cannot read {}: {e}", cfg_path.display());
                    return false;
                }
            };
            let cfg = cfg.replacen(
                "    boot\n",
                "    module2 /boot/hello.elf hello\n    boot\n",
                1,
            );
            if !cfg.contains("module2 /boot/hello.elf hello") {
                eprintln!("xtask stdhello: base grub.cfg has no boot insertion point");
                return false;
            }
            if let Err(e) = std::fs::write(&cfg_path, cfg) {
                eprintln!("xtask stdhello: cannot write {}: {e}", cfg_path.display());
                return false;
            }
        } else {
            // The demo boots a *real* user process (hito 7): either the
            // editor (default) or the persistent log viewer, selected with
            // REEMPLAZO_DEMO_MODULE=logger. Both crates have their own
            // workspace, so CARGO_TARGET_DIR must point at that crate's
            // target dir — reading the root `target/` here used to stage a
            // STALE ELF (the cause of "QEMU passed, hardware showed nothing").
            let use_logger = std::env::var("REEMPLAZO_DEMO_MODULE").as_deref() == Ok("logger");
            let (crate_dir, binary) = if use_logger {
                ("logger", "user-logger")
            } else {
                ("edit", "user-edit")
            };
            let uroot = match super::lane_common::userland_root(root) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("demo: {e}");
                    return false;
                }
            };
            let target_dir = uroot.join(format!("user/{crate_dir}/target"));
            let Some(elf) = build_ring3(root, crate_dir, binary, &target_dir) else {
                eprintln!("demo: cannot build user-{crate_dir}");
                return false;
            };
            match std::fs::read(&elf) {
                Ok(bytes) => {
                    let _ = std::fs::write(iso_root.join("boot/hello.elf"), bytes);
                }
                Err(e) => {
                    eprintln!("demo: cannot read {}: {e}", elf.display());
                    return false;
                }
            }
        }
        // The `demo` flag puts the kernel in its network-free userland mode:
        // no DHCP/DNS/TLS/git/SSH proofs, so the lane needs no external
        // network, no credentials and no mocks.
        let _ = std::fs::write(iso_root.join("boot/demo.flag"), b"demo");
        let cfg_path = boot_dir.join("grub.cfg");
        if let Ok(cfg) = std::fs::read_to_string(&cfg_path) {
            let cfg = cfg.replacen(
                "    boot\n",
                "    module2 /boot/demo.flag demo\n    boot\n",
                1,
            );
            let _ = std::fs::write(&cfg_path, cfg);
        }
    }
    if shell {
        // Interactive bring-up entry (`reemplazo-shell` on the real
        // hardware): the kernel stays at a prompt — no user-ELF handoff,
        // no sshd module, a 10-minute self-reset. Staged as the `shell`
        // module flag the kernel matches by command line.
        let _ = std::fs::write(iso_root.join("boot/shell.flag"), b"shell");
        let cfg_path = boot_dir.join("grub.cfg");
        if let Ok(cfg) = std::fs::read_to_string(&cfg_path) {
            let cfg = cfg.replacen(
                "    boot\n",
                "    module2 /boot/shell.flag shell\n    boot\n",
                1,
            );
            let _ = std::fs::write(&cfg_path, cfg);
        }
    }
    if wm {
        // The payload is deliberately inert: the kernel matches the complete
        // module command line `wm`, not this file's name or contents.
        if let Err(e) = std::fs::write(iso_root.join("boot/wm.flag"), b"wm\n") {
            eprintln!("xtask wm: cannot write wm.flag: {e}");
            return false;
        }
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask wm: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        let cfg = match super::wmtest::wm_grub_config(&cfg) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask wm: {e}");
                return false;
            }
        };
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask wm: cannot write {}: {e}", cfg_path.display());
            return false;
        }
    }
    // F0: the netinstall flag file is always staged (the grub.cfg carries a
    // second "reemplazo (netinstall)" menuentry that loads it). The default
    // entry does NOT reference it, so default boot behavior is unchanged.
    if let Err(e) = std::fs::write(iso_root.join("boot/install.flag"), b"install") {
        eprintln!("xtask: cannot write install.flag: {e}");
        return false;
    }
    // F0 flag-boot ISO: make the netinstall menuentry the default *inside* the
    // image, before grub-mkrescue copies the tree into `os.iso`. Rewriting the
    // staged config after the build (the pre-2026-12-08 `iso_netinstall`) left
    // the booted ISO at `set default=0`, so the ordinary entry ran and the
    // `install.flag` branch — the one that prints NETINSTALL_MODE_OK — never
    // did.
    if netinstall {
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!(
                    "xtask netinstall-iso: cannot read {}: {e}",
                    cfg_path.display()
                );
                return false;
            }
        };
        let cfg = cfg.replacen("set default=0", "set default=1", 1);
        if !cfg.contains("set default=1") || !cfg.contains("menuentry \"reemplazo (netinstall)\"") {
            eprintln!("xtask netinstall-iso: could not make the netinstall entry the default");
            return false;
        }
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!(
                "xtask netinstall-iso: cannot write {}: {e}",
                cfg_path.display()
            );
            return false;
        }
    }
    // I1b: the config embedded in the installed disk's core.img.
    // The desktop needs a graphics mode, which GRUB sets through `vbe`.
    let (early_cfg, extra_modules) = if desktop.is_some() {
        (DESKTOP_EARLY_CFG, "EXTRA_MODULES=vbe")
    } else {
        (GRUB_EARLY_CFG, "EXTRA_MODULES=")
    };
    if !grub_artifacts(root, early_cfg, extra_modules) {
        return false;
    }
    sh(
        root,
        "docker",
        &[
            "run",
            "--rm",
            "-v",
            &format!("{}:/work", iso_root.display()),
            TOOLS_IMAGE,
            "grub-mkrescue",
            "-o",
            "/work/os.iso",
            "/work",
        ],
    )
}

/// Build `grubpayload.bin` in the ISO's tree with `early_cfg` inside.
fn grub_artifacts(root: &Path, early_cfg: &str, extra_modules: &str) -> bool {
    let iso_root = root.join("target/iso-root");
    if let Err(e) = std::fs::write(iso_root.join("boot/early.cfg"), early_cfg) {
        eprintln!("xtask: cannot write early.cfg: {e}");
        return false;
    }
    // Image tag is cheap to rebuild; Docker layer cache makes re-runs fast.
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }
    // I1b: GRUB's boot.img + core.img, concatenated as the `grubpayload`
    // multiboot2 module (see GRUB_ARTIFACTS_SH). Runs before mkrescue so
    // both files are inside the ISO.
    sh(
        root,
        "docker",
        &[
            "run",
            "--rm",
            "-e",
            extra_modules,
            "-v",
            &format!("{}:/work", iso_root.display()),
            TOOLS_IMAGE,
            "sh",
            "-c",
            GRUB_ARTIFACTS_SH,
        ],
    )
}

/// Pack `target/iso-root` again after a lane changed its `grub.cfg`.
pub(crate) fn repack_iso(root: &Path) -> bool {
    let iso_root = root.join("target/iso-root");
    // The previous image sits in the tree being packed.
    if let Err(e) = std::fs::remove_file(iso_root.join("os.iso")) {
        eprintln!("xtask: cannot remove the previous ISO: {e}");
        return false;
    }
    sh(
        root,
        "docker",
        &[
            "run",
            "--rm",
            "-v",
            &format!("{}:/work", iso_root.display()),
            TOOLS_IMAGE,
            "grub-mkrescue",
            "-o",
            "/work/os.iso",
            "/work",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const BUILD_EXCLUSIONS: &[(&str, &str)] = &[
        (
            "hello",
            "root workspace member; already covered by the user-hello cross-clippy pass",
        ),
        (
            "stdpal",
            "separate pinned-nightly and patched-sysroot toolchain contract",
        ),
        (
            "egui-spike",
            "another agent's visual experiment, explicitly off-limits to the desktop lane",
        ),
    ];

    #[test]
    fn the_user_iso_gives_nobody_remote_access() {
        let menu = |module: &str| {
            format!("menuentry \"x\" {{\n    module2 /boot/a payload\n    {module}\n    boot\n}}\n")
        };
        assert!(no_remote_access(&menu("module2 /boot/b account"), b"..").is_ok());
        for other in ["sshd", "sshd3", "netlog", "anything"] {
            assert!(no_remote_access(&menu(&format!("module2 /boot/b {other}")), b"").is_err());
        }
        assert!(no_remote_access(&menu("module /boot/b account"), b"").is_err());
        assert!(no_remote_access(&menu("module2 /boot/b"), b"").is_err());
        assert!(no_remote_access("menuentry \"x\" {\n    boot\n}\n", b"").is_err());
        for file in ["SSHD.BIN", "sshd3.elf", "SSHD_ACCEPT_OK"] {
            let iso = format!("..{file}..");
            assert!(no_remote_access(&menu(""), iso.as_bytes()).is_err());
        }
        // Nor does the disk installed from it.
        assert!(DESKTOP_EARLY_CFG.contains("module2 "));
        assert!(!DESKTOP_EARLY_CFG.contains("ssh") && !DESKTOP_EARLY_CFG.contains("netlog"));
        let build = include_str!("build.rs");
        let build = &build[build.find("pub(crate) fn iso_user(").expect("iso_user")..];
        let at = |text: &str| build.find(text).expect(text);
        assert!(at("no_remote_access(&cfg, &bytes)?") < at("target/reemplazo.iso"));
    }

    /// The temporary install (issue #96) is in one image only, and what its
    /// menu starts is what a disk with this system only starts.
    #[test]
    fn the_temporary_install_is_in_no_image_for_people() {
        assert!(no_temporary_install(b"..INSTALL_CONSOLE_OK..").is_ok());
        assert!(no_temporary_install(b"..TEMPORARY_INSTALL_READY..").is_err());
        let read = |path: &str| std::fs::read_to_string(crate::repo_root().join(path)).unwrap();
        assert!(read("kernel/src/install/beside.rs").contains(TEMPORARY_READY));
        assert!(
            read("kernel/src/install.rs")
                .contains("#[cfg(feature = \"temporary-install\")]\npub(crate) mod beside;")
        );
        assert!(read("kernel/Cargo.toml").contains("\ntemporary-install = []\n"));
        for cfg in [GRUB_EARLY_CFG, DESKTOP_EARLY_CFG, GRUB_ARTIFACTS_SH] {
            assert!(!cfg.contains("ext2") && !cfg.contains("GRUB.CFG"));
        }
        let mut menu = String::new();
        mmpolicy::rollback::menu(&mut menu, true, &[2]).unwrap();
        for line in DESKTOP_EARLY_CFG
            .lines()
            .filter(|l| l.contains("/DESKTOP.ELF"))
        {
            assert!(menu.contains(&format!("    {line}\n")), "{line}");
        }
    }

    #[test]
    fn the_lanes_program_is_refused_on_the_user_iso() {
        assert!(USER_PROGRAMS.iter().all(|(name, ..)| *name != "TESTAPP"));
        assert!(LANE_PROGRAMS.starts_with(USER_PROGRAMS));
        assert!(only_user_programs(b"..DRIVERS.ELF..").is_ok());
        assert!(only_user_programs(b"....").is_err());
        assert!(only_user_programs(b"DRIVERS.ELF TESTAPP.ELF").is_err());
        assert!(only_user_programs(b"DRIVERS.ELF testapp: saved").is_err());
        assert!(only_user_programs(b"DRIVERS.ELF DEVICES.ELF").is_err());
        assert!(only_user_programs(format!("DRIVERS.ELF {LISTS_DRIVERS}").as_bytes()).is_err());
        assert_eq!(LANE_PROGRAMS[TESTAPP].0, "TESTAPP");
        // The words the check looks for are the ones the program has.
        let source = std::fs::read_to_string(
            userland_src(crate::repo_root().as_path())
                .expect("the userland tree")
                .join("user/testapp/src/main.rs"),
        );
        assert!(source.expect("testapp").contains("\"testapp: "));
        let desktop = std::fs::read_to_string(
            userland_src(crate::repo_root().as_path())
                .expect("the userland tree")
                .join("user/desktop/src/main.rs"),
        );
        assert!(desktop.expect("desktop").contains(LISTS_DRIVERS));
        let body = include_str!("build.rs");
        let body = &body[body.find("pub(crate) fn iso_user(").expect("iso_user")..];
        let at = |text: &str| body.find(text).expect(text);
        assert!(at("USER_PROGRAMS") < at("\n}\n"));
        assert!(at("only_user_programs(&bytes)") < at("target/reemplazo.iso"));
    }

    /// Packet 51 F0 / the 2026-12-08 `smoke-install` lane failure: the
    /// netinstall default must be written into the staged config **before**
    /// grub-mkrescue builds the image. The old post-step edited a file the
    /// booted ISO no longer reads, so the image kept `set default=0`, booted
    /// the ordinary entry, printed `NETINST_OK` from the normal chain, and the
    /// `install.flag` branch's `NETINSTALL_MODE_OK` never ran.
    #[test]
    fn the_netinstall_default_is_written_before_the_iso_is_built() {
        let source = include_str!("build.rs");

        // `iso_netinstall` no longer patches the config after the build.
        let at = source
            .find("pub(crate) fn iso_netinstall(")
            .expect("iso_netinstall");
        let body = &source[at..];
        let body = &body[..body.find("\n}\n").expect("iso_netinstall body")];
        let build = body.find("iso_inner_ex(").expect("the build call");
        assert!(
            !body[build..].contains("grub.cfg"),
            "the config must be rewritten inside the build, not after it"
        );
        let args = &body[build..];
        let args = &args[..args.find(')').expect("the call's argument list")];
        let args: Vec<&str> = args
            .split_once('(')
            .expect("the call's opening parenthesis")
            .1
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .collect();
        assert_eq!(args.len(), 10, "root + nine mode flags");
        assert_eq!(args[9], "true", "the netinstall flag must be set");

        // `iso_inner_ex`: the default rewrite precedes grub-mkrescue.
        let build_fn = source.find("fn iso_inner_ex(").expect("iso_inner_ex");
        let signature = &source[build_fn..];
        let signature = &signature[..signature.find("-> bool {").expect("signature")];
        assert!(
            signature.contains("netinstall: bool"),
            "iso_inner_ex must take the netinstall flag"
        );
        let rest = &source[build_fn..];
        let rewrite = rest
            .find("\"set default=1\"")
            .expect("the netinstall default rewrite");
        let mkrescue = rest.find("\"grub-mkrescue\"").expect("grub-mkrescue");
        assert!(
            rewrite < mkrescue,
            "a config rewritten after grub-mkrescue is not in the ISO"
        );
    }

    fn ring3_gate_coverage_matches(
        discovered: &BTreeSet<String>,
        excluded: &BTreeSet<&str>,
    ) -> bool {
        let covered: BTreeSet<&str> = RING3_GATE_CRATES.iter().map(|(name, _)| *name).collect();
        let expected: BTreeSet<&str> = discovered
            .iter()
            .map(String::as_str)
            .filter(|name| !excluded.contains(name))
            .collect();
        covered == expected
    }

    fn scratch_ring3_library(test_name: &str) -> (PathBuf, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("reemplazo-h2b-{test_name}-{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("stale H2b scratch crate must be removable");
        }
        let crate_dir = root.join("user/scratch");
        std::fs::create_dir_all(crate_dir.join("src"))
            .expect("H2b scratch crate source directory must be creatable");
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"h2b-scratch\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n",
        )
        .expect("H2b scratch manifest must be writable");
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "#![no_std]\n\npub const H2B_PROOF: u8 = 1;\n",
        )
        .expect("H2b scratch library must be writable");
        let target_dir = crate_dir.join("target");
        (root, target_dir)
    }

    #[test]
    fn ring3_gate_list_matches_the_tree_and_pins_every_exclusion() {
        let root = crate::repo_root();
        let uroot = crate::lane_common::userland_root(&root)
            .expect("ring-3 gate must be able to resolve the userland source root");
        let entries = std::fs::read_dir(uroot.join("user"))
            .expect("ring-3 gate must be able to enumerate user/");
        let mut discovered = BTreeSet::new();
        for entry in entries {
            let entry = entry.expect("ring-3 gate must be able to read a user/ entry");
            let manifest = entry.path().join("Cargo.toml");
            if manifest.is_file() {
                discovered.insert(
                    entry
                        .file_name()
                        .into_string()
                        .expect("ring-3 crate directory names must be UTF-8"),
                );
            }
        }
        assert!(!discovered.is_empty(), "no ring-3 crates discovered");

        let excluded: BTreeSet<&str> = BUILD_EXCLUSIONS
            .iter()
            .map(|(name, reason)| {
                assert!(!reason.is_empty(), "{name} needs an exclusion reason");
                *name
            })
            .collect();
        assert_eq!(
            excluded,
            BTreeSet::from(["egui-spike", "hello", "stdpal"]),
            "the deliberate ring-3 build exclusions changed"
        );
        let covered: BTreeSet<&str> = RING3_GATE_CRATES.iter().map(|(name, _)| *name).collect();
        assert!(
            covered.is_disjoint(&excluded),
            "a crate cannot be both built and excluded: covered={covered:?} excluded={excluded:?}"
        );
        assert!(
            ring3_gate_coverage_matches(&discovered, &excluded),
            "ring-3 host-gate list drifted; every user/* crate must be built or explicitly excluded: covered={covered:?} discovered={discovered:?}"
        );

        let fmt_excluded: BTreeSet<&str> = RING3_FMT_EXCLUSIONS
            .iter()
            .map(|(name, reason, baseline)| {
                assert!(!reason.is_empty(), "{name} needs a fmt exclusion reason");
                assert!(
                    !baseline.is_empty(),
                    "{name} needs a non-empty drift baseline"
                );
                *name
            })
            .collect();
        assert_eq!(
            fmt_excluded,
            BTreeSet::<&str>::new(),
            "no fmt exclusions remain: user/git was formatted wholesale with \
             its ARGV_BASE correction, ending the drift this list existed for"
        );
        assert!(
            fmt_excluded.is_subset(&covered),
            "a formatting exclusion must not exclude the crate from compilation"
        );
        // H2b: the baseline is the whole justification for the exclusion. It
        // must match the tree right now, or the exclusion is stale and the
        // fmt gate has to run.
        for &(name, _, baseline) in RING3_FMT_EXCLUSIONS {
            assert!(
                ring3_fmt_exclusion_holds(&root, name, baseline),
                "user/{name}: fmt exclusion baseline no longer matches the tree; \
                 update the baseline or drop the exclusion"
            );
        }
    }

    #[test]
    fn ring3_gate_list_rejects_an_unlisted_crate_and_keeps_exact_exclusions() {
        let excluded: BTreeSet<&str> = BUILD_EXCLUSIONS.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            excluded,
            BTreeSet::from(["egui-spike", "hello", "stdpal"]),
            "the deliberate ring-3 build exclusions changed"
        );
        let covered: BTreeSet<&str> = RING3_GATE_CRATES.iter().map(|(name, _)| *name).collect();
        let mut discovered: BTreeSet<String> = covered
            .iter()
            .chain(excluded.iter())
            .map(|name| (*name).to_owned())
            .collect();
        assert!(
            ring3_gate_coverage_matches(&discovered, &excluded),
            "the exact covered-plus-excluded set must be accepted"
        );

        discovered.insert("h2b-unlisted".to_owned());
        assert!(
            !ring3_gate_coverage_matches(&discovered, &excluded),
            "an unlisted ring-3 crate must fail coverage"
        );
    }

    #[test]
    fn ring3_library_entry_compiles_without_demanding_an_elf() {
        let (root, target_dir) = scratch_ring3_library("library");
        let built = build_ring3_gate_crate(&root, "scratch", None, &target_dir);
        let release = target_dir.join("x86_64-unknown-none/release");
        let rlib_exists = std::fs::read_dir(release)
            .map(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    entry
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "rlib")
                })
            })
            .unwrap_or(false);
        let no_elf = !ring3_elf_path(&target_dir, "h2b-scratch").exists();
        std::fs::remove_dir_all(&root).expect("H2b library scratch crate must be removable");

        assert!(built, "a library entry must not require an ELF");
        assert!(rlib_exists, "the library fixture must really compile");
        assert!(no_elf, "the fixture must remain library-only");
    }

    #[test]
    fn ring3_binary_entry_still_demands_an_elf() {
        let (root, target_dir) = scratch_ring3_library("binary");
        let built = build_ring3_gate_crate(&root, "scratch", Some("h2b-scratch"), &target_dir);
        let no_elf = !ring3_elf_path(&target_dir, "h2b-scratch").exists();
        std::fs::remove_dir_all(&root).expect("H2b binary scratch crate must be removable");

        assert!(!built, "a binary entry must fail when its ELF is absent");
        assert!(no_elf, "the missing-ELF fixture must not create an ELF");
    }

    /// H2b: a cargo "success" whose artifact is missing, empty, or not an ELF
    /// must fail the gate; only a non-empty artifact with ELF magic passes.
    #[test]
    fn ring3_elf_verification_is_fail_loud() {
        let dir =
            std::env::temp_dir().join(format!("reemplazo-h2b-elfcheck-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("stale H2b ELF scratch dir must be removable");
        }
        std::fs::create_dir_all(&dir).expect("H2b ELF scratch dir must be creatable");
        let elf = dir.join("user-elfcheck");

        assert_eq!(
            verify_ring3_elf("scratch", &elf),
            None,
            "a missing artifact must fail"
        );

        std::fs::write(&elf, b"").expect("empty artifact must be writable");
        assert_eq!(
            verify_ring3_elf("scratch", &elf),
            None,
            "an empty artifact must fail"
        );

        std::fs::write(&elf, b"MZ\x90\x00not-an-elf").expect("non-ELF artifact must be writable");
        assert_eq!(
            verify_ring3_elf("scratch", &elf),
            None,
            "a non-ELF artifact must fail"
        );

        std::fs::write(&elf, b"\x7fELFpayload").expect("ELF artifact must be writable");
        assert_eq!(
            verify_ring3_elf("scratch", &elf),
            Some(11),
            "a non-empty ELF must pass with its size"
        );

        std::fs::remove_dir_all(&dir).expect("H2b ELF scratch dir must be removable");
    }

    /// H2b: the drift-scoped fmt exclusion holds only on an exact baseline
    /// match. Exercised against a scratch userland root (never the real one):
    /// a changed, missing or extra `.rs` source is drift, while files under
    /// `target/` are build artifacts and never count.
    #[test]
    fn ring3_fmt_exclusion_holds_only_on_an_exact_baseline() {
        let root =
            std::env::temp_dir().join(format!("reemplazo-h2b-fmtscope-{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("stale H2b fmt scratch root must be removable");
        }
        let uroot = root.join("vendor/userland");
        let crate_root = uroot.join("user/git");
        std::fs::create_dir_all(crate_root.join("src")).expect("scratch crate dirs");
        std::fs::create_dir_all(uroot.join("user/hello")).expect("scratch hello dir");
        std::fs::write(
            uroot.join("user/hello/Cargo.toml"),
            "[package]\nname = \"hello\"\n",
        )
        .expect("scratch hello manifest");
        let build_content = "fn main() {}\n";
        std::fs::write(crate_root.join("build.rs"), build_content).expect("scratch build.rs");
        std::fs::write(crate_root.join("src/main.rs"), "mod empty;\n").expect("scratch main.rs");
        std::fs::write(crate_root.join("src/empty.rs"), "").expect("scratch empty.rs");

        let hash = |path: &Path| -> String {
            let out = std::process::Command::new("git")
                .args(["hash-object", "--"])
                .arg(path)
                .output()
                .expect("git hash-object must run");
            assert!(out.status.success(), "git hash-object failed: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let build_hash = hash(&crate_root.join("build.rs"));
        let main_hash = hash(&crate_root.join("src/main.rs"));
        let empty_hash = hash(&crate_root.join("src/empty.rs"));
        let baseline = [
            ("build.rs", build_hash.as_str()),
            ("src/main.rs", main_hash.as_str()),
            ("src/empty.rs", empty_hash.as_str()),
        ];
        assert!(
            ring3_fmt_exclusion_holds(&root, "git", &baseline),
            "an exact baseline must hold"
        );

        // A new unlisted source file is drift.
        std::fs::write(crate_root.join("src/extra.rs"), "").expect("scratch extra.rs");
        assert!(
            !ring3_fmt_exclusion_holds(&root, "git", &baseline),
            "an extra .rs source must re-enable the fmt gate"
        );
        std::fs::remove_file(crate_root.join("src/extra.rs")).expect("scratch extra.rs");

        // Build artifacts under target/ are not sources and never count.
        std::fs::create_dir_all(crate_root.join("target/debug")).expect("scratch target dir");
        std::fs::write(crate_root.join("target/debug/generated.rs"), "")
            .expect("scratch generated.rs");
        assert!(
            ring3_fmt_exclusion_holds(&root, "git", &baseline),
            "target/ contents must not count as sources"
        );

        // A changed baselined file is drift.
        std::fs::write(crate_root.join("build.rs"), "fn main() { let _ = 1; }\n")
            .expect("scratch build.rs drift");
        assert!(
            !ring3_fmt_exclusion_holds(&root, "git", &baseline),
            "a changed baseline hash must re-enable the fmt gate"
        );

        // A missing baselined file is drift.
        std::fs::write(crate_root.join("build.rs"), build_content)
            .expect("scratch build.rs restore");
        std::fs::remove_file(crate_root.join("src/empty.rs")).expect("scratch empty.rs removal");
        assert!(
            !ring3_fmt_exclusion_holds(&root, "git", &baseline),
            "a missing baseline source must re-enable the fmt gate"
        );

        std::fs::remove_dir_all(&root).expect("H2b fmt scratch root must be removable");
    }

    /// Extract ordinary and literal TOML strings while ignoring comments. This
    /// is deliberately small, but every malformed string or unsupported escape
    /// is an error: a config the guard cannot read must never be skipped.
    fn quoted_strings(text: &str) -> Result<Vec<String>, String> {
        let mut strings = Vec::new();
        let mut chars = text.chars().peekable();
        let mut comment = false;
        while let Some(ch) = chars.next() {
            if comment {
                if ch == '\n' {
                    comment = false;
                }
                continue;
            }
            match ch {
                '#' => comment = true,
                quote @ ('"' | '\'') => {
                    let mut value = String::new();
                    loop {
                        match chars.next() {
                            Some(ch) if ch == quote => break,
                            Some('\\') if quote == '"' => match chars.next() {
                                Some('"') => value.push('"'),
                                Some('\\') => value.push('\\'),
                                Some('n') => value.push('\n'),
                                Some('r') => value.push('\r'),
                                Some('t') => value.push('\t'),
                                Some(other) => {
                                    return Err(format!("unsupported TOML escape \\{other}"));
                                }
                                None => return Err("unterminated TOML escape".into()),
                            },
                            Some(ch) => value.push(ch),
                            None => return Err("unterminated TOML string".into()),
                        }
                    }
                    strings.push(value);
                }
                _ => {}
            }
        }
        Ok(strings)
    }

    fn flag_values<'a>(tokens: &'a [String], flag: &str) -> Result<Vec<&'a str>, String> {
        tokens
            .iter()
            .enumerate()
            .filter(|(_, token)| token.as_str() == flag)
            .map(|(index, _)| {
                tokens
                    .get(index + 1)
                    .map(String::as_str)
                    .ok_or_else(|| format!("{flag} has no value"))
            })
            .collect()
    }

    #[test]
    fn ring3_rustflags_merge_the_root_target_config() {
        let path = crate::repo_root().join(".cargo/config.toml");
        let config = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        assert!(
            config.contains("[target.x86_64-unknown-none]"),
            "the x86_64-unknown-none rustflags section is missing"
        );
        let config_tokens = quoted_strings(&config)
            .unwrap_or_else(|error| panic!("cannot parse {}: {error}", path.display()));
        assert!(
            !config_tokens.is_empty(),
            "no TOML strings found in {}",
            path.display()
        );
        let helper_tokens: Vec<String> = RING3_RUSTFLAGS
            .split_whitespace()
            .map(str::to_string)
            .collect();

        let raw_cfg_count = config.matches("--cfg").count();
        let parsed_cfg_count = config_tokens
            .iter()
            .filter(|token| token.as_str() == "--cfg")
            .count();
        assert_eq!(
            raw_cfg_count, parsed_cfg_count,
            "an unparsable --cfg declaration is a failure, never a skip"
        );
        let config_cfgs =
            flag_values(&config_tokens, "--cfg").expect("every config --cfg must have a value");
        let helper_cfgs =
            flag_values(&helper_tokens, "--cfg").expect("every helper --cfg must have a value");
        assert_eq!(
            helper_cfgs, config_cfgs,
            "RING3_RUSTFLAGS must carry exactly the root config's --cfg flags"
        );

        let mut expected_c =
            flag_values(&config_tokens, "-C").expect("every config -C must have a value");
        expected_c.push("code-model=large");
        let helper_c =
            flag_values(&helper_tokens, "-C").expect("every helper -C must have a value");
        assert_eq!(
            helper_c, expected_c,
            "RING3_RUSTFLAGS must be the root config's -C flags plus code-model=large"
        );
        assert!(helper_c.contains(&"target-cpu=x86-64"));
        assert!(helper_c.contains(&"relocation-model=static"));
    }

    /// F0: the GRUB template must expose the netinstall menu entry as a
    /// second entry while keeping "reemplazo" first/default (timeout=0).
    #[test]
    fn grub_template_has_netinstall_menuentry_as_second_entry() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let cfg = std::fs::read_to_string(root.join("iso/boot/grub/grub.cfg"))
            .expect("grub.cfg readable");
        let first = cfg.find("menuentry \"reemplazo\"").expect("default entry");
        let second = cfg
            .find("menuentry \"reemplazo (netinstall)\"")
            .expect("netinstall entry");
        assert!(
            first < second,
            "default entry must come before netinstall entry"
        );
        assert!(cfg.contains("set timeout=0"));
        assert!(cfg.contains("set default=0"));
        // The netinstall entry must carry the payload modules and the install flag.
        let net = &cfg[second..];
        assert!(net.contains("module2 /boot/grubpayload.bin grubpayload"));
        assert!(net.contains("module2 /boot/kernel.elf payload"));
        assert!(net.contains("module2 /boot/install.flag install"));
        // The default entry must NOT reference the install flag.
        let default_entry = &cfg[first..second];
        assert!(
            !default_entry.contains("install.flag"),
            "default entry must not reference install.flag"
        );
    }

    /// F0 shape A (critic #3): the netinstall ISO post-step makes the
    /// netinstall menuentry the default without touching the default entry.
    #[test]
    fn netinstall_iso_default_makes_second_entry_default() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let cfg = std::fs::read_to_string(root.join("iso/boot/grub/grub.cfg"))
            .expect("grub.cfg readable");
        let cfg = cfg.replacen("set default=0", "set default=1", 1);
        assert!(cfg.contains("set timeout=0"));
        assert!(cfg.contains("set default=1"));
        assert!(cfg.contains("menuentry \"reemplazo\""));
        assert!(cfg.contains("menuentry \"reemplazo (netinstall)\""));
        // The default entry is still present and still comes first.
        let first = cfg.find("menuentry \"reemplazo\"").unwrap();
        let second = cfg.find("menuentry \"reemplazo (netinstall)\"").unwrap();
        assert!(first < second);
        // The netinstall entry still carries the install flag.
        let net = &cfg[second..];
        assert!(net.contains("module2 /boot/install.flag install"));
    }
}
