//! `smoke-desktop-install`: a disk installed from the user ISO starts the
//! desktop by itself (issue #39), with its programs in `/APPS` (issue #42).
//!
//! First the user ISO itself, which only has the programs for people: tried
//! without installing, installed with its install screen (issue #41) on a disk
//! with the wipe marker, next to a disk it must not touch, and started from
//! that disk. Then the same ISO with the lanes' TESTAPP added, installed on a
//! disk without the marker (D-62), and three boots of that disk alone: with a
//! network, with the cable out, and with no network card. In each boot TESTAPP
//! adds to its file and the machine is then killed; the file must have it all
//! at the end, also after a save cut in the middle (issue #40). The first boot
//! also makes the disk slow and the servers silent (issue #65, `stalls`).
//!
//! The tabs ask for an account first (issue #35). The first boot of the disk
//! signs in with the service's example account, which needs internet; the next
//! ones enter with the saved session, also without a network.
//!
//! QEMU's card does not report its cable to the driver, so "cable out" here is
//! a network where nobody answers; only the sky2 shows a missing link.

use super::drive::{Bench, Desk};
use super::video::{TEXT_WINDOW, TOKEN, boot, expect_text, keys, sign_in, tabs};
use super::*;
use crate::disk::{FilesPart, old_start, verify_installed_image, write_target_image};
use crate::lane_common::{monitor_port, monitor_port_n};
use crate::qemu::{qemu_invocation, qemu_invocation_disk};

struct Case {
    label: &'static str,
    /// Nobody has signed in on this disk yet.
    signs_in: bool,
    card: bool,
    cable: bool,
    /// What the kernel says when a program needs the network.
    dhcp: Option<&'static str>,
    /// Typed at the start of TESTAPP's file.
    types: &'static str,
    /// Typed before that while the disk is slow, and then the servers silent.
    stalls: Option<&'static str>,
    /// What the kernel says it loaded.
    files: &'static str,
    /// Then a key for TESTAPP, and what it says it did.
    command: Option<(&'static str, &'static str)>,
    /// The files left on the disk, besides TESTAPP's: paths and contents.
    left: &'static [(&'static str, &'static str)],
}

const CASES: [Case; 3] = [
    Case {
        label: "installed-online",
        signs_in: true,
        card: true,
        cable: true,
        dhcp: Some("dhcp: lease 10.0.2.15/24"),
        types: "one-",
        stalls: Some(stalls::TYPED),
        files: "files: 0 loaded from ide0, 0 damaged copies",
        // One file takes the name of another.
        command: Some(("up", "testapp: renamed /HELLO.TXT to /DOC/README.TXT")),
        left: &[
            ("/DOC", ""),
            ("/DOC/README.TXT", "hello from the userland volume\n"),
        ],
    },
    Case {
        label: "installed-no-cable",
        signs_in: false,
        card: true,
        cable: false,
        dhcp: Some("dhcp: no answer"),
        types: "two-",
        stalls: None,
        files: "files: 3 loaded from ide0, 0 damaged copies",
        command: Some(("down", "testapp: deleted /DOC/README.TXT")),
        left: &[("/DOC", "")],
    },
    Case {
        label: "installed-no-card",
        signs_in: false,
        card: false,
        cable: false,
        dhcp: None,
        types: "three-",
        stalls: None,
        files: "files: 2 loaded from ide0, 1 damaged copies",
        command: None,
        left: &[("/DOC", "")],
    },
];
const NOTES: &str = "/NOTES.TXT";

