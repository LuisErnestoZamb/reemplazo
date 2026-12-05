//! xtask: build, package, and run the OS.
//!
//! Usage (from repo root): `cargo xtask <command>`
//!   check   fmt --check + clippy + host tests + kernel cross-build
//!   build   cross-compile the kernel (x86_64-unknown-none, release)
//!   user    cross-compile user-hello and copy it to boot/hello.elf
//!   iso     package target image as bootable ISO (GRUB i386-pc)
//!   smoke   boot the ISO headless; assert serial markers in order,
//!           then type a command through QEMU's monitor (KEYBOARD_OK)
//!   smoke-install  boot with a FAT16 source disk + a blank target disk;
//!           assert BLK_OK + FAT_OK + FS_WRITE_OK + FS_TREE_OK + INST_OK
//!           + GIT_CHECKOUT_OK + GIT_STORE_OK + GIT_PUSH_OK + NETINST_OK,
//!           verify the pushed pack on the host (git-pack + real git),
//!           then re-verify target.img on the host
//!   smoke-ssh  boot TWO VMs in one container: the first runs the sshd
//!           from its disk, the second authenticates and execs through
//!           QEMU's hostfwd (SSHD_OK + SSHD_EXEC_OK)
//!   smoke-git  boot the real user-git ELF; assert spawn/wait/IPC plus
//!           foreign-PID socket denial and stale generations
//!   run     build + iso + boot interactively (serial on stdio; keys
//!           can also be injected via the printed monitor address)
//!   desktoptest  boot the real ring-3 desktop; drive all four tabs with
//!           HMP sendkey and assert VGA cells, saved-file readback and two
//!           HTTP fixture pages (bounded VM/mock lifetime)
//!   wmtest  boot the kernel compositor; drive real HMP mouse/keyboard input
//!           and assert captured PPM pixels through shell return
//!   stdhello-test  boot the real `user/stdhello` ALLOC_P0 ELF; assert the
//!           page-backed allocator in ring 3 (exact errnos, no address
//!           reuse, EFAULT holes), twice with identical results, then the
//!           unchanged `smoke`
//!
//! Backends: grub-mkrescue always runs in the `reemplazo-tools` container
//! (no native macOS build). QEMU prefers a host `qemu-system-x86_64` and
//! falls back to the same container (Homebrew can't build QEMU on macOS 13).

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio, exit};
use std::sync::mpsc;
use std::time::{Duration, Instant};

mod abi;
#[cfg(test)]
mod bigstack_asm_test;
mod build;
mod desktop;
mod disk;
mod exit_guard;
mod git;
mod git_real;
mod gpui_font_guard;
mod log;
mod mocks;
mod production;
mod qemu;
mod stdhello_test;
mod surface_release_pins;
mod ual6_pins;
mod userland_guard;
mod wmtest;

use build::{build_kernel, build_user, check, iso, iso_inner};
use disk::{
    DISK_IMAGE_BYTES, README_CONTENT, verify_installed_image, verify_pushed_pack, write_disk_image,
    write_fat16_image, write_target_image,
};
use log::{logtest, provision_log, read_log};
use mocks::{serve_chat_mock, write_chat_mock};
use qemu::{
    Invocation, host_qemu, qemu_invocation, qemu_invocation_disk, qemu_std_args_ex,
    qemu_std_args_fw, rm_container, stop_vm,
};

/// Containerized grub-mkrescue + qemu-system-x86_64 (tools/Dockerfile).
const TOOLS_IMAGE: &str = "reemplazo-tools";
/// Boot-phase budget: every serial marker up to `SHELL_OK` must appear
/// within this. The keyboard phase afterwards has its own deadline
/// Boot-phase budget for `smoke-install`: everything the plain smoke
/// does **plus** the two-disk work (full depth-1 git checkout of ~114
/// files onto FAT16, the I1 install, and the I2 network install
/// writing a ~2 MiB kernel through single-sector PIO — the
/// multi-sector DRQ handshake is deliberately never assumed). 30 s
/// proved too tight the day the kernel crossed 2 MiB; 60 s keeps the
/// failure mode honest (the guest is still *working*, not hung — every
/// poll/socket wait has its own bound).
/// Budget for the installer chain; its cost grows with the repository's
/// file count. Measured guest phases on the current tree were ≈ 55 s for
/// boot + network + git fetch (a 1,644,690-byte pack over TLS), ≈ 34 s for
/// checkout (333 files / 94 dirs), ≈ 11 s for the store (426 loose objects,
/// the index, and 95 rebuilt trees), ≈ 3 s for fresh-mount verification, and
/// ≈ 4 s to encode the push pack before the refusal at 108.1 s. The push
/// POST, network installer, host `git index-pack --strict`, and second QEMU
/// boot still follow. 300 s leaves headroom; each poll/socket wait retains
/// its own deadline, so a genuinely hung guest still fails loudly.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
/// ([`KEYBOARD_PHASE_TIMEOUT`]) because it starts only once the shell
/// is up.
const SMOKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Budget for `smoke_user`, which includes real GitHub/SSH/AI phases.
/// 60 s gives headroom over the base 30 s smoke; pinned below by
/// `smoke_user_budget_exceeds_smoke_budget`.
const SMOKE_USER_TIMEOUT: Duration = Duration::from_secs(60);
/// Budget for connecting to QEMU's monitor, typing `echo KEYBOARD_OK`
/// with `sendkey`, and waiting for the shell's output. QEMU paces its
/// input queue at ~10 ms per press/delay/release (≈1 s for the
/// 17-key sequence), so this is generous headroom for a phase that
/// should take about a second.
const KEYBOARD_PHASE_TIMEOUT: Duration = Duration::from_secs(15);
/// Budget for the I1b **disk-boot phase**: boot `target.img` alone (no
/// ISO), GRUB from disk, then the installed kernel's whole boot chain
/// up to `SHELL_OK` — the network phases (DNS/git fetch/TLS/SSH) are
/// the slow part and dominate, exactly as in the ISO smoke's 30 s. 45 s
/// is that budget plus the slower CD-less disk read and margin; the
/// failure mode stays loud (the marker dump) rather than a silent hang.
const DISK_BOOT_TIMEOUT: Duration = Duration::from_secs(45);
/// Markers asserted from the target-boot serial. Chosen to prove the
/// **whole chain is really running from the installed disk**, not just
/// that GRUB printed something:
///
/// - `BOOT_OK` — GRUB (from LBA0/core.img on the target) handed over a
///   valid multiboot2 MBI to the kernel loaded from p2's `/KERNEL.ELF`;
/// - `VGA_OK` — the text mirror works in that handoff;
/// - `MEM_OK` / `ALLOC_OK` — the frame allocator and kernel heap came
///   up from the same MBI (no ISO, no source disk);
/// - `RTC_OK` — port I/O after interrupts;
/// - `PCI_OK` — the machine scan;
/// - `E1000_OK` — the NIC the chain needs (this is the marker missing
///   if the disk-boot QEMU's device set ever drifts);
/// - `SHELL_OK` — the kernel reached its idle shell *after* the full
///   fail-closed boot chain (DHCP/DNS/TLS/git/SSH, TUI/editor/AI).
///   The markers not listed (`NET_OK`… `AI_EDIT_OK`) are still asserted
///   implicitly: `SHELL_OK` cannot print unless every
///   earlier phase passed (each one halts on failure), and the dump on
///   failure shows exactly where it stopped.
///
/// Not asserted: `USB_KBD_OK` (present, but the keyboard proof belongs
/// to `smoke`'s sendkey phase) and every disk marker (`BLK_OK`, `FAT_OK`,
/// `INST_OK`, …): the installed LBA0 is GRUB `boot.img`, so
/// `ata::probe` correctly finds no installer source magic and the
/// installer stays silent — the neutrality rule, observed here from the
/// other side.
const DISK_BOOT_MARKERS: [&str; 9] = [
    "BOOT_OK", "VGA_OK", "FB_OK", "MEM_OK", "ALLOC_OK", "RTC_OK", "PCI_OK", "E1000_OK", "SHELL_OK",
];

/// Hash of the checkout path — the stable per-checkout discriminator.
/// `DefaultHasher::new()` uses fixed keys, so the same directory always
/// maps to the same value; parallel git worktrees (one per milestone)
/// therefore never collide.
fn checkout_hash(root: &Path) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    hasher.finish()
}

/// Container name unique to this checkout: `rm_container` works by
/// name, so parallel git worktrees must not force-remove each other's
/// VMs.
fn vm_container(root: &Path, kind: &str) -> String {
    format!("reemplazo-{kind}-{:016x}", checkout_hash(root))
}

/// Host TCP port for QEMU's HMP monitor, unique per checkout (same
/// hash as [`vm_container`]) and inside the dynamic/private range so
/// it does not tread on well-known services. The same value is
/// published by Docker (`-p 127.0.0.1:PORT:PORT`) and used by
/// [`type_echo_command`] to connect.
fn monitor_port(root: &Path) -> u16 {
    monitor_port_n(root, 0)
}

/// The same port with an offset — the two-VM harness gives each QEMU
/// its own monitor (only the client VM's is published to the host).
fn monitor_port_n(root: &Path, n: u64) -> u16 {
    49152 + ((checkout_hash(root).wrapping_add(n)) % 16384) as u16
}

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    let root = repo_root();
    if cmd == "chat-mock" {
        // Internal subcommand: the host-backend mock server (spawned
        // by qemu_invocation, see spawn_chat_mock). Never fails the
        // caller's argument check.
        serve_chat_mock(&root);
        return;
    }
    let ok = match cmd.as_str() {
        "check" => check(&root),
        "build" => build_kernel(&root),
        "user" => build_user(&root),
        "smoke-user" => smoke_user(&root),
        "smoke-git" => git::smoke_git(&root),
        "smoke-production" => production::smoke_production(&root),
        "demo" => demo_qemu(&root),
        "shelltest" => shelltest(&root),
        "desktoptest" => desktop::desktoptest(&root),
        "wmtest" => wmtest::wmtest(&root),
        "stdhello-test" => stdhello_test::stdhello_test(&root),
        "iso" => iso(&root),
        "smoke" => smoke(&root),
        "smoke-install" => smoke_install(&root),
        "smoke-ssh" => smoke_ssh(&root),
        "smoke-git-real" => git_real::smoke_git_real(&root),
        "smoke-netinstall-real" => smoke_netinstall_real(&root),
        "run" => run(&root),
        "hwtest" => hwtest(&root),
        "provisionlog" => provision_log(&root),
        "readlog" => read_log(&root),
        "logtest" => logtest(&root),
        _ => {
            eprintln!(
                "usage: cargo xtask <check|build|user|iso|smoke|smoke-user|smoke-git|smoke-git-real|smoke-production|smoke-install|smoke-ssh|smoke-netinstall-real|run|hwtest|demo|shelltest|desktoptest|wmtest|stdhello-test|provisionlog|readlog|logtest>"
            );
            false
        }
    };
    if !ok {
        exit(1);
    }
}

fn repo_root() -> PathBuf {
    // xtask lives at <root>/xtask/src/main.rs.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live one level below the repo root")
        .to_path_buf()
}

fn sh(root: &Path, program: &str, args: &[&str]) -> bool {
    let status = Command::new(program).args(args).current_dir(root).status();
    match status {
        Ok(s) if s.success() => true,
        Ok(s) => {
            eprintln!("xtask: `{program} {}` failed with {s}", args.join(" "));
            false
        }
        Err(e) => {
            eprintln!("xtask: failed to run `{program}`: {e}");
            false
        }
    }
}

fn run(root: &Path) -> bool {
    if !iso(root) {
        return false;
    }
    let iso_path = root.join("target/iso-root/os.iso");
    let Some((prog, args, container, mut mock)) =
        qemu_invocation(root, &iso_path, &vm_container(root, "run"), &[], &[])
    else {
        return false;
    };
    if let Some(name) = &container {
        rm_container(name); // stale VM from a previous Ctrl-C
    }
    // The keyboard path besides the serial console: inject keys through
    // QEMU's HMP monitor (`sendkey`), e.g.
    //   printf 'sendkey h\nsendkey i\nret\n' | nc 127.0.0.1 <port>
    // Letters are key names as-is, `spc` is space, `ret` is Enter and
    // `shift-k` types an uppercase K (QEMU's QKeyCode names).
    let port = monitor_port(root);
    println!("xtask: QEMU monitor on 127.0.0.1:{port} — type keys with e.g.");
    println!("  printf 'sendkey h\\nsendkey i\\nret\\n' | nc 127.0.0.1 {port}");
    let status = Command::new(&prog).args(&args).current_dir(root).status();
    if let Some(name) = &container {
        rm_container(name);
    }
    if let Some(mock) = mock.as_mut() {
        let _ = mock.kill();
        let _ = mock.wait();
    }
    match status {
        Ok(s) if s.success() => true,
        Ok(s) => {
            eprintln!("xtask: qemu exited with {s}");
            false
        }
        Err(e) => {
            eprintln!("xtask: cannot start {prog}: {e}");
            false
        }
    }
}

/// `cargo xtask smoke-netinstall-real` — host-side **preflight** for the
/// real HTTPS payload source used by `install::netprove_https`
/// (docs/installer.md §8.8). It is deliberately NOT a QEMU smoke: the
/// kernel entry point is opt-in (the shell/hardware integrator wires
/// it), so this command only proves the endpoint's *current* shape with
/// the exact headers the kernel will send — status 200, raw media type,
/// no redirect — and prints what is still required for the end-to-end
/// hardware proof. No mocks, no credentials, no disk is touched and no
/// existing smoke marker is affected.
fn smoke_netinstall_real(_root: &Path) -> bool {
    // Duplicated on purpose: host crates cannot depend on the kernel.
    const URL: &str =
        "https://api.github.com/repos/LuisErnestoZamb/reemplazo/contents/payload.tar?ref=main";
    println!("smoke-netinstall-real: endpoint {URL}");
    println!(
        "smoke-netinstall-real: GET with User-Agent + Accept: application/vnd.github.raw, no credentials"
    );
    let output = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "20",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code} %{content_type} %{num_redirects}",
            "-H",
            "Accept: application/vnd.github.raw",
            "-H",
            "User-Agent: reemplazo-netinstall/0.1",
            "-H",
            "X-GitHub-Api-Version: 2022-11-28",
            URL,
        ])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(e) => {
            eprintln!("smoke-netinstall-real: cannot run curl: {e}");
            return false;
        }
    };
    if !output.status.success() {
        eprintln!(
            "smoke-netinstall-real: curl failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return false;
    }
    let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
    println!("smoke-netinstall-real: status/content-type/redirects = {line}");
    let fields: Vec<&str> = line.split_whitespace().collect();
    let ok = fields.first() == Some(&"200")
        && fields.last() == Some(&"0")
        && fields.iter().any(|f| f.contains("raw"));
    if ok {
        println!(
            "smoke-netinstall-real: PASS (host preflight only) — kernel TLS/JSON/tar path \
             still needs the payload published at that path and a real-hardware run"
        );
    } else if fields.first() == Some(&"404") {
        eprintln!(
            "smoke-netinstall-real: 404 — publish payload.tar at that repo path before \
             the real installer can fetch it; the mock netprove remains the CI gate"
        );
    } else {
        eprintln!(
            "smoke-netinstall-real: FAIL — expected HTTP 200 with the raw media type and zero redirects"
        );
    }
    ok
}

