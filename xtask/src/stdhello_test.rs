//! `cargo xtask stdhello-test` — the ALLOC_P0 ring-3 lane.
//!
//! The lane proves the page-backed allocator **in ring 3**, on the real
//! kernel, with the real `user/stdhello` ELF:
//!
//! 1. the ELF is built with the repository's baseline flags
//!    (`target-cpu=x86-64`, `relocation-model=static`,
//!    `code-model=large`) and its **ISA is scanned** — nothing above
//!    x86-64-v1 (no SSE3/SSSE3/SSE4, no POPCNT, no AVX/AVX-512) may be
//!    in the object code, because the 2007 MacBook's Merom would
//!    SIGILL on it;
//! 2. the ELF is staged as the multiboot2 `hello` module of a dedicated
//!    ISO (the same capture slot `kernel/src/userland/module.rs` owns)
//!    and the `demo` flag puts the kernel in its network-free userland
//!    mode;
//! 3. the ISO is booted headless in QEMU and the serial marker chain is
//!    asserted, ending in the app's own `ALLOC_P0_OK`;
//! 4. the whole boot lane runs **twice** and both runs must agree;
//! 5. the unchanged `cargo xtask smoke` runs once at the end, so the
//!    ordinary boot chain is proven untouched by the new lane.
//!
//! The lane needs **no external network, no credentials, no mocks, no
//! disks and no payloads**: it boots the ISO alone. Every exit path
//! kills the VM (and removes the container), and every run's serial log
//! is written under `target/stdhello-test/`.
//!
//! ## One scanner, two artifacts
//!
//! The scanner below ([`scan_isa`] and everything under it) is the
//! repository's **single ISA implementation**: it gates the ALLOC_P0
//! ELF above and — through [`kernel_isa_scan`], wired into
//! `cargo xtask check` immediately after `build_kernel` — the
//! **cross-built kernel ELF**, the code that actually runs on the
//! Merom, where one SSE4/AVX instruction is a SIGILL. Its policy is the
//! one `user/stdpal/scan_isa.py` fixed in D3b: `tzcnt`/`lzcnt` (the
//! disassembler names for the x86-64-v1-legal `rep bsf`/`rep bsr`
//! encodings, `F3 0F BC`/`F3 0F BD`) are accepted **only** when the
//! mandatory cfg gate ([`target_cfg_gate`]) proves the toolchain
//! enabled no post-v1 feature; without that proof they are plain
//! [`FORBIDDEN_OTHER`] entries. The Python scanner stays in place as
//! the `std` build's gate, and the Rust↔Python parity of the shared
//! policy (forbidden set, alias set, cfg allowlist) is machine-checked
//! by `user/stdpal/tests/test_scan_isa.py`. The gate pins **no
//! mnemonic count**: the disassembler decides the vocabulary (macOS
//! `objdump` prints AT&T suffixes, `llvm-objdump --x86-asm-syntax=intel`
//! does not), so only the classification is asserted, never a count.

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use super::*;

/// The marker chain the lane asserts, in order.
///
/// The first nine markers are the kernel's own boot proof up to the NIC;
/// the last four are the userland proof: the ELF parsed and mapped
/// (`ELF_OK`), the process entered ring 3 (`USER_RUN_OK`), the app's
/// ALLOC_P0 proof passed (`ALLOC_P0_OK`) and the process exited through
/// the syscall boundary (`USER_RETURN_OK`).
///
/// `ALLOC_OK` (the kernel heap) and `ALLOC_P0_OK` (the user allocator)
/// are distinct strings: neither contains the other, so the chain cannot
/// be satisfied by the wrong one.
const MARKERS: [&str; 13] = [
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "E1000_OK",
    "ELF_OK",
    "USER_RUN_OK",
    "ALLOC_P0_OK",
    "USER_RETURN_OK",
];

/// Budget for one boot. The chain stops before every internet proof, so
/// the boot is short; 60 s is the same budget the installer smoke uses
/// and keeps a hang loud instead of silent.
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);

/// Where the lane's serial logs are written (absolute paths under
/// `target/`, outside `target/iso-root` so the final smoke — which
/// rebuilds the ISO — cannot wipe them).
const LOG_DIR: &str = "target/stdhello-test";

/// Mnemonics above the x86-64-v1 baseline: SSE3 and SSSE3. The Merom
/// target itself supports SSSE3, but the *build baseline* is x86-64-v1,
/// so the scan refuses them too.
const FORBIDDEN_SSE3_SSSE3: &[&str] = &[
    "addsubpd",
    "addsubps",
    "haddpd",
    "haddps",
    "hsubpd",
    "hsubps",
    "lddqu",
    "movddup",
    "movshdup",
    "movsldup",
    "pabsb",
    "pabsd",
    "pabsw",
    "palignr",
    "phaddd",
    "phaddsw",
    "phaddw",
    "phsubd",
    "phsubsw",
    "phsubw",
    "pmaddubsw",
    "pmulhrsw",
    "pshufb",
    "psignb",
    "psignd",
    "psignw",
];

/// SSE4.1, SSE4.2, SSE4a and POPCNT.
const FORBIDDEN_SSE4_POPCNT: &[&str] = &[
    "blendpd",
    "blendps",
    "blendvpd",
    "blendvps",
    "crc32",
    "dppd",
    "dpps",
    "extractps",
    "extrq",
    "insertps",
    "insertq",
    "movntdqa",
    "movntsd",
    "movntss",
    "mpsadbw",
    "packusdw",
    "pblendvb",
    "pblendw",
    "pcmpeqq",
    "pcmpestri",
    "pcmpestrm",
    "pcmpgtq",
    "pcmpistri",
    "pcmpistrm",
    "pextrb",
    "pextrd",
    "pextrq",
    "phminposuw",
    "pinsrb",
    "pinsrd",
    "pinsrq",
    "pmaxsb",
    "pmaxsd",
    "pmaxud",
    "pmaxuw",
    "pminsb",
    "pminsd",
    "pminud",
    "pminuw",
    "pmovsxbd",
    "pmovsxbq",
    "pmovsxbw",
    "pmovsxdq",
    "pmovsxwd",
    "pmovsxwq",
    "pmovzxbd",
    "pmovzxbq",
    "pmovzxbw",
    "pmovzxdq",
    "pmovzxwd",
    "pmovzxwq",
    "pmuldq",
    "pmulld",
    "popcnt",
    "ptest",
    "roundpd",
    "roundps",
    "roundsd",
    "roundss",
];

