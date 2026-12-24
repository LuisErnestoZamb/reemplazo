//! `smoke-desktop-install`: a disk installed from the user ISO starts the
//! desktop by itself (issue #39). One install, then three boots of that disk
//! alone: with a network, with the cable out, and with no network card.
//!
//! QEMU's card does not report its cable to the driver, so "cable out" here is
//! a network where nobody answers; only the sky2 shows a missing link.
//! The install is the boot proof's, on fixture disks.

use super::video::{boot, keys, tabs};
use super::*;
use crate::disk::{verify_installed_image, write_target_image};
use crate::lane_common::monitor_port_n;
use crate::qemu::qemu_invocation_disk;

struct Case {
    label: &'static str,
    card: bool,
    cable: bool,
    /// What the kernel says when a program needs the network.
    dhcp: Option<&'static str>,
}

const CASES: [Case; 3] = [
    Case {
        label: "installed-online",
        card: true,
        cable: true,
        dhcp: Some("dhcp: lease 10.0.2.15/24"),
    },
    Case {
        label: "installed-no-cable",
        card: true,
        cable: false,
        dhcp: Some("dhcp: no answer"),
    },
    Case {
        label: "installed-no-card",
        card: false,
        cable: false,
        dhcp: None,
    },
];
const INSTALL_MARKERS: [&str; 2] = ["INST_OK", WINDOW_MARKER];

pub(crate) fn smoke_desktop_install(root: &Path) -> bool {
    if !build::iso_user(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let source = iso_dir.join("disk.img");
    let target = iso_dir.join("target.img");
    for (path, written) in [
        (&source, write_disk_image(&source)),
        (&target, write_target_image(&target)),
    ] {
        if let Err(e) = written {
            eprintln!("xtask: cannot create {}: {e}", path.display());
            return false;
        }
    }
    if !boot_assert(
        root,
        "smoke-desktop-install",
        &INSTALL_MARKERS,
        &[],
        &[],
        INSTALL_TIMEOUT,
        &[&source, &target],
        &[],
        false,
    ) || !verify_installed_image(&target)
    {
        return false;
    }
    for case in &CASES {
        if let Err(e) = run(root, &iso_dir, &target, case) {
            eprintln!("smoke-desktop-install: FAIL — {}: {e}", case.label);
            return false;
        }
        println!("smoke-desktop-install: {}: passed", case.label);
    }
    println!("smoke-desktop-install: PASS — the installed disk starts the tabs by itself");
    true
}

fn run(root: &Path, iso_dir: &Path, disk: &Path, case: &Case) -> Result<(), String> {
    let container = vm_container(root, "smoke-desktop-install");
    let invocation =
        qemu_invocation_disk(root, iso_dir, &container, disk).ok_or("cannot prepare QEMU")?;
    // The disk boots use the second monitor port.
    let port = monitor_port_n(root, 2);
    let drive = |observer: &mut Observer, monitor_dir: &str| {
        let mut hmp = tabs(port, iso_dir, monitor_dir, case.label, observer)?;
        if case.card && !case.cable {
            hmp.command("set_link net0 off")
                .map_err(|e| format!("cannot take the cable out: {e}"))?;
        }
        // The terminal, where `ping` opens a connection.
        point_at(
            &mut hmp,
            strip_target(&StripState::new(2, None), 1024, Hit::Tab(3)),
        )?;
        click(&mut hmp)?;
        keys(&mut hmp, "ping 10.0.2.2\n")?;
        if let Some(line) = case.dhcp {
            observer.wait_line(line, Instant::now() + KEY_STEP_TIMEOUT)?;
        }
        // The desktop goes on after the answer, or without one.
        keys(&mut hmp, "\t")?;
        let frame = |hmp: &mut Hmp| {
            let name = format!("{}.ppm", case.label);
            capture_window(hmp, &iso_dir.join(&name), &format!("{monitor_dir}/{name}"))
        };
        let deadline = Instant::now() + KEY_STEP_TIMEOUT;
        loop {
            let first = StripState::new(0, Some(Hit::Tab(3)));
            let result = frame(&mut hmp).and_then(|frame| assert_strip(&frame, &first));
            if result.is_ok() || Instant::now() >= deadline {
                return result;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    boot(root, iso_dir, case.label, case.card, invocation, drive).map(drop)
}
