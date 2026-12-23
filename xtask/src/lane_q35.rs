//! PORT-5: q35 chipset smoke test lane.
//!
//! This module implements `cargo xtask smoke-q35`, a new smoke test lane that
//! proves the OS boots on QEMU's q35 chipset. The q35 chipset uses:
//! - ICH9 AHCI controller (instead of ICH7)
//! - Different PCI interrupt routing
//! - i8042 PS/2 keyboard only (no USB HID in early boot)
//!
//! Marker chain:
//! BOOT_OK → VGA_OK → FB_OK → MEM_OK → ALLOC_OK → RTC_OK → PCI_OK
//! → AHCI_OK → FAT_OK → FS_WRITE_OK → E1000_OK → platform: q35-smoke
//! → INT_OK → SHELL_OK → Q35_SHELL_OK
//!
//! `Q35_SHELL_OK` is the typed `echo` output over the i8042 path (q35
//! has no USB HID in early boot). The chain stops at `SHELL_OK`: the
//! ring-3 boot proof's no-parent fault refusal halts the kernel
//! (issue #29), so a staged user ELF's demo would never reach the
//! prompt — `run_bare` keeps the prompt reachable, and `smoke-user`
//! owns the ring-3 proof.

use super::*;

const Q35_TIMEOUT: Duration = Duration::from_secs(150);
const Q35_KEYBOARD_TIMEOUT: Duration = Duration::from_secs(10);
const Q35_ECHO: &str = "Q35_SHELL_OK";

/// GRUB config for the q35 ISO. The `q35` module's payload (this
/// file's own path) is intentionally ignored: `bootinfo` classifies
/// modules by cmdline name only — the module exists purely as the flag
/// that selects the q35 boot branch, so no marker depends on its bytes.
const Q35_GRUB_CFG: &str = r#"set timeout=0
set default=0

menuentry "reemplazo-q35" {
    multiboot2 /boot/kernel.elf
    module2 /boot/grub/grub.cfg q35
    boot
}
"#;

/// Ordered markers for the q35 smoke test.
const Q35_MARKERS: &[&str] = &[
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "AHCI_OK",
    "FAT_OK",
    "FS_WRITE_OK",
    "E1000_OK",
    "platform: q35-smoke",
    "INT_OK",
    "SHELL_OK",
    "Q35_SHELL_OK",
];

/// Prohibited output for the q35 lane.
const Q35_FORBIDDEN: &[&str] = &[
    "github.com",
    "10.0.2.2",
    "10.0.2.3",
    "dns:",
    "dhcp:",
    "tls:",
    "git:",
    "ssh:",
    "chat:",
    "payload.tar",
    ":8080",
    ":8090",
    ":8091",
    ":8097",
    ":8098",
    ":8099",
    "NET_OK",
    "PING_OK",
    "DHCP_OK",
    "DNS_OK",
    "TCP_OK",
    "TLS_OK",
    "HTTP_OK",
    "GIT_",
    "SSH_",
    "SSHD_",
    "TUI_OK",
    "EDITOR_OK",
    "BROWSER_",
    "KEYBOARD_OK",
    "USB_KBD_OK",
    "UHCI_OK",
    "USB_OK",
    "AI_",
];

/// Entry point for the q35 smoke test lane.
pub(crate) fn smoke_q35(root: &Path) -> bool {
    let Some(iso_path) = build_q35_iso(root) else {
        return false;
    };
    let container = vm_container(root, "smoke-q35");
    let Some((program, args, container)) = q35_invocation(root, &iso_path, &container) else {
        return false;
    };
    drive_q35(root, &program, &args, container.as_deref())
}