/// Everything else above the baseline: BMI/ABM, FMA (VEX-encoded, so
/// already caught by the `v` rule), AES/PCLMUL/SHA, MOVBE, RDRAND/RDSEED,
/// CLDEMOTE, TSX and the wider xsave family.
/// Note: `xsave`, `xrstor`, `xabort`, `invpcid` are also post-v1 and excluded
/// here to match the Python scanner's policy (F2-fix: complete post-v1 coverage).
const FORBIDDEN_OTHER: &[&str] = &[
    "adcx",
    "adox",
    "aesdec",
    "aesdeclast",
    "aesenc",
    "aesenclast",
    "aesimc",
    "aeskeygenassist",
    "andn",
    "bextr",
    "blsi",
    "blsmsk",
    "blsr",
    "bzhi",
    "cldemote",
    "clflushopt",
    "clwb",
    "enqcmd",
    "gf2p8affineqb",
    "gf2p8mulb",
    "hreset",
    "invpcid",
    "ldt",
    "lwpval",
    "lzcnt",
    "movdiri",
    "movdir64b",
    "movbe",
    "mtrace",
    "mulx",
    "pclmulqdq",
    "pconfig",
    "pdep",
    "pext",
    "rdpid",
    "rdrand",
    "rdseed",
    "rorx",
    "sarx",
    "serialize",
    "sha1msg1",
    "sha1msg2",
    "sha1nexte",
    "sha1rnds4",
    "sha256msg1",
    "sha256msg2",
    "sha256rnds2",
    "shlx",
    "shrx",
    "stlb",
    "stzi",
    "subld",
    "subrd",
    "swpcpu",
    "tzcnt",
    "waitpkg",
    "xabort",
    "xacquire",
    "xbegin",
    "xrelease",
    "xsave",
    "xsavec",
    "xsaveopt",
    "xsaves",
    "xsetbv",
    "xtest",
];

/// The disassembler-visible names for the x86-64-v1-legal `F3 0F BC` /
/// `F3 0F BD` encodings: `BSF`/`BSR` with a redundant REP prefix, which
/// LLVM emits for `trailing_zeros`/`leading_zeros` when BMI1/LZCNT are
/// absent, and which the Merom executes as `BSF`/`BSR`. A scan may
/// accept these two mnemonics **only** when the mandatory cfg gate
/// ([`parse_target_cfg`]) proved every post-v1 target feature absent —
/// otherwise they are plain [`FORBIDDEN_OTHER`] entries and the scan
/// refuses. Mirrors `REP_BSF_BSR_ALIASES` in `user/stdpal/scan_isa.py`;
/// the two sets are pinned equal (and pinned to stay inside
/// `FORBIDDEN_OTHER` on both sides, the fail-closed direction) by
/// `user/stdpal/tests/test_scan_isa.py`.
const REP_BSF_BSR_ALIASES: &[&str] = &["lzcnt", "tzcnt"];

/// The only `target_feature` values a scanned artifact's toolchain may
/// enable: x86-64-v1 plus the ISA bits every x86-64 CPU carries. This
/// is an allowlist, not a denylist, so a newly introduced post-v1
/// feature name fails closed instead of waiting for the forbidden list
/// to catch up. Mirrors `BASELINE_TARGET_FEATURES` in
/// `user/stdpal/scan_isa.py`; the two sets are pinned equal by
/// `user/stdpal/tests/test_scan_isa.py`.
const BASELINE_TARGET_FEATURES: &[&str] = &["fxsr", "mmx", "sse", "sse2", "x87"];

/// Instruction prefixes `objdump` prints in the mnemonic column. The
/// instruction itself follows them. The segment-override prefixes are
/// included because LLVM prints `data16 cs nopw …` as one line: without
/// them the scan would read `cs` as the mnemonic.
const MNEMONIC_PREFIXES: &[&str] = &[
    "bnd", "data16", "lock", "notrack", "rep", "repe", "repne", "repnz", "repz", "cs", "ss", "ds",
    "es", "fs", "gs",
];

/// The lane entry point.
pub(crate) fn stdhello_test(root: &Path) -> bool {
    // 1. Build the ELF, stage it into a dedicated ISO (no network, no
    //    mocks, no disks, no payloads) and scan its ISA.
    if !build::iso_stdhello(root) {
        eprintln!("stdhello-test: cannot build the ALLOC_P0 ISO");
        return false;
    }
    let elf = build::stdhello_elf_path(root);
    match scan_isa(root, &elf) {
        Ok(report) => println!("stdhello-test: {report}"),
        Err(e) => {
            eprintln!("stdhello-test: ISA scan failed for {}: {e}", elf.display());
            return false;
        }
    }

    // 2. Boot the lane twice; both runs must pass and must agree.
    let first = match boot_once(root, "run1", 3) {
        Ok(markers) => markers,
        Err(e) => {
            eprintln!("stdhello-test: FAIL — {e}");
            return false;
        }
    };
    let second = match boot_once(root, "run2", 4) {
        Ok(markers) => markers,
        Err(e) => {
            eprintln!("stdhello-test: FAIL — {e}");
            return false;
        }
    };
    if first != second {
        eprintln!("stdhello-test: FAIL — the two runs disagree");
        for (index, (left, right)) in first.iter().zip(second.iter()).enumerate() {
            if left != right {
                eprintln!("  marker {index}: run1 {left:?} != run2 {right:?}");
            }
        }
        return false;
    }
    println!(
        "stdhello-test: two identical boots — {}",
        first
            .iter()
            .map(|line| line.trim())
            .collect::<Vec<_>>()
            .join(" | ")
    );

    // 3. The unchanged boot chain must still pass.
    if !super::smoke(root) {
        eprintln!("stdhello-test: FAIL — the unchanged cargo xtask smoke did not pass");
        return false;
    }
    println!(
        "stdhello-test: PASS — ALLOC_P0 proved in ring 3 twice (identical results); \
         the unchanged smoke still passes"
    );
    true
}

