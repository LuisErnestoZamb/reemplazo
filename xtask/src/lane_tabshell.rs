//! `cargo xtask tabshell` — the Fase-1 tab-shell lane (packet §3 G1).
//!
//! Self-contained by design (the M3 split, `5c850f4`): the crate's host model
//! tests run first and fail the lane closed, then the dedicated ISO boots
//! headless and every scene is proved from a real HMP `screendump`. The pixel
//! probes and the marker strings come from `user-tabshell` itself (xtask's
//! dev-dependency), so the guest and the lane cannot drift.
//!
//! F6 pins: `TABSHELL_KEY_ROUTED` is lowercase hex (`TABSHELL_KEY_ROUTED 78`
//! for `x`); the singleton re-open has its own assertion; `OPEN_FAILED`,
//! `TAB_CAP` and `TAB_WEDGED` are **declared lane-unreachable in v1** and are
//! deliberately not asserted (the app always acks or exits nonzero, and the
//! two compiled-in roles can never fill a third slot).

use super::*;
use crate::desktop::{Hmp, capture_window};
use crate::wmtest::Ppm;
use user_tabshell as model;

/// Boot markers up to the shell's first line. `E1000_OK` is included because
/// the mode branch precedes the network chain but the device itself is still
/// probed (the standard QEMU device set).
const BOOT_MARKERS: [&str; 12] = [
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
    model::MARK_LAUNCH,
];

/// The Home scene: the content background, the bar background, the Home chip
/// active and the first launcher row selected.
const HOME_SCENE: &[(i32, i32, u32)] = &[
    (
        model::PROBE_CONTENT.0,
        model::PROBE_CONTENT.1,
        model::HOME_BG,
    ),
    (model::PROBE_BAR_BG.0, model::PROBE_BAR_BG.1, model::BAR_BG),
    (
        model::chip_probe(model::HOME_CHIP_INDEX).0,
        model::chip_probe(model::HOME_CHIP_INDEX).1,
        model::ACTIVE_TAB_BG,
    ),
    (
        model::list_row_probe(0).0,
        model::list_row_probe(0).1,
        model::SELECTION_BG,
    ),
    (
        model::list_row_probe(1).0,
        model::list_row_probe(1).1,
        model::HOME_BG,
    ),
];

/// The same scene after `Down`: the selection moved to the second row.
const HOME_SCENE_ROW2: &[(i32, i32, u32)] = &[
    (
        model::list_row_probe(0).0,
        model::list_row_probe(0).1,
        model::HOME_BG,
    ),
    (
        model::list_row_probe(1).0,
        model::list_row_probe(1).1,
        model::SELECTION_BG,
    ),
];

/// The demo tab focused: its content, the Demo chip active, Home inactive.
const APP_SCENE: &[(i32, i32, u32)] = &[
    (
        model::PROBE_CONTENT.0,
        model::PROBE_CONTENT.1,
        model::APP_BG,
    ),
    (model::PROBE_BAR_BG.0, model::PROBE_BAR_BG.1, model::BAR_BG),
    (
        model::chip_probe(model::tab_chip_index(0)).0,
        model::chip_probe(model::tab_chip_index(0)).1,
        model::ACTIVE_TAB_BG,
    ),
    (
        model::chip_probe(model::HOME_CHIP_INDEX).0,
        model::chip_probe(model::HOME_CHIP_INDEX).1,
        model::INACTIVE_TAB_BG,
    ),
];

/// The crash tab focused: its content and its own chip active, Demo inactive.
const CRASH_SCENE: &[(i32, i32, u32)] = &[
    (
        model::PROBE_CONTENT.0,
        model::PROBE_CONTENT.1,
        model::CRASH_APP_BG,
    ),
    (
        model::chip_probe(model::tab_chip_index(1)).0,
        model::chip_probe(model::tab_chip_index(1)).1,
        model::ACTIVE_TAB_BG,
    ),
    (
        model::chip_probe(model::tab_chip_index(0)).0,
        model::chip_probe(model::tab_chip_index(0)).1,
        model::INACTIVE_TAB_BG,
    ),
    (
        model::chip_probe(model::HOME_CHIP_INDEX).0,
        model::chip_probe(model::HOME_CHIP_INDEX).1,
        model::INACTIVE_TAB_BG,
    ),
];

