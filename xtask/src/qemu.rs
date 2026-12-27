use super::mocks::{
    mock_loop, spawn_chat_mock, write_chat_mock, write_payload_mock, write_push_mock,
};
use super::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Standard QEMU arguments for booting `iso` headless with the serial
/// destination `serial` and an optional `hostfwd` rule.
///
/// Why a TCP monitor endpoint: serial stdio is already taken by the
/// console, so key injection (`sendkey`) needs a second channel, and
/// the first choice — a unix socket in the iso dir — was **verified
/// not to work** here: Docker Desktop does not relay unix-socket
/// connections through bind mounts (the socket file appears on the
/// host, but `connect(2)` gets `ECONNREFUSED`; probed 2026-11-21).
/// TCP does: the container publishes the port to the host loopback.
/// The bind host therefore differs by backend — Docker publishes to
/// the container's *eth0*, so QEMU must bind `0.0.0.0` inside (a
/// service on the container's loopback is unreachable via `-p`),
/// while a host QEMU binds `127.0.0.1` directly.
///
/// [`qemu_std_args_ex`] with the serial destination and an optional
/// `hostfwd` rule (S5's two-VM harness: the server VM publishes guest
/// :2222 on the container's loopback, so the client VM's slirp gateway
/// `10.0.2.2:2222` reaches it). `serial` is a QEMU chardev spec —
/// `stdio` for the observed VM, `file:/path` for the background one.
pub(crate) fn qemu_std_args_ex(
    iso: &str,
    monitor: &str,
    serial: &str,
    hostfwd: Option<(&str, u16, u16)>,
) -> Vec<String> {
    let rules: Vec<(&str, u16, u16)> = hostfwd.into_iter().collect();
    qemu_std_args_fw(iso, monitor, serial, &rules)
}

/// [`qemu_std_args_ex`] with **any number of** `hostfwd` rules
/// (hwtest needs two: the sshd forward :2223→:2222 *and* the netlog
/// forward :2224→:2224 on the same slirp netdev). Empty slice = no
/// forwards, exactly like `None`.
pub(crate) fn qemu_std_args_fw(
    iso: &str,
    monitor: &str,
    serial: &str,
    hostfwds: &[(&str, u16, u16)],
) -> Vec<String> {
    let mut args = vec![
        "-m".into(),
        "256M".into(),
        "-cdrom".into(),
        iso.into(),
        // Boot the ISO *first*, then the disk (`d` = first CD-ROM,
        // `c` = first hard disk in QEMU's legacy order letters). Since
        // FS1, an attached smoke disk carries a genuine FAT boot sector
        // at LBA0 (0x55 AA + a valid jump), which SeaBIOS is happy to
        // execute — verified in the FS1 milestone: with QEMU's default
        // order the guest hangs in the volume's bootstrap and the ISO
        // never boots. Pinning the ISO first keeps both smokes on GRUB
        // while `-boot order=c` (the I1b disk-boot phase) boots the
        // installed target alone.
        "-boot".into(),
        "order=dc".into(),
    ];
    args.extend(qemu_device_args_fw(serial, monitor, hostfwds));
    args
}

/// The I1b **disk-boot** QEMU arguments: no ISO at all, `-boot order=c`
/// so SeaBIOS executes the target disk's GRUB `boot.img` from LBA0.
/// The device set is identical to [`qemu_std_args_ex`] (e1000 for the
/// kernel's network chain, UHCI + usb-kbd for the USB proof) — the
/// installed kernel runs its normal boot chain, so the disk-boot proof
/// exercises the same hardware path the ISO smoke does.
fn qemu_disk_args(monitor: &str) -> Vec<String> {
    let mut args = vec!["-m".into(), "256M".into(), "-boot".into(), "order=c".into()];
    args.extend(qemu_device_args("stdio", monitor, None));
    args
}

/// Everything after the boot medium: serial/monitor redirection,
/// display, and the devices every smoke expects (e1000 with a fixed
/// MAC, USB + boot keyboard). Shared by the ISO and disk invocations.
fn qemu_device_args(serial: &str, monitor: &str, hostfwd: Option<(&str, u16, u16)>) -> Vec<String> {
    let rules: Vec<(&str, u16, u16)> = hostfwd.into_iter().collect();
    qemu_device_args_fw(serial, monitor, &rules)
}