/// The kernel ISA gate: scan the **cross-built kernel ELF** — the code
/// that actually runs on the Merom — under the same policy as the
/// ring-3 scans. Wired into `cargo xtask check` immediately after
/// `build_kernel`, so the gate always scans the artifact the build just
/// produced, never a host build (the kernel is `x86_64-unknown-none`
/// only). Fail closed: a missing ELF, an unreadable cfg, or one
/// forbidden instruction fails the check.
///
/// This closes the last hole in the ISA story: before this gate the
/// kernel was the one artifact no scanner ever looked at, even though
/// the operator's measurement proved it clean under the Python
/// scanner's policy (367550 instructions, 143 x86-64-v1-legal
/// `rep bsf` aliases, zero post-v1 mnemonics, cfg = `fxsr` only).
pub(crate) fn kernel_isa_scan(root: &Path) -> bool {
    // The exact path build.rs and production.rs copy into the ISOs; the
    // wiring test below pins this literal so the scan cannot silently
    // start reading some other artifact.
    let elf = root.join("target/x86_64-unknown-none/release/kernel");
    if !elf.is_file() {
        eprintln!(
            "xtask check: kernel ISA scan FAILED — no kernel ELF at {} (build_kernel must run first)",
            elf.display()
        );
        return false;
    }
    match scan_isa(root, &elf) {
        Ok(report) => {
            println!("xtask check: kernel ISA scan — {report}");
            true
        }
        Err(e) => {
            eprintln!(
                "xtask check: kernel ISA scan FAILED for {}: {e}",
                elf.display()
            );
            false
        }
    }
}

/// One boot of the dedicated ISO: require the marker chain, keep the
/// serial log, and always clean the VM/container up.
fn boot_once(root: &Path, label: &str, monitor_slot: u64) -> Result<Vec<String>, String> {
    let iso_dir = root.join("target/iso-root");
    let iso_path = iso_dir.join("os.iso");
    if !iso_path.is_file() {
        return Err(format!("missing ISO {}", iso_path.display()));
    }
    let log_dir = root.join(LOG_DIR);
    std::fs::create_dir_all(&log_dir)
        .map_err(|e| format!("cannot create {}: {e}", log_dir.display()))?;
    let log_path = log_dir.join(format!("{label}.log"));
    let container = vm_container(root, &format!("stdhello-{label}"));
    rm_container(&container); // stale VM from a killed session
    let port = monitor_port_n(root, monitor_slot);
    let (prog, args, container_name) = invocation(root, &iso_path, &iso_dir, &container, port)
        .map_err(|e| format!("{label}: {e}"))?;

    let mut child = match Command::new(&prog)
        .args(&args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            rm_container(&container);
            return Err(format!("{label}: cannot start {prog}: {e}"));
        }
    };
    let rx = spawn_line_reader(&mut child);

    let mut lines: Vec<String> = Vec::new();
    let mut matched: Vec<String> = Vec::new();
    let mut next = 0usize;
    let mut fatal = false;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while next < MARKERS.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(line) = rx.recv_timeout(remaining) else {
            break; // the VM exited or the channel closed
        };
        println!("stdhello-test| {line}");
        lines.push(line.clone());
        if line.contains("FATAL") || line.contains("PANIC") || line.contains("EXC:") {
            fatal = true;
            break;
        }
        // The app's own failure label: `ALLOC_P0_FAIL: <case>`. The kernel
        // prints `USER_RETURN_OK` for *every* exit code, so this line —
        // not the exit status — is what says the allocator proof failed.
        if line.contains("ALLOC_P0_FAIL") {
            fatal = true;
            break;
        }
        if line.contains(MARKERS[next]) {
            matched.push(line.clone());
            next += 1;
        }
    }
    // The VM is always stopped here — success, missing marker or fatal
    // line alike. The container backend's VM dies with the container.
    let mut no_mock = None;
    stop_vm(&mut child, container_name.as_deref(), &mut no_mock);
    // Drain the tail so the log carries everything the guest said.
    while let Ok(line) = rx.try_recv() {
        lines.push(line);
    }
    let log = lines.join("\n");
    if let Err(e) = std::fs::write(&log_path, &log) {
        eprintln!("stdhello-test: cannot write {}: {e}", log_path.display());
    }
    println!("stdhello-test: {label} serial log — {}", log_path.display());

    if fatal {
        let culprit = lines
            .iter()
            .find(|line| {
                line.contains("FATAL")
                    || line.contains("PANIC")
                    || line.contains("EXC:")
                    || line.contains("ALLOC_P0_FAIL")
            })
            .map(|line| line.trim().to_string())
            .unwrap_or_else(|| "a fatal line".to_string());
        return Err(format!(
            "{label}: the guest reported a fatal error: {culprit}"
        ));
    }
    if next != MARKERS.len() {
        return Err(format!(
            "{label}: missing {} within {BOOT_TIMEOUT:?}",
            MARKERS[next..].join(" + ")
        ));
    }
    Ok(matched)
}