/// Machine-checked boot test: boot the ISO headless and require each
/// milestone's serial marker in order: Multiboot2/framebuffer/memory/heap,
/// RTC/PCI/UHCI keyboard, e1000/ARP/IPv4/ICMP/DHCP/DNS/TCP/TLS/HTTP,
/// git fetch/push, SSH KEX/auth, interrupts, the A1 screen layer, the A2
/// editor, the A3/A5 AI chat+editor integration, the serial shell and the
/// HMP-injected keyboard echo. The four former browser markers were removed
/// by explicit user request; all other assertions remain fail-closed.
///
/// `KEYBOARD_OK` must be the shell's exact echo output, not the input echo.
/// The QEMU/slirp constants, network requirements, and local AI mock policy
/// are documented in AGENTS.md. This test also fails on broken boot, VGA,
/// paging, MBI parsing, DMA, driver, parser, renderer, or keyboard paths.
///
/// It runs **without a disk**, so the `ata::probe` that sits between
/// `PCI_OK` and `E1000_OK` stays silent here.
/// `cargo xtask hwtest` — prove the **hardware bring-up path** in
/// QEMU: the ISO carries the `sshd` multiboot2 module, so the kernel
/// skips the smoke chain, takes a static address (plus the slirp one,
/// so `hostfwd` reaches it), serves sshd on guest :2222 and serves
/// **netlog** on guest :2224 (the serial ring over TCP); xtask then
/// runs the container's **real OpenSSH client** through
/// `hostfwd=tcp:0.0.0.0:2223-:2222` and requires the exec output,
/// and connects to `hostfwd=tcp:0.0.0.0:2224-:2224` to require the
/// known boot lines out of the netlog stream (`hwtest: netlog PASS
/// — <n> bytes`). Both are required for this harness to PASS. The
/// server's serial (with every drop/auth reason — the exact
/// diagnosis the real MacBook needs) is printed live as `hwtest| …`.
fn hwtest(root: &Path) -> bool {
    if !iso_inner(root, true, false, false, false) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let container = vm_container(root, "hwtest");
    rm_container(&container); // stale VM from a killed session
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }
    let args = qemu_std_args_fw(
        "/iso/os.iso",
        &format!("tcp:127.0.0.1:{},server,nowait", monitor_port(root)),
        "stdio",
        // Two forwards on the same slirp netdev: the sshd repro
        // harness (:2223 → guest :2222) and netlog (:2224 → guest
        // :2224, the serial ring over TCP).
        &[("0.0.0.0", 2223, 2222), ("0.0.0.0", 2224, 2224)],
    );
    let mut docker_args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "-i".into(),
        "--name".into(),
        container.clone(),
        "-v".into(),
        format!("{}:/iso", iso_dir.display()),
        TOOLS_IMAGE.into(),
        "sh".into(),
        "-c".into(),
        String::from("exec qemu-system-x86_64 \"$@\""),
        "qemu-system-x86_64".into(),
    ];
    docker_args.extend(args.iter().cloned());
    let mut child = match Command::new("docker")
        .args(&docker_args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!("xtask hwtest: cannot start docker: {e}");
            rm_container(&container);
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);
    let mut collected: Vec<String> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut listening = false;
    while let Ok(line) = rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ) {
        println!("hwtest| {line}");
        collected.push(line.clone());
        if line.contains("SSHD_LISTEN_OK") {
            listening = true;
            break;
        }
        if line.contains("FATAL") {
            break;
        }
    }
    let mut ok = false;
    let mut netlog_ok = false;
    if listening {
        // 0. netlog first (milestone netlog): the serial ring served
        //    over TCP on guest :2224. The kernel is inside the sshd
        //    accept window below — polling the stack, which is exactly
        //    what pumps the ring — so the history (boot lines) plus a
        //    live tail are available right now.
        match netlog_probe(&container) {
            Ok(bytes) => {
                netlog_ok = true;
                println!("hwtest: netlog PASS — {bytes} bytes over 2 sessions");
            }
            Err(e) => eprintln!("hwtest: netlog FAIL — {e}"),
        }
        // 1. An abrupt mid-KEX connection (open the TCP stream, say
        //    nothing, hang up): the server's step deadline fires and
        //    stores the failure reason — the input the banner replay
        //    below must surface. Keeps the failure path exercised on
        //    every run.
        let _ = Command::new("docker")
            .args([
                "exec",
                &container,
                "bash",
                "-c",
                "exec 3<>/dev/tcp/127.0.0.1/2223 && sleep 0.3 && exec 3>&-",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // 2. Let the server's step deadline (OP_DEADLINE_MS = 10 s)
        //    fire and `remember_fail` before the replay connection.
        std::thread::sleep(Duration::from_secs(12));
        // 3. Drain the server's serial CONTINUOUSLY while the interop
        //    runs: each failed attempt's reason (step deadline = 10 s)
        //    must land in this log even when it fires seconds later.
        eprintln!("hwtest-diag: collector starting");
        let collector = std::thread::spawn(move || {
            let mut during = Vec::new();
            let mut quiet = 0u32;
            loop {
                match rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(line) => {
                        quiet = 0;
                        println!("hwtest| {line}");
                        during.push(line);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        quiet += 1;
                        // The interop's last phase can be quiet; stop
                        // only after 30 s of silence (well past it).
                        if quiet >= 15 {
                            eprintln!("hwtest-diag: collector quiet-exit");
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        eprintln!("hwtest-diag: collector DISCONNECTED (all senders gone)");
                        break;
                    }
                }
            }
            during
        });
        ok = run_openssh_interop(&container, "2223");
        // Remote console: only meaningful once the interop proved the
        // auth/exec path; two extra exec sessions on the same server.
        if ok {
            ok = run_openssh_sh(&container, "2223");
        }
        if let Ok(extra) = collector.join() {
            eprintln!("hwtest-diag: collector delivered {} lines", extra.len());
            collected.extend(extra);
        } else {
            eprintln!("hwtest-diag: collector panicked");
        }
    } else {
        eprintln!("hwtest: the kernel never printed SSHD_LISTEN_OK");
    }
    let _ = child.kill();
    let _ = child.wait();
    rm_container(&container);
    if ok && netlog_ok {
        println!(
            "hwtest: PASS — real OpenSSH authenticated over hostfwd; netlog served the serial ring"
        );
    } else if ok {
        eprintln!("hwtest: FAIL — OpenSSH interop passed but netlog did not (see above)");
    } else {
        eprintln!("hwtest: FAIL — see the hwtest| server lines above");
        for line in &collected {
            if line.contains("sshd") || line.contains("FATAL") || line.contains("hw:") {
                eprintln!("hwtest| {line}");
            }
        }
    }
    ok && netlog_ok
}

/// One netlog session: connect to the guest's serial-over-TCP port
/// from **inside** the container (`hostfwd=tcp:0.0.0.0:2224-:2224`
/// binds the container's own interfaces, so `/dev/tcp/127.0.0.1:2224`
/// reaches it) and read for `secs` bounded seconds — the stream never
/// ends on its own (the server keeps streaming the live tail until
/// the client hangs up, which is what `timeout … cat` does), so the
/// timeout kill is the *expected* end of an open-ended stream and the
/// verdict is the content, not the exit status.
///
/// Returns the byte count when the stream carries a known boot line
/// (`hw: bring-up mode` or `BOOT_OK`); a detailed error — bytes
/// received plus the first lines — otherwise. `session` names the
/// attempt in the error (the second connection is the regression the
/// live hardware hit: after one client comes and goes the service
/// must still deliver bytes to the next one).
fn netlog_session(container: &str, session: &str, secs: u32) -> Result<usize, String> {
    // bash provides /dev/tcp (the same idiom the sshd phases use),
    // coreutils provides `timeout`. Exit 11 = connect refused.
    let script = format!("exec 3<>/dev/tcp/127.0.0.1/2224 || exit 11; timeout {secs} cat <&3");
    let out = match Command::new("docker")
        .args(["exec", container, "bash", "-c", &script])
        .output()
    {
        Ok(out) => out,
        Err(e) => return Err(format!("{session}: cannot run docker exec: {e}")),
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.stdout.is_empty() {
        return Err(format!(
            "{session}: 0 bytes received (status: {}; stderr: {})",
            out.status,
            stderr.trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    if !text.contains("hw: bring-up mode") && !text.contains("BOOT_OK") {
        let head: String = text.lines().take(8).map(|l| format!("  {l}\n")).collect();
        return Err(format!(
            "{session}: {} bytes received but no known boot line; first lines:\n{head}",
            out.stdout.len()
        ));
    }
    Ok(out.stdout.len())
}

/// The netlog phase: **two fast connect-and-hang-up rounds** followed
/// by **two reading sessions** against the guest's serial-over-TCP
/// port.
///
/// The fast rounds are what `nc -z` does on the live MacBook: the
/// handshake's final ACK and the FIN arrive back-to-back, and with
/// the accept loop napping between IRQ0 ticks the server can process
/// both in a *single* stack poll — it then never observes
/// `Established` and, with the old `pump`, never re-listens (the
/// session-reset was gated on `netlog_streaming`). Every later
/// connection was refused → "0 bytes". The reading sessions prove the
/// normal history-then-tail stream works *after* those fast clients
/// came and went (session 2 is the reconnect the single-session
/// harness never covered).
///
/// Returns the total byte count across both reading sessions; a
/// detailed error naming the failing phase otherwise.
fn netlog_probe(container: &str) -> Result<usize, String> {
    // Fast connect + immediate close, no read: two rounds (if the
    // first wedges the listener, the second round's refused connect
    // is the error that reports it). Exit 11 = connect refused.
    for round in 1..=2 {
        let script = "exec 3<>/dev/tcp/127.0.0.1/2224 || exit 11; exec 3>&-";
        let out = Command::new("docker")
            .args(["exec", container, "bash", "-c", script])
            .output()
            .map_err(|e| format!("fast close {round}: cannot run docker exec: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "fast close {round}: connect failed (status: {}; stderr: {}) — the listener died after a previous client came and went",
                out.status,
                stderr.trim()
            ));
        }
        // Let the server's next poll (≤ one IRQ0 tick away) process
        // our FIN and re-listen before dialing again: without the
        // fix this sleep cannot help (nothing ever re-listens), with
        // it 500 ms is a 50× margin over the ~10 ms poll cadence.
        std::thread::sleep(Duration::from_millis(500));
    }
    let first = netlog_session(container, "session 1", 4)?;
    // Give the server one poll round to process our FIN and re-listen
    // before dialing again (a same-instant reconnect would race the
    // state machine rather than test it).
    std::thread::sleep(Duration::from_secs(1));
    let second = netlog_session(container, "session 2", 8)?;
    Ok(first + second)
}

/// Userland smoke: boots the dedicated ISO with the `hello` userland
/// module and asserts the hito-1 markers (ELF_OK, USER_RUN_OK,
/// SYSCALL_OK, USER_RETURN_OK) plus hito 2 (SCHED_RR_OK, USER_YIELD_OK,
/// USER_FAULT_OK) after the unchanged boot chain.
/// QEMU repro of the MacBook `reemplazo-user` GRUB entry (hello+demo,
/// no sshd): prints the full serial so a triple fault / hang is visible.
fn demo_qemu(root: &Path) -> bool {
    if !iso_inner(root, false, true, true, false) {
        return false;
    }
    let iso_root = root.join("target/iso-root");
    // The editor needs a volume to open /NOTES.TXT on: the same FAT16
    // image the FS milestones use (its installer magic also exercises
    // the boot proofs that run before the demo branch).
    let disk = iso_root.join("disk.img");
    if let Err(e) = write_disk_image(&disk) {
        eprintln!("demo: cannot create the disk image: {e}");
        return false;
    }
    let container = vm_container(root, "demo");
    rm_container(&container);
    let port = monitor_port(root);
    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "-i".to_string(),
        "--name".to_string(),
        container.clone(),
        "-v".to_string(),
        format!("{}:/iso", iso_root.display()),
        // Publish the monitor so the typing phase can reach it (the
        // same pattern as `qemu_invocation` / `shelltest`).
        "-p".to_string(),
        format!("127.0.0.1:{port}:{port}"),
        TOOLS_IMAGE.to_string(),
        "qemu-system-x86_64".to_string(),
    ];
    args.extend(qemu_std_args_ex("/iso/os.iso", &monitor, "stdio", None));
    args.push("-drive".to_string());
    args.push("file=/iso/disk.img,if=ide,format=raw".to_string());
    let mut child = match Command::new("docker")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("demo: docker: {e}");
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut ok = false;
    let mut typed = false;
    let mut saved_seen = false;
    while let Ok(line) = rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ) {
        println!("demo| {line}");
        if line.contains("demo mode") || line.contains("USER_RUN_OK") {
            ok = true;
        }
        // Editor end-to-end: once the user process has finished its
        // proofs and entered the interactive editor, type "hi" into it
        // and press Esc (save & exit). The saved-bytes line proves
        // NR_KEY_READ -> editor -> gap insert -> FS write-back.
        if ok && !typed && line.contains("USER_EDITOR_OK") {
            std::thread::sleep(Duration::from_millis(2500));
            if type_line(root, "hi", Instant::now() + Duration::from_secs(10)) {
                std::thread::sleep(Duration::from_millis(800));
                typed = type_escape(root, Instant::now() + Duration::from_secs(10));
            }
        }
        if line.contains("uedit: saved") {
            saved_seen = true;
            break;
        }
        if line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC") {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    rm_container(&container);
    if !saved_seen {
        eprintln!("demo: the editor never reported a save (typed={typed})");
    }
    ok && saved_seen
}

/// Press Esc in the guest through the HMP monitor (the editor's
/// save-and-exit key).
fn type_escape(root: &Path, deadline: Instant) -> bool {
    let addr = ("127.0.0.1", monitor_port(root));
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(s) => break s,
            Err(_e) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("demo: monitor unreachable for esc: {e}");
                return false;
            }
        }
    };
    writeln!(stream, "sendkey esc").is_ok()
}

/// Map one ASCII char to QEMU's `QKeyCode` name (`sendkey <key>`):
/// letters and digits as-is, `spc` space, `minus`/`dot`/`slash`, `:`
/// as `shift-semicolon`, and `shift-<key>` for uppercase and `_`. Unknown characters fail the
/// caller instead of silently typing the wrong line.
fn key_names(line: &str) -> Option<Vec<String>> {
    let mut keys = Vec::new();
    for ch in line.chars() {
        keys.push(match ch {
            'a'..='z' | '0'..='9' => ch.to_string(),
            'A'..='Z' => format!("shift-{}", ch.to_ascii_lowercase()),
            ' ' => "spc".into(),
            '-' => "minus".into(),
            '_' => "shift-minus".into(),
            '.' => "dot".into(),
            '/' => "slash".into(),
            ':' => "shift-semicolon".into(),
            _ => return None,
        });
    }
    keys.push("ret".into()); // Enter executes the line
    Some(keys)
}