static COUNT_INSTRUCTIONS: AtomicBool = AtomicBool::new(false);
/// From now on the machine's clocks count its instructions, 4 ns each: a lane
/// that measures latency would otherwise measure when this computer stops the
/// emulator, up to 44 ms on an idle one. At 250 million instructions a second it
/// is slower than any computer this system is for, and slower than QEMU's own
/// speed here. What a device takes inside one instruction is not counted.
pub(crate) fn count_instructions() {
    COUNT_INSTRUCTIONS.store(true, Relaxed);
}

/// `f` with the machine's usual clocks, for a boot that waits for GRUB's menu to
/// go on alone: GRUB's countdown takes minutes when instructions are the clock.
/// Nothing that measures latency may be inside.
pub(crate) fn with_usual_clocks<R>(f: impl FnOnce() -> R) -> R {
    let counted = COUNT_INSTRUCTIONS.swap(false, Relaxed);
    let result = f();
    COUNT_INSTRUCTIONS.store(counted, Relaxed);
    result
}

/// QEMU's arguments for [`count_instructions`].
pub(crate) fn instruction_clock() -> Vec<String> {
    if !COUNT_INSTRUCTIONS.load(Relaxed) {
        return Vec::new();
    }
    vec!["-icount".into(), "shift=2,sleep=on,align=off".into()]
}

/// [`qemu_device_args`] with **any number of** `hostfwd` rules, all
/// on the same slirp netdev — QEMU takes them comma-separated
/// (`user,id=net0,hostfwd=…,hostfwd=…`). Empty slice = no forwards.
fn qemu_device_args_fw(serial: &str, monitor: &str, hostfwds: &[(&str, u16, u16)]) -> Vec<String> {
    let mut args = instruction_clock();
    args.extend(vec![
        "-serial".into(),
        serial.into(),
        "-monitor".into(),
        monitor.into(),
        "-display".into(),
        "none".into(),
        "-no-reboot".into(),
        // User-mode networking (slirp): the e1000 TX/RX test needs a
        // peer that answers ARP (gateway 10.0.2.2). Explicit device
        // (with fixed MAC) instead of relying on QEMU's implicit default.
        "-netdev".into(),
        if hostfwds.is_empty() {
            "user,id=net0".into()
        } else {
            let mut spec = String::from("user,id=net0");
            for (host, host_port, guest_port) in hostfwds {
                spec.push_str(&format!(",hostfwd=tcp:{host}:{host_port}-:{guest_port}"));
            }
            spec
        },
        "-device".into(),
        "e1000,netdev=net0,mac=52:54:00:12:34:56".into(),
        // USB HID keyboard milestone: `-usb` creates QEMU's PIIX3 UHCI
        // companion (hw/i386/pc_piix.c passes machine_usb() to the
        // south bridge's `has-usb`; hw/isa/piix.c then realizes
        // `piix3-usb-uhci` at devfn+2 = 00:01.2, 8086:7020, I/O BAR4)
        // and `-device usb-kbd` attaches a boot keyboard to it — the
        // device the kernel's `usb::init` enumerates for USB_KBD_OK.
        // Verified empirically: without `-usb` QEMU rejects usb-kbd
        // ("No 'usb-bus' bus found"); with it, `info pci` shows the
        // controller at 00:01.2. `sendkey` still feeds PS/2, so the
        // KEYBOARD_OK phase is unaffected (keyboard.rs keeps PS/2
        // primary whenever an i8042 exists).
        "-usb".into(),
        "-device".into(),
        "usb-kbd".into(),
    ]);
    args
}

pub(crate) fn host_qemu() -> bool {
    matches!(
        Command::new("qemu-system-x86_64").arg("--version").output(),
        Ok(o) if o.status.success()
    )
}
/// What to launch: `(program, args, container_name, mock_child)` —
/// see [`qemu_invocation`].
pub(crate) type Invocation = (String, Vec<String>, Option<String>, Option<Child>);