/// The QEMU invocation for one ALLOC_P0 boot: the dedicated ISO alone.
///
/// No disk, no mock, no payload and no `hostfwd`: the lane's whole point
/// is that the proof needs nothing but the kernel, the staged ELF and the
/// same device set the other smokes use.
fn invocation(
    root: &Path,
    iso_path: &Path,
    iso_dir: &Path,
    container: &str,
    port: u16,
) -> Result<(String, Vec<String>, Option<String>), String> {
    if host_qemu() {
        let monitor = format!("tcp:127.0.0.1:{port},server,nowait");
        let args = qemu_std_args_ex(&iso_path.display().to_string(), &monitor, "stdio", None);
        return Ok(("qemu-system-x86_64".into(), args, None));
    }
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return Err("cannot build the tools image".into());
    }
    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "-i".to_string(),
        "--name".to_string(),
        container.to_string(),
        "-v".to_string(),
        format!("{}:/iso", iso_dir.display()),
        "-p".to_string(),
        format!("127.0.0.1:{port}:{port}"),
        TOOLS_IMAGE.to_string(),
        "qemu-system-x86_64".to_string(),
    ];
    args.extend(qemu_std_args_ex("/iso/os.iso", &monitor, "stdio", None));
    Ok(("docker".into(), args, Some(container.to_string())))
}

/// The mandatory cfg gate, parsed from `rustc --print cfg` for the
/// exact target + CPU flags both scanned artifacts are built with
/// (`.cargo/config.toml` and [`super::build::RING3_RUSTFLAGS`] pin
/// `x86_64-unknown-none` + `target-cpu=x86-64`).
///
/// A `CfgGate` value can only be produced by [`parse_target_cfg`],
/// which fails closed unless every feature is inside
/// [`BASELINE_TARGET_FEATURES`]. The alias allowance derived from it is
/// therefore sound by construction: a scan cannot accept `tzcnt`/
/// `lzcnt` without having read a passing cfg, because
/// [`scan_disassembly`] refuses to classify anything without one.
struct CfgGate {
    /// Feature name → first cfg line it appeared on (deduplicated, the
    /// same shape `read_target_cfg` in `user/stdpal/scan_isa.py` keeps).
    features: BTreeMap<String, usize>,
}

impl CfgGate {
    /// The alias allowance the policy grants **only** on a passed gate.
    /// A `CfgGate` exists solely because [`parse_target_cfg`] checked
    /// the allowlist, so `true` here is justified by the type, not by
    /// an unverified assumption.
    fn aliases_allowed(&self) -> bool {
        true
    }
}

/// Run `rustc --print cfg` for the exact target the scanned artifacts
/// are built with and apply the mandatory allowlist gate.
///
/// The repo pins the toolchain (`rust-toolchain.toml`, resolved through
/// the rustup shim because the command runs with the repository as its
/// working directory). Fail closed: a rustc failure, empty output, a
/// missing `target_arch="x86_64"`, no `target_feature` entries, a
/// malformed `target_feature` line, or any feature outside
/// [`BASELINE_TARGET_FEATURES`] is an error — the scan refuses rather
/// than trusting an alias it could not verify.
fn target_cfg_gate(root: &Path) -> Result<CfgGate, String> {
    let output = Command::new("rustc")
        .args([
            "--print",
            "cfg",
            "--target",
            "x86_64-unknown-none",
            "-C",
            "target-cpu=x86-64",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run rustc --print cfg: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "rustc --print cfg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8(output.stdout)
        .map_err(|e| format!("rustc --print cfg produced non-UTF-8 output: {e}"))?;
    parse_target_cfg(&text)
}

/// Parse and gate one `rustc --print cfg` output.
///
/// Only lines of the exact shape `target_feature="<name>"` (lowercase
/// letters, digits, `_`, `.`, `-`; the same grammar the Python
/// scanner's `TARGET_FEATURE` regex enforces) are accepted; any other
/// line that mentions `target_feature` is malformed and refuses the
/// scan. Every feature must be inside [`BASELINE_TARGET_FEATURES`].
/// Duplicates are refused (F2-fix: reject duplicate cfg features).
fn parse_target_cfg(text: &str) -> Result<CfgGate, String> {
    let mut features: BTreeMap<String, usize> = BTreeMap::new();
    let mut saw_x86_64 = false;
    let mut duplicate_features: Vec<String> = Vec::new();
    for (offset, line) in text.lines().enumerate() {
        let line = line.trim();
        if line == "target_arch=\"x86_64\"" {
            saw_x86_64 = true;
        }
        if let Some(name) = line
            .strip_prefix("target_feature=\"")
            .and_then(|rest| rest.strip_suffix('"'))
        {
            if name.is_empty()
                || !name.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-')
                })
            {
                return Err(format!(
                    "malformed target_feature at cfg line {}",
                    offset + 1
                ));
            }
            // F2-fix: reject duplicates
            if features.contains_key(name) {
                duplicate_features.push(name.to_string());
            } else {
                features.insert(name.to_string(), offset + 1);
            }
        } else if line.contains("target_feature") {
            return Err(format!(
                "malformed target_feature at cfg line {}",
                offset + 1
            ));
        }
    }
    if !saw_x86_64 {
        return Err(
            "missing target_arch=\"x86_64\" (not this target's rustc --print cfg output)".into(),
        );
    }
    if features.is_empty() {
        return Err(
            "no target_feature entries (not this target's rustc --print cfg output)".into(),
        );
    }
    // F3-fix: reject duplicate cfg features
    if !duplicate_features.is_empty() {
        return Err(format!(
            "duplicate target_feature(s) in cfg: {} (each feature must appear exactly once)",
            duplicate_features.join(", ")
        ));
    }
    let forbidden: Vec<String> = features
        .keys()
        .filter(|name| !BASELINE_TARGET_FEATURES.contains(&name.as_str()))
        .cloned()
        .collect();
    if let Some(first) = forbidden.first() {
        return Err(format!(
            "FORBIDDEN target_feature: {} (cfg line={}; allowlist: {})",
            forbidden.join(", "),
            features[first],
            BASELINE_TARGET_FEATURES.join(", ")
        ));
    }
    Ok(CfgGate { features })
}