/// Type an arbitrary line into the guest through the HMP monitor
/// (bounded connect — the monitor may not be listening yet). Unlike
/// [`type_echo_command`] this is not hardcoded to one command.
fn type_line(root: &Path, line: &str, deadline: Instant) -> bool {
    let Some(keys) = key_names(line) else {
        eprintln!("shelltest: no QKeyCode for a character in {line:?}");
        return false;
    };
    let addr = ("127.0.0.1", monitor_port(root));
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(s) => break s,
            Err(_e) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("shelltest: monitor unreachable: {e}");
                return false;
            }
        }
    };
    for key in keys {
        if let Err(e) = writeln!(stream, "sendkey {key}") {
            eprintln!("shelltest: monitor write failed: {e}");
            return false;
        }
    }
    true
}

/// QEMU repro of the hardware `reemplazo-shell` GRUB entry: boots the
/// shell-mode ISO (a `shell` module flag — no sshd, no user ELF, no
/// network chain), waits for the prompt, types `echo SHELLTEST_OK`
/// through the HMP monitor and requires the echo builtin's **exact
/// output line** — the same rule as `KEYBOARD_OK`, so the keystroke
/// echo alone cannot satisfy it. Proves boot → shell-mode entry →
/// prompt → line discipline → builtin dispatch end to end.
fn shelltest(root: &Path) -> bool {
    if !iso_inner(root, false, false, false, true) {
        return false;
    }
    let iso_root = root.join("target/iso-root");
    let container = vm_container(root, "shelltest");
    rm_container(&container);
    // Docker backend: publish the monitor to the host loopback exactly
    // like `qemu_invocation` — QEMU binds the container's 0.0.0.0 and
    // `-p` forwards it, so `type_line` can reach it from the host.
    let port = monitor_port(root);
    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "-i".to_string(),
        "--name".to_string(),
        container.clone(),
        "-v".to_string(),
        format!("{}:/iso", iso_root.display()),
        "-p".to_string(),
        format!("127.0.0.1:{port}:{port}"),
        TOOLS_IMAGE.to_string(),
        "qemu-system-x86_64".to_string(),
    ];
    args.extend(qemu_std_args_ex("/iso/os.iso", &monitor, "stdio", None));
    let mut child = match Command::new("docker")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("shelltest: docker: {e}");
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut entered = false;
    let mut typed = false;
    let mut ok = false;
    while let Ok(line) = rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ) {
        println!("shelltest| {line}");
        if !entered && line.contains("hw: interactive shell") {
            entered = true;
            // Let the prompt settle, then type through the monitor.
            std::thread::sleep(Duration::from_millis(1500));
            typed = type_line(
                root,
                "echo SHELLTEST_OK",
                Instant::now() + Duration::from_secs(10),
            );
        }
        if typed && line.trim_end() == "SHELLTEST_OK" {
            ok = true;
            break;
        }
        if line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC") {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    rm_container(&container);
    if !entered {
        eprintln!("shelltest: the interactive-shell marker never appeared");
    } else if !typed {
        eprintln!("shelltest: could not type into the QEMU monitor");
    }
    ok
}