/// `(program, args, container_name, mock_child)` to boot `iso_path`;
/// every path in `disks` is attached as a raw IDE drive, in order —
/// first = master (unit 0), second = slave (unit 1) on the legacy
/// primary channel, which is exactly how `ata::probe`/
/// `ata::probe_target` enumerate them (empty for `smoke`/`run`, two
/// for `smoke-install`: the FAT16 source then the blank target). The
/// images live beside `os.iso`, so the container sees them at
/// `/iso/<name>`. Host QEMU first; otherwise build the toolchain image
/// and run in Docker. `container` is the fixed name used for
/// force-cleanup of stale VMs. `mock_child` is the A3 chat mock on the
/// host backend only (the container backend runs [`mock_loop`] inside
/// itself) — every caller must kill it, which `stop_vm` does.
/// Both backends get an HMP monitor on this checkout's [`monitor_port`]:
/// host QEMU binds `127.0.0.1` itself, the container publishes its
/// `0.0.0.0` listener with `-p 127.0.0.1:PORT:PORT`.
pub(crate) fn qemu_invocation(
    root: &Path,
    iso_path: &Path,
    container: &str,
    disks: &[&Path],
    ahci_disks: &[&Path],
) -> Option<Invocation> {
    qemu_invocation_fw(root, iso_path, container, disks, ahci_disks, &[])
}

/// [`qemu_invocation`] with slirp `hostfwd` rules: they publish the
/// guest's :2222/:2226 on the container loopback, so that the lane's real
/// OpenSSH client and the PPM fetch reach the guest. Empty slice = the established invocation, byte-identical.
#[allow(clippy::too_many_arguments)]
pub(crate) fn qemu_invocation_fw(
    root: &Path,
    iso_path: &Path,
    container: &str,
    disks: &[&Path],
    ahci_disks: &[&Path],
    hostfwds: &[(&str, u16, u16)],
) -> Option<Invocation> {
    // The A3 mock response and the I2 payload response must exist
    // before the VM starts: written after `iso()` wiped the dir (the
    // `disk.img` precedent).
    let iso_dir = iso_path.parent()?;
    if let Err(e) = write_chat_mock(iso_dir) {
        eprintln!(
            "xtask: cannot write {}: {e}",
            iso_dir.join("chat-mock-response.txt").display()
        );
        return None;
    }
    if let Err(e) = write_push_mock(iso_dir) {
        eprintln!("xtask: cannot write the push mock: {e}");
        return None;
    }
    // A new VM means a new capture; the previous boot's file must not
    // be read back as this one's. (The installed-disk phase is a boot
    // too, but it validates first.)
    let _ = std::fs::remove_file(iso_dir.join("push-capture.bin"));
    if let Err(e) = write_payload_mock(root, iso_dir) {
        eprintln!("xtask: cannot build the payload mock: {e}",);
        return None;
    }
    let port = monitor_port(root);
    if host_qemu() {
        let iso = iso_path.display().to_string();
        let monitor = format!("tcp:127.0.0.1:{port},server,nowait");
        let mut args = qemu_std_args_fw(&iso, &monitor, "stdio", hostfwds);
        for d in disks {
            args.push("-drive".into());
            args.push(format!("file={},if=ide,format=raw", d.display()));
        }
        // AHCI disks: one `ich9-ahci` controller, each disk on its own
        // port (bus 1..) — the MacBook's real transport.
        if !ahci_disks.is_empty() {
            args.push("-device".into());
            args.push("ich9-ahci,id=sata".into());
        }
        for (i, d) in ahci_disks.iter().enumerate() {
            args.push("-drive".into());
            args.push(format!(
                "file={},if=none,id=ahci{i},format=raw",
                d.display()
            ));
            args.push("-device".into());
            args.push(format!("ide-hd,drive=ahci{i},bus=sata.{}", i + 1));
        }
        let mock = spawn_chat_mock(root);
        return Some(("qemu-system-x86_64".into(), args, None, mock));
    }
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return None;
    }
    let mut args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "-i".into(),
        "--name".into(),
        container.into(),
        "-v".into(),
        format!("{}:/iso", iso_dir.display()),
        // Publish the monitor to the host loopback (see `qemu_std_args`:
        // QEMU binds the container's 0.0.0.0, `-p` forwards to eth0).
        "-p".into(),
        format!("127.0.0.1:{port}:{port}"),
        TOOLS_IMAGE.into(),
        // A3 chat mock + QEMU as one container command: `sh -c` runs
        // the bounded nc loop in the background (it must live in this
        // container — slirp sends guest→10.0.2.2:8099 to *QEMU's
        // host* loopback) and `exec`s QEMU with the args below as
        // "$@" ($0 carries the binary name).
        "sh".into(),
        "-c".into(),
        mock_loop(),
        "qemu-system-x86_64".into(),
    ];
    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    args.extend(qemu_std_args_fw("/iso/os.iso", &monitor, "stdio", hostfwds));
    for d in disks {
        // The iso dir is bind-mounted at /iso and the images were
        // created inside it (see `smoke_install`), so they're visible
        // at /iso/<name>.
        let name = d.file_name()?.to_str()?;
        args.push("-drive".into());
        args.push(format!("file=/iso/{name},if=ide,format=raw"));
    }
    if !ahci_disks.is_empty() {
        args.push("-device".into());
        args.push("ich9-ahci,id=sata".into());
    }
    for (i, d) in ahci_disks.iter().enumerate() {
        let name = d.file_name()?.to_str()?;
        args.push("-drive".into());
        args.push(format!("file=/iso/{name},if=none,id=ahci{i},format=raw"));
        args.push("-device".into());
        args.push(format!("ide-hd,drive=ahci{i},bus=sata.{}", i + 1));
    }
    Some(("docker".into(), args, Some(container.into()), None))
}