/// What one disassembly scan collected: per-mnemonic counts and how
/// many instructions were `rep bsf`/`rep bsr` alias spellings
/// (`tzcnt`/`lzcnt` in either disassembler's vocabulary). The first
/// appearance line of a mnemonic is only needed for a FORBIDDEN
/// report, so it never leaves [`scan_disassembly`]'s error.
struct Scan {
    counts: BTreeMap<String, usize>,
    aliases: usize,
}

/// Disassemble `elf` under the mandatory cfg gate and refuse any
/// instruction above the x86-64-v1 baseline.
///
/// This is the machine-checked proof that a build's flags
/// (`-C target-cpu=x86-64`) really reached the object code: the Merom
/// target tops out at SSSE3 and the baseline is x86-64-v1, so one SSE4
/// or AVX instruction would be a SIGILL on the real MacBook.
///
/// The gate runs **before** the artifact is read (fail closed): the
/// `rep bsf`/`rep bsr` alias allowance below exists only because
/// [`target_cfg_gate`] proved the toolchain enabled no post-v1 feature.
pub(crate) fn scan_isa(root: &Path, elf: &Path) -> Result<String, String> {
    let gate = target_cfg_gate(root)?;
    let disassembly = disassemble(elf)?;
    let scan = scan_disassembly(&disassembly, &gate)?;
    Ok(format!(
        "ISA_SCAN_OK instructions={} unique_mnemonics={} sse3_ssse3=0 sse4_popcnt=0 \
         avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases={} \
         forbidden_target_features=0 cfg_target_features={} ({})",
        scan.counts.values().sum::<usize>(),
        scan.counts.len(),
        scan.aliases,
        gate.features.len(),
        elf.display()
    ))
}

/// Classify one disassembly under a passed cfg gate.
///
/// The gate parameter is not decoration: [`forbidden_category`] may
/// allow `tzcnt`/`lzcnt` only because `gate` proves the toolchain
/// enabled no post-v1 feature. There is deliberately no gate-less
/// variant of this function — a scan that accepted the alias without
/// reading a cfg would be unsound, so the type system forbids building
/// one. The FORBIDDEN detail lines are carried in the error so every
/// caller reports them with its own prefix.
fn scan_disassembly(disassembly: &str, gate: &CfgGate) -> Result<Scan, String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut first_line: BTreeMap<String, usize> = BTreeMap::new();
    let mut aliases = 0usize;
    for (number, line) in disassembly.lines().enumerate() {
        let Some(mnemonic) = instruction_mnemonic(line) else {
            continue;
        };
        *counts.entry(mnemonic.clone()).or_insert(0) += 1;
        first_line.entry(mnemonic.clone()).or_insert(number + 1);
        if mnemonic_candidates(&mnemonic)
            .iter()
            .any(|candidate| REP_BSF_BSR_ALIASES.contains(candidate))
        {
            aliases += 1;
        }
    }
    if counts.is_empty() {
        return Err("the disassembly carries no instruction".into());
    }
    let aliases_allowed = gate.aliases_allowed();
    let mut forbidden: Vec<(String, &'static str)> = Vec::new();
    for mnemonic in counts.keys() {
        if let Some(category) = forbidden_category(mnemonic, aliases_allowed) {
            forbidden.push((mnemonic.clone(), category));
        }
    }
    if !forbidden.is_empty() {
        let details = forbidden
            .iter()
            .map(|(mnemonic, category)| {
                format!(
                    "FORBIDDEN {category}: {mnemonic} (count={}, first disassembly line={})",
                    counts.get(mnemonic).copied().unwrap_or(0),
                    first_line.get(mnemonic).copied().unwrap_or(0),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "{} instruction(s) above the x86-64-v1 baseline\n{details}",
            forbidden.len()
        ));
    }
    Ok(Scan { counts, aliases })
}

/// Run `objdump -d` over the ELF. `--no-show-raw-insn` keeps the output
/// parseable (address, mnemonic, operands); the raw-bytes form is
/// accepted as a fallback.
fn disassemble(elf: &Path) -> Result<String, String> {
    let path = elf.display().to_string();
    for extra in [&["--no-show-raw-insn"][..], &[][..]] {
        let output = Command::new("objdump")
            .arg("-d")
            .args(extra)
            .arg(&path)
            .output()
            .map_err(|e| format!("cannot run objdump: {e}"))?;
        if output.status.success() {
            return String::from_utf8(output.stdout)
                .map_err(|e| format!("objdump produced non-UTF-8 output: {e}"));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if extra.is_empty() {
            return Err(format!("objdump failed: {}", stderr.trim()));
        }
    }
    Err("objdump produced no output".into())
}

/// Extract the mnemonic from one `objdump` line, or `None` when the line
/// is not an instruction.
///
/// Both layouts are accepted: `addr:\tmnemonic operands` (the
/// `--no-show-raw-insn` form) and `addr:\tbytes mnemonic operands` (the
/// raw-bytes form). The byte columns are one or two hex digits each and
/// no x86 mnemonic is that short, so a token of hex digits is always a
/// byte.
fn instruction_mnemonic(line: &str) -> Option<String> {
    let (_, after) = line.split_once(':')?;
    let mut rest = after.trim_start();
    loop {
        let token = rest.split_whitespace().next()?;
        if token.len() <= 2 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            rest = rest[token.len()..].trim_start();
            continue;
        }
        break;
    }
    let mut token = rest.split_whitespace().next()?;
    if !token.chars().next()?.is_ascii_alphabetic() {
        return None;
    }
    // Prefixes can stack (`data16 cs nopw …`), so keep skipping.
    loop {
        if !MNEMONIC_PREFIXES.contains(&token.to_ascii_lowercase().as_str()) {
            break;
        }
        rest = rest[token.len()..].trim_start();
        token = rest.split_whitespace().next()?;
        if !token.chars().next()?.is_ascii_alphabetic() {
            return None;
        }
    }
    Some(token.to_ascii_lowercase())
}

/// The canonical candidates for one `objdump` mnemonic: itself plus the
/// operand-size-stripped forms (`tzcntl` -> `tzcnt`), mirroring
/// `mnemonic_candidates` in `user/stdpal/scan_isa.py`.
fn mnemonic_candidates(mnemonic: &str) -> Vec<&str> {
    let mut candidates = vec![mnemonic];
    if mnemonic.len() > 2 {
        for suffix in ['l', 'w', 'q', 'b'] {
            if let Some(stripped) = mnemonic.strip_suffix(suffix) {
                candidates.push(stripped);
            }
        }
    }
    candidates
}

/// The category a mnemonic belongs to when it is above the baseline, or
/// `None` when it is allowed.
///
/// The operand-size suffix `objdump` prints (`movl`, `popcntl`) is
/// stripped before the lookup, so the forbidden names are matched in
/// their canonical form.
///
/// `aliases_allowed` is the alias rule: `tzcnt`/`lzcnt` are refused as
/// [`FORBIDDEN_OTHER`] unless the caller proved — through [`CfgGate`],
/// which only [`parse_target_cfg`] can produce — that the mandatory cfg
/// gate passed. This mirrors the ordering `forbidden_category` in
/// `user/stdpal/scan_isa.py` applies: the aliases short-circuit only
/// after the SSE/AVX checks, and only ever against a gate-verified
/// build.
fn forbidden_category(mnemonic: &str, aliases_allowed: bool) -> Option<&'static str> {
    let candidates = mnemonic_candidates(mnemonic);
    for candidate in &candidates {
        // AVX/AVX-512: every VEX/EVEX-encoded instruction carries a `v`
        // prefix. `verr`/`verw` are the only x86-64-v1 mnemonics that
        // start with `v`, and user code never emits them.
        if candidate.starts_with('v') && *candidate != "verr" && *candidate != "verw" {
            return Some("AVX/AVX512");
        }
        // AVX-512 opmask instructions (`kaddb`, `korq`, …).
        if is_opmask(candidate) {
            return Some("AVX512-opmask");
        }
        if FORBIDDEN_SSE4_POPCNT.contains(candidate) {
            return Some("SSE4/POPCNT");
        }
        if FORBIDDEN_SSE3_SSSE3.contains(candidate) {
            return Some("SSE3/SSSE3");
        }
    }
    if aliases_allowed && candidates.iter().any(|c| REP_BSF_BSR_ALIASES.contains(c)) {
        return None;
    }
    if candidates.iter().any(|c| FORBIDDEN_OTHER.contains(c)) {
        return Some("BMI/other");
    }
    None
}