/// F4: the negative no-reboot window must exceed the kernel's 5 s reboot
/// timer with margin. A machine that rebooted re-prints `BOOT_OK` or the idle
/// banner, and QEMU's `-no-reboot` would exit; both are caught.
const NO_REBOOT_WINDOW: Duration = Duration::from_secs(6);

const SESSION_TIMEOUT: Duration = Duration::from_secs(150);
const BOOT_TIMEOUT: Duration = Duration::from_secs(45);
const STEP_TIMEOUT: Duration = Duration::from_secs(20);

struct Observer {
    rx: mpsc::Receiver<String>,
    /// Lines received but not yet consumed by a marker wait. A wait consumes
    /// the stream **in order up to its marker** and keeps the rest: markers
    /// that arrive together must never be dropped by a drain (the crash
    /// sequence emits `USER_FAULT_OK`, `CRASH_TAB_CLOSED`, `TAB_ACTIVE` and
    /// `SHELL_ALIVE` in one burst).
    pending: std::collections::VecDeque<String>,
    lines: Vec<String>,
    fatal: bool,
}

impl Observer {
    fn new(rx: mpsc::Receiver<String>) -> Self {
        Self {
            rx,
            pending: std::collections::VecDeque::new(),
            lines: Vec::new(),
            fatal: false,
        }
    }

    /// Record one received line: print it, keep it for the failure dump and
    /// queue it for the marker waits.
    fn store(&mut self, line: String) {
        println!("tabshell| {line}");
        self.fatal |= line.contains("FATAL") || line.contains("PANIC");
        self.lines.push(line.clone());
        self.pending.push_back(line);
    }

    /// Move every currently-available line into the pending queue (used by
    /// the scene and no-reboot checks, which must observe without consuming).
    fn pump(&mut self) {
        while let Ok(line) = self.rx.try_recv() {
            self.store(line);
        }
    }

    /// Wait for `marker` (substring) in stream order. Every earlier line is
    /// consumed; later lines stay queued for the next wait. A guest halt or a
    /// timeout is a named failure, never a skipped assertion.
    fn wait(&mut self, marker: &str, deadline: Instant) -> Result<(), String> {
        loop {
            while let Some(line) = self.pending.pop_front() {
                if line.contains("FATAL") || line.contains("PANIC") {
                    return Err(format!("guest halt before {marker}: {line}"));
                }
                if line.contains(marker) {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for {marker}"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.store(line),
                Err(_) => return Err(format!("timed out waiting for {marker}")),
            }
        }
    }

    /// Drain newly-received lines into the pending queue and fail if any line
    /// (pending or new) names a reboot. Used after `TABSHELL_SHELL_ALIVE` to
    /// prove the crash did not take the machine down; nothing is consumed, so
    /// the following waits still see their markers.
    fn expect_no_reboot(&mut self, window: Duration) -> Result<(), String> {
        let deadline = Instant::now() + window;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Ok(line) = self
                .rx
                .recv_timeout(remaining.min(Duration::from_millis(250)))
            {
                self.store(line);
            }
            if let Some(line) = self.pending.iter().find(|line| {
                line.contains("USER_RETURN_OK")
                    || line.contains("rebooting")
                    || line.contains("BOOT_OK")
            }) {
                return Err(format!("the machine rebooted after the crash: {line:?}"));
            }
            if self.fatal {
                return Err("guest halt after TABSHELL_SHELL_ALIVE".into());
            }
        }
        Ok(())
    }
}

fn bounded(session: Instant, step: Duration) -> Instant {
    session.min(Instant::now() + step)
}