/// [`qemu_invocation`] for the **disk-boot phase** (I1b): no ISO, the
/// installed `target.img` as the only IDE disk, `-boot order=c`. The A3
/// chat mock is still started (the installed kernel runs its normal,
/// fail-closed boot chain, and `apps::ai` halts without the mock) — the
/// in-container `mock_loop` comes along with the same bind mount; the
/// host backend's `chat-mock` child serves both ports. Everything else
/// (serial on stdout, one monitor, e1000, USB) matches [`qemu_invocation`].
pub(crate) fn qemu_invocation_disk(
    root: &Path,
    iso_dir: &Path,
    container: &str,
    disk: &Path,
) -> Option<Invocation> {
    if let Err(e) = write_chat_mock(iso_dir) {
        eprintln!(
            "xtask: cannot write {}: {e}",
            iso_dir.join("chat-mock-response.txt").display()
        );
        return None;
    }
    // Responses only: the capture of the *install* boot is validated
    // before this phase ever runs, and this boot has no source disk, so
    // deleting it here would only destroy evidence.
    if let Err(e) = write_push_mock(iso_dir) {
        eprintln!("xtask: cannot write the push mock: {e}");
        return None;
    }
    if let Err(e) = write_payload_mock(root, iso_dir) {
        eprintln!("xtask: cannot build the payload mock: {e}");
        return None;
    }
    // Second monitor port: the install VM's QEMU has already been
    // stopped, but keeping the two invocations on distinct ports makes
    // a leaked process impossible to confuse with the next phase.
    let port = monitor_port_n(root, 2);
    if host_qemu() {
        let monitor = format!("tcp:127.0.0.1:{port},server,nowait");
        let mut args = qemu_disk_args(&monitor);
        args.push("-drive".into());
        args.push(format!("file={},if=ide,format=raw", disk.display()));
        let mock = spawn_chat_mock(root);
        return Some(("qemu-system-x86_64".into(), args, None, mock));
    }
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return None;
    }
    let mut args: Vec<String> = vec![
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
        "sh".into(),
        "-c".into(),
        mock_loop(),
        "qemu-system-x86_64".into(),
    ];
    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    args.extend(qemu_disk_args(&monitor));
    let name = disk.file_name()?.to_str()?;
    args.push("-drive".into());
    args.push(format!("file=/iso/{name},if=ide,format=raw"));
    Some(("docker".into(), args, Some(container.into()), None))
}

/// Remove a container by name if present (stale VM from a killed session).
pub(crate) fn rm_container(name: &str) {
    let _ = Command::new("docker")
        .args(["rm", "-f", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub(crate) fn stop_vm(child: &mut Child, container: Option<&str>, mock: &mut Option<Child>) {
    let _ = child.kill();
    let _ = child.wait();
    if let Some(name) = container {
        rm_container(name);
    }
    // The host-backend chat mock (the container backend's mock dies
    // with its container) — killed on every exit path, no orphans.
    if let Some(mock) = mock {
        let _ = mock.kill();
        let _ = mock.wait();
    }
}