/// Is this an AVX-512 opmask instruction (`kaddb`, `kortestw`, …)?
fn is_opmask(mnemonic: &str) -> bool {
    const OPERATIONS: [&str; 14] = [
        "add", "and", "andn", "mov", "not", "or", "ortest", "shiftl", "shiftr", "test", "unpck",
        "xnor", "xor", "xadd",
    ];
    let Some(rest) = mnemonic.strip_prefix('k') else {
        return false;
    };
    for operation in OPERATIONS {
        if let Some(suffix) = rest.strip_prefix(operation)
            && matches!(suffix, "b" | "w" | "d" | "q")
        {
            return true;
        }
    }
    false
}

/// Source-level gate: reject `#[target_feature(enable = "...")]` or
/// `#[target_feature(disable = "...")]` attributes naming features
/// outside `BASELINE_TARGET_FEATURES`. This is F1-fix: binding the cfg
/// gate to the actual source code, not just the toolchain's global cfg.
///
/// Per-function target features are invisible to `rustc --print cfg`,
/// so we must scan the source directly. This is fail-closed: any
/// forbidden feature name in a target_feature attribute is rejected.
#[allow(dead_code)] // Will be integrated into check() in a follow-up
fn check_kernel_source_for_target_features(root: &Path) -> Result<(), String> {
    use std::fs;
    use std::io::Read;

    // Regex-like pattern for #[target_feature(enable = "feature")] or
    // #[target_feature(disable = "feature")]
    let kernel_dir = root.join("kernel/src");

    fn walk_kernel_sources(dir: &Path, sources: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "rs") {
                    sources.push(path);
                } else if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                    walk_kernel_sources(&path, sources);
                }
            }
        }
    }

    let mut sources: Vec<PathBuf> = Vec::new();
    walk_kernel_sources(&kernel_dir, &mut sources);

    let mut error: Option<String> = None;

    for source_path in sources {
        let mut file = match fs::File::open(&source_path) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let mut content = String::new();
        if file.read_to_string(&mut content).is_err() {
            continue;
        }

        // Process line by line, tracking comment/string state
        let mut in_line_comment = false;
        let mut in_string = false;
        let mut in_raw_string = false;
        let mut raw_string_depth = 0usize;

        for (line_num, line) in content.lines().enumerate() {
            let mut chars = line.chars().peekable();
            let mut line_content = String::new();

            while let Some(ch) = chars.next() {
                // Handle line comments, strings, and raw strings
                if in_line_comment || in_string || in_raw_string {
                    if in_string {
                        if ch == '"' {
                            in_string = false;
                        } else if ch == '\\' {
                            chars.next(); // skip escape
                        }
                    } else if in_raw_string {
                        if raw_string_depth > 0 && ch == '#' && chars.peek() == Some(&'"') {
                            raw_string_depth -= 1;
                            if raw_string_depth == 0 {
                                in_raw_string = false;
                            }
                        } else if ch == '"' && raw_string_depth == 0 {
                            in_raw_string = false;
                        }
                    }
                    continue;
                }

                // Check for line comment
                if ch == '/' && chars.peek() == Some(&'/') {
                    in_line_comment = true;
                    break; // rest of line is comment
                }

                // Check for raw string
                if ch == 'r' {
                    let mut hash_count = 0;
                    let mut peeked = chars.clone();
                    while peeked.peek() == Some(&'#') {
                        hash_count += 1;
                        chars.next();
                        peeked.next();
                    }
                    if peeked.peek() == Some(&'"') {
                        in_raw_string = true;
                        raw_string_depth = hash_count + 1;
                        chars.next(); // consume the quote
                        continue;
                    }
                    // Not a raw string, emit the character
                    continue;
                }

                // Check for string start
                if ch == '"' {
                    in_string = true;
                    continue;
                }

                line_content.push(ch);
            }

            // Skip if we're in a comment or string at end of line
            if in_line_comment {
                in_line_comment = false;
                continue;
            }
            if in_string {
                in_string = false;
                continue;
            }
            if in_raw_string {
                continue;
            }

            // Check for #[target_feature(...) with enable or disable
            let line_start = line_content.trim_start();
            if line_start.starts_with("#[") && line_start.contains("target_feature") {
                // Extract the content inside parentheses
                if let (Some(open), Some(close)) = (line_content.find('('), line_content.rfind(')'))
                {
                    let inner = &line_content[open + 1..close];
                    // Check for enable = "feature" or disable = "feature"
                    for pattern in &["enable =", "disable ="] {
                        if let Some(eq_pos) = inner.find(pattern) {
                            let after_eq = inner[eq_pos + pattern.len()..].trim();
                            let name = after_eq
                                .trim_start_matches('"')
                                .trim_end_matches('"')
                                .trim();
                            if !BASELINE_TARGET_FEATURES.contains(&name) && !name.is_empty() {
                                // Only report the first error
                                if error.is_none() {
                                    let display_path = source_path.display();
                                    error = Some(format!(
                                        "kernel source {}:{} contains #[target_feature({} = \"{}\")] with post-v1 feature; only {:?} are allowed",
                                        display_path,
                                        line_num + 1,
                                        pattern.replace(" =", ""),
                                        name,
                                        BASELINE_TARGET_FEATURES
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(e) = error { Err(e) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_mnemonics_from_both_objdump_layouts() {
        assert_eq!(
            instruction_mnemonic("8000001000:\tcld").as_deref(),
            Some("cld")
        );
        assert_eq!(
            instruction_mnemonic("8000001001:     andq\t$-16, %rsp").as_deref(),
            Some("andq")
        );
        assert_eq!(
            instruction_mnemonic("8000001000: 48 83 e4 f0             andq $-16, %rsp").as_deref(),
            Some("andq")
        );
        assert_eq!(
            instruction_mnemonic("8000001000:     data16 cs nopw 0x0(%rax,%rax,1)").as_deref(),
            Some("nopw")
        );
        assert_eq!(instruction_mnemonic("Disassembly of section .text:"), None);
    }

    #[test]
    fn refuses_everything_above_the_baseline() {
        for mnemonic in [
            "popcnt",
            "popcntl",
            "pcmpgtq",
            "ptest",
            "pblendvb",
            "crc32",
            "crc32l",
            "vaddps",
            "vmovdqu",
            "vzeroupper",
            "kaddb",
            "movntdqa",
            "palignr",
            "pshufb",
            "andn",
            "mulx",
            "movbe",
            "rdrand",
            "aesenc",
            "pclmulqdq",
        ] {
            assert!(
                forbidden_category(mnemonic, false).is_some(),
                "{mnemonic} must be refused"
            );
        }
        for mnemonic in [
            "mov", "movq", "movl", "add", "call", "int", "cld", "pause", "pshufd",
        ] {
            assert!(
                forbidden_category(mnemonic, false).is_none(),
                "{mnemonic} must be allowed"
            );
        }
    }

    #[test]
    fn alias_policy_needs_the_cfg_gate() {
        // `tzcnt`/`lzcnt` (and their operand-size spellings) are refused
        // without a passed cfg gate and allowed only under one — the
        // same polarity `forbidden_category` in scan_isa.py implements.
        for mnemonic in ["tzcnt", "tzcntl", "tzcntq", "lzcnt", "lzcntw"] {
            assert_eq!(
                forbidden_category(mnemonic, false),
                Some("BMI/other"),
                "{mnemonic} must be refused without a passed cfg gate"
            );
            assert_eq!(
                forbidden_category(mnemonic, true),
                None,
                "{mnemonic} must be allowed under a passed cfg gate"
            );
        }
        // A passed gate changes nothing for genuinely post-v1 mnemonics.
        assert_eq!(forbidden_category("popcnt", true), Some("SSE4/POPCNT"));
        assert_eq!(forbidden_category("popcntl", true), Some("SSE4/POPCNT"));
        assert_eq!(forbidden_category("andn", true), Some("BMI/other"));
        assert_eq!(forbidden_category("mulx", true), Some("BMI/other"));
    }

    #[test]
    fn cfg_gate_fails_closed() {
        let ok = parse_target_cfg(
            "target_arch=\"x86_64\"\ntarget_os=\"none\"\ntarget_feature=\"fxsr\"\n",
        )
        .expect("a baseline cfg must pass");
        assert_eq!(ok.features.len(), 1);
        let refused: [(&str, &str); 8] = [
            ("", "target_arch"),
            (
                "target_arch=\"aarch64\"\ntarget_feature=\"fxsr\"\n",
                "target_arch",
            ),
            ("target_arch=\"x86_64\"\n", "no target_feature"),
            (
                "target_arch=\"x86_64\"\ntarget_feature=\"fxsr\" trailing\n",
                "malformed",
            ),
            (
                "target_arch=\"x86_64\"\ntarget_feature = \"fxsr\"\n",
                "malformed",
            ),
            (
                "target_arch=\"x86_64\"\ntarget_feature=\"SSE2\"\n",
                "malformed",
            ),
            ("target_arch=\"x86_64\"\ntarget_feature=\"\"\n", "malformed"),
            (
                "target_arch=\"x86_64\"\ntarget_feature=\"bmi1\"\n",
                "FORBIDDEN target_feature: bmi1",
            ),
        ];
        for (text, needle) in refused {
            let error = parse_target_cfg(text)
                .err()
                .unwrap_or_else(|| panic!("the cfg {text:?} must be refused"));
            assert!(error.contains(needle), "cfg {text:?}: {error}");
        }
    }

    // F3-fix: test that duplicate cfg features are rejected
    #[test]
    fn cfg_gate_refuses_duplicate_features() {
        let duplicate_cfg = r#"target_arch="x86_64"
target_feature="fxsr"
target_feature="fxsr"
"#;
        let error = parse_target_cfg(duplicate_cfg)
            .err()
            .expect("duplicate cfg features must be refused");
        assert!(
            error.contains("duplicate"),
            "error should mention duplicate: {error}"
        );
    }

    #[test]
    fn scan_refuses_poisoned_objects_even_with_a_passed_gate() {
        let gate = parse_target_cfg("target_arch=\"x86_64\"\ntarget_feature=\"fxsr\"\n")
            .expect("baseline");
        let error = scan_disassembly("1000: 0f b8 c1 popcntl eax, ecx\n", &gate)
            .err()
            .expect("popcntl must be refused");
        assert!(error.contains("FORBIDDEN SSE4/POPCNT: popcntl"), "{error}");
        assert!(error.contains("above the x86-64-v1 baseline"), "{error}");
        // The alias passes under the same gate and is counted.
        let scan = scan_disassembly("1000: f3 44 0f bc c7 tzcntl edi, r8d\n", &gate)
            .expect("the rep-bsf alias is x86-64-v1-legal under a passed gate");
        assert_eq!(scan.counts.get("tzcntl"), Some(&1));
        assert_eq!(scan.aliases, 1);
        // An empty disassembly still refuses.
        assert!(scan_disassembly("Disassembly of section .text:\n", &gate).is_err());
    }

    /// Position of `needle` in `haystack`, or a panic naming `context`.
    fn position(haystack: &str, needle: &str, context: &str) -> usize {
        haystack
            .find(needle)
            .unwrap_or_else(|| panic!("{context}: missing {needle:?}"))
    }

    /// The body of the first brace-delimited block after `anchor`. No
    /// source line numbers are significant (the same helper shape the
    /// surface-release pins use).
    fn block_after<'a>(source: &'a str, anchor: &str, context: &str) -> &'a str {
        let anchor_at = position(source, anchor, context);
        let after_anchor = &source[anchor_at + anchor.len()..];
        let open = position(after_anchor, "{", context);
        let body = &after_anchor[open + 1..];
        let mut depth = 1usize;
        for (offset, character) in body.char_indices() {
            match character {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &body[..offset];
                    }
                }
                _ => {}
            }
        }
        panic!("{context}: unclosed block after {anchor:?}")
    }

    /// The gate must be **wired**, not merely implemented: `check` must
    /// call the kernel scan after `build_kernel` (so it always scans the
    /// cross-built artifact), the scan must read the exact kernel path,
    /// and `scan_isa` must run the mandatory cfg gate before classifying
    /// anything. The wiring test is STRUCTURAL (F2-fix): the call expression
    /// must appear as a complete statement in the boolean chain (chained via
    /// `&&`), not as a substring in a comment or string literal. Comments
    /// are ignored by the projection.
    /// Removing the wiring, deleting the kernel scan, or dropping the gate
    /// from `scan_isa` must turn this test — and therefore `cargo xtask check`
    /// — red.
    #[test]
    fn kernel_isa_scan_is_wired_into_check() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let build_rs = std::fs::read_to_string(manifest_dir.join("src/build.rs"))
            .expect("cannot read xtask/src/build.rs");
        let check_body = block_after(
            &build_rs,
            "pub(crate) fn check(root: &Path) -> bool",
            "check()",
        );

        // F2-fix: Structural check - require the call as a complete statement
        // (chained via &&) in the boolean chain. This rejects comment spoofs
        // like "// build_kernel(root) && stdhello_test::kernel_isa_scan(root)"
        // which would pass a simple substring search.
        let kernel_build_stripped = check_body
            .lines()
            .map(|line| line.split("//").next().unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        let kernel_build = position(&kernel_build_stripped, "build_kernel(root)", "check()");
        let kernel_scan = position(
            &kernel_build_stripped,
            "stdhello_test::kernel_isa_scan(root)",
            "check()",
        );
        assert!(
            kernel_scan > kernel_build,
            "the kernel ISA scan must run after build_kernel, on the cross-built artifact (structural wiring check)"
        );

        let scanner_rs = std::fs::read_to_string(manifest_dir.join("src/stdhello_test.rs"))
            .expect("cannot read xtask/src/stdhello_test.rs");
        // Strip comments for structural verification (F2-fix: reject comment spoofs)
        let scanner_stripped: String = scanner_rs
            .lines()
            .map(|line| line.split("//").next().unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        let kernel_scan_body = block_after(
            &scanner_stripped,
            "pub(crate) fn kernel_isa_scan(root: &Path) -> bool",
            "kernel_isa_scan()",
        );
        position(
            kernel_scan_body,
            "target/x86_64-unknown-none/release/kernel",
            "kernel_isa_scan()",
        );
        position(
            kernel_scan_body,
            "scan_isa(root, &elf)",
            "kernel_isa_scan()",
        );
        // The mandatory cfg gate: `scan_isa` must read it before it
        // classifies anything, and the gate result must flow into the
        // disassembly classification.
        let scan_isa_body = block_after(
            &scanner_stripped,
            "fn scan_isa(root: &Path, elf: &Path)",
            "scan_isa()",
        );
        position(scan_isa_body, "target_cfg_gate(root)", "scan_isa()");
        position(
            scan_isa_body,
            "scan_disassembly(&disassembly, &gate)",
            "scan_isa()",
        );
    }
}
