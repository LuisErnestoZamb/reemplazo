//! PORT-0 local-production ISO and QEMU proof.
//!
//! Central integration after the xtask owner's concurrent changes land:
//! 1. Add `mod production;` beside the other module declarations.
//! 2. Add `"smoke-production" => production::smoke_production(&root),` to the command match.
//!
//! This module deliberately does not use `qemu_invocation`: that helper always
//! creates chat/push/payload mocks and attaches slirp. The production proof
//! builds a minimal ISO, attaches no disks, starts no mocks, and uses `-nic
//! none` with an e1000 so the existing shell has its required local NIC without
//! any outbound network path.

use super::*;

const PRODUCTION_TIMEOUT: Duration = Duration::from_secs(30);
const PRODUCTION_KEYBOARD_TIMEOUT: Duration = Duration::from_secs(15);
const PRODUCTION_ECHO: &str = "PRODUCTION_SHELL_OK";

const PRODUCTION_GRUB_CFG: &str = "\
set timeout=0
set default=0

menuentry \"reemplazo-production\" {
    multiboot2 /boot/kernel.elf
    module2 /boot/production.flag production
    boot
}
";

/// Ordered local evidence. `SHELL_OK` alone is not enough: the harness also
/// types an echo command and requires its exact output line below.
const PRODUCTION_MARKERS: &[&str] = &[
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "E1000_OK",
    "platform: local-production",
    "SHELL_OK",
];

/// A production boot must not accidentally fall back into a test-only or
/// external-service proof. These are observations of prohibited behavior, not
/// replacement success markers.
const FORBIDDEN_OUTPUT: &[&str] = &[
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
    "INT_OK",
    "TUI_OK",
    "EDITOR_OK",
    "AI_",
    "BROWSER_",
    "ELF_OK",
    "USER_",
    "BLK_OK",
    "AHCI_OK",
    "FAT_OK",
    "FS_WRITE_OK",
    "FS_TREE_OK",
    "NETINST_OK",
    "INST_OK",
];

/// Entry point for the future `cargo xtask smoke-production` dispatch.
pub(crate) fn smoke_production(root: &Path) -> bool {
    let Some(iso_path) = build_production_iso(root) else {
        return false;
    };
    let container = vm_container(root, "smoke-production");
    let Some((program, args, container)) = production_invocation(root, &iso_path, &container)
    else {
        return false;
    };
    drive_production(root, &program, &args, container.as_deref())
}

