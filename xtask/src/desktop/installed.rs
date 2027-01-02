//! `smoke-desktop-install`: a disk installed from the user ISO starts the
//! desktop by itself (issue #39), with its programs in `/APPS` (issue #42).
//!
//! First the user ISO itself, which only has the programs for people and signs
//! in to the real service only: tried without installing, installed with its
//! install screen (issue #41) on a disk with the wipe marker, next to a disk it
//! must not touch, and started from that disk. Then the same ISO with the
//! lanes' kernel, tried with a network, and with TESTAPP added, installed on a
//! disk without the marker (D-62), and three boots of that disk alone: with a
//! network, with the cable out, and with no network card. In each boot TESTAPP
//! changes its file and the machine is then killed; the next one must find what
//! was saved, also after a save cut in the middle (issue #40). The first boot
//! also makes the disk slow and the servers silent (issue #65, `stalls`).
//!
//! The tabs ask for an account first (issue #35). The lanes' kernel signs in to
//! `account_mock`, and the next boots enter with the saved session and ask
//! nothing, also without a network. No lane signs in to the real service: the
//! disk of the user ISO gets a session in the format of an older system
//! instead. The list of devices goes by itself after each sign-in, and what
//! comes after that is for `smoke-drivers`.
//!
//! Between the two installs, the ISO is tried twice on a machine with a Debian
//! that has only made room for the files: they and the session stay there, and
//! nothing else on that disk changes. It is on the channel that the MacBook's
//! driver takes (`kernel/src/ata_pci.rs`).
//!
//! QEMU's card does not report its cable to the driver, so "cable out" here is
//! a network where nobody answers; only the sky2 shows a missing link.

use super::drive::{Bench, Desk};
use super::video::{Console, Place, TEXT_WINDOW, boot, expect_text, keys, tabs};
use super::*;
use driver_wire::record::{self, Choice};

use crate::account_mock::{self, GOOD, OLD_CREDENTIAL, SECOND, TYPED, VGA};
use crate::disk::{FilesPart, old_start, verify_installed_image, write_target_image};
use crate::lane_common::{monitor_port, monitor_port_n};
use crate::qemu::{
    Invocation, count_instructions, qemu_invocation, qemu_invocation_disk, with_usual_clocks,
};

struct Case {
    label: &'static str,
    /// Nobody has signed in on this disk yet.
    signs_in: bool,
    card: bool,
    cable: bool,
    /// What the kernel says when a program needs the network.
    dhcp: Option<&'static str>,
    /// How TESTAPP changes its file.
    saves: Save,
    /// Then the disk is slow ([`stalls::slow_disk`]), and the servers silent.
    stalls: bool,
    /// What the kernel says it loaded.
    files: &'static str,
    /// Then a key for TESTAPP, and what it says it did.
    command: Option<(&'static str, &'static str)>,
    /// What is left on the disk, besides the seeds, `/remote` and TESTAPP's own files:
    /// paths and contents.
    left: &'static [(&'static str, &'static str)],
}

const CASES: [Case; 3] = [
    Case {
        label: "installed-online",
        signs_in: true,
        card: true,
        cable: true,
        dhcp: Some("dhcp: lease 10.0.2.15/24"),
        saves: SHORTER,
        stalls: true,
        files: "files: 0 loaded from ide0, 0 damaged copies",
        // One file takes the name of another.
        command: Some(("up", RENAMED)),
        left: &[("/DOC", ""), ("/DOC/README.TXT", HELLO_LINE)],
    },
    Case {
        label: "installed-no-cable",
        signs_in: false,
        card: true,
        cable: false,
        dhcp: Some("dhcp: no answer"),
        saves: SHORTER,
        stalls: false,
        files: "files: 8 loaded from ide0, 0 damaged copies",
        command: Some(("down", "testapp: deleted /DOC/README.TXT")),
        left: &[("/DOC", "")],
    },
    Case {
        label: "installed-no-card",
        signs_in: false,
        card: false,
        cable: false,
        dhcp: None,
        saves: LONGER,
        stalls: false,
        // Nothing is damaged on this disk: the lane writes no bad sector, so the
        // count is zero. A damaged copy is reported by the boot check (I3a1, eeb6739).
        files: "files: 7 loaded from ide0, 0 damaged copies",
        command: None,
        left: &[("/DOC", "")],
    },
];
const NOTES: &str = "/APP/TESTAPP/NOTES.TXT";

