//! `smoke-desktop-ssh`: remote access beside the desktop, for whoever brings a
//! machine up (issue #42). An image has it only with two modules more than the
//! one for people: the keys (`sshd`) and the service (`sshd3`). Three images:
//!
//! - with both: real OpenSSH gets in while the sign-in waits for a code, and
//!   nobody gets a picture or the keys pressed there. Then the desktop runs,
//!   and a tab opens, takes keys and closes during a remote command. It runs
//!   twice: counting instructions, for the latency, and with QEMU's usual
//!   clocks, for the processor at rest;
//! - with the `netlog` flag too: the serial output over the network, and a
//!   remote restart of a machine that nobody signed in to;
//! - with the keys alone: the desktop, and nobody listens.

use super::drive::{Bench, Desk};
use super::installed::unmarked_disk;
use super::screen::{self, View};
use super::video::{Console, Place, boot};
use super::*;
use crate::account_mock::{self, GOOD, OLD_CREDENTIAL, TYPED};
use crate::lane_ssh::{self, SHOT_PORT, SSH_REBOOT_SERIAL, SSHD_GUEST_PORT, SSHD_HOST_PORT};

const LABEL: &str = "desktop-ssh";
const NETLOG_PORT: u16 = 2224;
/// Where QEMU's ports lead. The machine keeps it when the network leases it
/// the other address.
const FIXED: &str = "10.0.2.15";
const LEASED: &str = "10.0.2.30";
/// In the container. The ISO's tree is no place for a private key.
const KEY: &str = "/tmp/lane_key";
/// Of one core, in thousandths: a machine that only polls stays far above. It is
/// for [`Clock::Usual`] alone: counting instructions costs QEMU up to three times
/// as much for the same rest (238 for 74), which says nothing of the system.
const IDLE_CPU_PERMILLE_MAX: u32 = 160;
/// Nobody has this address, so a `ping` waits for all its time.
const NOBODY: &str = "10.0.2.77";

/// Bytes of the log's region on a disk of 64 MiB (`kernel/src/logdisk.rs`).
const LOG_REGION: std::ops::Range<usize> = (131_072 - 940) * 512..(131_072 - 40) * 512;

const KEYS_LINE: &str = "    module2 /boot/sshd.bin sshd\n";
const SERVICE_LINE: &str = "    module2 /boot/sshd3.elf sshd3\n";
const ACCOUNT_LINE: &str = "    module2 /boot/desktop.flag account\n";
const NETLOG_LINE: &str = "    module2 /boot/desktop.flag netlog\n";

/// What moves the machine's clocks: `count_instructions` or QEMU's usual ones.
#[derive(Clone, Copy)]
enum Clock {
    Instructions,
    Usual,
}

type Drive = fn(Place<'_>, &mut Observer) -> Result<(), String>;

struct Case {
    label: &'static str,
    modules: &'static [&'static str],
    drive: Drive,
    /// Then the same image again, with [`Clock::Usual`].
    usual_clock: Option<Drive>,
}

const CASES: [Case; 3] = [
    Case {
        label: "desktop-ssh",
        modules: &[ACCOUNT_LINE, KEYS_LINE, SERVICE_LINE],
        drive: |place, observer| beside_the_desktop(place, observer, Clock::Instructions),
        usual_clock: Some(|place, observer| beside_the_desktop(place, observer, Clock::Usual)),
    },
    Case {
        label: "desktop-ssh-netlog",
        modules: &[ACCOUNT_LINE, KEYS_LINE, SERVICE_LINE, NETLOG_LINE],
        drive: stuck_at_the_sign_in,
        usual_clock: None,
    },
    Case {
        label: "desktop-ssh-no-service",
        modules: &[KEYS_LINE],
        drive: without_the_service,
        usual_clock: None,
    },
];