/// An action fired immediately after its marker index is observed, before the
/// next marker is awaited. Key names are QEMU HMP `QKeyCode` values.
#[derive(Clone, Copy, Debug)]
enum MarkerAction {
    SendKey(&'static str),
}

fn smoke_user(root: &Path) -> bool {
    let markers: Vec<&str> = vec![
        "BOOT_OK",
        "VGA_OK",
        "FB_OK",
        "MEM_OK",
        "ALLOC_OK",
        "RTC_OK",
        "PCI_OK",
        "USB_KBD_OK",
        "E1000_OK",
        "NET_OK",
        "PING_OK",
        "DHCP_OK",
        "DNS_OK",
        "TCP_OK",
        "TLS_OK",
        "HTTP_OK",
        "GIT_LSREMOTE_OK",
        "GIT_FETCH_OK",
        "SSH_KEXINIT_OK",
        "SSH_KEX_OK",
        "INT_OK",
        "SHELL_OK",
        "ELF_OK",
        "gfx: ring-3 compositor installed",
        "USER_RUN_OK",
        "SYSCALL_OK",
        // Hito 3: the user process proves the VGA service round-trip and
        // serves its own prompt before handing control back to PID0.
        "USER_CONSOLE_OK",
        "USER_SHELL_OK",
        // Hito 4: the user process proves the FS syscalls (including the
        // fail-closed path/fd cases) and the gap-buffer save/byte-exact
        // read-back before handing control back to PID0.
        "USER_FS_OK",
        "USER_EDITOR_OK",
        // UAL-4b: ordinary CPL3 pixel stores are sampled through the surface's
        // physical frames; stale handles/VAs and both memory budgets fail closed.
        "USER_SURFACE_OK",
        // UAL-5: a mapped CPL3 surface becomes a compositor window; present is
        // bounded and stale/malformed/unmapped/too-small inputs fail closed.
        "USER_WINDOW_OK",
        // Hito 5: the same CPL3 process resolves the mock's DNS address,
        // posts to the chat mock over syscalls 16-19 and compares the reply
        // before calling exit(0).
        "USER_NET_OK",
        // UAL-6: an empty-queue bounded wait, then a real HMP `a` key.
        "USER_EVENT_WAITING",
        "USER_EVENT_OK",
        "USER_RETURN_OK",
        "SCHED_RR_OK",
        "USER_YIELD_OK",
        "USER_FAULT_OK",
    ];
    let Some(waiting_index) = markers
        .iter()
        .position(|marker| *marker == "USER_EVENT_WAITING")
    else {
        eprintln!("smoke-user: USER_EVENT_WAITING is missing from the marker list");
        return false;
    };
    let actions = [(waiting_index, MarkerAction::SendKey("a"))];
    if !iso_inner(root, false, true, false, false) {
        return false;
    }
    boot_assert(
        root,
        "smoke-user",
        &markers,
        &[],
        &actions,
        SMOKE_USER_TIMEOUT,
        &[],
        &[],
        true,
    )
}

fn smoke(root: &Path) -> bool {
    const BASE_MARKERS: [&str; 27] = [
        "BOOT_OK",
        "VGA_OK",
        "FB_OK",
        "MEM_OK",
        "ALLOC_OK",
        "RTC_OK",
        "PCI_OK",
        "USB_KBD_OK",
        "E1000_OK",
        "NET_OK",
        "PING_OK",
        "DHCP_OK",
        "DNS_OK",
        "TCP_OK",
        "TLS_OK",
        "HTTP_OK",
        "GIT_LSREMOTE_OK",
        "GIT_FETCH_OK",
        "SSH_KEXINIT_OK",
        "SSH_KEX_OK",
        "INT_OK",
        "TUI_OK",
        "EDITOR_OK",
        "AI_CHAT_OK",
        "AI_EDIT_OK",
        "SHELL_OK",
        "KEYBOARD_OK",
    ];
    // The U1 marker is only meaningful when the ISO actually carries the
    // `hello` module. Before `user/hello/` lands (or on a boot without it)
    // the chain stays exactly the original 27 markers.
    // The normal smoke never stages the hello module, so its marker
    // chain is the original 27 — byte-identical, no ELF_OK.
    let markers: Vec<&str> = BASE_MARKERS.to_vec();
    if !iso(root) {
        return false;
    }
    boot_assert(
        root,
        "smoke",
        &markers,
        &["gfx: ring-3 compositor"],
        &[],
        SMOKE_TIMEOUT,
        &[],
        &[],
        true,
    )
}

/// Installer milestones 1 + FS1 + FS2 + **I1** + **I2** (`BLK_OK`,
/// `FAT_OK`, `FS_WRITE_OK`, `INST_OK`, `NETINST_OK`) plus the AHCI
/// probe (`AHCI_OK`): build the ISO, then write **two** 64 MiB images
/// into `target/iso-root` (after `iso()` wiped it): `disk.img`, a valid
/// FAT16 *source* volume ([`write_disk_image`]), and `target.img`, a
/// blank disk carrying only the wipe-marker magic
/// ([`write_target_image`]). A **third** image, `disk-ahci.img`, is a
/// byte copy of the source volume and is attached through QEMU's AHCI
/// controller (`-device ich9-ahci,id=sata` + `-drive if=none` +
/// `-device ide-hd,bus=sata.1`) — the MacBook's ICH7 transport, which
/// the legacy PIO driver cannot reach; it is the additive `AHCI_OK`
/// proof (IDENTIFY + LBA0 read + magic) and does not change which disk
/// the FS/GPT/install proofs use.
///
/// Boot with the two IDE disks — source first (master, unit 0), target
/// second (slave, unit 1), the order `ata::probe`/`ata::probe_target`
/// enumerate — and require the kernel's `BLK_OK` (ATA probe accepted
/// LBA0), `AHCI_OK` (the AHCI controller found the same volume's copy
/// through IDENTIFY + LBA0), `FAT_OK` (mounted the
/// source volume, `/README.TXT` byte-exact), `FS_WRITE_OK` (wrote
/// `/RESULT.TXT`, re-mounted from scratch, read back with README
/// re-checked) and `INST_OK` (the full install flow on the *target*:
/// GPT written and re-read through `gptwire`, p2 formatted FAT16 with
/// the shared `fat::format_fat16`, payload copied from the source
/// volume, p2 re-mounted and read back byte-exact — see
/// `kernel/src/install.rs`), `GIT_STORE_OK` (G5's `.git` + local commit
/// proved from a fresh mount) and `GIT_PUSH_OK` (G6: the local commit's
/// graph encoded as a full-object pack, POSTed to the in-container
/// receive-pack mock, whose `unpack ok` / `ok refs/heads/main` report
/// the guest asserts), and `NETINST_OK` (I2: after the boot
/// network chain, the kernel fetches `payload.tar` (the built kernel
/// and README, served by the in-container responder on `10.0.2.2:8080`
/// from `payload-http.txt`, written by [`write_payload_mock`]) over
/// its own stack, walks the ustar headers, reinstalls onto the target
/// and reads every file back byte-exact).
///
/// After the VM passes, [`verify_pushed_pack`] proves the **upload**
/// on the host: the request bytes the mock captured are decoded with
/// `git-pack`, compared object-for-object against the `.git` on
/// `disk.img`, and finally handed to real `git index-pack
/// --strict`/`cat-file`/`ls-tree`. Then [`verify_installed_image`]
/// re-checks `target.img` **on the host** — docs/installer.md §7.3's
/// "assert after QEMU exits": GPT parsed independently of the running
/// kernel, layout checked, and the installed `/KERNEL.ELF` compared
/// byte-for-byte against the **built kernel binary** (ground truth on
/// the host — a corrupted download fails here even though the guest
/// verified its own copy).
///
/// Note both images are created **after** `iso()` (which wipes
/// `target/iso-root`) and live inside it, so the container's `/iso`
/// bind mount exposes them to QEMU at `/iso/<name>`.
fn smoke_install(root: &Path) -> bool {
    if !iso(root) {
        return false;
    }
    let disk = root.join("target/iso-root/disk.img");
    let target = root.join("target/iso-root/target.img");
    let ahci_disk = root.join("target/iso-root/disk-ahci.img");
    if let Err(e) = write_disk_image(&disk) {
        eprintln!("xtask: cannot create {}: {e}", disk.display());
        return false;
    }
    if let Err(e) = write_target_image(&target) {
        eprintln!("xtask: cannot create {}: {e}", target.display());
        return false;
    }
    // The same FAT16 source volume, byte for byte, attached through the
    // AHCI controller: the driver's IDENTIFY + LBA0 read must find the
    // magic the IDE disk carries (the additive `AHCI_OK` proof).
    if let Err(e) = std::fs::copy(&disk, &ahci_disk) {
        eprintln!(
            "xtask: cannot create {} from {}: {e}",
            ahci_disk.display(),
            disk.display()
        );
        return false;
    }
    let disks: [&Path; 2] = [&disk, &target];
    let ahci_disks: [&Path; 1] = [&ahci_disk];
    if !boot_assert(
        root,
        "smoke-install",
        &[
            "BLK_OK",
            "AHCI_OK",
            "FAT_OK",
            "FS_WRITE_OK",
            "FS_TREE_OK",
            "INST_OK",
            "GIT_CHECKOUT_OK",
            "GIT_STORE_OK",
            "GIT_PUSH_OK",
            "NETINST_OK",
        ],
        &[],
        &[],
        INSTALL_TIMEOUT,
        &disks,
        &ahci_disks,
        false,
    ) {
        return false;
    }
    // G6: the push's host-side proof — the pack the mock actually
    // received (captured by the in-container `nc`) is decoded and
    // compared against the `.git` on the source volume, then handed to
    // real host `git`. The guest already asserted the server's
    // `unpack ok` / `ok refs/heads/main` report (`GIT_PUSH_OK`).
    if !verify_pushed_pack(root, &disk) {
        return false;
    }
    if !verify_installed_image(&target) {
        return false;
    }
    // I1b: the decisive proof — boot the installed disk **alone**, with
    // no ISO attached, and require the installed kernel's boot chain.
    if !boot_assert_disk(
        root,
        "smoke-install-disk",
        &DISK_BOOT_MARKERS,
        DISK_BOOT_TIMEOUT,
        &target,
    ) {
        return false;
    }
    println!(
        "smoke-install: disk boot ok — target.img boots standalone through GRUB ({} + {} + … + {})",
        DISK_BOOT_MARKERS[0],
        DISK_BOOT_MARKERS[1],
        DISK_BOOT_MARKERS[DISK_BOOT_MARKERS.len() - 1]
    );
    true
}

/// S5 + the OpenSSH interop phase: the two-VM sshd proof
/// (`cargo xtask smoke-ssh`).
///
/// One container, two QEMUs started together:
///
/// - **VM1 (server)** boots with a FAT16 disk carrying `/HOST.BIN` (a
///   generated ed25519 host-key seed) and `/AUTH.KEY` (the *client*
///   key's `ssh-ed25519 <blob>` line). Its kernel starts the sshd on
///   guest :2222 and waits for connections — first VM2's own client,
///   then the interop phase below.
/// - **VM2 (client)** boots with a disk carrying `/CLIENT.BIN` (the
///   matching seed). After its normal boot chain it connects to
///   `10.0.2.2:2222` — slirp's gateway is the container's loopback,
///   where VM1's `-netdev user,...,hostfwd=tcp:0.0.0.0:2222-:2222`
///   listens — authenticates with `publickey`, execs
///   `echo SSHD_EXEC_OK` and prints `SSHD_OK` / `SSHD_EXEC_OK`.
/// - **Interop**: once VM2's chain passed, xtask `docker exec`s a
///   **real OpenSSH client** inside the same container (its loopback
///   is where :2222 is published) against the same sshd, as the
///   second connection of the same boot, and requires the exec output
///   `INTEROP_OK` — plus the kernel's `SSHD_INTEROP_OK` on VM1's
///   serial. This is the regression net for the live-hardware finding
///   (Debian's OpenSSH got `Permission denied (publickey)` against the
///   real MacBook while our own client passed; see
///   docs/git-ssh-deps.md §B).
///
/// VM1's serial goes to `target/iso-root/sshd-server-serial.log` (the
/// bind mount at `/iso`, so the host can read it); after a successful run it
/// is retained under `target/smoke-ssh-logs/` with a per-run filename, outside
/// the directory later ISO builds wipe, and its path is printed. VM2's serial
/// is the container's stdout, drained exactly like `boot_assert`'s. Both VMs
/// die with the container (`docker rm -f`), on every exit path.
///
/// Keys are generated per run from **one** `ssh-keygen` invocation:
/// the OpenSSH private file `target/iso-root/interop_key` (the
/// interop client's `-i` key, never on any disk image the guest
/// reads), `/CLIENT.BIN`'s seed and `/AUTH.KEY`'s line all come from
/// that same key; VM1's host-key seed still comes from
/// `/dev/urandom`. None of it is printed or committed — only the
/// fingerprint the kernels log.
fn smoke_ssh(root: &Path) -> bool {
    if !iso(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let server_disk = iso_dir.join("sshd-server.img");
    let client_disk = iso_dir.join("sshd-client.img");

    let mut client_seed = [0u8; 32];
    let mut server_seed = [0u8; 32];
    let mut authorized = Vec::new();
    if let Err(e) = generate_ssh_smoke_keys(
        &iso_dir,
        &mut client_seed,
        &mut server_seed,
        &mut authorized,
    ) {
        eprintln!("xtask: smoke-ssh: cannot generate the keypair: {e}");
        return false;
    }

    let written = write_ssh_smoke_volumes(
        &server_disk,
        &client_disk,
        &server_seed,
        &client_seed,
        &authorized,
    );
    // The seeds only ever needed to exist in those two images.
    client_seed.fill(0);
    server_seed.fill(0);
    if let Err(e) = written {
        eprintln!("xtask: smoke-ssh: cannot create the disk images: {e}");
        return false;
    }

    run_two_vm_ssh(root, &iso_dir, &server_disk, &client_disk)
}

/// Build the SSH lane's two ordinary FAT16 key volumes. Keeping both actual
/// call sites in one helper lets the host suite prove that neither volume can
/// reacquire the installer source magic: a marked volume would run the
/// checkout/store/push proofs in both VMs, which this lane explicitly forbids.
fn write_ssh_smoke_volumes(
    server_disk: &Path,
    client_disk: &Path,
    server_seed: &[u8; 32],
    client_seed: &[u8; 32],
    authorized: &[u8],
) -> std::io::Result<()> {
    write_fat16_image(
        server_disk,
        &[
            ("README.TXT", README_CONTENT),
            ("HOST.BIN", &server_seed[..]),
            ("AUTH.KEY", authorized),
        ],
        false,
    )
    .and_then(|()| {
        write_fat16_image(
            client_disk,
            &[
                ("README.TXT", README_CONTENT),
                ("CLIENT.BIN", &client_seed[..]),
            ],
            false,
        )
    })
}

/// The client VM's chain: its normal boot still resolves/fetches GitHub
/// (DNS_OK, SSH_KEX_OK), then the S5 leg prints SSHD_OK after auth and
/// SSHD_EXEC_OK after the exec output came back.
const SSH_CLIENT_MARKERS: [&str; 4] = ["DNS_OK", "SSH_KEX_OK", "SSHD_OK", "SSHD_EXEC_OK"];
/// The server VM's chain, asserted from its serial file: listen →
/// VM2's session → the **OpenSSH interop** session (`SSHD_INTEROP_OK`
/// is printed by the kernel after the second connection authenticated
/// and ran its exec — the interop client's own `INTEROP_OK` output is
/// asserted separately by [`run_openssh_interop`]).
const SSH_SERVER_MARKERS: [&str; 4] = [
    "SSHD_LISTEN_OK",
    "SSHD_KEXINIT_OK",
    "SSHD_SESSION_OK",
    "SSHD_INTEROP_OK",
];

/// Output that proves an SSH-lane VM ran installer or push work. The lane's
/// volumes are ordinary key volumes, so none of these strings is legitimate in
/// either serial stream. `NETINST_OK` precedes `INST_OK` because the former
/// contains the latter; reporting the more specific marker keeps failures
/// actionable. Network/git-fetch markers (`E1000_OK`, `NET_OK`, `PING_OK`,
/// `DHCP_OK`, `DNS_OK`, `TCP_OK`, `TLS_OK`, `HTTP_OK`, `GIT_LSREMOTE_OK`,
/// `GIT_FETCH_OK`, and `AHCI_OK`) are intentionally absent: they are valid in
/// this lane and must never be rejected.
const SSH_FORBIDDEN_SERIAL_MARKERS: [&str; 10] = [
    "git: push:",
    "BLK_OK",
    "FAT_OK",
    "FS_WRITE_OK",
    "FS_TREE_OK",
    "GIT_CHECKOUT_OK",
    "GIT_STORE_OK",
    "GIT_PUSH_OK",
    "NETINST_OK",
    "INST_OK",
];

/// Return the first forbidden installer/push string in one captured serial
/// stream. Both the lane and its hostile-input tests call this exact predicate,
/// so the tests cannot pass against a different rule from the live assertion.
fn forbidden_ssh_serial_marker(serial: &str) -> Option<&'static str> {
    SSH_FORBIDDEN_SERIAL_MARKERS
        .iter()
        .copied()
        .find(|marker| serial.contains(marker))
}

/// Budget for the whole two-VM exchange (both boots + KEX + auth +
/// exec). The client's own boot chain (GitHub TLS/git/ssh) is the bulk.
const SSH_SMOKE_TIMEOUT: Duration = Duration::from_secs(90);
/// The OpenSSH interop phase's own budget: it starts only after VM2's
/// chain finished, and retries `ssh` while the server is still closing
/// session 1 / opening its second accept window.
const SSH_INTEROP_TIMEOUT: Duration = Duration::from_secs(60);
/// The per-run interop key file: host path `<iso>/interop_key`,
/// container path [`INTEROP_KEY_CONTAINER`] — one `ssh-keygen` keypair
/// shared by `/CLIENT.BIN`, `/AUTH.KEY` and this file.
const INTEROP_KEY_FILE: &str = "interop_key";
/// Where the tools container sees [`INTEROP_KEY_FILE`] (the bind mount
/// at `/iso`).
const INTEROP_KEY_CONTAINER: &str = "/iso/interop_key";
/// The exec command the interop client runs — its echoed output is the
/// assertion token.
const INTEROP_COMMAND: &str = "echo INTEROP_OK";
/// The token the remote `echo` must produce back on the client's
/// stdout.
const INTEROP_TOKEN: &str = "INTEROP_OK";

/// One ed25519 keypair for the harness, from **one** `ssh-keygen`
/// invocation: the OpenSSH private-key file (`<iso>/interop_key`,
/// read by the real `ssh` of the interop phase), VM2's `/CLIENT.BIN`
/// seed, and the `/AUTH.KEY` line VM1 compares against all carry the
/// same key; only VM1's host-key seed still comes from
/// `/dev/urandom`. `ed25519-dalek` is xtask-only (review in
/// `xtask/Cargo.toml`).
///
/// The OpenSSH file is parsed here (not converted with another tool)
/// because its `openssh-key-v1` private section is exactly the module
/// layout of `keyfile::module_config`: a 64-byte block of
/// `seed ‖ pub`. Three independent checks must agree before anything
/// is written — the file's own public half, the seed's
/// `ed25519-dalek` derivation, and the `.pub` line ssh-keygen wrote —
/// so a parser bug fails loudly at generation time instead of looking
/// like an auth failure later.
fn generate_ssh_smoke_keys(
    iso_dir: &Path,
    client_seed: &mut [u8; 32],
    server_seed: &mut [u8; 32],
    authorized: &mut Vec<u8>,
) -> std::io::Result<()> {
    use ed25519_dalek::SigningKey;
    use std::io::{Error, Read};

    let key_path = iso_dir.join(INTEROP_KEY_FILE);
    let pub_path = format!("{}.pub", key_path.display());
    // ssh-keygen refuses to overwrite; the previous run's key is
    // dead the moment this one exists.
    let _ = std::fs::remove_file(&key_path);
    let _ = std::fs::remove_file(&pub_path);
    let status = Command::new("ssh-keygen")
        .args([
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "reemplazo-smoke",
            "-f",
        ])
        .arg(&key_path)
        .status()?;
    if !status.success() {
        return Err(Error::other("ssh-keygen could not write the interop key"));
    }

    let (seed, public) = parse_openssh_ed25519(&std::fs::read(&key_path)?)?;

    // Cross-check 1: the seed must derive the public key it ships
    // with (this is the same math the kernel client and sshd do).
    if SigningKey::from_bytes(&seed).verifying_key().to_bytes() != public {
        return Err(Error::other(
            "interop key: seed does not derive the bundled public key",
        ));
    }
    // Cross-check 2: the `.pub` line must carry the same key blob.
    let pub_text = std::fs::read_to_string(&pub_path)?;
    let mut parts = pub_text.split_whitespace();
    let (alg, b64) = match (parts.next(), parts.next()) {
        (Some(alg), Some(b64)) => (alg, b64),
        _ => return Err(Error::other("interop key: malformed .pub line")),
    };
    if alg != "ssh-ed25519" {
        return Err(Error::other("interop key: .pub line is not ssh-ed25519"));
    }
    let mut blob = [0u8; ssh_wire::ED25519_KEY_BLOB_LEN];
    let m = ssh_wire::base64_decode(b64.as_bytes(), &mut blob)
        .ok_or_else(|| Error::other("interop key: .pub line is not base64"))?;
    let from_pub_line =
        ssh_wire::parse_ed25519_key_blob(&blob[..m]).map_err(|_| Error::other("interop key"))?;
    if from_pub_line != public {
        return Err(Error::other(
            "interop key: .pub line and private key disagree",
        ));
    }

    client_seed.copy_from_slice(&seed);

    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    server_seed.copy_from_slice(&bytes);
    bytes.fill(0);

    // The authorized-keys line from the same public half.
    let n = ssh_wire::ed25519_key_blob(&public, &mut blob)
        .ok_or_else(|| Error::other("key blob does not fit"))?;
    let mut b64 = [0u8; 96];
    let m = ssh_wire::base64_encode(&blob[..n], true, &mut b64)
        .ok_or_else(|| Error::other("base64 does not fit"))?;
    authorized.clear();
    authorized.extend_from_slice(b"ssh-ed25519 ");
    authorized.extend_from_slice(&b64[..m]);
    authorized.extend_from_slice(b" reemplazo-smoke\n");
    Ok(())
}

/// Parse an unencrypted `openssh-key-v1` ed25519 private key (what
/// `ssh-keygen -t ed25519 -N ''` writes) into `(seed, public)`.
///
/// Layout (PROTOCOL.key + sshkey.c, verified against a live
/// ssh-keygen file): magic, `ciphername = none`, `kdfname = none`,
/// empty KDF options, `nkeys = 1`, the public section
/// `string "ssh-ed25519" ‖ string <32>`, then the private section:
/// two equal `checkint` words, `string "ssh-ed25519"`, `string <32>`
/// (the public key again), `string <64>` (`seed ‖ pub`), the comment
/// string, and `1,2,3,…` padding to an 8-byte boundary. Fail-closed:
/// every one of those is checked, trailing bytes are refused, and the
/// key bytes themselves never reach an error message.
fn parse_openssh_ed25519(file: &[u8]) -> std::io::Result<([u8; 32], [u8; 32])> {
    use std::io::{Error, ErrorKind};

    fn bad(msg: &'static str) -> Error {
        Error::new(ErrorKind::InvalidData, msg)
    }
    fn take<'a>(buf: &'a [u8], at: &mut usize, n: usize) -> std::io::Result<&'a [u8]> {
        let end = at
            .checked_add(n)
            .ok_or_else(|| bad("key offset overflow"))?;
        let slice = buf.get(*at..end).ok_or_else(|| bad("key file truncated"))?;
        *at = end;
        Ok(slice)
    }
    fn word(buf: &[u8], at: &mut usize) -> std::io::Result<u32> {
        let s = take(buf, at, 4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn field<'a>(buf: &'a [u8], at: &mut usize) -> std::io::Result<&'a [u8]> {
        let n = usize::try_from(word(buf, at)?).map_err(|_| bad("key field length"))?;
        take(buf, at, n)
    }

    // The PEM armor: take the base64 between the BEGIN/END lines and
    // drop interior whitespace (the strict decoder allows it only at
    // the ends).
    let text = std::str::from_utf8(file).map_err(|_| bad("key file is not PEM text"))?;
    let begin = "-----BEGIN OPENSSH PRIVATE KEY-----";
    let end = "-----END OPENSSH PRIVATE KEY-----";
    let body = text
        .split_once(begin)
        .and_then(|(_, rest)| rest.split_once(end))
        .map(|(body, _)| body)
        .ok_or_else(|| bad("key file has no OPENSSH PRIVATE KEY armor"))?;
    let mut b64 = String::with_capacity(body.len());
    for c in body.chars() {
        if !c.is_whitespace() {
            b64.push(c);
        }
    }
    let mut raw = [0u8; 512];
    let n = ssh_wire::base64_decode(b64.as_bytes(), &mut raw)
        .ok_or_else(|| bad("key body is not base64"))?;
    let key = &raw[..n];

    const MAGIC: &[u8] = b"openssh-key-v1\0";
    let mut at = 0usize;
    if take(key, &mut at, MAGIC.len())? != MAGIC {
        return Err(bad("key body is not openssh-key-v1"));
    }
    if field(key, &mut at)? != b"none" {
        return Err(bad("interop key is encrypted (want none cipher)"));
    }
    if field(key, &mut at)? != b"none" {
        return Err(bad("interop key uses a KDF (want none)"));
    }
    let _kdf_options = field(key, &mut at)?;
    if word(key, &mut at)? != 1 {
        return Err(bad("interop key must hold exactly one key"));
    }

    // The public section: `string "ssh-ed25519" ‖ string <32>`.
    let public_section = field(key, &mut at)?;
    let public = ssh_wire::parse_ed25519_key_blob(public_section)
        .map_err(|_| bad("interop key public section is malformed"))?;

    // The private section.
    let priv_section = field(key, &mut at)?;
    let mut p = 0usize;
    let check1 = word(priv_section, &mut p)?;
    let check2 = word(priv_section, &mut p)?;
    if check1 != check2 {
        return Err(bad("interop key checkints differ (corrupt key)"));
    }
    if field(priv_section, &mut p)? != b"ssh-ed25519" {
        return Err(bad("interop key private section is not ed25519"));
    }
    let section_public = field(priv_section, &mut p)?;
    if section_public != public {
        return Err(bad("interop key public halves disagree"));
    }
    let block = field(priv_section, &mut p)?;
    let block: [u8; 64] = block
        .try_into()
        .map_err(|_| bad("private block is not 64 bytes"))?;
    let _comment = field(priv_section, &mut p)?;
    // Trailing padding: 1,2,3,… to the 8-byte boundary.
    let mut pad = 1u8;
    while p < priv_section.len() {
        if priv_section[p] != pad {
            return Err(bad("interop key padding is wrong"));
        }
        pad = pad.wrapping_add(1);
        p += 1;
    }
    if at != key.len() {
        return Err(bad("trailing bytes after the openssh key"));
    }

    // `seed ‖ pub` — the same split `keyfile::module_config` makes of
    // the hardware `sshd` module.
    let seed: [u8; 32] = block[..32]
        .try_into()
        .map_err(|_| bad("seed half is not 32 bytes"))?;
    let block_public: [u8; 32] = block[32..]
        .try_into()
        .map_err(|_| bad("public half is not 32 bytes"))?;
    if block_public != public {
        return Err(bad("private block's public half disagrees"));
    }
    Ok((seed, public))
}