/// Build a dedicated ISO without installer payload modules. In particular, do
/// not call `iso()`: its normal entry intentionally runs the legacy proof chain.
fn build_production_iso(root: &Path) -> Option<PathBuf> {
    if !build_kernel(root) {
        return None;
    }
    let kernel = root.join("target/x86_64-unknown-none/release/kernel");
    let iso_root = root.join("target/production-iso-root");
    let _ = std::fs::remove_dir_all(&iso_root);
    let grub_dir = iso_root.join("boot/grub");
    if let Err(error) = std::fs::create_dir_all(&grub_dir) {
        eprintln!(
            "smoke-production: cannot create {}: {error}",
            grub_dir.display()
        );
        return None;
    }
    if let Err(error) = std::fs::copy(&kernel, iso_root.join("boot/kernel.elf")) {
        eprintln!(
            "smoke-production: cannot copy {}: {error}",
            kernel.display()
        );
        return None;
    }
    if let Err(error) = std::fs::write(iso_root.join("boot/production.flag"), b"production\n") {
        eprintln!("smoke-production: cannot write production flag: {error}");
        return None;
    }
    if let Err(error) = std::fs::write(grub_dir.join("grub.cfg"), PRODUCTION_GRUB_CFG) {
        eprintln!("smoke-production: cannot write GRUB config: {error}");
        return None;
    }

    // Match the repository's pinned GRUB packaging backend. This is harness
    // code only; PORT-0 verification does not execute Docker or QEMU.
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

/// `(program, args, container)` with no mock child and no external network.
fn production_invocation(
    root: &Path,
    iso_path: &Path,
    container: &str,
) -> Option<(String, Vec<String>, Option<String>)> {
    let iso_dir = iso_path.parent()?;
    let port = monitor_port(root);
    if host_qemu() {
        let monitor = format!("tcp:127.0.0.1:{port},server,nowait");
        return Some((
            "qemu-system-x86_64".into(),
            production_qemu_args(&iso_path.display().to_string(), &monitor),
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
    args.extend(production_qemu_args("/iso/os.iso", &monitor));
    Some(("docker".into(), args, Some(container.into())))
}

/// The standard local device fixture minus slirp and every disk/mock.
fn production_qemu_args(iso: &str, monitor: &str) -> Vec<String> {
    vec![
        "-m".into(),
        "256M".into(),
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
        // Keep the e1000 required by the existing shell API, but give it no
        // backend peer. Any accidental outbound proof therefore fails instead
        // of silently succeeding against a host service.
        "-nic".into(),
        "none".into(),
        "-device".into(),
        "e1000,mac=52:54:00:12:34:56".into(),
        "-usb".into(),
        "-device".into(),
        "usb-kbd".into(),
    ]
}

fn drive_production(root: &Path, program: &str, args: &[String], container: Option<&str>) -> bool {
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
            eprintln!("smoke-production: cannot start {program}: {error}");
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
    let boot_deadline = Instant::now() + PRODUCTION_TIMEOUT;

    while next_marker < PRODUCTION_MARKERS.len() && forbidden.is_none() {
        let remaining = boot_deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let Ok(line) = rx.recv_timeout(remaining) else {
            break;
        };
        println!("smoke-production| {line}");
        if let Some(bad) = prohibited_line(&line) {
            forbidden = Some(format!("{bad:?} in {line:?}"));
            collected.push(line);
            break;
        }
        if line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC") {
            forbidden = Some(format!("fatal guest output in {line:?}"));
            collected.push(line);
            break;
        }
        if line.contains(PRODUCTION_MARKERS[next_marker]) {
            next_marker += 1;
        }
        collected.push(line);
    }

    let mut typed = false;
    let mut shell_echo = false;
    if next_marker == PRODUCTION_MARKERS.len() && forbidden.is_none() {
        typed = type_line(
            root,
            &format!("echo {PRODUCTION_ECHO}"),
            Instant::now() + Duration::from_secs(10),
        );
    }
    let keyboard_deadline = Instant::now() + PRODUCTION_KEYBOARD_TIMEOUT;
    while typed && !shell_echo && forbidden.is_none() {
        let remaining = keyboard_deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let Ok(line) = rx.recv_timeout(remaining) else {
            break;
        };
        println!("smoke-production| {line}");
        if let Some(bad) = prohibited_line(&line) {
            forbidden = Some(format!("{bad:?} in {line:?}"));
            collected.push(line);
            break;
        }
        if line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC") {
            forbidden = Some(format!("fatal guest output in {line:?}"));
            collected.push(line);
            break;
        }
        // Exact output, not the echoed `echo PRODUCTION_SHELL_OK` input.
        shell_echo = line.trim_end() == PRODUCTION_ECHO;
        collected.push(line);
    }

    let _ = child.kill();
    let _ = child.wait();
    if let Some(name) = container {
        rm_container(name);
    }

    let passed =
        next_marker == PRODUCTION_MARKERS.len() && typed && shell_echo && forbidden.is_none();
    if passed {
        println!(
            "smoke-production: PASS — local shell echo worked with no slirp, disks, mocks, or external proof output"
        );
    } else {
        if next_marker < PRODUCTION_MARKERS.len() {
            eprintln!(
                "smoke-production: FAIL — missing {}",
                PRODUCTION_MARKERS[next_marker..].join(" + ")
            );
        } else if !typed {
            eprintln!("smoke-production: FAIL — could not type the shell echo command");
        } else if !shell_echo {
            eprintln!("smoke-production: FAIL — exact shell echo output never appeared");
        }
        if let Some(reason) = forbidden {
            eprintln!("smoke-production: FAIL — prohibited output: {reason}");
        }
        for line in collected {
            eprintln!("smoke-production| {line}");
        }
    }
    passed
}

fn prohibited_line(line: &str) -> Option<&'static str> {
    FORBIDDEN_OUTPUT
        .iter()
        .copied()
        .find(|needle| line.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_grub_entry_is_minimal_and_exact() {
        assert!(PRODUCTION_GRUB_CFG.contains("menuentry \"reemplazo-production\""));
        assert!(PRODUCTION_GRUB_CFG.contains("module2 /boot/production.flag production"));
        assert!(!PRODUCTION_GRUB_CFG.contains(" grubpayload"));
        assert!(!PRODUCTION_GRUB_CFG.contains(" payload"));
        assert!(!PRODUCTION_GRUB_CFG.contains(" desktop"));
        assert!(!PRODUCTION_GRUB_CFG.contains(" shell"));
        assert!(!PRODUCTION_GRUB_CFG.contains(" wm"));
    }

    #[test]
    fn negative_assertions_cover_external_and_test_only_proofs() {
        assert_eq!(prohibited_line("DNS_OK"), Some("DNS_OK"));
        assert_eq!(prohibited_line("dns: github.com"), Some("github.com"));
        assert_eq!(prohibited_line("AI_CHAT_OK"), Some("AI_"));
        assert_eq!(prohibited_line("NETINST_OK"), Some("NETINST_OK"));
        assert_eq!(prohibited_line("E1000_OK"), None);
        assert_eq!(prohibited_line("SHELL_OK"), None);
    }

    #[test]
    fn production_qemu_has_no_slirp_disk_or_mock_arguments() {
        let args = production_qemu_args("/iso/os.iso", "tcp:0.0.0.0:5000,server,nowait");
        assert!(args.windows(2).any(|pair| pair == ["-nic", "none"]));
        assert!(args.iter().any(|arg| arg.starts_with("e1000,")));
        assert!(!args.iter().any(|arg| arg.contains("user,id=net0")));
        assert!(!args.iter().any(|arg| arg.contains("-drive")));
        assert!(!args.iter().any(|arg| arg.contains("hostfwd")));
    }
}