pub(crate) fn smoke_desktop_ssh(root: &Path) -> bool {
    crate::qemu::count_instructions();
    if !build::iso_desktop(root) || !account_mock::stage_lane_kernel(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let cfg_path = iso_dir.join("boot/grub/grub.cfg");
    let staged = std::fs::read_to_string(&cfg_path)
        .map_err(|e| format!("cannot read {}: {e}", cfg_path.display()))
        .and_then(|base| stage(root, &iso_dir).map(|()| base));
    let base = match staged {
        Ok(base) => base,
        Err(e) => {
            eprintln!("{LABEL}: {e}");
            return false;
        }
    };
    let passed = CASES.iter().all(|case| {
        let result = with_modules(&base, case.modules).and_then(|cfg| {
            std::fs::write(&cfg_path, cfg).map_err(|e| format!("cannot write grub.cfg: {e}"))?;
            if !build::repack_iso(root) {
                return Err("cannot pack the ISO".into());
            }
            run(root, &iso_dir, case.label, case.drive)?;
            let Some(drive) = case.usual_clock else {
                return Ok(());
            };
            println!("{LABEL}: {}: again, with the usual clock", case.label);
            let label = format!("{}-usual-clock", case.label);
            crate::qemu::with_usual_clocks(|| run(root, &iso_dir, &label, drive))
                .map_err(|e| format!("with the usual clock: {e}"))
        });
        match result {
            Ok(()) => println!("{LABEL}: {}: passed", case.label),
            Err(e) => {
                eprintln!("{LABEL}: FAIL — {}: {e}", case.label);
                return false;
            }
        }
        true
    });
    // Leave the ordinary desktop ISO behind, without remote access.
    let _ = std::fs::remove_file(iso_dir.join("boot/sshd.bin"));
    let _ = std::fs::remove_file(iso_dir.join("boot/sshd3.elf"));
    if let Err(e) = std::fs::write(&cfg_path, &base) {
        eprintln!("{LABEL}: cannot restore grub.cfg: {e}");
        return false;
    }
    if !build::iso_with_ordinary_kernel(root) {
        return false;
    }
    if passed {
        println!(
            "{LABEL}: PASS — ssh with the key at the sign-in and beside the desktop, no code in a picture, a command or the netlog, tabs open during a remote command, the switch in the settings, and a remote restart"
        );
    }
    passed
}

fn key_dir(root: &Path) -> PathBuf {
    root.join("target/desktop-ssh-keys")
}

/// A new pair of keys, and the two modules in the ISO's tree.
fn stage(root: &Path, iso_dir: &Path) -> Result<(), String> {
    let dir = key_dir(root);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let (mut client, mut server) = ([0u8; 32], [0u8; 32]);
    lane_ssh::generate_ssh_smoke_keys(&dir, &mut client, &mut server, &mut Vec::new())
        .and_then(|()| std::fs::read(dir.join(lane_ssh::INTEROP_KEY_FILE)))
        .and_then(|key| lane_ssh::parse_openssh_ed25519(&key))
        .and_then(|(_, public)| {
            std::fs::write(iso_dir.join("boot/sshd.bin"), [server, public].concat())
        })
        .map_err(|e| format!("cannot make the keys: {e}"))?;
    let elf = build::build_user_sshd(root).ok_or("cannot build the service")?;
    std::fs::copy(elf, iso_dir.join("boot/sshd3.elf"))
        .map(drop)
        .map_err(|e| format!("cannot stage the service: {e}"))
}

/// The boot menu with these modules more in its one entry.
fn with_modules(cfg: &str, modules: &[&str]) -> Result<String, String> {
    if cfg.matches("    boot\n").count() != 1 {
        return Err("grub.cfg no longer has exactly one entry".into());
    }
    Ok(cfg.replace("    boot\n", &format!("{}    boot\n", modules.concat())))
}

/// QEMU's network leases another address than the one its ports lead to.
fn with_other_lease(args: Vec<String>) -> Result<Vec<String>, String> {
    let mut changed = 0;
    let args = args
        .into_iter()
        .map(|arg| {
            let Some(rules) = arg.strip_prefix("user,id=net0,") else {
                return arg;
            };
            changed += 1;
            let rules = rules.replace("-:", &format!("-{FIXED}:"));
            format!("user,id=net0,dhcpstart={LEASED},{rules}")
        })
        .collect();
    if changed != 1 {
        return Err("QEMU's command line no longer has its network".into());
    }
    Ok(args)
}

fn run(root: &Path, iso_dir: &Path, label: &str, drive: Drive) -> Result<(), String> {
    let container = vm_container(root, LABEL);
    let disk = iso_dir.join("disk.img");
    let before = unmarked_disk(100_000);
    std::fs::write(&disk, &before).map_err(|e| format!("cannot write the disk: {e}"))?;
    // As the MacBook's: on the channel of its driver, with the log's region.
    let logged = iso_dir.join("log.img");
    let mut with_region = before.clone();
    with_region[LOG_REGION.start..][..16].copy_from_slice(b"REEMPLAZO-LOG-v1");
    let empty = iso_dir.join("blank0.img");
    std::fs::write(&logged, &with_region)
        .and_then(|()| std::fs::write(&empty, vec![0; 1 << 20]))
        .map_err(|e| format!("cannot write the disks: {e}"))?;
    let ports = [
        (SSHD_HOST_PORT, SSHD_GUEST_PORT),
        (SHOT_PORT, SHOT_PORT),
        (NETLOG_PORT, NETLOG_PORT),
    ]
    .map(|(host, guest)| ("0.0.0.0", host, guest));
    let (program, args, named, mock) = crate::qemu::qemu_invocation_fw(
        root,
        &iso_dir.join("os.iso"),
        &container,
        &[&disk, &empty, &logged],
        &[],
        &ports,
    )
    .ok_or("cannot prepare QEMU")?;
    if named.is_none() {
        return Err("this lane needs the tools container: its ssh and its openssl".into());
    }
    let invocation = (program, with_other_lease(args)?, named, mock);
    let port = monitor_port(root);
    let cells_at = vga_text_address(root)?;
    boot(
        root,
        iso_dir,
        label,
        true,
        invocation,
        |observer, monitor_dir| {
            give_key(root, &container)?;
            let place = Place {
                root,
                container: &container,
                port,
                iso_dir,
                monitor_dir,
                cells_at,
            };
            drive(place, observer)
        },
    )?;
    let after = std::fs::read(&disk).map_err(|e| format!("cannot read the disk: {e}"))?;
    let _ = std::fs::remove_file(&disk);
    if after != before {
        return Err("something was written on a disk that is not the system's".into());
    }
    let mut after = std::fs::read(&logged).map_err(|e| format!("cannot read the disk: {e}"))?;
    after[LOG_REGION].copy_from_slice(&with_region[LOG_REGION]);
    if after != with_region {
        return Err("something was written outside the log's region".into());
    }
    Ok(())
}

/// The client's key goes in through a pipe, once the container is there.
fn give_key(root: &Path, container: &str) -> Result<(), String> {
    let key = std::fs::read(key_dir(root).join(lane_ssh::INTEROP_KEY_FILE))
        .map_err(|e| format!("cannot read the client's key: {e}"))?;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        let mut copy = Command::new("docker")
            .args(["exec", "-i", container])
            .args(["sh", "-c", &format!("umask 077; cat > {KEY}")])
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start docker: {e}"))?;
        let sent = copy
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(&key).is_ok());
        if copy.wait().is_ok_and(|status| status.success()) && sent {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("cannot give the container the client's key".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Run `command` over ssh. The answer is the exit status and the output, which
/// never has a code or a credential.
fn ssh(container: &str, command: &str) -> Result<(i32, String), String> {
    let port = SSHD_HOST_PORT.to_string();
    let out = lane_ssh::docker_ssh_command_with_key(container, &port, command, KEY)
        .output()
        .map_err(|e| format!("cannot run ssh: {e}"))?;
    let text = [&out.stdout[..], &out.stderr[..]].concat();
    let text = String::from_utf8_lossy(&text).into_owned();
    for line in text.lines() {
        println!("{LABEL}|{command}| {line}");
    }
    has_no_secret(&text).map_err(|e| format!("`{command}`: {e}"))?;
    Ok((out.status.code().unwrap_or(-1), text))
}

fn has_no_secret(text: &str) -> Result<(), String> {
    let secrets = [account_mock::credential(), OLD_CREDENTIAL];
    match TYPED
        .iter()
        .chain(&secrets)
        .any(|secret| text.contains(secret))
    {
        true => Err("a code or a credential came out".into()),
        false => Ok(()),
    }
}

/// `command` ends with this status and says all of `wanted`.
fn says(container: &str, command: &str, status: i32, wanted: &[&str]) -> Result<(), String> {
    let (ended, text) = ssh(container, command)?;
    match wanted.iter().find(|want| !text.contains(**want)) {
        None if ended == status => Ok(()),
        None => Err(format!("`{command}` ended with {ended}, not {status}")),
        Some(want) => Err(format!("`{command}` does not say {want:?}: {text:?}")),
    }
}

/// What comes out of `port` in `seconds`, or until it closes.
fn listen(container: &str, port: u16, seconds: u32) -> Result<Vec<u8>, String> {
    let script = format!("exec 3<>/dev/tcp/127.0.0.1/{port}; timeout {seconds} cat <&3");
    Command::new("docker")
        .args(["exec", container, "bash", "-c", &script])
        .output()
        .map(|out| out.stdout)
        .map_err(|e| format!("cannot connect to :{port}: {e}"))
}

/// Nobody serves these ports. [`listen`] gets something from each of them
/// elsewhere in this lane.
fn silent(container: &str, ports: &[u16]) -> Result<(), String> {
    for &port in ports {
        let got = listen(container, port, 3)?;
        if !got.is_empty() {
            return Err(format!("port {port} answers with {} bytes", got.len()));
        }
    }
    Ok(())
}

/// Do `meanwhile` during a remote `ping` that waits for its whole time.
fn during_a_ping(
    container: &str,
    meanwhile: impl FnOnce() -> Result<(), String>,
    what: &str,
) -> Result<(), String> {
    let name = container.to_string();
    let command = format!("ping {NOBODY}");
    let ping = std::thread::spawn(move || ssh(&name, &command));
    let begun = Instant::now();
    meanwhile()?;
    println!(
        "{LABEL}: {what} during a remote command, in {:?}",
        begun.elapsed()
    );
    let (status, text) = ping
        .join()
        .map_err(|_| "the thread of the ping panicked".to_string())??;
    if status != 1 || !text.contains("ping: no reply (timeout)") {
        return Err(format!("the ping ended with {status} and said {text:?}"));
    }
    // What the others printed meanwhile is not the command's output.
    if ["desktop: ", "apps: ", "setup: "]
        .iter()
        .any(|other| text.contains(other))
    {
        return Err(format!("the ping has somebody else's lines: {text:?}"));
    }
    Ok(())
}

/// The remote `ping` that began after `mark` has not ended in the machine.
///
/// Only lines after the ping's own `exec request` count. The sshd line that
/// ends the session before it is printed after that session's reply, so under
/// the usual clock it can reach the observer after `mark` and look like the
/// end of this ping.
fn still_waiting(observer: &mut Observer, mark: usize) -> Result<(), String> {
    observer.drain();
    let lines = &observer.lines[mark..];
    let Some(begun) = lines
        .iter()
        .rposition(|line| line.contains("sshd: exec request: ping"))
    else {
        return Ok(());
    };
    let ended = lines[begun..]
        .iter()
        .any(|line| line.contains("ping: no reply") || line.contains("sshd: session complete"));
    match ended {
        true => Err("this had to wait until the remote command ended".into()),
        false => Ok(()),
    }
}

/// The service came up beside the sign-in, and the timer moves the network.
fn services_are_up(observer: &mut Observer) -> Result<(), String> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    for line in [
        "services: ssh beside the desktop",
        "SSHD_LISTEN_OK",
        "SERVICES_TIMER_OK",
    ] {
        observer.wait_after(0, line, deadline)?;
    }
    Ok(())
}

/// What is refused beside the desktop, whatever is on the screen.
fn refusals(container: &str) -> Result<(), String> {
    for command in ["kbdtest", "showcase"] {
        says(container, command, 2, &["not available beside the desktop"])?;
    }
    // No command reads a file, nor writes on a disk.
    for command in [
        "sh cat /NOTES.TXT",
        "sh install ide0 yes",
        "sh netinstall ide0 yes",
    ] {
        says(container, command, 2, &["not runnable over ssh"])?;
    }
    says(container, "session", 127, &["unknown command"])?;
    says(
        container,
        "sh disks",
        0,
        &["disks: ide0 ", "(64 MiB) unmarked"],
    )
}

fn beside_the_desktop(
    place: Place<'_>,
    observer: &mut Observer,
    clock: Clock,
) -> Result<(), String> {
    let container = place.container;
    let mut console = Console::open(place, observer)?;
    services_are_up(console.observer)?;
    says(container, "echo AT_THE_SIGN_IN", 0, &["AT_THE_SIGN_IN"])?;
    if !lane_ssh::run_wrong_key(container, &SSHD_HOST_PORT.to_string()) {
        return Err("no refusal of a key that is not authorized".into());
    }
    let mark = console.mark();
    during_a_ping(
        container,
        || {
            let line = format!("ping: ICMP echo -> {NOBODY}");
            console
                .observer
                .wait_after(mark, &line, Instant::now() + KEY_STEP_TIMEOUT)?;
            console.type_licence(GOOD)?;
            still_waiting(console.observer, mark)
        },
        "a code was typed",
    )?;
    // The code can be read on the screen now.
    let refused = "not while the sign-in is on the screen";
    says(container, "screenshot", 2, &[refused])?;
    refusals(container)?;
    // Without the log's region the check only reads.
    let only_reads = ["no log region on this disk, nothing was written"];
    says(container, "disks check ide0 write", 0, &only_reads)?;
    silent(container, &[SHOT_PORT, NETLOG_PORT])?;
    console.granted(GOOD)?;
    // Still this console: it warns about the session. The lease did not take the
    // address away that everybody uses here.
    says(container, "screenshot", 2, &[refused])?;
    says(container, "sh netinfo", 0, &[LEASED])?;
    console.go_on_without_the_list()?;
    let observer = console.leave();

    let bench = Bench {
        port: place.port,
        iso_dir: place.iso_dir,
        monitor_dir: place.monitor_dir,
        label: LABEL,
        programs: &LANE_PROGRAMS,
        tolerance: 0,
    };
    let mut desk = video::tabs(bench, observer)?;
    refusals(container)?;
    let checked = [
        " MiB/s",
        "pci-ide3 written, read back and restored",
        "pci-ide3 Dma, 0 errors, 0 retries, 0 resets",
    ];
    says(container, "disks check pci-ide3 write", 0, &checked)?;
    let mark = desk.mark();
    during_a_ping(
        container,
        || {
            desk.line(mark, &format!("ping: ICMP echo -> {NOBODY}"))?;
            desk.close_tab(0)?;
            desk.open_digit(TESTAPP)?;
            desk.park()?;
            desk.observer.type_byte(b'z')?;
            desk.testapp("during-a-ping", &format!("z{NOTES_LINE}"), Some(""))?;
            desk.close_tab(0)?;
            still_waiting(desk.observer, mark)
        },
        "a tab opened, took a key and closed",
    )?;
    desk.open_digit(DRIVERS)?;
    desk.park()?;
    desk.drivers("after-the-ping")?;
    picture(place, &desk)?;
    // One picture for each command that asks for it.
    silent(container, &[SHOT_PORT, NETLOG_PORT])?;
    // The person switches the server off, and nobody gets in until it is on.
    system::switch_ssh(
        &mut desk,
        || silent(container, &[SSHD_HOST_PORT]),
        || says(container, "echo ON_AGAIN", 0, &["ON_AGAIN"]),
    )?;
    let permille = idle_cpu(container)?;
    counters_only_grow(desk.observer)?;
    match clock {
        // Only to compare: this is what the clock costs, not the system.
        Clock::Instructions => {
            println!("{LABEL}: at rest (instruction clock) {permille} thousandths of a core");
            desk.observer.check_latency(LABEL)?;
        }
        // No `check_latency` nor `breaches` here: with these clocks they would
        // measure when this computer stops the emulator.
        Clock::Usual => {
            println!("{LABEL}: at rest (usual clock) {permille} thousandths of a core");
            if permille > IDLE_CPU_PERMILLE_MAX {
                return Err(format!(
                    "at rest it uses {permille} thousandths of a core, over {IDLE_CPU_PERMILLE_MAX}"
                ));
            }
        }
    }
    restart(container, desk.observer)
}

/// The picture that the service gives is the one on the panel.
fn picture(place: Place<'_>, desk: &Desk<'_>) -> Result<(), String> {
    let armed = "screenshot: armed on :2226";
    says(place.container, "screenshot", 0, &[armed])?;
    let bytes = listen(place.container, SHOT_PORT, 90)?;
    std::fs::write(place.iso_dir.join("desktop-ssh-shot.ppm"), &bytes)
        .map_err(|e| format!("cannot save the picture: {e}"))?;
    let (width, height) = lane_ssh::validate_shot_dump(&bytes)?;
    let frame = wmtest::Ppm::parse(&bytes)?;
    let view = View {
        frame,
        tolerance: 0,
        steps: screen::steps(&desk.observer.lines),
    };
    desk.shown
        .check(&view)
        .map_err(|e| format!("the picture over the network: {e}"))?;
    println!("{LABEL}: the picture over the network is right, {width}x{height}");
    Ok(())
}

fn restart(container: &str, observer: &mut Observer) -> Result<(), String> {
    observer.drain();
    let mark = observer.lines.len();
    // The service closes the connection first, so the client ends well.
    says(container, "reboot", 0, &[])?;
    for line in SSH_REBOOT_SERIAL {
        observer.wait_after(mark, line, Instant::now() + KEY_STEP_TIMEOUT)?;
    }
    Ok(())
}

/// A machine that waits for a code nobody types.
fn stuck_at_the_sign_in(place: Place<'_>, observer: &mut Observer) -> Result<(), String> {
    let mut console = Console::open(place, observer)?;
    services_are_up(console.observer)?;
    console.type_licence(GOOD)?;
    let log = listen(place.container, NETLOG_PORT, 5)?;
    let log = String::from_utf8_lossy(&log);
    if !log.contains("BOOT_OK") || !log.contains("SETUP_CONSOLE_OK") {
        return Err(format!(
            "the netlog does not have the boot: {} bytes",
            log.len()
        ));
    }
    has_no_secret(&log).map_err(|e| format!("the netlog: {e}"))?;
    restart(place.container, console.observer)
}

fn without_the_service(place: Place<'_>, observer: &mut Observer) -> Result<(), String> {
    let bench = Bench {
        port: place.port,
        iso_dir: place.iso_dir,
        monitor_dir: place.monitor_dir,
        label: LABEL,
        programs: &LANE_PROGRAMS,
        tolerance: 0,
    };
    let mut desk = Desk::start(bench, observer)?;
    desk.home()?;
    desk.line(0, "hw: desktop: no `sshd3` module — no remote access")?;
    if desk.has_line(0, "services: ") || desk.has_line(0, "hw: bring-up mode") {
        return Err("something serves the network".into());
    }
    silent(place.container, &[SSHD_HOST_PORT, SHOT_PORT, NETLOG_PORT])
}

/// `idle: 97% net: tx=12 rx=3 err=0`, which comes every few seconds.
fn idle_report(line: &str) -> Option<[u64; 4]> {
    let rest = line.trim_end().strip_prefix("idle: ")?;
    let (percent, rest) = rest.split_once("% net: tx=")?;
    let (tx, rest) = rest.split_once(" rx=")?;
    let (rx, err) = rest.split_once(" err=")?;
    let number = |text: &str| text.parse().ok();
    Some([number(percent)?, number(tx)?, number(rx)?, number(err)?])
}

/// The report came again and again, and its counts are of the whole boot
/// (ledger D-53).
fn counters_only_grow(observer: &mut Observer) -> Result<(), String> {
    observer.drain();
    let reports: Vec<_> = observer
        .lines
        .iter()
        .filter_map(|l| idle_report(l))
        .collect();
    let (Some(first), Some(last)) = (reports.first(), reports.last()) else {
        return Err("no report of the idle time".into());
    };
    println!("{LABEL}: {} reports, {first:?} to {last:?}", reports.len());
    let grew = reports
        .windows(2)
        .all(|two| two[0][1] <= two[1][1] && two[0][2] <= two[1][2]);
    match reports.len() >= 2 && grew && last[1] > first[1] && last[2] > first[2] {
        true if reports.iter().all(|report| report[0] <= 100) => Ok(()),
        _ => Err(format!("the reports are wrong: {reports:?}")),
    }
}

/// How much of a core the container needs while nobody does anything, in
/// thousandths: the median of ten looks, a second apart.
fn idle_cpu(container: &str) -> Result<u32, String> {
    let mut samples = Vec::new();
    for _ in 0..10 {
        let out = Command::new("docker")
            .args([
                "stats",
                "--no-stream",
                "--format",
                "{{.CPUPerc}}",
                container,
            ])
            .output()
            .map_err(|e| format!("cannot measure the processor: {e}"))?;
        samples.push(permille(&String::from_utf8_lossy(&out.stdout))?);
        std::thread::sleep(Duration::from_millis(900));
    }
    samples.sort_unstable();
    Ok(samples[samples.len() / 2])
}

/// From `3.25%`.
fn permille(text: &str) -> Result<u32, String> {
    text.trim()
        .strip_suffix('%')
        .and_then(|percent| percent.parse::<f64>().ok())
        .map(|percent| (percent * 10.0).round() as u32)
        .ok_or(format!("not a percentage: {text:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::f15_pins::tests::{block_after, code, index_of};
    use crate::repo_root;

    #[test]
    fn the_modules_go_into_the_one_entry() {
        let cfg = "menuentry \"x\" {\n    boot\n}\n";
        assert_eq!(
            with_modules(cfg, &[KEYS_LINE, SERVICE_LINE]).unwrap(),
            format!("menuentry \"x\" {{\n{KEYS_LINE}{SERVICE_LINE}    boot\n}}\n")
        );
        assert!(with_modules(&cfg.repeat(2), &[]).is_err());
        assert!(with_modules("", &[]).is_err());
    }

    #[test]
    fn the_ports_lead_to_the_address_that_is_not_leased() {
        let args = vec![
            "-netdev".into(),
            "user,id=net0,hostfwd=tcp:0.0.0.0:1-:2".into(),
        ];
        assert_eq!(
            with_other_lease(args).unwrap()[1],
            "user,id=net0,dhcpstart=10.0.2.30,hostfwd=tcp:0.0.0.0:1-10.0.2.15:2"
        );
        assert!(with_other_lease(vec!["user,id=net0".into()]).is_err());
    }

    #[test]
    fn dockers_percentages_are_read() {
        assert_eq!(permille("3.25%\n"), Ok(33));
        assert_eq!(permille("101.0%"), Ok(1010));
        assert!(permille("--").is_err() && permille("").is_err());
    }

    /// `grub-mkrescue` copies the whole of `target/iso-root` into the image.
    #[test]
    fn the_private_keys_stay_out_of_the_image() {
        let root = Path::new("/x");
        assert!(!key_dir(root).starts_with(root.join("target/iso-root")));
    }

    /// The fixed address of a virtual machine is of no use to a real one with the
    /// same card. The network's own is asked for before anybody signs in, by a
    /// service that listens already.
    #[test]
    fn a_machine_at_the_sign_in_has_an_address_of_its_network() {
        let services = code("kernel/src/services.rs");
        let begin = block_after(&services, "fn start_beside_desktop(", "services.rs");
        let slirp = block_after(begin, "if crate::cpu::virtual_machine() {", "services.rs");
        assert!(slirp.contains("net::SLIRP_GUEST_IP"));
        assert_eq!(services.matches("SLIRP_GUEST_IP").count(), 1);
        assert!(begin.contains("crate::hwtest::ADDR"));

        let socket = code("kernel/src/userland/socket.rs");
        let bind = block_after(&socket, "pub fn sys_bind(", "socket.rs");
        let listening = index_of(bind, "programs.bind(", "sys_bind");
        assert!(listening < index_of(bind, "stack.online()", "sys_bind"));
    }

    /// A code typed in part is gone from the memory and from the panel before a
    /// remote command may take a picture. `clear_screen` paints at once.
    #[test]
    fn leaving_the_sign_in_wipes_the_code() {
        let setup = code("kernel/src/setup_console.rs");
        let run = block_after(&setup, "pub(crate) fn run(", "setup_console.rs");
        let cleared = index_of(run, "vga::clear_screen()", "run");
        assert!(cleared < index_of(run, "vga::set_owned(false)", "run"));
        assert_eq!(setup.matches("set_owned(false)").count(), 1);
        let sign_in = block_after(&setup, "fn sign_in(", "setup_console.rs");
        let escape = block_after(sign_in, "Key::Esc if optional => {", "sign_in");
        let wiped = index_of(escape, "form.wipe()", "sign_in");
        assert!(wiped < index_of(escape, "vga::clear_screen()", "sign_in"));

        let vga = code("kernel/src/vga.rs");
        let clear = block_after(&vga, "pub fn clear_screen()", "vga.rs");
        assert!(clear.contains("crate::fb::clear_band("));
        let fb = code("kernel/src/fb.rs");
        let band = block_after(&fb, "pub fn clear_band(", "fb.rs");
        assert!(band.contains("fill_rect(0, 0, f.width, rows, rgb)"));
    }

    /// Only both modules start the service, before the sign-in, and only the flag
    /// opens the log.
    #[test]
    fn the_desktop_starts_the_service_only_when_the_boot_brings_it() {
        let main = code("kernel/src/main.rs");
        let desktop = block_after(&main, "if desktop {", "main.rs");
        let start = index_of(desktop, "services::start_beside_desktop(", "desktop");
        assert!(index_of(desktop, "if let Some(len) = sshd_len", "desktop") < start);
        assert!(index_of(desktop, "sshd3_bytes().is_none()", "desktop") < start);
        assert!(index_of(desktop, "contains(ModuleKind::Netlog)", "desktop") < start);
        let sign_in = index_of(desktop, "setup_console::run(", "desktop");
        assert!(start < sign_in);
        assert_eq!(main.matches("start_beside_desktop(").count(), 1);

        let services = code("kernel/src/services.rs");
        let begin = block_after(
            &services,
            "pub(crate) fn start_beside_desktop(",
            "services.rs",
        );
        assert_eq!(begin.matches("netlog_listen(").count(), 1);
        assert!(begin.contains("if netlog && !stack.netlog_listen("));
    }

    /// A command reads no file but those of `/remote`, and no session, and gets
    /// neither the screen of the sign-in nor its keys. The lane tries them; this
    /// covers the ones after.
    #[test]
    fn no_command_reaches_the_sign_in() {
        let exec = code("kernel/src/sshd/exec.rs");
        let files = code("kernel/src/userland/remote_files.rs");
        for part in ["session", "storage::FILES", "account", "keyboard::"] {
            assert!(!exec.contains(part), "{part}");
            assert!(!files.contains(part), "{part}");
        }
        let run = block_after(&exec, "pub(super) fn run_command(", "exec.rs");
        let refused = index_of(run, "needs_the_devices(rest) &&", "run_command");
        assert!(refused < index_of(run, "boot_proof()", "run_command"));
        assert!(refused < index_of(run, "poll_debug(", "run_command"));
        let owned = index_of(run, "vga::is_owned()", "run_command");
        assert!(owned < index_of(run, "screenshot::arm(", "run_command"));
        let source = std::fs::read_to_string(repo_root().join("kernel/src/sshd/exec.rs"));
        assert!(source.unwrap().contains(
            "const SSH_EXECUTABLE: [&str; 10] = [\n    \"help\", \"echo\", \"about\", \"uptime\", \"meminfo\", \"netinfo\", \"ping\", \"resolve\", \"disks\", \"fan\",\n];"
        ));

        let shot = code("kernel/src/screenshot.rs");
        let pump = block_after(&shot, "pub fn pump(", "screenshot.rs");
        let owned = index_of(pump, "vga::is_owned()", "pump");
        assert!(owned < index_of(pump, "LISTENED.swap(", "pump"));
    }

    /// The sign-in uses the network only while no remote command is half done.
    #[test]
    fn the_sign_in_waits_for_the_remote_command() {
        let setup = code("kernel/src/setup_console.rs");
        let ask = block_after(&setup, "fn ask(", "setup_console.rs");
        let order = [
            "wait_for_services()",
            "netstack::hold(true)",
            "socket::with_stack(",
            "netstack::hold(false)",
        ]
        .map(|step| index_of(ask, step, "ask"));
        assert!(order.is_sorted());
        assert_eq!(setup.matches("with_stack(").count(), 1);
    }

    #[test]
    fn the_idle_report_is_read_exactly() {
        let line = "idle: 97% net: tx=368 rx=465 err=0\r\n";
        assert_eq!(idle_report(line), Some([97, 368, 465, 0]));
        assert_eq!(idle_report("idle: 97% net: tx=368 rx=465"), None);
        assert_eq!(idle_report("idle: 97% net: tx=368 rx=465 err=0 x"), None);
    }

    #[test]
    fn a_secret_is_found() {
        assert!(has_no_secret("setup: sign-in Accepted").is_ok());
        assert!(has_no_secret(&format!("x{GOOD}")).is_err());
        assert!(has_no_secret(account_mock::credential()).is_err());
    }
}