/// Build a dedicated ISO for q35 testing.
fn build_q35_iso(root: &Path) -> Option<PathBuf> {
    // First build the kernel
    if !build_kernel(root) {
        return None;
    }
    let kernel = root.join("target/x86_64-unknown-none/release/kernel");
    let iso_root = root.join("target/q35-iso-root");
    let _ = std::fs::remove_dir_all(&iso_root);
    let boot_dir = iso_root.join("boot/grub");
    if let Err(error) = std::fs::create_dir_all(&boot_dir) {
        eprintln!("smoke-q35: cannot create {}: {error}", boot_dir.display());
        return None;
    }

    // Copy kernel
    if let Err(error) = std::fs::copy(&kernel, iso_root.join("boot/kernel.elf")) {
        eprintln!("smoke-q35: cannot copy {}: {error}", kernel.display());
        return None;
    }

    // The installer-source FAT16 volume (wipe magic at LBA0, same
    // format as the installer layer's fixtures): its presence on the
    // AHCI port is what `ahci::probe` validates into AHCI_OK, and
    // `fs::prove` then mounts it for FAT_OK/FS_WRITE_OK. It stages no
    // user ELF — the q35 branch parks at the prompt (`run_bare`).
    let disk_path = iso_root.join("boot/q35-disk.img");
    if let Err(error) = crate::disk::write_disk_image(&disk_path) {
        eprintln!("smoke-q35: cannot create disk image: {error}");
        return None;
    }

    // Write GRUB config
    if let Err(error) = std::fs::write(boot_dir.join("grub.cfg"), Q35_GRUB_CFG) {
        eprintln!("smoke-q35: cannot write GRUB config: {error}");
        return None;
    }

    // Build the ISO using grub-mkrescue in the tools container
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return None;
    }
    if !sh(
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
    ) {
        return None;
    }
    Some(iso_root.join("os.iso"))
}

/// Build the q35 QEMU invocation with AHCI disk.
fn q35_invocation(
    root: &Path,
    iso_path: &Path,
    container: &str,
) -> Option<(String, Vec<String>, Option<String>)> {
    let iso_dir = iso_path.parent()?;
    let port = monitor_port(root);

    if host_qemu() {
        let monitor = format!("tcp:127.0.0.1:{port},server,nowait");
        let disk = iso_path
            .parent()?
            .join("boot/q35-disk.img")
            .display()
            .to_string();
        return Some((
            "qemu-system-x86_64".into(),
            q35_qemu_args(&iso_path.display().to_string(), &disk, &monitor),
            None,
        ));
    }

    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    let mut args = vec![
        "run".into(),
        "--rm".into(),
        "-i".into(),
        "--name".into(),
        container.into(),
        "-v".into(),
        format!("{}:/iso", iso_dir.display()),
        "-p".into(),
        format!("127.0.0.1:{port}:{port}"),
        TOOLS_IMAGE.into(),
        "qemu-system-x86_64".into(),
    ];
    args.extend(q35_qemu_args(
        "/iso/os.iso",
        "/iso/boot/q35-disk.img",
        &monitor,
    ));
    Some(("docker".into(), args, Some(container.into())))
}

/// QEMU arguments for q35 chipset.
fn q35_qemu_args(iso: &str, disk: &str, monitor: &str) -> Vec<String> {
    let args = vec![
        "-m".into(),
        "256M".into(),
        "-machine".into(),
        "q35".into(),
        "-cdrom".into(),
        iso.into(),
        "-boot".into(),
        "order=dc".into(),
        "-serial".into(),
        "stdio".into(),
        "-monitor".into(),
        monitor.into(),
        "-display".into(),
        "none".into(),
        "-no-reboot".into(),
        // e1000 for network
        "-device".into(),
        "e1000,mac=52:54:00:12:34:57".into(),
        // The installer-source FAT16 volume on the ICH9 AHCI
        // controller: its LBA0 magic is what `ahci::probe` validates
        // (AHCI_OK) and what `fs::prove` then mounts (FAT_OK /
        // FS_WRITE_OK). Bus pinned to `ide.5` (verified with `info
        // qtree` on this QEMU — the default slot choice also lands the
        // disk on port 5): an explicit bus fails loudly at QEMU start
        // if a future version renames it, instead of silently moving
        // the port the kernel reports.
        "-drive".into(),
        format!("file={disk},if=none,id=ahci0,format=raw"),
        "-device".into(),
        "ide-hd,drive=ahci0,bus=ide.5".into(),
    ];

    args
}