pub(crate) fn smoke_desktop_install(root: &Path) -> bool {
    if !build::iso_user(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let other = iso_dir.join("disk.img");
    let target = iso_dir.join("target.img");
    let user_iso = install(root, &iso_dir, &other, &target, true)
        .map_err(|e| format!("install screen, marked disk: {e}"))
        .and_then(|()| run_user(root, &iso_dir, &target));
    if let Err(e) = user_iso {
        eprintln!("smoke-desktop-install: FAIL — the user ISO: {e}");
        return false;
    }
    println!("smoke-desktop-install: the user ISO, installed on a marked disk: passed");
    if !build::iso_user_with_lane_programs(root) {
        return false;
    }
    if let Err(e) = install(root, &iso_dir, &other, &target, false) {
        eprintln!("smoke-desktop-install: FAIL — install screen, unmarked disk: {e}");
        return false;
    }
    println!("smoke-desktop-install: install screen, unmarked disk: passed");
    let mut notes = format!("{NOTES_LINE}\n");
    for (i, case) in CASES.iter().enumerate() {
        let before = notes.trim_end().to_string();
        notes.insert_str(0, case.types);
        notes.insert_str(0, case.stalls.unwrap_or_default());
        let result = run(root, &iso_dir, &target, case, &before).and_then(|()| {
            let image = std::fs::read(&target).map_err(|e| e.to_string())?;
            if image.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()) {
                return Err("the typed token is on the disk".into());
            }
            let part = FilesPart::open(&target)?;
            if !part.has_session() {
                return Err("the session is not on the disk".into());
            }
            let files = part.files();
            let mut want: std::collections::BTreeMap<_, _> = case
                .left
                .iter()
                .map(|(path, data)| (path.to_string(), data.as_bytes().to_vec()))
                .collect();
            want.insert(NOTES.into(), notes.clone().into_bytes());
            if files != want {
                return Err(format!("the files on the disk are {files:?}"));
            }
            if i + 2 == CASES.len() {
                part.cut_save(NOTES)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            eprintln!("smoke-desktop-install: FAIL — {}: {e}", case.label);
            return false;
        }
        println!("smoke-desktop-install: {}: passed", case.label);
    }
    println!(
        "smoke-desktop-install: PASS — the installed disk starts the desktop, opens its programs and keeps the files"
    );
    true
}

/// A Linux partition on a disk of 64 MiB nobody marked for erasing.
fn unmarked_disk(sectors: u32) -> Vec<u8> {
    let mut disk = vec![0x5A; 64 << 20];
    disk[..512].fill(0);
    disk[450] = 0x83;
    disk[454..458].copy_from_slice(&2048u32.to_le_bytes());
    disk[458..462].copy_from_slice(&sectors.to_le_bytes());
    disk[510..512].copy_from_slice(&[0x55, 0xAA]);
    disk
}

/// Leave the menu alone: it has to ask for an account, start the tabs only with
/// one, and write on no disk.
fn try_it(root: &Path, iso_dir: &Path, disks: &[&Path; 2]) -> Result<(), String> {
    let read = || disks.map(|disk| std::fs::read(disk).map_err(|e| e.to_string()));
    let before = read();
    let container = vm_container(root, "smoke-desktop-install");
    let port = monitor_port(root);
    for (label, network) in [("try-offline", false), ("try", true)] {
        let invocation = qemu_invocation(root, &iso_dir.join("os.iso"), &container, disks, &[])
            .ok_or("cannot prepare QEMU")?;
        let drive = |observer: &mut Observer, monitor_dir: &str| {
            sign_in(root, port, iso_dir, monitor_dir, network, observer)?;
            if network {
                observer.wait_line("session: not on the disk, only in memory", Instant::now())?;
                tabs(user_bench(port, iso_dir, monitor_dir, label), observer)?;
            }
            Ok(())
        };
        boot(root, iso_dir, label, network, invocation, drive)
            .map_err(|e| format!("{label}: {e}"))?;
    }
    if read() != before {
        return Err("trying the system wrote on a disk".into());
    }
    Ok(())
}

/// Install through the screen, as a person does.
fn install(
    root: &Path,
    iso_dir: &Path,
    other: &Path,
    target: &Path,
    marked: bool,
) -> Result<(), String> {
    let untouched = unmarked_disk(122_880);
    std::fs::write(other, &untouched).map_err(|e| format!("cannot write a disk: {e}"))?;
    if marked {
        write_target_image(target)
    } else {
        std::fs::write(target, unmarked_disk(81_920))
    }
    .map_err(|e| format!("cannot write a disk: {e}"))?;
    let before = std::fs::read(target).map_err(|e| e.to_string())?;
    if marked {
        try_it(root, iso_dir, &[other, target])?;
    }
    let iso = iso_dir.join("os.iso");
    let container = vm_container(root, "smoke-desktop-install");
    let invocation = qemu_invocation(root, &iso, &container, &[other, target], &[])
        .ok_or("cannot prepare QEMU")?;
    let cells = vga_text_address(root)?;
    boot(
        root,
        iso_dir,
        "install-screen",
        true,
        invocation,
        |observer, monitor_dir| {
            let port = monitor_port(root);
            let mut hmp = Hmp::connect_to(port, Instant::now() + KEY_STEP_TIMEOUT)
                .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
            // GRUB draws its menu in the text window.
            let menu = ["Probar reemplazo", "Instalar reemplazo"];
            expect_text(
                &mut hmp,
                TEXT_WINDOW,
                iso_dir,
                monitor_dir,
                "install.bin",
                &menu,
            )?;
            for key in ["down", "ret"] {
                hmp.key(key).map_err(|e| format!("sendkey {key}: {e}"))?;
            }
            let deadline = Instant::now() + BOOT_TIMEOUT;
            observer.wait_line("INSTALL_CONSOLE_OK", deadline)?;
            let screen = |hmp: &mut Hmp, wanted: &[&str]| {
                expect_text(hmp, cells, iso_dir, monitor_dir, "install.bin", wanted)
            };
            let list: &[&str] = if marked {
                &["> ide0", "Linux 62 MB", "ide1", "Sin particiones"]
            } else {
                &["> ide0", "Linux 62 MB", "ide1", "Linux 41 MB"]
            };
            const ERASE: &[&str] = &["Se borrara todo lo que hay en ide1", "Escribe BORRAR"];
            // Everything but the last word on the disk to keep, then back.
            let mut steps: Vec<(&str, &[&str])> = vec![
                ("", list),
                ("\n", &["ide0 no lleva la marca", "Escribe MARCAR"]),
                ("BORRAR\n", &["La palabra no coincide", "Escribe MARCAR"]),
                ("MARCAR\n", &["Se borrara todo lo que hay en ide0"]),
                ("ESC", &["Flechas: elegir"]),
                ("DOWN", &["> ide1"]),
            ];
            if marked {
                steps.push(("\n", ERASE));
            } else {
                steps.push(("\n", &["ide1 no lleva la marca", "Escribe MARCAR"]));
                steps.push(("MARCAR\n", ERASE));
            }
            steps.push(("no\n", &["La palabra no coincide", "Escribe BORRAR"]));
            for (typed, wanted) in steps {
                match typed {
                    "DOWN" | "ESC" => {
                        let key = typed.to_lowercase();
                        hmp.key(&key).map_err(|e| format!("sendkey {key}: {e}"))?;
                    }
                    _ => keys(&mut hmp, typed)?,
                }
                screen(&mut hmp, wanted)?;
            }
            // The same on the panel: the warnings in bright red.
            let deadline = Instant::now() + KEY_STEP_TIMEOUT;
            loop {
                let frame = capture_stopped(
                    &mut hmp,
                    &iso_dir.join("install-screen.ppm"),
                    &format!("{monitor_dir}/install-screen.ppm"),
                )?;
                let red = (0..frame.height as i32)
                    .flat_map(|y| (0..frame.width as i32).map(move |x| (x, y)))
                    .filter(|&(x, y)| frame.pixel(x, y) == Some(0xFF_5555))
                    .count();
                if red >= 500 {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "the warning is not on the panel ({red} red pixels)"
                    ));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            keys(&mut hmp, "BORRAR\n")?;
            observer.wait_line("INSTALL_CONSOLE_DONE", Instant::now() + INSTALL_TIMEOUT)?;
            screen(&mut hmp, &["Instalado."])
        },
    )?;
    if std::fs::read(other).map_err(|e| e.to_string())? != untouched {
        return Err("it wrote on the disk that was not chosen".into());
    }
    if !verify_installed_image(target, false) {
        return Err("the installed disk is not right".into());
    }
    let kept = old_start(target)?;
    if kept.len() != 2 << 20 || kept[..] != before[..kept.len()] {
        return Err("the old start of the disk was not kept".into());
    }
    Ok(())
}

/// The desktop of the user ISO, which lists only the programs for people.
fn user_bench<'a>(port: u16, iso_dir: &'a Path, monitor_dir: &'a str, label: &'a str) -> Bench<'a> {
    Bench {
        port,
        iso_dir,
        monitor_dir,
        label,
        programs: &USER_PROGRAMS,
        tolerance: 0,
    }
}

