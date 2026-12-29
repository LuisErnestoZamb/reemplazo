//! `smoke-driver-load`: drivers are loaded and unloaded beside the desktop,
//! without a restart (drivers#15).
//!
//! The kernel's side is `kernel/src/driver_host/proof.rs`: it gets five packages
//! as boot modules, and says what became of each. The machine has `edu`, a
//! device made for trying drivers. After a hundred times the driver stays, and a
//! program opens and closes while it works.
//!
//! The same kernel then proves its locks while programs compute, for issue #67
//! (`kernel/src/userland/turn/proof.rs`).

use super::drive::{Bench, Desk};
use super::video::boot;
use super::*;
use crate::driver_service::{Contents, pack};
use crate::{account_mock, driver_module};

const LANE: &str = "smoke-driver-load";
/// A hundred times the example's start and stop, and what it waits between.
const CYCLES: Duration = Duration::from_secs(180);
const LOCKS: Duration = Duration::from_secs(60);

pub(crate) fn smoke_driver_load(root: &Path) -> bool {
    crate::qemu::count_instructions();
    if !build::iso_desktop(root) || !account_mock::stage_lane_kernel(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let cfg_path = iso_dir.join("boot/grub/grub.cfg");
    let base = match std::fs::read_to_string(&cfg_path) {
        Ok(base) => base,
        Err(e) => {
            eprintln!("{LANE}: cannot read {}: {e}", cfg_path.display());
            return false;
        }
    };
    let result = stage(root, &iso_dir, &base, &cfg_path).and_then(|()| run(root, &iso_dir));
    // Leave the ordinary desktop ISO behind.
    for file in FILES {
        let _ = std::fs::remove_file(iso_dir.join("boot").join(file));
    }
    if let Err(e) = std::fs::write(&cfg_path, &base) {
        eprintln!("{LANE}: cannot restore {}: {e}", cfg_path.display());
        return false;
    }
    if !build::iso_with_ordinary_kernel(root) {
        return false;
    }
    match result {
        Ok(()) => {
            println!(
                "{LANE}: PASS — three drivers refused before they run, a failed start gives everything back, 100 times loaded and unloaded, one works beside the desktop, and who has a lock hurries while programs compute"
            );
            true
        }
        Err(e) => {
            eprintln!("{LANE}: FAIL — {e}");
            false
        }
    }
}

/// In the order that the kernel's proof expects.
const FILES: [&str; 5] = [
    "works.drv",
    "fails.drv",
    "imports.drv",
    "other-abi.drv",
    "signature.drv",
];

fn stage(root: &Path, iso_dir: &Path, base: &str, cfg_path: &Path) -> Result<(), String> {
    let fails = driver_module::build(root, true)?;
    let works = driver_module::build(root, false)?;
    let imports = driver_module::with_an_import(&works)?;
    let good = Contents {
        name: "edu",
        build: 1,
        driver_abi: 1,
        device: driver_module::DEVICE,
        channel: "experimental",
        module: &works,
        signature_is_good: true,
    };
    let packages = [
        pack(&good),
        pack(&Contents {
            module: &fails,
            ..good
        }),
        pack(&Contents {
            module: &imports,
            ..good
        }),
        pack(&Contents {
            driver_abi: 2,
            ..good
        }),
        pack(&Contents {
            signature_is_good: false,
            ..good
        }),
    ];
    let mut lines = String::new();
    for (file, package) in FILES.iter().zip(packages) {
        std::fs::write(iso_dir.join("boot").join(file), package)
            .map_err(|e| format!("cannot write {file}: {e}"))?;
        lines += &format!("    module2 /boot/{file} driver-proof\n");
    }
    if !base.contains("    boot\n") {
        return Err("grub.cfg no longer has a boot line".into());
    }
    let cfg = base.replacen("    boot\n", &format!("{lines}    boot\n"), 1);
    std::fs::write(cfg_path, cfg)
        .map_err(|e| format!("cannot write {}: {e}", cfg_path.display()))?;
    match build::repack_iso(root) {
        true => Ok(()),
        false => Err("cannot pack the ISO".into()),
    }
}

fn run(root: &Path, iso_dir: &Path) -> Result<(), String> {
    let container = vm_container(root, LANE);
    let mut invocation = qemu_invocation(root, &iso_dir.join("os.iso"), &container, &[], &[])
        .ok_or("cannot prepare QEMU")?;
    invocation.1.extend(["-device".into(), "edu".into()]);
    let port = monitor_port(root);
    let drive = |observer: &mut Observer, monitor_dir: &str| {
        let bench = Bench {
            port,
            iso_dir,
            monitor_dir,
            label: LANE,
            programs: &LANE_PROGRAMS,
            tolerance: 0,
        };
        steps(&mut Desk::start(bench, observer)?)
    };
    boot(root, iso_dir, LANE, true, invocation, drive).map(drop)
}

fn steps(desk: &mut Desk<'_>) -> Result<(), String> {
    for (said, limit) in [
        ("driver proof: refused: DriverAbi", KEY_STEP_TIMEOUT),
        ("driver proof: refused: Signature", KEY_STEP_TIMEOUT),
        ("driver proof: refused: Import", KEY_STEP_TIMEOUT),
        (
            "driver proof: refused: all its memory came back",
            KEY_STEP_TIMEOUT,
        ),
        (
            "driver proof: failed start: all its memory came back",
            KEY_STEP_TIMEOUT,
        ),
        (
            "driver proof: 100 times loaded and unloaded: all its memory came back",
            CYCLES,
        ),
        (
            "driver edu: the device works: registers, interrupt, DMA and timer",
            KEY_STEP_TIMEOUT,
        ),
        ("driver proof: loaded, and stays", KEY_STEP_TIMEOUT),
    ] {
        desk.wait_line(0, said, limit)?;
        println!("{LANE}: {said}");
    }
    let stopped = |line: &&String| line.trim_end() == "driver edu: stopped";
    let count = desk.observer.lines.iter().filter(stopped).count();
    if count != 100 {
        return Err(format!("the driver was stopped {count} times, not 100"));
    }

    // The desktop goes on beside it, and so does the driver.
    desk.home()?;
    desk.open_digit(TESTAPP)?;
    let mark = desk.mark();
    desk.line(mark, "driver edu: still working")?;
    // The kernel's proof waits for all of these to compute.
    desk.key("shift-7")?;
    desk.line(mark, "testapp: 4 programs and a thread compute")?;
    let hurried = desk.wait_line(mark, "lock proof: the holder hurried", LOCKS)?;
    println!("{LANE}: {hurried}");
    desk.key("shift-7")?;
    desk.line(mark, "testapp: stopped 5")?;
    desk.close_tab(0)?;
    let mark = desk.mark();
    desk.line(mark, "driver edu: still working")?;
    let wrong = ["driver host: lines were lost", "driver edu: the "];
    let fine = "driver edu: the device works";
    let is_wrong =
        |line: &&String| wrong.iter().any(|w| line.starts_with(w)) && !line.starts_with(fine);
    if let Some(line) = desk.observer.lines.iter().find(is_wrong) {
        return Err(format!("the driver said: {line}"));
    }
    desk.observer.check_latency(LANE)
}
