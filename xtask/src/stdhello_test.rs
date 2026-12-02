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
    "gf2p8affineqb",
    "gf2p8mulb",
    "hreset",
    "lzcnt",
    "movbe",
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
    "tzcnt",
    "waitpkg",
    "xacquire",
    "xrelease",
    "xsavec",
    "xsaveopt",
    "xsaves",
];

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
    match scan_isa(&elf) {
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

/// Disassemble `elf` and refuse any instruction above the x86-64-v1
/// baseline.
///
/// This is the machine-checked proof that the lane's build flags
/// (`-C target-cpu=x86-64`) really reached the object code: the Merom
/// target tops out at SSSE3 and the baseline is x86-64-v1, so one SSE4 or
/// AVX instruction would be a SIGILL on the real MacBook.
fn scan_isa(elf: &Path) -> Result<String, String> {
    let disassembly = disassemble(elf)?;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut first_line: BTreeMap<String, usize> = BTreeMap::new();
    for (number, line) in disassembly.lines().enumerate() {
        let Some(mnemonic) = instruction_mnemonic(line) else {
            continue;
        };
        *counts.entry(mnemonic.clone()).or_insert(0) += 1;
        first_line.entry(mnemonic).or_insert(number + 1);
    }
    if counts.is_empty() {
        return Err("the disassembly carries no instruction".into());
    }
    let mut forbidden: Vec<(String, &'static str)> = Vec::new();
    for mnemonic in counts.keys() {
        if let Some(category) = forbidden_category(mnemonic) {
            forbidden.push((mnemonic.clone(), category));
        }
    }
    if !forbidden.is_empty() {
        for (mnemonic, category) in &forbidden {
            eprintln!(
                "stdhello-test: FORBIDDEN {category}: {mnemonic} (count={}, first disassembly line={})",
                counts.get(mnemonic).copied().unwrap_or(0),
                first_line.get(mnemonic).copied().unwrap_or(0),
            );
        }
        return Err(format!(
            "{} instruction(s) above the x86-64-v1 baseline",
            forbidden.len()
        ));
    }
    Ok(format!(
        "ISA_SCAN_OK instructions={} unique_mnemonics={} sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 ({})",
        counts.values().sum::<usize>(),
        counts.len(),
        elf.display()
    ))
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

/// The category a mnemonic belongs to when it is above the baseline, or
/// `None` when it is allowed.
///
/// The operand-size suffix `objdump` prints (`movl`, `popcntl`) is
/// stripped before the lookup, so the forbidden names are matched in
/// their canonical form.
fn forbidden_category(mnemonic: &str) -> Option<&'static str> {
    let mut candidates = vec![mnemonic];
    if mnemonic.len() > 2 {
        for suffix in ['l', 'w', 'q', 'b'] {
            if let Some(stripped) = mnemonic.strip_suffix(suffix) {
                candidates.push(stripped);
            }
        }
    }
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
        if FORBIDDEN_OTHER.contains(candidate) {
            return Some("BMI/other");
        }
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
            "lzcnt",
            "tzcnt",
            "movbe",
            "rdrand",
            "aesenc",
            "pclmulqdq",
        ] {
            assert!(
                forbidden_category(mnemonic).is_some(),
                "{mnemonic} must be refused"
            );
        }
        for mnemonic in [
            "mov", "movq", "movl", "add", "call", "int", "cld", "pause", "pshufd",
        ] {
            assert!(
                forbidden_category(mnemonic).is_none(),
                "{mnemonic} must be allowed"
            );
        }
    }
}