/// Start the disk that the user ISO installed, and open its program.
fn run_user(root: &Path, iso_dir: &Path, disk: &Path) -> Result<(), String> {
    let container = vm_container(root, "smoke-desktop-install");
    let invocation =
        qemu_invocation_disk(root, iso_dir, &container, disk).ok_or("cannot prepare QEMU")?;
    let port = monitor_port_n(root, 2);
    let label = "installed-user";
    let drive = |observer: &mut Observer, monitor_dir: &str| {
        sign_in(root, port, iso_dir, monitor_dir, true, observer)?;
        let desk = tabs(user_bench(port, iso_dir, monitor_dir, label), observer)?;
        from_the_disk(desk.observer, USER_PROGRAMS.len())
    };
    boot(root, iso_dir, label, true, invocation, drive)
        .map(drop)
        .map_err(|e| format!("{label}: {e}"))
}

/// The programs are the ones on the disk: this boot has no module with them.
fn from_the_disk(observer: &mut Observer, count: usize) -> Result<(), String> {
    let listed = format!("apps: {count} programs on the disk, 0 ignored");
    observer.wait_line(&listed, Instant::now())?;
    let module = |line: &String| line.contains("programs in the boot module");
    if observer.lines.iter().any(module) {
        return Err("the installed system has a module with programs".into());
    }
    Ok(())
}