/// Drive the q35 smoke test.
fn drive_q35(root: &Path, program: &str, args: &[String], container: Option<&str>) -> bool {
    if let Some(name) = container {
        rm_container(name);
    }
    let mut child = match Command::new(program)
        .args(args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            eprintln!("smoke-q35: cannot start {program}: {error}");
            if let Some(name) = container {
                rm_container(name);
            }
            return false;
        }
    };

    let rx = spawn_line_reader(&mut child);
    let mut collected = Vec::new();
    let mut next_marker = 0usize;
    let mut forbidden = None;
    let boot_deadline = Instant::now() + Q35_TIMEOUT;

    // Read boot markers — everything up to (excluding) Q35_SHELL_OK,
    // which can only appear *after* the typing phase below.
    while next_marker < Q35_MARKERS.len() - 1 && forbidden.is_none() {
        let remaining = boot_deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let Ok(line) = rx.recv_timeout(remaining) else {
            break;
        };
        println!("smoke-q35| {line}");
        if let Some(bad) = q35_prohibited_line(&line) {
            forbidden = Some(format!("{bad:?} in {line:?}"));
            collected.push(line);
            break;
        }
        if is_guest_halt(&line) {
            forbidden = Some(format!("fatal guest output in {line:?}"));
            collected.push(line);
            break;
        }
        if line.contains(Q35_MARKERS[next_marker]) {
            next_marker += 1;
        }
        collected.push(line);
    }

    // Type the shell echo command for Q35_SHELL_OK: the last marker is
    // the echo *output*, so typing starts once every prior marker
    // (through SHELL_OK) has been observed.
    let mut typed = false;
    let mut shell_echo = false;
    if next_marker == Q35_MARKERS.len() - 1 && forbidden.is_none() {
        typed = type_line(
            root,
            &format!("echo {Q35_ECHO}"),
            Instant::now() + Duration::from_secs(10),
        );
    }

    let keyboard_deadline = Instant::now() + Q35_KEYBOARD_TIMEOUT;
    while typed && !shell_echo && forbidden.is_none() {
        let remaining = keyboard_deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let Ok(line) = rx.recv_timeout(remaining) else {
            break;
        };
        println!("smoke-q35| {line}");
        if let Some(bad) = q35_prohibited_line(&line) {
            forbidden = Some(format!("{bad:?} in {line:?}"));
            collected.push(line);
            break;
        }
        if is_guest_halt(&line) {
            forbidden = Some(format!("fatal guest output in {line:?}"));
            collected.push(line);
            break;
        }
        // Exact output, not the echoed input — whole-line `trim` like
        // `lane_common`'s exact-marker convention (a leading prompt or
        // whitespace must not turn a match into a false negative).
        shell_echo = line.trim() == Q35_ECHO;
        collected.push(line);
    }

    let _ = child.kill();
    let _ = child.wait();
    if let Some(name) = container {
        rm_container(name);
    }

    let passed = next_marker == Q35_MARKERS.len() - 1 && typed && shell_echo && forbidden.is_none();
    if passed {
        println!("smoke-q35: PASS — q35 chipset boot verified with AHCI disk");
    } else {
        if next_marker < Q35_MARKERS.len() - 1 {
            eprintln!(
                "smoke-q35: FAIL — missing {}",
                Q35_MARKERS[next_marker..].join(" + ")
            );
        } else if !typed {
            eprintln!("smoke-q35: FAIL — could not type the shell echo command");
        } else if !shell_echo {
            eprintln!("smoke-q35: FAIL — exact shell echo output never appeared");
        }
        if let Some(reason) = forbidden {
            eprintln!("smoke-q35: FAIL — prohibited output: {reason}");
        }
        for line in collected {
            eprintln!("smoke-q35| {line}");
        }
    }
    passed
}

fn q35_prohibited_line(line: &str) -> Option<&'static str> {
    Q35_FORBIDDEN
        .iter()
        .copied()
        .find(|needle| line.contains(needle))
}