/// Run the crate's host model tests; a red model fails the lane closed.
fn host_model_tests(root: &Path) -> bool {
    let manifest = root.join("user/tabshell/Cargo.toml");
    match Command::new("cargo")
        .args(["test", "--manifest-path"])
        .arg(&manifest)
        .args(["--lib"])
        .current_dir(root)
        .status()
    {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("tabshell: the tab-shell host model tests failed with {status}");
            false
        }
        Err(error) => {
            eprintln!("tabshell: cannot run the host model tests: {error}");
            false
        }
    }
}

fn assert_scene(frame: &Ppm, probes: &[(i32, i32, u32)], label: &str) -> Result<(), String> {
    if frame.width < 1024 || frame.height < 768 {
        return Err(format!(
            "{label}: framebuffer {}x{} cannot hold the 1024x768 window contract",
            frame.width, frame.height
        ));
    }
    wmtest::assert_pixels(frame, probes).map_err(|error| format!("{label}: {error}"))
}

/// Capture and assert until the deadline. The guest presents before it prints
/// its marker, so the first capture normally passes; retrying keeps a
/// scheduling delay from failing an otherwise green lane.
fn expect_scene(
    hmp: &mut Hmp,
    observer: &mut Observer,
    dump_host: &Path,
    dump_monitor: &str,
    probes: &[(i32, i32, u32)],
    label: &str,
    deadline: Instant,
) -> Result<(), String> {
    let mut last;
    loop {
        observer.pump();
        if observer.fatal {
            return Err(format!("{label}: guest halt before the scene was proved"));
        }
        last = match capture_window(hmp, dump_host, dump_monitor) {
            Ok(frame) => match assert_scene(&frame, probes, label) {
                Ok(()) => {
                    println!(
                        "tabshell: {label}: pixel assertions passed at {}x{}",
                        frame.width, frame.height
                    );
                    return Ok(());
                }
                Err(error) => error,
            },
            Err(error) => error,
        };
        if Instant::now() >= deadline {
            return Err(format!("{label}: {last}"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn drive(
    root: &Path,
    iso_dir: &Path,
    dump_host: &Path,
    dump_monitor: &str,
    (prog, args, container, mut mock): Invocation,
) -> Result<(), String> {
    if let Some(name) = &container {
        rm_container(name);
    }
    let mut child = match Command::new(&prog)
        .args(&args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            if let Some(mock) = mock.as_mut() {
                let _ = mock.kill();
                let _ = mock.wait();
            }
            return Err(format!("cannot start {prog}: {error}"));
        }
    };
    let rx = spawn_line_reader(&mut child);
    let mut observer = Observer::new(rx);
    let session = Instant::now() + SESSION_TIMEOUT;

    let verdict = (|| {
        for marker in BOOT_MARKERS {
            observer.wait(marker, bounded(session, BOOT_TIMEOUT))?;
        }
        let mut hmp = Hmp::connect(root, bounded(session, STEP_TIMEOUT))
            .map_err(|error| format!("cannot connect the HMP monitor: {error}"))?;
        // The bar exists before TABSHELL_LAUNCH_OK; the self-test child faults
        // and the kernel resumes the shell, which prints the second marker.
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            &[(model::PROBE_BAR_BG.0, model::PROBE_BAR_BG.1, model::BAR_BG)],
            "bar",
            bounded(session, STEP_TIMEOUT),
        )?;
        observer.wait(model::MARK_FAULT_RESUME, bounded(session, STEP_TIMEOUT))?;
        // Increment 2: the Home tab and the launcher's keyboard selection.
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            HOME_SCENE,
            "home",
            bounded(session, STEP_TIMEOUT),
        )?;
        hmp.key("down")
            .map_err(|error| format!("send Down: {error}"))?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            HOME_SCENE_ROW2,
            "home-row-2",
            bounded(session, STEP_TIMEOUT),
        )?;
        hmp.key("up").map_err(|error| format!("send Up: {error}"))?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            HOME_SCENE,
            "home-row-1",
            bounded(session, STEP_TIMEOUT),
        )?;

        // Increment 3: open = spawn, the app's scene, key routing, singleton,
        // a second tab, and focus following Left/Right.
        hmp.key("ret")
            .map_err(|error| format!("send Enter: {error}"))?;
        observer.wait(
            &format!("{} app", model::MARK_OPEN),
            bounded(session, STEP_TIMEOUT),
        )?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            APP_SCENE,
            "app-focused",
            bounded(session, STEP_TIMEOUT),
        )?;

        // F6: the routed-key marker is pinned as lowercase hex.
        hmp.key("x").map_err(|error| format!("send x: {error}"))?;
        observer.wait("TABSHELL_KEY_ROUTED 78", bounded(session, STEP_TIMEOUT))?;

        // Esc returns Home with the selector on row 0; Enter on the already
        // open role focuses it instead of spawning a second process.
        hmp.key("esc")
            .map_err(|error| format!("send Esc: {error}"))?;
        observer.wait(model::MARK_FOCUS_HOME, bounded(session, STEP_TIMEOUT))?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            HOME_SCENE,
            "home-after-esc",
            bounded(session, STEP_TIMEOUT),
        )?;
        hmp.key("ret")
            .map_err(|error| format!("send Enter (singleton): {error}"))?;
        observer.wait(
            &format!("{} app", model::MARK_SINGLETON),
            bounded(session, STEP_TIMEOUT),
        )?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            APP_SCENE,
            "app-singleton",
            bounded(session, STEP_TIMEOUT),
        )?;

        // A second tab: Esc, Down to the crash row, Enter.
        hmp.key("esc")
            .map_err(|error| format!("send Esc: {error}"))?;
        observer.wait(model::MARK_FOCUS_HOME, bounded(session, STEP_TIMEOUT))?;
        hmp.key("down")
            .map_err(|error| format!("send Down: {error}"))?;
        hmp.key("ret")
            .map_err(|error| format!("send Enter (crash): {error}"))?;
        observer.wait(
            &format!("{} crash", model::MARK_OPEN),
            bounded(session, STEP_TIMEOUT),
        )?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            CRASH_SCENE,
            "crash-focused",
            bounded(session, STEP_TIMEOUT),
        )?;

        // Two live processes, one content window, focus follows the tab.
        hmp.key("left")
            .map_err(|error| format!("send Left: {error}"))?;
        observer.wait(
            &format!("{} app", model::MARK_TAB_ACTIVE),
            bounded(session, STEP_TIMEOUT),
        )?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            APP_SCENE,
            "app-by-left",
            bounded(session, STEP_TIMEOUT),
        )?;
        hmp.key("right")
            .map_err(|error| format!("send Right: {error}"))?;
        observer.wait(
            &format!("{} crash", model::MARK_TAB_ACTIVE),
            bounded(session, STEP_TIMEOUT),
        )?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            CRASH_SCENE,
            "crash-by-right",
            bounded(session, STEP_TIMEOUT),
        )?;

        // Increment 4: the crash closes only the crash tab; the shell lives.
        // The kernel's own `USER_FAULT_OK` is expected — only a return to PID0
        // (the reboot) is forbidden.
        hmp.key("b").map_err(|error| format!("send b: {error}"))?;
        observer.wait("USER_FAULT_OK", bounded(session, STEP_TIMEOUT))?;
        observer.wait(
            &format!("{} code=1", model::MARK_CRASH_CLOSED),
            bounded(session, STEP_TIMEOUT),
        )?;
        observer.wait(
            &format!("{} app", model::MARK_TAB_ACTIVE),
            bounded(session, STEP_TIMEOUT),
        )?;
        observer.wait(model::MARK_SHELL_ALIVE, bounded(session, STEP_TIMEOUT))?;
        // F4: the 5 s reboot timer would fire inside this window.
        observer.expect_no_reboot(NO_REBOOT_WINDOW)?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            APP_SCENE,
            "app-survives-crash",
            bounded(session, STEP_TIMEOUT),
        )?;

        // Delete closes the surviving tab (hide → kill → reap 0 → Home).
        hmp.key("delete")
            .map_err(|error| format!("send Delete: {error}"))?;
        observer.wait(model::MARK_CLOSE, bounded(session, STEP_TIMEOUT))?;
        observer.wait(model::MARK_FOCUS_HOME, bounded(session, STEP_TIMEOUT))?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            HOME_SCENE,
            "home-after-close",
            bounded(session, STEP_TIMEOUT),
        )?;
        Ok(())
    })();

    observer.pump();
    stop_vm(&mut child, container.as_deref(), &mut mock);
    let log = observer.lines.join("\n");
    let log_path = iso_dir.join("tabshell-serial.log");
    if let Err(error) = std::fs::write(&log_path, log) {
        eprintln!("tabshell: cannot save {}: {error}", log_path.display());
    }
    if verdict.is_err() {
        for line in &observer.lines {
            eprintln!("tabshell|failure| {line}");
        }
    }
    verdict
}