/// Take one connection to 10.0.2.2, which is the container's own loopback, and
/// say nothing on it. The listener ends with the container.
fn listen(container: &str, port: &str) -> Result<(), String> {
    let nc = ["nc", "-l", "-s", "127.0.0.1", "-p", port];
    let status = std::process::Command::new("docker")
        .args(["exec", "-d", container])
        .args(nc)
        .status()
        .map_err(|e| format!("cannot start docker: {e}"))?;
    if !status.success() {
        return Err("no listener in the container".into());
    }
    Ok(())
}

/// One boot of the installed disk, whose file starts with the line `before`.
fn run(root: &Path, iso_dir: &Path, disk: &Path, case: &Case, before: &str) -> Result<(), String> {
    let container = vm_container(root, "smoke-desktop-install");
    let invocation =
        qemu_invocation_disk(root, iso_dir, &container, disk).ok_or("cannot prepare QEMU")?;
    // The disk boots use the second monitor port.
    let port = monitor_port_n(root, 2);
    // A QEMU of the host has nobody to listen for it.
    let server = invocation.2.clone().filter(|_| case.cable);
    let serves = server.is_some();
    let drive = |observer: &mut Observer, monitor_dir: &str| {
        if case.signs_in {
            sign_in(root, port, iso_dir, monitor_dir, true, observer)?;
            observer.wait_line("session: saved", Instant::now())?;
        }
        let bench = Bench {
            programs: &LANE_PROGRAMS,
            ..user_bench(port, iso_dir, monitor_dir, case.label)
        };
        let mut desk: Desk<'_> = tabs(bench, observer)?;
        from_the_disk(desk.observer, LANE_PROGRAMS.len())?;
        if !case.signs_in {
            desk.observer
                .wait_line("session: restored", Instant::now())?;
        }
        if let Some(container) = &server {
            listen(container, "80")?;
        }
        if case.card && !case.cable {
            desk.hmp
                .command("set_link net0 off")
                .map_err(|e| format!("cannot take the cable out: {e}"))?;
        }
        desk.open_menu("menu-one-open")?;
        desk.open_row(TESTAPP)?;
        desk.observer.wait_line(case.files, Instant::now())?;
        desk.testapp("notes-before", before, Some(""))?;
        keys(&mut desk.hmp, case.types)?;
        let typed = format!("{}{before}", case.types);
        desk.testapp("typed", &typed, Some(""))?;
        let mark = desk.mark();
        desk.key("ret")?;
        desk.line(mark, SAVED)?;
        desk.testapp("saved", &typed, Some(SAVED))?;
        if desk.observer.lines.iter().any(|l| l.contains(TEMPORARY)) {
            return Err("TESTAPP calls a file on the disk temporary".into());
        }
        if let Some((key, done)) = case.command {
            let mark = desk.mark();
            desk.key(key)?;
            let said = desk.line(mark, done)?;
            if said != done {
                return Err(said);
            }
        }
        // It opens a connection, and only then is the network asked for an
        // address.
        let quiet = |lines: &[String]| !lines.iter().any(|line| line.starts_with("dhcp: "));
        if !case.signs_in && !quiet(&desk.observer.lines) {
            return Err("the network was used before a program needed it".into());
        }
        desk.point_plus()?;
        let mark = desk.mark();
        desk.key("right")?;
        if case.card && !case.cable {
            stalls::others_go_on(&mut desk, "no-dhcp", mark, "dhcp: ")?;
        }
        if let Some(line) = case.dhcp {
            desk.observer
                .wait_line(line, Instant::now() + KEY_STEP_TIMEOUT)?;
        }
        // The desktop goes on after the answer, or without one.
        let answer = desk.line(mark, "testapp: tcp 10.0.2.2:80 ")?;
        println!("{}: {answer}", case.label);
        let connected = answer == "testapp: tcp 10.0.2.2:80 connected";
        if connected != serves {
            return Err(format!("a server that listens: {serves}, but {answer:?}"));
        }
        desk.testapp("after-the-network", &typed, Some(&answer))?;
        desk.key("tab")?;
        desk.next_tab();
        desk.drivers("next-tab")?;
        if let Some(more) = case.stalls {
            let alone = stalls::slow_disk(&mut desk, &typed)?;
            // A QEMU of the host has no server that accepts.
            if let Some(container) = &server {
                let notes = format!("{more}{typed}");
                stalls::silent_servers(&mut desk, alone, &notes, || {
                    // `tls_upgrade` opens a connection of its own, to 443.
                    listen(container, "80")?;
                    listen(container, "443")
                })?;
            }
        }
        desk.observer.check_latency(case.label)
    };
    boot(root, iso_dir, case.label, case.card, invocation, drive).map(drop)
}