/// Build and run the two QEMUs in one container; assert the client's
/// markers on stdout and the server's on its serial file. Every exit
/// path kills the container (the orphan discipline).
fn run_two_vm_ssh(root: &Path, iso_dir: &Path, server_disk: &Path, client_disk: &Path) -> bool {
    if host_qemu() {
        // Two VMs need a shared `hostfwd` on :2222; the documented
        // backend for the smokes is the tools container (AGENTS.md).
        eprintln!(
            "xtask: smoke-ssh runs the two VMs inside {TOOLS_IMAGE}; \
             the host-QEMU backend is not supported for this mode"
        );
        return false;
    }
    if let Err(e) = write_chat_mock(iso_dir) {
        eprintln!("xtask: smoke-ssh: cannot write the chat mock: {e}");
        return false;
    }
    // Deliberately no push responses and no push-capture cleanup: :8090 and
    // :8091 stay closed in this lane, so any installer/push regression fails
    // loudly instead of occasionally serialising behind a responder.
    let container = vm_container(root, "smoke-ssh");
    rm_container(&container); // stale VM from a killed session
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }

    let server_log = iso_dir.join("sshd-server-serial.log");
    let _ = std::fs::remove_file(&server_log);

    let server_name = match server_disk.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };
    let client_name = match client_disk.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };

    // VM1: serial to the bind-mounted iso dir, guest :2222 published on
    // the container's loopback (VM2's slirp gateway).
    let mut server_args = qemu_std_args_ex(
        "/iso/os.iso",
        &format!("tcp:0.0.0.0:{},server,nowait", monitor_port_n(root, 1)),
        "file:/iso/sshd-server-serial.log",
        Some(("0.0.0.0", 2222, 2222)),
    );
    server_args.push("-drive".into());
    server_args.push(format!("file=/iso/{server_name},if=ide,format=raw"));

    // VM2: serial on the container's stdout (the markers xtask reads).
    let mut client_args = qemu_std_args_ex(
        "/iso/os.iso",
        &format!("tcp:127.0.0.1:{},server,nowait", monitor_port(root)),
        "stdio",
        None,
    );
    client_args.push("-drive".into());
    client_args.push(format!("file=/iso/{client_name},if=ide,format=raw"));

    let server_cmd = format!("qemu-system-x86_64 {}", join_shell_args(&server_args));
    let script = format!(
        "{} {} >/dev/null 2>&1 & exec qemu-system-x86_64 \"$@\"",
        mock_loop_prefix(),
        server_cmd
    );

    let mut docker_args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "-i".into(),
        "--name".into(),
        container.clone(),
        "-v".into(),
        format!("{}:/iso", iso_dir.display()),
        TOOLS_IMAGE.into(),
        "sh".into(),
        "-c".into(),
        script,
        "qemu-system-x86_64".into(),
    ];
    docker_args.extend(client_args.iter().cloned());

    let mut child = match Command::new("docker")
        .args(&docker_args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!("xtask: smoke-ssh: cannot start docker: {e}");
            rm_container(&container);
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);

    let mut next_marker = 0usize;
    let mut collected: Vec<String> = Vec::new();
    let (client_ok, client_halt) = match wait_for_markers(
        &rx,
        &SSH_CLIENT_MARKERS,
        &mut next_marker,
        &mut collected,
        SSH_CLIENT_MARKERS.len(),
        Instant::now() + SSH_SMOKE_TIMEOUT,
        false,
        &mut ignore_marker,
    ) {
        Ok(ok) => (ok, None),
        Err(line) => (false, Some(line)),
    };

    // OpenSSH interop phase — while the container (and VM1's sshd,
    // now opening its second accept window) is still alive. The real
    // `ssh` runs *inside* the container: guest :2222 is published on
    // that network namespace's loopback, which the host cannot reach,
    // so `docker exec` is the clean way in (no sidecar needed).
    let interop_ok = if client_ok {
        run_openssh_interop(&container, "2222")
    } else {
        eprintln!("smoke-ssh: interop skipped (the client VM's chain failed first)");
        false
    };
    if interop_ok {
        // The kernel prints SSHD_INTEROP_OK only after the interop
        // session completed; get it into the bind-mounted serial file
        // before the container is killed.
        let _ = wait_for_file_markers(
            &server_log,
            &["SSHD_INTEROP_OK"],
            Instant::now() + Duration::from_secs(5),
        );
    }

    let mut no_mock = None;
    stop_vm(&mut child, Some(&container), &mut no_mock);

    // `wait_for_markers` stops at the final positive marker. Drain the rest of
    // the now-stopped client's pipe before applying the negative assertion, so
    // trailing installer output cannot hide behind an early SSHD_EXEC_OK.
    let drain_deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let remaining = drain_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => collected.push(line),
            Err(_) => break,
        }
    }

    // The server's serial is a host-visible file (bind mount). Its last
    // marker may still be in flight when the client finishes, so poll
    // briefly before judging.
    let server_ok = wait_for_file_markers(
        &server_log,
        &SSH_SERVER_MARKERS,
        Instant::now() + Duration::from_secs(5),
    );
    let client_serial = collected.join("\n");
    let server_serial = std::fs::read_to_string(&server_log).unwrap_or_default();
    let client_forbidden = forbidden_ssh_serial_marker(&client_serial);
    let server_forbidden = forbidden_ssh_serial_marker(&server_serial);
    let serials_ok = client_forbidden.is_none() && server_forbidden.is_none();
    let positive_ok = client_ok && interop_ok && server_ok && serials_ok;

    // A successful run must leave its server stream available for independent
    // review. Do not call the lane green if that evidence cannot be retained.
    let mut retained_server_log = None;
    if positive_ok {
        match retain_ssh_server_serial(root, &server_log) {
            Ok(path) => retained_server_log = Some(path),
            Err(e) => eprintln!(
                "smoke-ssh: FAIL — cannot retain the successful server serial outside \
                 target/iso-root: {e}"
            ),
        }
    }

    if let Some(retained) = retained_server_log {
        println!(
            "smoke-ssh: PASS — client {}; server {}; interop OpenSSH echoed {INTEROP_TOKEN}",
            SSH_CLIENT_MARKERS.join(" + "),
            SSH_SERVER_MARKERS.join(" + ")
        );
        println!(
            "smoke-ssh: server serial retained at {}",
            retained.display()
        );
        return true;
    }

    if let Some(line) = client_halt.as_deref() {
        eprintln!(
            "smoke-ssh: FAIL — client {}",
            guest_halt_diagnostic(&SSH_CLIENT_MARKERS, next_marker, line)
        );
    } else if !client_ok {
        let missing = SSH_CLIENT_MARKERS[next_marker..].join(" + ");
        eprintln!("smoke-ssh: FAIL — client missing {missing} within {SSH_SMOKE_TIMEOUT:?}");
    }
    if client_ok && !interop_ok {
        eprintln!(
            "smoke-ssh: FAIL — OpenSSH interop phase failed within {SSH_INTEROP_TIMEOUT:?} \
             (server verdicts are in the serial dump below)"
        );
    }
    if !server_ok {
        eprintln!(
            "smoke-ssh: FAIL — server did not print {} in order",
            SSH_SERVER_MARKERS.join(" + ")
        );
    }
    if let Some(marker) = client_forbidden {
        eprintln!(
            "smoke-ssh: FAIL — client serial contains forbidden installer/push output {marker:?}"
        );
    }
    if let Some(marker) = server_forbidden {
        eprintln!(
            "smoke-ssh: FAIL — server serial contains forbidden installer/push output {marker:?}"
        );
    }
    for line in &collected {
        eprintln!("smoke-ssh| {line}");
    }
    for line in server_serial.lines() {
        eprintln!("smoke-ssh|srv| {line}");
    }
    false
}

/// Preserve one successful server serial per run outside `target/iso-root`,
/// whose contents later ISO builds wipe. The nanosecond timestamp and process
/// id make the name per-run; `create_new` refuses to overwrite prior evidence.
fn retain_ssh_server_serial(root: &Path, server_log: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join("target/smoke-ssh-logs");
    std::fs::create_dir_all(&dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_nanos();
    let retained = dir.join(format!(
        "sshd-server-serial-{stamp}-{}.log",
        std::process::id()
    ));
    let mut input = std::fs::File::open(server_log)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&retained)?;
    std::io::copy(&mut input, &mut output)?;
    Ok(retained)
}

/// The OpenSSH interop phase of `smoke-ssh`: run a **real** OpenSSH
/// client (the tools container's `ssh`, Debian's own package) against
/// VM1's sshd as its *second* connection, and require the exec output
/// to come back.
///
/// Why `docker exec`: VM1's `-netdev user,...,hostfwd=tcp:0.0.0.0:2222`
/// publishes guest :2222 on the **container's** loopback (that is
/// where VM2's slirp gateway leads too), and on Docker Desktop the
/// container's loopback is not reachable from the host — so the
/// client must run inside that network namespace. The container is
/// still alive here (`stop_vm` comes later), so a plain `docker exec`
/// is the whole story; no sidecar container is needed.
///
/// Retry policy: `ssh` exits for two very different reasons.
/// Connection-level failures (`refused`/`timed out` — the server is
/// still closing session 1 or opening its second accept window) are
/// retried until [`SSH_INTEROP_TIMEOUT`]; an **auth verdict** —
/// `Permission denied` after a full handshake — is definitive and
/// ends the loop at once, so the exact failure the real MacBook hit
/// is reported verbatim instead of being masked by later retries.
/// Every attempt's output is echoed into the harness log either way.
fn run_openssh_interop(container: &str, port: &str) -> bool {
    // Belt and braces: bind-mounted files can surface with loose
    // modes on some Docker Desktop filesystems, and ssh refuses a
    // private key that is not its owner's to read only.
    let _ = Command::new("docker")
        .args(["exec", container, "chmod", "600", INTEROP_KEY_CONTAINER])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let ssh_args = [
        "exec",
        // The macOS client sends `env LANG=…` before `exec` (its
        // ssh_config has `SendEnv LANG LC_*`); the container shipped
        // without LANG, so the env request never happened here and a
        // server that drops on it (the `TrailingGarbage` bug behind
        // the live-hardware exec failure) passed QEMU. Setting LANG
        // makes this harness exercise the same request path as the
        // real machine.
        "-e",
        "LANG=en_US.UTF-8",
        container,
        "ssh",
        "-i",
        INTEROP_KEY_CONTAINER,
        "-p",
        port,
        "-o",
        "StrictHostKeyChecking=no",
        "-o",
        "GlobalKnownHostsFile=/dev/null",
        "-o",
        "UserKnownHostsFile=/dev/null",
        "-o",
        "BatchMode=yes",
        "-o",
        "IdentitiesOnly=yes",
        "-o",
        "PreferredAuthentications=publickey",
        "-o",
        "ConnectTimeout=3",
        "reemplazo@127.0.0.1",
        INTEROP_COMMAND,
    ];
    let deadline = Instant::now() + SSH_INTEROP_TIMEOUT;
    let mut attempt = 0usize;
    loop {
        attempt += 1;
        let out = Command::new("docker").args(ssh_args).output();
        match out {
            Ok(o) => {
                let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&o.stderr));
                for line in text.lines() {
                    println!("smoke-ssh|interop| {line}");
                }
                if o.status.success() && text.contains(INTEROP_TOKEN) {
                    println!(
                        "smoke-ssh|interop: PASS — real OpenSSH authenticated (attempt {attempt})"
                    );
                    return true;
                }
                // A full handshake that ends in `Permission denied` is
                // the server's verdict on the auth path itself — no
                // retry can change it, and retrying would bury it.
                if text.contains("Permission denied") {
                    eprintln!("smoke-ssh: FAIL — OpenSSH got a publickey verdict from the sshd");
                    return false;
                }
            }
            Err(e) => {
                eprintln!("smoke-ssh: cannot run the interop ssh in {container}: {e}");
                return false;
            }
        }
        if Instant::now() >= deadline {
            eprintln!(
                "smoke-ssh: FAIL — OpenSSH interop gave up after {attempt} attempts \
                 within {SSH_INTEROP_TIMEOUT:?} (last output above)"
            );
            return false;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The remote console (`sh <builtin>`) through the container's real
/// OpenSSH client: the exec output must contain the builtin's own
/// console text, proving the `console.rs` capture round-trip
/// (ssh exec → shell builtin → mirrored print → captured → channel).
/// One attempt per probe; a failure is a FAIL, not a retry loop.
fn run_openssh_sh(container: &str, port: &str) -> bool {
    const PROBES: [(&str, &str); 2] = [("sh help", "commands:"), ("sh meminfo", "frames free")];
    for (command, expect) in PROBES {
        let out = Command::new("docker")
            .args([
                "exec",
                container,
                "ssh",
                "-i",
                INTEROP_KEY_CONTAINER,
                "-p",
                port,
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "BatchMode=yes",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "PreferredAuthentications=publickey",
                "-o",
                "ConnectTimeout=5",
                "reemplazo@127.0.0.1",
                command,
            ])
            .output();
        match out {
            Ok(o) => {
                let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&o.stderr));
                for line in text.lines() {
                    println!("hwtest|sh| {line}");
                }
                if o.status.success() && text.contains(expect) {
                    println!("hwtest: sh PASS — {command} returned its console output");
                } else {
                    eprintln!(
                        "hwtest: sh FAIL — {command} did not return {expect:?} (output above)"
                    );
                    return false;
                }
            }
            Err(e) => {
                eprintln!("hwtest: sh FAIL — cannot run ssh in {container}: {e}");
                return false;
            }
        }
    }
    true
}

/// The A3/A5 chat mock without the `exec` tail: the two-VM script needs
/// it in the background beside the server VM (same five connections
/// per port, same `/iso` response files — VM2 is the only VM that
/// posts; `:8098` keeps the A4 SSE proof alive on both VMs). Both VMs boot
/// ordinary, unmarked key volumes and push nothing. There is deliberately no
/// G6 push responder here: `:8090` and `:8091` stay closed so a reintroduced
/// push fails immediately instead of racing a serial mock.
fn mock_loop_prefix() -> String {
    "for i in 1 2 3 4 5; do \
     nc -l -s 127.0.0.1 -p 8099 < /iso/chat-mock-response.txt > /dev/null 2>&1 || true; \
     done & \
     for i in 1 2 3 4 5; do \
     nc -l -s 127.0.0.1 -p 8098 < /iso/chat-mock-sse-response.txt > /dev/null 2>&1 || true; \
     done &"
        .to_string()
}

/// Join already-space-free QEMU arguments into one `sh -c` word list.
/// Every argument this harness builds is a path/flag with no spaces
/// (asserted), so a plain join is exact — no shell quoting ambiguity.
fn join_shell_args(args: &[String]) -> String {
    debug_assert!(
        args.iter().all(|a| !a.contains(char::is_whitespace)),
        "qemu args must be space-free for the two-VM shell command"
    );
    args.join(" ")
}

/// Drain a child's stdout+stderr into a line channel (the same reader
/// `boot_assert` uses).
fn spawn_line_reader(child: &mut Child) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel::<String>();
    let mut pipes: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if let Some(out) = child.stdout.take() {
        pipes.push(Box::new(out));
    }
    if let Some(err) = child.stderr.take() {
        pipes.push(Box::new(err));
    }
    for pipe in pipes {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
    }
    drop(tx);
    rx
}