pub(crate) fn tabshell(root: &Path) -> bool {
    if !host_model_tests(root) {
        return false;
    }
    if !build::iso_tabshell(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let iso_path = iso_dir.join("os.iso");
    let dump_host = iso_dir.join("tabshell.ppm");
    let host_backend = host_qemu();
    let dump_monitor = if host_backend {
        let path = dump_host.display().to_string();
        if path.chars().any(char::is_whitespace) {
            eprintln!("tabshell: HMP capture path contains whitespace: {path}");
            return false;
        }
        path
    } else {
        "/iso/tabshell.ppm".to_string()
    };
    let Some(invocation) =
        qemu_invocation(root, &iso_path, &vm_container(root, "tabshell"), &[], &[])
    else {
        return false;
    };
    match drive(root, &iso_dir, &dump_host, &dump_monitor, invocation) {
        Ok(()) => {
            println!("tabshell: PASS — bar + Home rendered, the fault self-test resumed the shell");
            true
        }
        Err(error) => {
            eprintln!("tabshell: FAIL — {error}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The boot vector is pinned in order: reordering it (or dropping a
    /// marker) is a lane change, not a refactor.
    #[test]
    fn boot_marker_vector_is_pinned_in_order() {
        assert_eq!(
            BOOT_MARKERS,
            [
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
                "TABSHELL_LAUNCH_OK",
            ]
        );
    }

    /// F6: the routed-key marker is lowercase hex, two digits, one space.
    #[test]
    fn key_routed_marker_format_is_pinned_in_the_lane() {
        let mut line = model::key_routed(b'x');
        assert_eq!(line.finish(), "TABSHELL_KEY_ROUTED 78\n");
        let mut line = model::key_routed(b'N');
        assert_eq!(line.finish(), "TABSHELL_KEY_ROUTED 4e\n");
    }

    /// The lane's probes come from the shared crate and must stay the values
    /// the guest paints (bar background, Home chip, content).
    #[test]
    fn scene_probes_are_the_shared_geometry() {
        assert_eq!(model::PROBE_BAR_BG, (700, 440));
        assert_eq!(model::PROBE_CONTENT, (512, 600));
        assert_eq!(model::BAR_BG, 0x1B_24_30);
        assert_eq!(model::APP_BG, 0x20_40_20);
        assert_eq!(model::CRASH_APP_BG, 0x4A_20_20);
        // The row probes and the chip probe used by the scenes are the
        // crate's own arithmetic, pinned here so a geometry edit fails loudly.
        assert_eq!(model::list_row_probe(0), (414, 535));
        assert_eq!(model::list_row_probe(1), (414, 571));
        assert_eq!(model::chip_probe(model::HOME_CHIP_INDEX), (116, 441));
        assert_eq!(HOME_SCENE.len(), 5);
        assert_eq!(HOME_SCENE_ROW2.len(), 2);
        assert_eq!(model::chip_probe(model::tab_chip_index(0)), (244, 441));
        assert_eq!(model::chip_probe(model::tab_chip_index(1)), (372, 441));
        assert_eq!(APP_SCENE.len(), 4);
        assert_eq!(CRASH_SCENE.len(), 4);
        // The singleton line the lane waits for is the crate's own format.
        let mut line = model::role_line(model::MARK_SINGLETON, model::Role::App);
        assert_eq!(line.finish(), "TABSHELL_SINGLETON_OK app\n");
        let mut line = model::crash_closed(1);
        assert_eq!(line.finish(), "TABSHELL_CRASH_TAB_CLOSED code=1\n");
    }

    /// The crash sequence emits its markers in one burst. A wait must consume
    /// the stream up to *its* marker and keep the rest: the first version
    /// drained the channel after a match, swallowed `CRASH_TAB_CLOSED` and
    /// failed a green guest (operator run 1 of this lane).
    #[test]
    fn observer_waits_keep_a_marker_burst_in_order() {
        let (tx, rx) = mpsc::channel();
        for line in [
            "hw: tabshell mode",
            model::MARK_LAUNCH,
            "USER_FAULT_OK",
            "TABSHELL_CRASH_TAB_CLOSED code=1",
            "TABSHELL_TAB_ACTIVE app",
            model::MARK_SHELL_ALIVE,
        ] {
            tx.send(line.to_string()).unwrap();
        }
        drop(tx);
        let mut observer = Observer::new(rx);
        let deadline = Instant::now() + Duration::from_secs(1);
        observer.wait(model::MARK_LAUNCH, deadline).unwrap();
        observer.wait("USER_FAULT_OK", deadline).unwrap();
        observer
            .wait(&format!("{} code=1", model::MARK_CRASH_CLOSED), deadline)
            .unwrap();
        observer
            .wait(&format!("{} app", model::MARK_TAB_ACTIVE), deadline)
            .unwrap();
        observer.wait(model::MARK_SHELL_ALIVE, deadline).unwrap();
        assert!(!observer.fatal);
        assert!(observer.pending.is_empty());
    }

    /// The negative window rejects a reboot banner that arrives after the
    /// shell-alive marker, and passes a quiet window.
    #[test]
    fn observer_no_reboot_window_rejects_a_second_boot_ok() {
        let (tx, rx) = mpsc::channel();
        tx.send(model::MARK_SHELL_ALIVE.to_string()).unwrap();
        let mut observer = Observer::new(rx);
        observer
            .wait(
                model::MARK_SHELL_ALIVE,
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap();
        tx.send("reemplazo kernel: long mode".to_string()).unwrap();
        tx.send("BOOT_OK".to_string()).unwrap();
        let result = observer.expect_no_reboot(Duration::from_millis(500));
        assert!(result.is_err(), "a second BOOT_OK must fail the window");
        drop(tx);

        let (tx, rx) = mpsc::channel();
        tx.send(model::MARK_SHELL_ALIVE.to_string()).unwrap();
        let mut observer = Observer::new(rx);
        observer
            .wait(
                model::MARK_SHELL_ALIVE,
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap();
        assert!(observer.expect_no_reboot(Duration::from_millis(50)).is_ok());
        drop(tx);
    }

    /// F4: the no-reboot window must outlast the kernel's 5 s reboot timer.
    #[test]
    fn no_reboot_window_exceeds_the_kernel_reboot_timer() {
        assert!(
            NO_REBOOT_WINDOW > Duration::from_secs(5),
            "the 5 s reboot timer would race the negative window"
        );
    }

    /// The built ELF (when present) must satisfy the loader and the link
    /// contract the ISO stages; this is the same validator the ISO build runs.
    #[test]
    fn built_tabshell_satisfies_the_loader_contract_when_present() {
        let root = repo_root();
        let elf = root.join("user/tabshell/target/x86_64-unknown-none/release/user-tabshell");
        if elf.is_file() {
            let bytes = std::fs::read(&elf).expect("built tab-shell ELF");
            crate::desktop::validate_user_elf(&bytes).expect("tab-shell ring-3 layout");
        }
    }
}