impl Case {
    /// The first line of TESTAPP's file at the end, when it was `before`.
    fn notes_after(&self, before: &str) -> Result<&'static str, String> {
        if before == self.saves.notes || self.stalls && self.saves.notes != stalls::BEFORE {
            return Err("a save would not change the file: this proves nothing".into());
        }
        Ok(if self.stalls {
            stalls::AFTER
        } else {
            self.saves.notes
        })
    }
}
/// What the kernel puts on a new volume. No program may use them.
const SEEDS: [(&str, &str); 2] = [
    ("/HELLO.TXT", HELLO_LINE),
    ("/NOTES.TXT", "reemplazo user editor\n"),
];
const HELLO_LINE: &str = "hello from the userland volume\n";

pub(crate) fn smoke_desktop_install(root: &Path) -> bool {
    count_instructions();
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
    if !build::iso_with_lane_kernel(root) {
        return false;
    }
    if let Err(e) = try_with_account(root, &iso_dir, &other, &target) {
        eprintln!("smoke-desktop-install: FAIL — trying with an account: {e}");
        return false;
    }
    println!("smoke-desktop-install: tried with an account, nothing written: passed");
    if !build::iso_user_with_lane_programs(root) {
        return false;
    }
    if let Err(e) = beside_debian(root, &iso_dir) {
        eprintln!("smoke-desktop-install: FAIL — beside a Debian: {e}");
        return false;
    }
    println!("smoke-desktop-install: files and session beside a Debian: passed");
    if let Err(e) = install(root, &iso_dir, &other, &target, false) {
        eprintln!("smoke-desktop-install: FAIL — install screen, unmarked disk: {e}");
        return false;
    }
    println!("smoke-desktop-install: install screen, unmarked disk: passed");
    let mut notes = NOTES_LINE;
    for (i, case) in CASES.iter().enumerate() {
        let before = notes;
        let result = case.notes_after(before).and_then(|after| {
            notes = after;
            run(root, &iso_dir, &target, case, before)?;
            let image = std::fs::read(&target).map_err(|e| e.to_string())?;
            let has = |code: &str| image.windows(code.len()).any(|w| w == code.as_bytes());
            if TYPED.into_iter().any(has) {
                return Err("a code is on the disk".into());
            }
            let part = FilesPart::open(&target)?;
            has_session(&part, account_mock::credential())?;
            let files = part.files()?;
            let mut want: std::collections::BTreeMap<_, _> = case
                .left
                .iter()
                .chain(&SEEDS)
                .chain(&[("/APP", ""), ("/APP/TESTAPP", ""), ("/remote", "")])
                .map(|(path, data)| (path.to_string(), data.as_bytes().to_vec()))
                .collect();
            want.insert(NOTES.into(), format!("{notes}\n").into_bytes());
            if files != want {
                return Err(format!("the files on the disk are {files:?}"));
            }
            if case.signs_in {
                if list_choice(&part) != Some(Choice::Sent) {
                    return Err("the disk forgot that the list was sent".into());
                }
                // Else the next boots would ask for drivers a minute after they
                // start, in the middle of what they measure. An older system's
                // no keeps them quiet.
                set_choice(&part, account_mock::credential(), Choice::Declined)?;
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
pub(super) fn unmarked_disk(sectors: u32) -> Vec<u8> {
    let mut disk = vec![0x5A; 64 << 20];
    disk[..512].fill(0);
    disk[450] = 0x83;
    disk[454..458].copy_from_slice(&2048u32.to_le_bytes());
    disk[458..462].copy_from_slice(&sectors.to_le_bytes());
    disk[510..512].copy_from_slice(&[0x55, 0xAA]);
    disk
}

/// What the disk remembers about the list of devices.
fn list_choice(part: &FilesPart) -> Option<Choice> {
    record::read(&part.session()?)?.choice(&[VGA])
}

/// Make the disk's session one with `choice` about the list of devices.
fn set_choice(part: &FilesPart, credential: &str, choice: Choice) -> Result<(), String> {
    part.save_session(&record::write(0, credential, Some((choice, &[VGA]))))
}

/// The disk keeps this credential.
pub(super) fn has_session(part: &FilesPart, credential: &str) -> Result<(), String> {
    let kept = part.session().ok_or("the session is not on the disk")?;
    let kept = record::read(&kept).ok_or("the session cannot be read")?;
    (kept.credential == credential)
        .then_some(())
        .ok_or("the disk has another session".into())
}

/// Leave the menu alone and `drive` the system it starts, which must write on
/// no disk.
fn try_it(
    root: &Path,
    iso_dir: &Path,
    disks: &[&Path; 2],
    network: bool,
    drive: impl FnOnce(Place<'_>, &mut Observer) -> Result<(), String>,
) -> Result<(), String> {
    let read = || disks.map(|disk| std::fs::read(disk).map_err(|e| e.to_string()));
    let before = read();
    let label = if network { "try" } else { "try-offline" };
    let container = vm_container(root, "smoke-desktop-install");
    let iso = iso_dir.join("os.iso");
    let invocation = with_usual_clocks(|| qemu_invocation(root, &iso, &container, disks, &[]))
        .ok_or("cannot prepare QEMU")?;
    let cells_at = vga_text_address(root)?;
    boot(
        root,
        iso_dir,
        label,
        network,
        invocation,
        |observer, monitor_dir| {
            let place = Place {
                root,
                container: &container,
                port: monitor_port(root),
                iso_dir,
                monitor_dir,
                cells_at,
            };
            drive(place, observer)
        },
    )
    .map_err(|e| format!("{label}: {e}"))?;
    if read() != before {
        return Err("trying the system wrote on a disk".into());
    }
    Ok(())
}

/// Sign in without a place to keep the session. The credential stops being
/// good, another code replaces it, that one stops being good too, and the
/// person goes on without the list.
fn try_with_account(
    root: &Path,
    iso_dir: &Path,
    other: &Path,
    target: &Path,
) -> Result<(), String> {
    write_target_image(target).map_err(|e| format!("cannot write a disk: {e}"))?;
    try_it(root, iso_dir, &[other, target], true, |place, observer| {
        let mut console = Console::open(place, observer)?;
        console.sign_in(GOOD)?;
        console.sign_in_again(SECOND)?;
        console.abandon_sign_in()?;
        // QEMU's monitor takes one client at a time, and `tabs` is the next.
        drop(console);
        let bench = user_bench(place.port, iso_dir, place.monitor_dir, "try");
        tabs(bench, observer).map(drop)
    })
}

/// Two starts from the ISO with room for the files on a disk of Debian's: the
/// first makes a store of it, and the second finds what the first one saved.
fn beside_debian(root: &Path, iso_dir: &Path) -> Result<(), String> {
    let small = ["blank0.img", "blank1.img"].map(|name| iso_dir.join(name));
    for path in &small {
        std::fs::write(path, vec![0; 1 << 20]).map_err(|e| e.to_string())?;
    }
    // QEMU puts the third disk beside the CD, on the second channel.
    let debian = iso_dir.join("debian.img");
    let (before, files) = crate::disk::debian_image().map_err(|e| format!("{e:?}"))?;
    std::fs::write(&debian, &before).map_err(|e| e.to_string())?;
    let container = vm_container(root, "smoke-desktop-install");
    let cells_at = vga_text_address(root)?;
    let port = monitor_port(root);
    let mut notes = NOTES_LINE;
    for (label, new, save) in [
        ("debian-first", true, SHORTER),
        ("debian-again", false, LONGER),
    ] {
        let disks = [small[0].as_path(), small[1].as_path(), debian.as_path()];
        let iso = iso_dir.join("os.iso");
        let invocation =
            qemu_invocation(root, &iso, &container, &disks, &[]).ok_or("cannot prepare QEMU")?;
        let drive = |observer: &mut Observer, monitor_dir: &str| {
            // Under the instruction clock GRUB's countdown never ends, so the
            // first entry is chosen at once, as the install path does.
            let mut hmp = Hmp::connect_to(port, Instant::now() + BOOT_TIMEOUT)
                .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
            expect_text(
                &mut hmp,
                TEXT_WINDOW,
                iso_dir,
                monitor_dir,
                "install.bin",
                &["Probar reemplazo"],
            )?;
            hmp.key("ret").map_err(|e| format!("sendkey ret: {e}"))?;
            // QEMU's monitor takes one client at a time, and the console or
            // `tabs` is the next.
            drop(hmp);
            if new {
                let place = Place {
                    root,
                    container: &container,
                    port,
                    iso_dir,
                    monitor_dir,
                    cells_at,
                };
                let mut console = Console::open(place, observer)?;
                console.sign_in_and_list(GOOD)?;
            }
            let bench = Bench {
                programs: &LANE_PROGRAMS,
                ..user_bench(port, iso_dir, monitor_dir, label)
            };
            let mut desk = tabs(bench, observer)?;
            let made = "files: the partition on pci-ide3 was new, now it is empty";
            if desk.has_line(0, made) != new {
                return Err(format!("made a new store: {}", !new));
            }
            if !new {
                desk.line(0, "session: restored")?;
                asked_nothing(desk.observer)?;
            }
            desk.open_menu("menu")?;
            desk.open_row(TESTAPP)?;
            desk.testapp("before", notes, Some(""))?;
            desk.save("saved", save)?;
            desk.observer.check_latency(label)
        };
        boot(root, iso_dir, label, true, invocation, drive).map_err(|e| format!("{label}: {e}"))?;
        notes = save.notes;
        let part = FilesPart::open(&debian)?;
        has_session(&part, account_mock::credential())?;
        if list_choice(&part) != Some(Choice::Sent) {
            return Err(format!("{label}: the disk forgot that the list was sent"));
        }
        let kept = part.files()?.remove(NOTES);
        if kept.as_deref() != Some(format!("{notes}\n").as_bytes()) {
            return Err(format!("{label}: the disk has {kept:?}"));
        }
        let after = std::fs::read(&debian).map_err(|e| e.to_string())?;
        if after[..files.start] != before[..files.start]
            || after[files.end..] != before[files.end..]
        {
            return Err(format!("{label}: it wrote outside the partition"));
        }
        if small
            .iter()
            .any(|path| std::fs::read(path).ok() != Some(vec![0; 1 << 20]))
        {
            return Err(format!("{label}: it wrote on another disk"));
        }
    }
    Ok(())
}

/// Install through the screen, as a person does.
pub(super) fn install(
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
        try_it(root, iso_dir, &[other, target], false, |place, observer| {
            Console::open(place, observer)?.cannot_sign_in()
        })?;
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

/// The desktop of the user ISO. Its menu is empty: DRIVERS, the only program
/// there, is not one that a person opens.
pub(super) fn user_bench<'a>(
    port: u16,
    iso_dir: &'a Path,
    monitor_dir: &'a str,
    label: &'a str,
) -> Bench<'a> {
    Bench {
        port,
        iso_dir,
        monitor_dir,
        label,
        programs: &USER_PROGRAMS,
        tolerance: 0,
    }
}

/// The same invocation with the guest cut off from the outside (`restrict=on`):
/// the kernel for people sends its list to the real service, and a test must
/// never let it. `None` when there was no network to cut.
pub(super) fn restricted((prog, mut args, container, mock): Invocation) -> Option<Invocation> {
    const NET: &str = "user,id=net0";
    let net = args.iter_mut().find(|arg| arg.starts_with(NET))?;
    net.insert_str(NET.len(), ",restrict=on");
    Some((prog, args, container, mock))
}

/// Start the disk that the user ISO installed, twice, and open its menu.
/// This is the kernel for people, with a session already there. The first boot
/// tries to send the list by itself, reaches nobody and goes on, with nothing
/// changed on the disk. The second has a no of an older system, which asked: it
/// must not even use the network.
fn run_user(root: &Path, iso_dir: &Path, disk: &Path) -> Result<(), String> {
    let old = record::write(1_800_000_000, OLD_CREDENTIAL, None);
    FilesPart::open(disk)?.save_session(&old)?;
    let container = vm_container(root, "smoke-desktop-install");
    let port = monitor_port_n(root, 2);
    let cells_at = vga_text_address(root)?;
    for (label, sends) in [("installed-user", true), ("installed-user-again", false)] {
        if !sends {
            set_choice(&FilesPart::open(disk)?, OLD_CREDENTIAL, Choice::Declined)?;
        }
        let invocation = qemu_invocation_disk(root, iso_dir, &container, disk)
            .and_then(restricted)
            .ok_or("cannot prepare QEMU without a way out")?;
        let drive = |observer: &mut Observer, monitor_dir: &str| {
            if sends {
                let place = Place {
                    root,
                    container: &container,
                    port,
                    iso_dir,
                    monitor_dir,
                    cells_at,
                };
                Console::open(place, observer)?.list_finds_nobody()?;
            }
            let desk = tabs(user_bench(port, iso_dir, monitor_dir, label), observer)?;
            let observer = desk.observer;
            observer.wait_line("session: restored", Instant::now())?;
            if !sends {
                asked_nothing(observer)?;
                if observer.lines.iter().any(|line| line.starts_with("dhcp: ")) {
                    return Err("it used the network after a no to the list".into());
                }
            }
            from_the_disk(observer, USER_IMAGE_PROGRAMS)
        };
        boot(root, iso_dir, label, true, invocation, drive).map_err(|e| format!("{label}: {e}"))?;
        let part = FilesPart::open(disk)?;
        has_session(&part, OLD_CREDENTIAL)?;
        if list_choice(&part) != (!sends).then_some(Choice::Declined) {
            return Err(format!(
                "{label}: the disk has another answer about the list"
            ));
        }
    }
    Ok(())
}

/// The tabs opened without the account console.
fn asked_nothing(observer: &Observer) -> Result<(), String> {
    let console = |line: &String| line.contains("SETUP_CONSOLE_OK");
    if observer.lines.iter().any(console) {
        return Err("it asked again for what it already knew".into());
    }
    Ok(())
}

/// The programs are the ones on the disk: this boot has no module with them.
pub(super) fn from_the_disk(observer: &mut Observer, count: usize) -> Result<(), String> {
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
pub(super) fn listen(container: &str, port: &str) -> Result<(), String> {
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
    let cells_at = vga_text_address(root)?;
    let drive = |observer: &mut Observer, monitor_dir: &str| {
        if case.signs_in {
            let place = Place {
                root,
                container: &container,
                port,
                iso_dir,
                monitor_dir,
                cells_at,
            };
            let mut console = Console::open(place, observer)?;
            console.sign_in_and_list(GOOD)?;
        }
        let bench = Bench {
            programs: &LANE_PROGRAMS,
            ..user_bench(port, iso_dir, monitor_dir, case.label)
        };
        let mut desk: Desk<'_> = tabs(bench, observer)?;
        from_the_disk(desk.observer, LANE_IMAGE_PROGRAMS)?;
        if !case.signs_in {
            desk.observer
                .wait_line("session: restored", Instant::now())?;
            asked_nothing(desk.observer)?;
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
        desk.save("saved", case.saves)?;
        if desk.observer.lines.iter().any(|l| l.contains(TEMPORARY)) {
            return Err("TESTAPP calls a file on the disk temporary".into());
        }
        if let Some((key, done)) = case.command {
            desk.allow_documents()?;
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
        desk.testapp("after-the-network", case.saves.notes, Some(&answer))?;
        desk.key("tab")?;
        desk.next_tab();
        desk.drivers("next-tab")?;
        if case.stalls {
            let alone = stalls::slow_disk(&mut desk)?;
            // A QEMU of the host has no server that accepts.
            if let Some(container) = &server {
                stalls::silent_servers(&mut desk, alone, stalls::AFTER, || {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_boot_changes_the_file_of_testapp() {
        let end = CASES
            .iter()
            .try_fold(NOTES_LINE, |before, case| case.notes_after(before));
        assert_eq!(end, Ok(NOTES_LINE));
        assert!(CASES[1].notes_after(SHORT_LINE).is_err());
    }
}