/// Read `path` until every marker appears in order (or the deadline
/// passes). Used for the background server VM's serial file.
fn wait_for_file_markers(path: &Path, markers: &[&str], deadline: Instant) -> bool {
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            let mut next = 0usize;
            for line in text.lines() {
                if next < markers.len() && line.contains(markers[next]) {
                    next += 1;
                }
            }
            if next == markers.len() {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Boot the ISO headless (optionally with `disks` attached as IDE
/// drives, in order: first = master, second = slave) and require
/// `markers` in order, draining serial output for diagnosis. Shared by
/// `smoke` (no disks) and `smoke_install` (two); `label` prefixes
/// every message (`smoke| …`, `smoke-install: PASS …`).
///
/// `keyboard`: after the boot phase (all markers but the last), type
/// `echo <last marker>` through QEMU's HMP monitor and require that
/// exact line — the keyboard milestone's end-to-end proof. The
/// keyboard phase has its own [`KEYBOARD_PHASE_TIMEOUT`] budget.
#[allow(clippy::too_many_arguments)]
fn boot_assert(
    root: &Path,
    label: &str,
    markers: &[&str],
    forbidden: &[&str],
    actions: &[(usize, MarkerAction)],
    timeout: Duration,
    disks: &[&Path],
    ahci_disks: &[&Path],
    keyboard: bool,
) -> bool {
    let boot_target = if keyboard {
        markers.len() - 1
    } else {
        markers.len()
    };
    if let Some((index, _)) = actions.iter().find(|(index, _)| *index >= boot_target) {
        eprintln!(
            "{label}: marker action index {index} is outside the boot-phase marker range 0..{boot_target}"
        );
        return false;
    }
    let iso_path = root.join("target/iso-root/os.iso");
    let Some(invocation) = qemu_invocation(
        root,
        &iso_path,
        &vm_container(root, label),
        disks,
        ahci_disks,
    ) else {
        return false;
    };
    drive_vm_with_forbidden(
        root, label, markers, forbidden, actions, timeout, keyboard, invocation,
    )
}

/// I1b **disk-boot phase**: boot the installed `disk` alone (no ISO) and
/// require the installed kernel's markers in order. Same serial drain
/// and failure dump as [`boot_assert`]; no keyboard phase (the disk
/// boot proves the boot chain, not the input path — `smoke` owns that).
fn boot_assert_disk(
    root: &Path,
    label: &str,
    markers: &[&str],
    timeout: Duration,
    disk: &Path,
) -> bool {
    let iso_dir = match root.join("target/iso-root").canonicalize() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("xtask: cannot resolve target/iso-root: {e}");
            return false;
        }
    };
    let Some(invocation) = qemu_invocation_disk(root, &iso_dir, &vm_container(root, label), disk)
    else {
        return false;
    };
    drive_vm(root, label, markers, timeout, false, invocation)
}

/// Spawn `invocation`, drain its serial output, and require `markers` in
/// order (plus the optional keyboard phase). This compatibility wrapper keeps
/// `smoke-git` and the disk-boot lane on the original no-forbidden-output API.
fn drive_vm(
    root: &Path,
    label: &str,
    markers: &[&str],
    timeout: Duration,
    keyboard: bool,
    invocation: Invocation,
) -> bool {
    drive_vm_with_forbidden(
        root,
        label,
        markers,
        &[],
        &[],
        timeout,
        keyboard,
        invocation,
    )
}

/// `drive_vm` with a forbidden-substring check over every collected line.
/// Draining stops once the final marker arrives, so a forbidden line printed
/// only after that marker is not covered. The plain lane's compositor install,
/// if it regressed, would happen during boot — long before `KEYBOARD_OK` — so
/// the check covers the neutrality case it exists for without claiming total
/// post-marker coverage.
#[allow(clippy::too_many_arguments)]
fn drive_vm_with_forbidden(
    root: &Path,
    label: &str,
    markers: &[&str],
    forbidden: &[&str],
    actions: &[(usize, MarkerAction)],
    timeout: Duration,
    keyboard: bool,
    (prog, args, container, mut mock): Invocation,
) -> bool {
    if let Some(name) = &container {
        rm_container(name);
    }

    let mut child = match Command::new(&prog)
        .args(&args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("xtask: cannot start {prog}: {e}");
            // The host-backend mock was already spawned — kill it on
            // this exit path too (no orphans).
            if let Some(mock) = mock.as_mut() {
                let _ = mock.kill();
                let _ = mock.wait();
            }
            return false;
        }
    };

    // Drain stdout+stderr in threads; serial (stdout) is where the marker lands.
    let (tx, rx) = mpsc::channel::<String>();
    let mut pipes: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if let Some(out) = child.stdout.take() {
        pipes.push(Box::new(out));
    }
    if let Some(err) = child.stderr.take() {
        pipes.push(Box::new(err));
    }
    for pipe in pipes {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
    }
    drop(tx); // channels close when both readers hit EOF → recv errs end the loop

    let mut next_marker = 0usize;
    let mut collected: Vec<String> = Vec::new();

    // Phase 1: boot markers (for the keyboard smoke: up to and
    // including the marker before the keyboard one — SHELL_OK).
    let boot_target = if keyboard {
        markers.len() - 1
    } else {
        markers.len()
    };
    let boot_deadline = Instant::now() + timeout;
    let mut action_failed = false;
    let mut on_boot_marker = |observed: usize| {
        for (index, action) in actions {
            if *index == observed && !perform_marker_action(root, label, *action, boot_deadline) {
                action_failed = true;
                return false;
            }
        }
        true
    };
    let boot_result = wait_for_markers(
        &rx,
        markers,
        &mut next_marker,
        &mut collected,
        boot_target,
        boot_deadline,
        false,
        &mut on_boot_marker,
    );
    let boot_ok = matches!(&boot_result, Ok(true));
    let mut guest_halt = boot_result.err();

    // Phase 2 (keyboard smoke only): type the command through QEMU's
    // monitor, then require the exact KEYBOARD_OK line the shell's
    // echo builtin printed (exact match — the keystroke echo alone
    // does not count).
    let phase_deadline = Instant::now() + KEYBOARD_PHASE_TIMEOUT;
    if keyboard && boot_ok && type_echo_command(root, phase_deadline) {
        let mut no_marker_action = |_| true;
        let keyboard_result = wait_for_markers(
            &rx,
            markers,
            &mut next_marker,
            &mut collected,
            markers.len(),
            phase_deadline,
            true,
            &mut no_marker_action,
        );
        if let Err(line) = keyboard_result {
            guest_halt = Some(line);
        }
    }

    let forbidden_hit = collected.iter().find_map(|line| {
        forbidden
            .iter()
            .copied()
            .find(|needle| line.contains(*needle))
            .map(|needle| (needle, line))
    });
    let markers_passed = next_marker == markers.len();
    let passed =
        markers_passed && !action_failed && forbidden_hit.is_none() && guest_halt.is_none();
    stop_vm(&mut child, container.as_deref(), &mut mock);

    if let Some((needle, line)) = forbidden_hit {
        eprintln!("{label}: FAIL — forbidden output {needle:?} in serial line {line:?}");
    }
    if passed {
        println!("{label}: PASS — kernel reached {}", markers.join(" + "));
    } else {
        if action_failed {
            eprintln!("{label}: FAIL — a mid-marker action failed");
        }
        if let Some(line) = guest_halt.as_deref() {
            eprintln!(
                "{label}: FAIL — {}",
                guest_halt_diagnostic(markers, next_marker, line)
            );
        } else if !markers_passed {
            let missing = markers[next_marker..].join(" + ");
            let budget = if keyboard && next_marker == markers.len() - 1 {
                format!("within {KEYBOARD_PHASE_TIMEOUT:?} of SHELL_OK")
            } else {
                format!("within {timeout:?}")
            };
            eprintln!("{label}: FAIL — missing {missing} {budget}");
        }
        for line in &collected {
            eprintln!("{label}| {line}");
        }
    }
    passed
}

fn ignore_marker(_observed: usize) -> bool {
    true
}

/// Format a halt with both the last matched marker and the exact progress
/// through the chain. The count keeps `after boot` and adjacent phases
/// unambiguous in the 27-marker and two-VM lanes.
fn guest_halt_diagnostic(markers: &[&str], next_marker: usize, line: &str) -> String {
    let after = next_marker
        .checked_sub(1)
        .and_then(|index| markers.get(index))
        .copied()
        .unwrap_or("boot");
    format!(
        "guest halted after {after} ({next_marker}/{} markers matched): {line}",
        markers.len()
    )
}

/// Halt signatures emitted by the kernel and the ring-3 apps, matched as
/// **substrings** of a serial line.
///
/// * `FATAL:` — the kernel's deliberate-failure prefix (`fatal()` helpers) and
///   the ring-3 apps' own failure writes (`user/net`, `user/edit`, …).
/// * `PANIC:` — the kernel's panic handler (`kernel/src/main.rs`), which is
///   also the heap's out-of-memory signature.
/// * `tcp: connect rejected` — the refused-connect halt
///   (`kernel/src/netstack.rs`).
/// * `syscall: exit(…)` **plus** `no process scheduler yet` — the bare
///   `exit` syscall's fail-closed halt (`kernel/src/userland/syscall.rs`).
///
/// The `tcp:` and `syscall:` **prefixes** are not signatures on their own:
/// the same prefixes carry routine lines on the success path of the boot
/// chain's TCP proof (`tcp: connected to …`, `tcp: <status line>`,
/// `tcp: connection closed cleanly …`) and of every ring-3 process's normal
/// exit (`syscall: exit(…) -> back to idle`). Only the phrase discriminates,
/// so a bare `tcp:` / `syscall:` token would abort a *green* lane.
///
/// `EXC:` is deliberately absent: the plain smoke's breakpoint exception
/// resumes cleanly. `USER_FAULT:` is deliberately absent too: it kills the
/// *task*, not the guest.
const HALT_SIGNATURES: [&str; 3] = ["FATAL:", "PANIC:", "tcp: connect rejected"];

/// The two halves of the halting ring-3 `exit`. The routine exit shares the
/// `syscall: exit(` prefix and differs only in the suffix.
const HALT_SYSCALL_SIGNATURE: [&str; 2] = ["syscall: exit(", "no process scheduler yet"];

/// Match a halt **anywhere** in the line. The shell's prompt and the ring-3
/// `write` syscall both print without a newline, so a halt can land
/// mid-line — `reemplazo> FATAL: …` or, when the preceding ring-3 write left
/// no trailing separator, `USER_NET_OK polls=3FATAL: …`. A whole-token or
/// whole-line match would miss the second shape.
///
/// A line explicitly labelled `diagnostic:` is quoted diagnostic prose, not a
/// guest halt emission; its example tokens must not stop the lane.
fn is_guest_halt(line: &str) -> bool {
    let mut tokens = line.split_whitespace();
    let Some(first) = tokens.next() else {
        return false;
    };
    if first == "diagnostic:" {
        return false;
    }
    if HALT_SIGNATURES
        .iter()
        .any(|signature| line.contains(signature))
    {
        return true;
    }
    HALT_SYSCALL_SIGNATURE
        .iter()
        .all(|part| line.contains(part))
}

/// Read serial lines until `*next_marker == target`, the guest halts, or
/// `deadline` passes; every line is logged and kept for the failure dump.
///
/// `Ok(true)` means the target was reached, `Ok(false)` means the deadline or
/// channel EOF arrived first, and `Err(line)` means the guest printed a halt.
/// The real halt emissions are `FATAL:`, `PANIC:`, `syscall: exit(…) — no
/// process scheduler yet` and `tcp: connect rejected`; the routine lines that
/// share their prefixes (`tcp: connected to …`, `syscall: exit(…) -> back to
/// idle`) are not halts. The match is a substring match, so a halt that lands
/// mid-line is still seen; `EXC:` deliberately does not trip because the
/// plain smoke's breakpoint exception resumes cleanly.
///
/// `exact` requires the trimmed line to equal the expected marker
/// instead of merely containing it — used for `KEYBOARD_OK`, which must
/// be the shell's `echo` *output*: the typed characters `echo
/// KEYBOARD_OK` also appear in the input echo, and that alone proves
/// only decoding, not builtin execution. `on_marker` runs synchronously after
/// each observed marker and may fail the whole lane (the mid-marker HMP action).
#[allow(clippy::too_many_arguments)]
fn wait_for_markers(
    rx: &mpsc::Receiver<String>,
    markers: &[&str],
    next_marker: &mut usize,
    collected: &mut Vec<String>,
    target: usize,
    deadline: Instant,
    exact: bool,
    on_marker: &mut dyn FnMut(usize) -> bool,
) -> Result<bool, String> {
    while *next_marker < target {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(line) = rx.recv_timeout(remaining) else {
            break; // VM exited or channel closed before the target
        };
        println!("smoke| {line}");
        if is_guest_halt(&line) {
            collected.push(line.clone());
            return Err(line);
        }
        let expected = markers[*next_marker];
        let matched = if exact {
            line.trim() == expected
        } else {
            line.contains(expected)
        };
        if matched {
            let observed = *next_marker;
            *next_marker += 1;
            if !on_marker(observed) {
                collected.push(line);
                return Ok(false);
            }
        }
        collected.push(line);
    }
    Ok(*next_marker == target)
}

/// Execute one action in the same boot deadline as the marker wait. Failure is
/// deliberately loud and makes `drive_vm_with_forbidden` stop and fail the lane.
fn perform_marker_action(
    root: &Path,
    label: &str,
    action: MarkerAction,
    deadline: Instant,
) -> bool {
    match action {
        MarkerAction::SendKey(key) => {
            send_key_via_monitor(("127.0.0.1", monitor_port(root)), label, key, deadline)
        }
    }
}

/// HMP's answer shape: the banner and a `(qemu) ` prompt on connect, then —
/// after one command — whatever that command printed, then the prompt again.
/// `sendkey` prints nothing when QEMU accepts it, so the bytes between the
/// command and the next prompt are the whole reply: anything there (besides
/// the echoed command itself) is QEMU's rejection text. Reading the reply is
/// what turns a rejected `sendkey` into an immediate, named failure instead of
/// a lane timeout several seconds later with no cause on record (UAL-6 F3-6).
const MONITOR_PROMPT: &str = "(qemu)";

/// HMP answers immediately; a window this wide is still negligible against
/// the lanes' 30–60 s boot deadlines but keeps a wedged monitor from hanging
/// the action.
const MONITOR_REPLY_WINDOW: Duration = Duration::from_secs(3);

/// One `read` at a time; the window above bounds the total wait.
const MONITOR_READ_TIMEOUT: Duration = Duration::from_millis(250);

/// What the monitor sent after a command: the text before its next `(qemu) `
/// prompt (the prompt itself excluded), a window timeout, or an early close.
enum MonitorReply {
    Prompt(String),
    TimedOut,
    Closed,
}

/// Read from `stream` until the next [`MONITOR_PROMPT`] or the bounded reply
/// window (also capped by the lane `deadline`). The text **before** the prompt
/// is returned, so the caller never mistakes the prompt for output.
fn read_monitor_reply(stream: &mut TcpStream, deadline: Instant) -> MonitorReply {
    let limit = (Instant::now() + MONITOR_REPLY_WINDOW).min(deadline);
    let _ = stream.set_read_timeout(Some(MONITOR_READ_TIMEOUT));
    let mut reply = Vec::new();
    let mut chunk = [0u8; 512];
    while Instant::now() < limit {
        match stream.read(&mut chunk) {
            Ok(0) => return MonitorReply::Closed,
            Ok(n) => {
                reply.extend_from_slice(&chunk[..n]);
                if let Some(at) = reply
                    .windows(MONITOR_PROMPT.len())
                    .position(|window| window == MONITOR_PROMPT.as_bytes())
                {
                    return MonitorReply::Prompt(
                        String::from_utf8_lossy(&reply[..at]).into_owned(),
                    );
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return MonitorReply::Closed,
        }
    }
    MonitorReply::TimedOut
}

/// Remove ANSI CSI sequences — QEMU's readline decorates its HMP echo with
/// them (`\x1b[K` erase-to-end, `\x1b[D` cursor-left, one burst per typed
/// character). Only well-formed CSI sequences (ESC [ params* intermediates* final )
/// are stripped; malformed/unterminated sequences are preserved so the verdict
/// sees garbage and fails closed. Unknown escape shapes are left in place as before.
fn strip_ansi_csi(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == 0x1b && bytes.get(at + 1) == Some(&b'[') {
            // CSI: ESC [ 0x30..0x3F (params) 0x20..0x2F (intermediates) 0x40..0x7E (final)
            let mut cursor = at + 2;
            // consume parameter bytes (0x30..0x3F)
            while cursor < bytes.len() && (0x30..=0x3F).contains(&bytes[cursor]) {
                cursor += 1;
            }
            // consume intermediate bytes (0x20..0x2F)
            while cursor < bytes.len() && (0x20..=0x2F).contains(&bytes[cursor]) {
                cursor += 1;
            }
            // must have exactly one final byte (0x40..0x7E)
            if cursor < bytes.len() && (0x40..=0x7E).contains(&bytes[cursor]) {
                // complete CSI sequence: skip it entirely
                at = cursor + 1;
            } else {
                // malformed or unterminated: preserve the ESC and continue
                plain.push(bytes[at]);
                at += 1;
            }
        } else {
            plain.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&plain).into_owned()
}

/// Is `echo` the echo of `command`? QEMU's HMP readline answers every typed
/// character by redrawing the whole line, so the ANSI-stripped echo of
/// `sendkey a` is the chain `s` + `se` + … + `sendkey a` — increasing
/// prefixes of the command, each one character longer — and it may stop
/// short of the full command when the final redraw races past the reply
/// window. A monitor may also not echo at all (empty). Every redraw step
/// must add exactly one character: a chain that jumps or diverges is an echo
/// shape we do not recognize and fails closed.
fn is_monitor_echo(echo: &str, command: &str) -> bool {
    if echo.is_empty() {
        return true; // a monitor that does not echo
    }
    let command = command.as_bytes();
    let echo = echo.as_bytes();
    let mut at = 0;
    for len in 1..=command.len() {
        if !echo[at..].starts_with(&command[..len]) {
            return false;
        }
        at += len;
        if at == echo.len() {
            return true; // a truncated chain stops at a redraw boundary
        }
    }
    false // longer than the complete chain: not this command's echo
}

/// Classify the bytes a monitor sent between our command and its next
/// [`MONITOR_PROMPT`]. `Ok(())` — the reply is only the command's echo (QEMU
/// accepted it; the guest's own `USER_EVENT` marker, not this reply, remains
/// the authoritative success signal — this read only makes failures fast).
/// `Err` — the reply carries QEMU's rejection text (returned ANSI-stripped),
/// or its echo is neither empty nor the command's redraw chain (fail closed).
fn monitor_reply_verdict(reply: &str, command: &str) -> Result<(), String> {
    let plain = strip_ansi_csi(reply);
    let mut lines = plain.lines();
    let echo = lines.next().unwrap_or("");
    let output: Vec<&str> = lines
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if !output.is_empty() {
        return Err(output.join(" | "));
    }
    if is_monitor_echo(echo, command) {
        Ok(())
    } else {
        Err(format!("unrecognized echo {echo:?}"))
    }
}

/// Type `sendkey {key}` into QEMU's HMP monitor at `addr` and read its reply
/// (see [`read_monitor_reply`]). Silent on success; a rejection — or a monitor
/// that never answers — is a loud, named failure that stops the lane.
fn send_key_via_monitor(addr: (&str, u16), label: &str, key: &str, deadline: Instant) -> bool {
    let command = format!("sendkey {key}");
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() < deadline => {
                println!("smoke| monitor {} not ready ({error}); retrying", addr.1);
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => {
                eprintln!(
                    "{label}: cannot reach QEMU monitor for {command} at {}:{}: {error}",
                    addr.0, addr.1
                );
                return false;
            }
        }
    };
    // Consume the banner and its prompt first, so the reply scan below only
    // ever sees this command's own output. A monitor that never prompts is
    // broken — fail the lane here rather than read its banner as a rejection.
    match read_monitor_reply(&mut stream, deadline) {
        MonitorReply::Prompt(_) => {}
        MonitorReply::TimedOut => {
            eprintln!("{label}: QEMU monitor never showed its prompt for {command}");
            return false;
        }
        MonitorReply::Closed => {
            eprintln!(
                "{label}: QEMU monitor closed the connection before its prompt for {command}"
            );
            return false;
        }
    }
    if let Err(error) = writeln!(stream, "{command}") {
        eprintln!("{label}: monitor write failed for {command}: {error}");
        return false;
    }
    match read_monitor_reply(&mut stream, deadline) {
        MonitorReply::Prompt(reply) => {
            // The echo is ANSI-decorated and fragmented — QEMU redraws the
            // whole line after every character, so a plain `replace` never
            // matches the raw bytes; classify the reply structurally instead
            // (see `monitor_reply_verdict`).
            if let Err(reason) = monitor_reply_verdict(&reply, &command) {
                eprintln!("{label}: QEMU monitor rejected {command}: {reason}");
                return false;
            }
        }
        MonitorReply::TimedOut => {
            eprintln!("{label}: QEMU monitor never answered {command}");
            return false;
        }
        MonitorReply::Closed => {
            eprintln!("{label}: QEMU monitor closed the connection before answering {command}");
            return false;
        }
    }
    println!("{label}: marker action {command}");
    true
}

/// Connect to QEMU's HMP monitor (bounded retry — it may not be
/// listening yet) and type `echo KEYBOARD_OK` key by key with
/// `sendkey`, followed by Enter. Key names are QEMU's `QKeyCode` enum
/// (qapi/ui.json): letters as-is, `spc` space, `ret` Enter,
/// `shift-<key>` presses the chord (uppercase), `_` is `shift-minus`.
/// QEMU's input queue paces press/delay/release at ~10 ms each and
/// preserves order, so the burst needs no host-side sleeps.
fn type_echo_command(root: &Path, deadline: Instant) -> bool {
    let addr = ("127.0.0.1", monitor_port(root));
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(s) => break s,
            Err(e) if Instant::now() < deadline => {
                println!("smoke| monitor {} not ready ({e}); retrying", addr.1);
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!(
                    "smoke: cannot reach QEMU monitor at {}:{}: {e}",
                    addr.0, addr.1
                );
                return false;
            }
        }
    };
    const KEYS: [&str; 17] = [
        "e",
        "c",
        "h",
        "o",
        "spc",
        "shift-k",
        "shift-e",
        "shift-y",
        "shift-b",
        "shift-o",
        "shift-a",
        "shift-r",
        "shift-d",
        "shift-minus",
        "shift-o",
        "shift-k",
        "ret",
    ];
    for key in KEYS {
        if let Err(e) = writeln!(stream, "sendkey {key}") {
            eprintln!("smoke: monitor write failed: {e}");
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pin the two *actual* volume-builder call sites used by `smoke_ssh`, not
    /// merely `write_fat16_image(..., false)` in isolation. Flipping either
    /// literal to `true` writes the source magic here and fails this test.
    #[test]
    fn ssh_lane_volume_call_sites_stay_unmarked() {
        const SOURCE_MAGIC: &[u8] = b"reemplazo-disk-v1";
        let dir = std::env::temp_dir().join(format!(
            "reemplazo-ssh-lane-volumes-{:016x}-{}",
            checkout_hash(&repo_root()),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temporary SSH volume directory");
        let server = dir.join("server.img");
        let client = dir.join("client.img");
        write_ssh_smoke_volumes(
            &server,
            &client,
            &[0x11; 32],
            &[0x22; 32],
            b"ssh-ed25519 AAAA reemplazo-test\n",
        )
        .expect("the SSH lane's actual volume builder succeeds");

        for (label, path) in [("server", &server), ("client", &client)] {
            let mut boot = [0u8; 512];
            std::fs::File::open(path)
                .and_then(|mut file| file.read_exact(&mut boot))
                .expect("read the SSH volume's boot sector");
            let marker_end = 62 + SOURCE_MAGIC.len() + 1; // magic + checksum
            assert!(
                boot[62..marker_end].iter().all(|&byte| byte == 0),
                "{label} SSH volume carries the forbidden installer source magic"
            );
            assert_eq!(&boot[0..11], b"\xEB<\x90MSDOS5.0");
            assert_eq!(&boot[510..512], &[0x55, 0xAA]);
        }
        std::fs::remove_dir_all(&dir).expect("remove temporary SSH volumes");
    }

    /// The script asserted here is the same function `run_two_vm_ssh` invokes.
    /// The install lane uses `mocks::mock_loop`; its push pair must remain.
    #[test]
    fn ssh_mock_script_excludes_push_ports_and_install_script_retains_them() {
        let ssh_script = mock_loop_prefix();
        for port in ["8090", "8091"] {
            assert!(
                !ssh_script.contains(port),
                "smoke-ssh mock script unexpectedly contains push port {port}: {ssh_script}"
            );
        }
        assert!(ssh_script.contains("-p 8099"));
        assert!(ssh_script.contains("-p 8098"));

        let install_script = mocks::mock_loop();
        for port in ["8090", "8091"] {
            assert!(
                install_script.contains(&format!("-p {port}")),
                "smoke-install lost its push responder on port {port}"
            );
        }
    }

    /// Hostile serial input goes through the lane's own predicate. Every
    /// forbidden string is independently rejected, including the four shapes
    /// that originally hid behind the two-push setup.
    #[test]
    fn ssh_serial_rejects_git_push_and_every_installer_marker() {
        for marker in SSH_FORBIDDEN_SERIAL_MARKERS {
            let serial = format!("BOOT_OK\nsmoke| {marker}\nSSHD_OK\n");
            assert_eq!(
                forbidden_ssh_serial_marker(&serial),
                Some(marker),
                "the SSH lane accepted forbidden serial output {marker:?}"
            );
        }
    }

    /// The negative gate must not reject the SSH lane's legitimate network,
    /// fetch, boot, client, server, or OpenSSH-interop evidence.
    #[test]
    fn ssh_serial_accepts_all_allowed_markers() {
        let allowed = [
            "BOOT_OK",
            "VGA_OK",
            "FB_OK",
            "MEM_OK",
            "ALLOC_OK",
            "RTC_OK",
            "PCI_OK",
            "USB_KBD_OK",
            "E1000_OK",
            "AHCI_OK",
            "NET_OK",
            "PING_OK",
            "DHCP_OK",
            "DNS_OK",
            "TCP_OK",
            "TLS_OK",
            "HTTP_OK",
            "GIT_LSREMOTE_OK",
            "GIT_FETCH_OK",
            "SSH_KEXINIT_OK",
            "SSH_KEX_OK",
            "SSHD_LISTEN_OK",
            "SSHD_KEXINIT_OK",
            "SSHD_SESSION_OK",
            "SSHD_INTEROP_OK",
            "SSHD_OK",
            "SSHD_EXEC_OK",
            "INTEROP_OK",
            "SHELL_OK",
        ];
        let serial = allowed.join("\n");
        assert_eq!(forbidden_ssh_serial_marker(&serial), None);
    }

    /// A preloaded halt line must end the wait while its sender is still open:
    /// waiting for channel EOF or the 30-second deadline would fail this test.
    #[test]
    fn marker_wait_fatal_returns_early_and_preserves_serial() {
        let (tx, rx) = mpsc::channel();
        let fatal = "FATAL: git: store: push: pack object refused: PackTooLarge";
        tx.send("BOOT_OK".to_string()).unwrap();
        tx.send(fatal.to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();
        let started = Instant::now();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK", "NET_OK"],
            &mut next_marker,
            &mut collected,
            2,
            Instant::now() + Duration::from_secs(30),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Err(fatal.to_string()));
        assert_eq!(next_marker, 1);
        assert_eq!(collected, vec!["BOOT_OK".to_string(), fatal.to_string()]);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the halt was only noticed at the deadline"
        );
        drop(tx);
    }

    /// The plain lane's breakpoint proof is a resumed exception, not a halt.
    #[test]
    fn marker_wait_resumed_exception_does_not_trip_halt() {
        let (tx, rx) = mpsc::channel();
        let exception = "EXC: breakpoint at rip=0x1234 — resumed cleanly";
        tx.send(exception.to_string()).unwrap();
        tx.send("BOOT_OK".to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() + Duration::from_secs(1),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Ok(true));
        assert_eq!(next_marker, 1);
        assert_eq!(collected[0], exception);
        drop(tx);
    }

    /// An empty, still-open channel at an expired deadline is a timeout, which
    /// must stay distinguishable from the `Err` guest-halt outcome.
    #[test]
    fn marker_wait_timeout_is_distinct_from_guest_halt() {
        let (tx, rx) = mpsc::channel();
        let mut next_marker = 0;
        let mut collected = Vec::new();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() - Duration::from_secs(1),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Ok(false));
        assert_eq!(next_marker, 0);
        assert!(collected.is_empty());
        drop(tx);
    }

    /// Only the kernel/ring-3 halt prefix is fatal; an incidental mention in
    /// the middle of an otherwise legitimate serial line must not stop a lane.
    #[test]
    fn marker_wait_embedded_fatal_text_does_not_trip_halt() {
        let (tx, rx) = mpsc::channel();
        tx.send("diagnostic: the words FATAL: and EXC: are quoted here".to_string())
            .unwrap();
        tx.send("BOOT_OK".to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() + Duration::from_secs(1),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Ok(true));
        assert_eq!(next_marker, 1);
        drop(tx);
    }

    fn assert_halt_line(line: &str) {
        let (tx, rx) = mpsc::channel();
        tx.send(line.to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();
        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() + Duration::from_millis(50),
            false,
            &mut ignore_marker,
        );
        assert_eq!(outcome, Err(line.to_string()));
        assert_eq!(next_marker, 0);
        assert_eq!(collected, vec![line.to_string()]);
        drop(tx);
    }

    #[test]
    fn marker_wait_panic_returns_early() {
        assert_halt_line("PANIC: memory allocation of 8388608 bytes failed");
    }

    #[test]
    fn marker_wait_syscall_exit_returns_early() {
        assert_halt_line("syscall: exit(1) — no process scheduler yet");
    }

    #[test]
    fn marker_wait_tcp_connect_rejection_returns_early() {
        assert_halt_line("tcp: connect rejected: ConnectionRefused");
    }

    #[test]
    fn marker_wait_fatal_prefix_is_a_halt_token() {
        assert_halt_line("FATAL: git: push: refused");
    }

    #[test]
    fn marker_wait_midline_halts_return_early() {
        assert_halt_line("reemplazo> FATAL: git: store: push: pack object refused: PackTooLarge");
        assert_halt_line("USER_NET_OK polls=3 PANIC: memory allocation failed");
        // The **halting** ring-3 exit carries the `— no process scheduler
        // yet` suffix; the routine one says `-> back to idle` and is pinned
        // as a non-halt in `routine_tcp_and_syscall_lines_are_not_halts`.
        assert_halt_line("USER_NET_OK polls=3 syscall: exit(1) — no process scheduler yet");
        assert_halt_line("USER_NET_OK polls=3 tcp: connect rejected: ConnectionRefused");
    }

    /// The ring-3 `write` syscall prints **without a newline**, so the next
    /// kernel emission is concatenated onto it with no separator at all. A
    /// whole-token or whole-line match misses that shape; a substring match
    /// catches it.
    #[test]
    fn marker_wait_unterminated_ring3_write_halts_return_early() {
        assert_halt_line("USER_NET_OK polls=3FATAL: unet: recv errno 5");
        assert_halt_line("USER_NET_OK polls=3PANIC: memory allocation failed");
        assert_halt_line("USER_NET_OK polls=3tcp: connect rejected: ConnectionRefused");
        assert_halt_line("USER_NET_OK polls=3syscall: exit(1) — no process scheduler yet");
    }

    /// The routine lines that share the `tcp:` and `syscall:` prefixes with
    /// the two halting emissions. Every one of them is on the **success**
    /// path of a lane — the boot chain's `TCP_OK` proof and every ring-3
    /// process's normal exit — so classifying them as halts aborts a green
    /// lane. This is the regression the bare `tcp:` / `syscall:` tokens
    /// introduced.
    #[test]
    fn routine_tcp_and_syscall_lines_are_not_halts() {
        for routine in [
            "tcp: connected to 140.82.113.4:80",
            "tcp: connected to 140.82.112.3:80",
            "tcp: HTTP/1.1 200 OK",
            "tcp: (status line contains non-printable bytes)",
            "tcp: connection closed cleanly (TimeWait)",
            "tcp: connection closed cleanly (Closed)",
            "syscall: exit(0) -> back to idle",
            "syscall: exit(1) -> back to idle",
        ] {
            assert!(
                !is_guest_halt(routine),
                "the routine line {routine} was classified as a guest halt"
            );
        }
    }

    /// The exhaustive list of the guest's halting emissions (re-derived from
    /// the kernel and the ring-3 apps): the two prefixes and the two phrases.
    #[test]
    fn every_halting_emission_is_a_halt() {
        for halting in [
            "FATAL: git: push: refused",
            "FATAL: unet: recv errno 5",
            "PANIC: memory allocation of 8388608 bytes failed",
            "tcp: connect rejected: ConnectionRefused",
            "syscall: exit(1) — no process scheduler yet",
        ] {
            assert!(
                is_guest_halt(halting),
                "the halting line {halting} was not classified as a guest halt"
            );
        }
    }

    #[test]
    fn halt_tokens_do_not_match_user_fault_or_quoted_prose() {
        assert!(!is_guest_halt("USER_FAULT: page fault — killing task"));
        assert!(!is_guest_halt(
            "diagnostic: the words FATAL: and EXC: are quoted here"
        ));
        assert!(!is_guest_halt("diagnostic: \"PANIC:\" is quoted too"));
        assert!(!is_guest_halt(
            "EXC: breakpoint at rip=0x1234 — resumed cleanly"
        ));
        assert!(!is_guest_halt(
            "EXC: unexpected IRQ 33 (all but IRQ0 masked)"
        ));
    }

    #[test]
    fn guest_halt_diagnostic_reports_exact_marker_progress() {
        assert_eq!(
            guest_halt_diagnostic(&["BOOT_OK", "NET_OK", "TCP_OK"], 0, "PANIC: oom"),
            "guest halted after boot (0/3 markers matched): PANIC: oom"
        );
        assert_eq!(
            guest_halt_diagnostic(&["BOOT_OK", "NET_OK", "TCP_OK"], 2, "FATAL: no"),
            "guest halted after NET_OK (2/3 markers matched): FATAL: no"
        );
    }

    /// A failed mid-marker action stops before the next already-available
    /// marker is consumed; it can never degrade into a silent skip.
    #[test]
    fn marker_wait_action_failure_stops_before_the_next_marker() {
        let (tx, rx) = mpsc::channel();
        tx.send("USER_EVENT_WAITING".to_string()).unwrap();
        tx.send("USER_EVENT_OK".to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();
        let mut observed = Vec::new();
        let mut fail_first = |index| {
            observed.push(index);
            false
        };

        let outcome = wait_for_markers(
            &rx,
            &["USER_EVENT_WAITING", "USER_EVENT_OK"],
            &mut next_marker,
            &mut collected,
            2,
            Instant::now() + Duration::from_secs(1),
            false,
            &mut fail_first,
        );

        assert_eq!(outcome, Ok(false));
        assert_eq!(observed, vec![0]);
        assert_eq!(next_marker, 1);
        assert_eq!(collected, vec!["USER_EVENT_WAITING".to_string()]);
        drop(tx);
    }

    /// F3-6: `perform_marker_action` must read the monitor's reply, so a
    /// rejected `sendkey` is diagnosed immediately instead of failing the lane
    /// seconds later as a timeout with no cause. The fake monitor answers
    /// exactly like QEMU's HMP: banner + prompt on connect, then the command's
    /// echo and the next prompt — plus the command's own output when rejected.
    ///
    /// The fixtures are the operator-measured QEMU 10.0.13 HMP bytes. The
    /// readline echoes every keystroke by **redrawing the whole line** — for
    /// `sendkey a` the ANSI-stripped echo is `s` + `se` + … + `sendkey a`
    /// (increasing prefixes of the command concatenated), with a `\x1b[K`
    /// erase and one `\x1b[D` cursor-return per redrawn character between
    /// redraws — so the command's bytes never appear contiguously except in
    /// the final redraw, and the final redraw can arrive after the reply
    /// window (the chain stays truncated). A rejection adds its error on its
    /// own line **after** the echo. A reply whose echo is neither empty nor a
    /// prefix chain, or anything beyond the echo, must fail loudly.
    #[test]
    fn marker_action_reads_the_monitor_reply_and_reports_a_rejection() {
        // QEMU's measured per-redraw decoration: the whole line redrawn, then
        // `\x1b[K`, then one `\x1b[D` per redrawn character (cursor back to
        // column 1), then a final `\x1b[K` + CRLF before the prompt/output.
        fn hmp_echo(redraws: &[&str]) -> Vec<u8> {
            let mut raw = Vec::new();
            for redraw in redraws {
                raw.extend_from_slice(redraw.as_bytes());
                raw.extend_from_slice(b"\x1b[K");
                for _ in 0..redraw.len() {
                    raw.extend_from_slice(b"\x1b[D");
                }
            }
            raw.extend_from_slice(b"\x1b[K\r\n");
            raw
        }
        // `sendkey a`: the exact bytes the RED lane captured — the read window
        // closed before the final redraw, so the chain stops at `sendkey`.
        const LANE_SUCCESS_ECHO: &[u8] = b"s\x1b[K\x1b[Dse\x1b[K\x1b[D\x1b[Dsen\x1b[K\x1b[D\x1b[D\x1b[Dsend\x1b[K\x1b[D\x1b[D\x1b[D\x1b[Dsendk\x1b[K\x1b[D\x1b[D\x1b[D\x1b[D\x1b[Dsendke\x1b[K\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[Dsendkey\x1b[K\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[K";
        // The same echo rendered completely: one whole-line redraw per typed
        // character (the probe's success capture, ANSI-stripped, is exactly
        // `ssesensendsendksendkesendkeysendkey sendkey a`).
        let full_success_echo = hmp_echo(&[
            "s",
            "se",
            "sen",
            "send",
            "sendk",
            "sendke",
            "sendkey",
            "sendkey ",
            "sendkey a",
        ]);
        // `sendkey bogus` rejected, as the probe captured it (ANSI-stripped:
        // `ssesensendsendksendkesendkeysendkey sendkey bogus` — the redraws
        // jump from the 8-char prefix straight to the whole line) followed by
        // the error on its own line.
        let full_rejection_echo = hmp_echo(&[
            "s",
            "se",
            "sen",
            "send",
            "sendk",
            "sendke",
            "sendkey",
            "sendkey ",
            "sendkey bogus",
        ]);
        let mut rejection_reply = full_rejection_echo;
        rejection_reply.extend_from_slice(b"invalid parameter: bogus\r\n");
        // The fixtures strip to exactly the operator's measured bytes.
        assert_eq!(
            strip_ansi_csi(&String::from_utf8_lossy(&full_success_echo)).trim_end(),
            "ssesensendsendksendkesendkeysendkey sendkey a"
        );
        assert_eq!(
            strip_ansi_csi(&String::from_utf8_lossy(&rejection_reply)).trim_end(),
            "ssesensendsendksendkesendkeysendkey sendkey bogus\r\ninvalid parameter: bogus"
        );
        assert_eq!(
            strip_ansi_csi(&String::from_utf8_lossy(LANE_SUCCESS_ECHO)),
            "ssesensendsendksendkesendkey"
        );
        let with_prompt = |mut body: Vec<u8>| -> Vec<u8> {
            body.extend_from_slice(b"(qemu) ");
            body
        };
        // Five sequential connections: the lane's truncated echo (accepted),
        // the complete echo (accepted), a monitor that does not echo
        // (accepted), the real rejection (rejected), and a reply that is
        // neither echo nor known error shape (rejected — fail closed).
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "sendkey a",
                with_prompt([LANE_SUCCESS_ECHO, b"\r\n".as_slice()].concat()),
            ),
            ("sendkey a", with_prompt(full_success_echo)),
            ("sendkey a", with_prompt(b"\r\n".to_vec())),
            ("sendkey bogus", with_prompt(rejection_reply)),
            ("sendkey a", with_prompt(b"monitor says no\r\n".to_vec())),
        ];
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener.local_addr().expect("the listener's address");
        let ip = addr.ip().to_string();
        let port = addr.port();
        let server = std::thread::spawn(move || {
            for (command, reply) in cases {
                let (mut stream, _) = listener.accept().expect("the action connects");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("a read timeout on the fake monitor");
                use std::io::Write as _;
                stream
                    .write_all(b"QEMU 8.2.0 monitor - type 'help' for more information\n(qemu) ")
                    .expect("write the banner");
                let mut line = String::new();
                std::io::BufRead::read_line(
                    &mut std::io::BufReader::new(stream.try_clone().expect("clone the socket")),
                    &mut line,
                )
                .expect("read the sendkey line");
                assert_eq!(
                    line.trim(),
                    command,
                    "the action must send the exact sendkey line"
                );
                stream.write_all(&reply).expect("write the reply");
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        assert!(send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        assert!(send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        assert!(!send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "bogus",
            deadline
        ));
        assert!(!send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        server.join().expect("the fake monitor thread");
    }

    /// Malformed or unterminated CSI sequences must be preserved as text
    /// so the verdict sees garbage and fails closed. This test verifies the
    /// strict CSI grammar: ESC [ 0x30..0x3F (params) 0x20..0x2F (intermediates) 0x40..0x7E (final).
    #[test]
    fn strip_ansi_csi_preserves_malformed_sequences() {
        // Four malformed inputs from the reviewer's probe:
        // - unterminated CSI with digits (no final byte)
        // - unterminated CSI followed by CR LF
        // - ESC [ at end of string (nothing after)
        // - ESC [ followed by byte outside CSI grammar (0x80 is not 0x20..0x7E)
        let replies = [
            "\x1b[123",     // unterminated: digits but no final byte
            "\x1b[123\r\n", // unterminated with CRLF after
            "s\x1b[",       // ESC [ at end of string
            "\x1b[\u{80}",  // ESC [ followed by non-guard byte (0x80)
        ];
        for reply in &replies {
            // After stripping, malformed CSI is preserved as visible text
            let stripped = strip_ansi_csi(reply);
            // The reply should NOT be empty (malformed CSI preserved)
            // A valid strip of a complete CSI would produce empty, so non-empty
            // means malformed input is preserved (fail-closed)
            assert!(
                !stripped.is_empty(),
                "malformed CSI {reply:?} was incorrectly stripped to empty"
            );
        }
        // Verify monitor_reply_verdict rejects these as non-echo input
        for reply in &replies {
            let verdict = monitor_reply_verdict(reply, "sendkey a");
            assert!(
                verdict.is_err(),
                "malformed CSI {reply:?} should be rejected, got {verdict:?}"
            );
        }
    }

    /// DCS and OSC sequences are not CSI and must remain in place (fail-closed).
    #[test]
    fn strip_ansi_csi_preserves_dcs_and_osc() {
        // ESC P ... ESC \ is DCS (Device Control String), not CSI.
        // The real DCS shape (ESC P, no space) must be exercised: a fixture
        // with ESC + SPACE would let a swallow-everything strip pass (M3).
        let dcs = "\x1bPresponse\x1b\\";
        let dcs_stripped = strip_ansi_csi(dcs);
        // The ENTIRE DCS sequence must survive byte-exact: an
        // escape-swallowing strip would drop the ESC P intro and fail this.
        assert_eq!(
            dcs_stripped, dcs,
            "DCS must be preserved byte-exact, not partially stripped"
        );

        // ESC ] ... ESC \ is OSC (Operating System Command), not CSI.
        let osc = "\x1b]0;title\x1b\\";
        let osc_stripped = strip_ansi_csi(osc);
        // Same byte-exact requirement for OSC.
        assert_eq!(
            osc_stripped, osc,
            "OSC must be preserved byte-exact, not partially stripped"
        );

        // Both DCS and OSC remain in stripped text, so monitor_reply_verdict rejects them
        assert!(
            monitor_reply_verdict(dcs, "sendkey a").is_err(),
            "DCS reply should be rejected as non-echo"
        );
        assert!(
            monitor_reply_verdict(osc, "sendkey a").is_err(),
            "OSC reply should be rejected as non-echo"
        );
    }

    /// The `smoke_user` budget must stay strictly above the base `smoke`
    /// budget: the user lane carries the full GitHub/SSH/AI chain plus the
    /// userland proofs, and was measurably starved at 30 s (the operator's
    /// RED run timed out at `USER_RUN_OK`). Mutating `SMOKE_USER_TIMEOUT`
    /// back to 30 s must turn this red.
    #[test]
    fn smoke_user_budget_exceeds_smoke_budget() {
        assert!(
            SMOKE_USER_TIMEOUT > SMOKE_TIMEOUT,
            "SMOKE_USER_TIMEOUT ({SMOKE_USER_TIMEOUT:?}) must exceed SMOKE_TIMEOUT \
             ({SMOKE_TIMEOUT:?}) — the user lane carries the full boot chain plus the \
             userland proofs and was measurably starved at the base budget"
        );
    }
}
