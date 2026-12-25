//! `cargo xtask tabshell` — the Fase-1 tab-shell lane (packet §3 G1).
//!
//! Self-contained by design (the M3 split, `5c850f4`): the crate's host model
//! tests run first and fail the lane closed, then the dedicated ISO boots
//! headless and every scene is proved from a real HMP `screendump`. The pixel
//! probes and the marker strings come from `user-tabshell` itself (xtask's
//! dev-dependency), so the guest and the lane cannot drift.
//!
//! F6 pins: `TABSHELL_KEY_ROUTED` is lowercase hex (`TABSHELL_KEY_ROUTED 78`
//! for `x`); the singleton re-open has its own assertion; `TAB_CAP` is proved
//! by opening a third of the four compiled-in roles while both app slots are
//! taken. `OPEN_FAILED` and `TAB_WEDGED` are deliberately not asserted: they
//! need a refused start or a child that stops answering, and the lane has no
//! way to cause either.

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

/// The closed crash tab's chip slot must read the bar background: a stale
/// chip is a `draw_bar` "clear before repaint" regression, and no other probe
/// covers that slot.
const CLOSED_CRASH_CHIP: (i32, i32, u32) = (
    model::chip_probe(model::tab_chip_index(1)).0,
    model::chip_probe(model::tab_chip_index(1)).1,
    model::BAR_BG,
);

/// The Home scene: the content background, the bar background, the Home chip
/// active, the first launcher row selected, and the second tab's chip slot
/// empty (every lane use of this scene has at most the demo tab open).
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
    CLOSED_CRASH_CHIP,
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

/// The demo tab alone after the crash: the crashed tab's chip slot must read
/// the bar background (a stale chip would fail), and the bar zone must still
/// be the shell's while the demo owns the content.
const APP_AFTER_CRASH_SCENE: &[(i32, i32, u32)] = &[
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
    CLOSED_CRASH_CHIP,
];

/// The crash tab focused: its content and its own chip active, Demo inactive,
/// and the bar zone still the shell's (the zone rule for *this* app).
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
    (model::PROBE_BAR_BG.0, model::PROBE_BAR_BG.1, model::BAR_BG),
];

/// §7-F4: the window must be **at least 6 s** (a 5.5 s window fails); the
/// kernel's reboot timer is 5 s. A machine that rebooted re-prints `BOOT_OK`,
/// `USER_RETURN_OK` or the idle banner, and QEMU's `-no-reboot` exits.
/// timer with margin. A machine that rebooted re-prints `BOOT_OK` or the idle
/// banner, and QEMU's `-no-reboot` would exit; both are caught.
const NO_REBOOT_WINDOW: Duration = Duration::from_secs(6);

/// F1.5: the idle bound is one tenth of a core (100‰ of one CPU). Two
/// full-speed pollers measure near 1000‰; the parked shell measures ~0.
const IDLE_CPU_PERMILLE_MAX: u32 = 100;
/// The compositor's cursor bitmap (`CURSOR_OUTLINE` / `CURSOR_FILL` are
/// 18 rows × 12 columns in `wmtest`), used to bound the pointer scene's
/// changed-pixel rectangle.
const CURSOR_W: i32 = 12;
const CURSOR_H: i32 = 18;

const SESSION_TIMEOUT: Duration = Duration::from_secs(150);
const BOOT_TIMEOUT: Duration = Duration::from_secs(45);
const STEP_TIMEOUT: Duration = Duration::from_secs(20);

/// The D-54 fixed status bar, parsed:
/// `idle: NN%  net: tx=T rx=R err=E  dhcp: <outcome>  sshd: <state>  temp: <t>C fan: <f>rpm`.
///
/// One fixed row carries all observables so the console band keeps the boot
/// markers on a photograph. The lane parses the shape and asserts the fields
/// against the state it knows happened (the lazy DHCP lease, the sshd
/// listener) instead of pinning a number that depends on QEMU's timing. The
/// thermal tokens are `None` when the row truncated before them or the kernel
/// did not append them (an older line); the shipped kernel always appends
/// them, `--` when a source did not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IdleReport {
    percent: u8,
    tx: u64,
    rx: u64,
    err: u64,
    /// `pending`, `OK` or `TIMEOUT` (the address lives in the
    /// `TABSHELL_DHCP_OK` marker, not the bar).
    dhcp: String,
    /// `up` or `down`.
    sshd: String,
    /// The temperature token, e.g. `58C`, or `--`.
    temp: Option<String>,
    /// The fan token, e.g. `1793rpm`, or `--`.
    fan: Option<String>,
}

/// Parse exactly one bar line. Anything else (a marker, a boot line) is
/// `None`; a malformed *bar* is also `None`, so the lane fails by timeout
/// rather than accepting a half-written line.
fn parse_idle_report(line: &str) -> Option<IdleReport> {
    let rest = line.trim_end().strip_prefix("idle: ")?;
    let (percent, rest) = rest.split_once("%  net: tx=")?;
    let (tx, rest) = rest.split_once(" rx=")?;
    let (rx, rest) = rest.split_once(" err=")?;
    let (err, rest) = rest.split_once("  dhcp: ")?;
    let (dhcp, rest) = rest.split_once("  sshd: ")?;
    let (sshd, temp, fan) = match rest.split_once("  temp: ") {
        Some((sshd, rest)) => match rest.split_once(" fan: ") {
            Some((temp, fan)) => (sshd, Some(temp.to_string()), Some(fan.to_string())),
            None => (sshd, Some(rest.to_string()), None),
        },
        None => (rest, None, None),
    };
    Some(IdleReport {
        percent: percent.parse().ok()?,
        tx: tx.parse().ok()?,
        rx: rx.parse().ok()?,
        err: err.parse().ok()?,
        dhcp: dhcp.to_string(),
        sshd: sshd.to_string(),
        temp,
        fan,
    })
}

/// Packet 46: the one-shot PPM port published beside the sshd.
const SHOT_PORT: u16 = 2226;
/// The ssh/screenshot/fetch phase budget (the sshd session itself is a
/// blocking session in the guest; a cold connect retries inside this).
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(60);
/// The PPM fetch's hard budget: the reader runs under the container's
/// `timeout` (and with a socket read timeout on the host backend), so a
/// stalled stream fails the lane loudly instead of hanging it.
const FETCH_TIMEOUT_SECS: u64 = 90;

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

    /// Wait for whichever of `markers` appears **first** in stream order and
    /// return its index. Lines before it are consumed; later lines (including
    /// the other markers) stay queued, so the caller can wait for the one it
    /// did not get. This is what makes two independent markers whose order the
    /// emulator decides (a boot-time timer marker vs the shell's own markers)
    /// both assertable without a race.
    fn wait_any(&mut self, markers: &[&str], deadline: Instant) -> Result<usize, String> {
        loop {
            while let Some(line) = self.pending.pop_front() {
                if line.contains("FATAL") || line.contains("PANIC") {
                    return Err(format!("guest halt before {markers:?}: {line}"));
                }
                if let Some(index) = markers.iter().position(|marker| line.contains(marker)) {
                    return Ok(index);
                }
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for any of {markers:?}"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.store(line),
                Err(_) => return Err(format!("timed out waiting for any of {markers:?}")),
            }
        }
    }

    /// Wait until **every** marker in `markers` has been seen, in whatever
    /// order the guest emits them. Each pass consumes up to the next unseen
    /// marker, so no marker is dropped by a wait that passed it (D-54: the
    /// lease, the shell's resume and the boot-time timer marker race).
    fn wait_all(&mut self, markers: &[&str], deadline: Instant) -> Result<(), String> {
        let mut seen = vec![false; markers.len()];
        let mut remaining = markers.len();
        while remaining > 0 {
            let mut wanted = Vec::new();
            let mut original = Vec::new();
            for (index, marker) in markers.iter().enumerate() {
                if !seen[index] {
                    wanted.push(*marker);
                    original.push(index);
                }
            }
            let found = self.wait_any(&wanted, deadline)?;
            seen[original[found]] = true;
            remaining -= 1;
        }
        Ok(())
    }

    /// Wait for the D-53 periodic report (`idle: …% net: …`) in stream order.
    /// Lines before it are consumed; later lines stay queued.
    fn wait_idle_report(&mut self, deadline: Instant) -> Result<IdleReport, String> {
        loop {
            while let Some(line) = self.pending.pop_front() {
                if line.contains("FATAL") || line.contains("PANIC") {
                    return Err(format!("guest halt before the idle report: {line}"));
                }
                if let Some(report) = parse_idle_report(&line) {
                    return Ok(report);
                }
                if line.starts_with("idle: ") {
                    return Err(format!("malformed idle report line: {line:?}"));
                }
            }
            if Instant::now() >= deadline {
                return Err("timed out waiting for the periodic idle report".into());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.store(line),
                Err(_) => return Err("timed out waiting for the periodic idle report".into()),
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
    let uroot = match crate::lane_common::userland_root(root) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("tabshell: {e}");
            return false;
        }
    };
    let manifest = uroot.join("user/tabshell/Cargo.toml");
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

/// Is `(x, y)` inside a cursor rectangle whose top-left is `origin`?
fn in_cursor(x: i32, y: i32, origin: (i32, i32)) -> bool {
    x >= origin.0 && x < origin.0 + CURSOR_W && y >= origin.1 && y < origin.1 + CURSOR_H
}

/// Assert the cursor moved by `(dx, dy)` from its initial centre: some pixel
/// inside the new cursor rect changed, and no pixel outside the old∪new
/// rects did. Pure over two frames, so the retry loop stays in `drive`.
fn assert_cursor_moved(
    pre: &Ppm,
    post: &Ppm,
    old: (i32, i32),
    delta: (i32, i32),
) -> Result<(), String> {
    if pre.width != post.width || pre.height != post.height {
        return Err("pointer: frame size changed between captures".into());
    }
    if pre.width == 0 || pre.height == 0 {
        return Err("pointer: empty capture".into());
    }
    let new = (old.0 + delta.0, old.1 + delta.1);
    let mut moved = false;
    let mut outside = 0usize;
    let mut bbox: Option<(i32, i32, i32, i32)> = None;
    // The mirrored kernel console occupies the band above the bar
    // (`model::BAR_Y` rows). Any serial line (a marker, a diagnostic)
    // changes it between captures, so it is not part of the cursor
    // invariant; the pointer scene keeps the cursor below the band.
    let scan_top = model::BAR_Y.max(0);
    for y in scan_top..pre.height as i32 {
        for x in 0..pre.width as i32 {
            if pre.pixel(x, y) == post.pixel(x, y) {
                continue;
            }
            bbox = Some(match bbox {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
            if in_cursor(x, y, new) {
                moved = true;
            } else if !in_cursor(x, y, old) {
                outside += 1;
            }
        }
    }
    if !moved {
        return Err(format!(
            "pointer: no pixel changed inside the expected cursor rect at {new:?} (changed bbox {bbox:?})"
        ));
    }
    if outside != 0 {
        return Err(format!(
            "pointer: {outside} pixels changed outside the old∪new cursor rects"
        ));
    }
    Ok(())
}

/// Capture until the cursor assertion holds, bounded by `deadline`.
fn expect_cursor_moved(
    hmp: &mut Hmp,
    dump_host: &Path,
    dump_monitor: &str,
    pre: &Ppm,
    old: (i32, i32),
    delta: (i32, i32),
    deadline: Instant,
) -> Result<(), String> {
    let mut last;
    loop {
        last = match capture_window(hmp, dump_host, dump_monitor) {
            Ok(post) => match assert_cursor_moved(pre, &post, old, delta) {
                Ok(()) => {
                    println!(
                        "tabshell: pointer: cursor moved by ({}, {})",
                        delta.0, delta.1
                    );
                    return Ok(());
                }
                Err(error) => error,
            },
            Err(error) => error,
        };
        if Instant::now() >= deadline {
            return Err(last);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// D-54, the trail: a **closed** pointer loop must leave the frame
/// pixel-identical below the console band.
///
/// The loop uses small steps (each `< 12` px across and `< 18` px down), so
/// consecutive 12×18 pointer rectangles overlap and the damage tracker merges
/// the erased and the new rect on every report — the exact shape of the
/// trackpad's ~200 Hz stream. The loop ends with its upward segment: an
/// upward merge that loses the old rect's bottom rows (the D-54 defect in
/// `DamageRect::merge`) then leaves those rows unpainted and the comparison
/// below catches them. A downward-first order would repaint them on the way
/// back and hide the regression.
fn assert_no_trail(pre: &Ppm, post: &Ppm) -> Result<(), String> {
    if pre.width != post.width || pre.height != post.height {
        return Err("trail: frame size changed between captures".into());
    }
    let scan_top = model::BAR_Y.max(0);
    let mut differing = 0usize;
    let mut first: Option<(i32, i32)> = None;
    for y in scan_top..pre.height as i32 {
        for x in 0..pre.width as i32 {
            if pre.pixel(x, y) != post.pixel(x, y) {
                differing += 1;
                if first.is_none() {
                    first = Some((x, y));
                }
            }
        }
    }
    if differing != 0 {
        let (x, y) = first.unwrap_or((0, 0));
        return Err(format!(
            "trail: {differing} pixels differ after a closed pointer loop (first at {x},{y})"
        ));
    }
    Ok(())
}

/// Capture until the closed loop's frame matches the pre-loop frame, bounded
/// by `deadline`.
fn expect_no_trail(
    hmp: &mut Hmp,
    dump_host: &Path,
    dump_monitor: &str,
    pre: &Ppm,
    deadline: Instant,
) -> Result<(), String> {
    let mut last;
    loop {
        last = match capture_window(hmp, dump_host, dump_monitor) {
            Ok(post) => match assert_no_trail(pre, &post) {
                Ok(()) => {
                    println!("tabshell: pointer: closed loop left no trail");
                    return Ok(());
                }
                Err(error) => error,
            },
            Err(error) => error,
        };
        if Instant::now() >= deadline {
            return Err(last);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Parse a `docker stats`/`ps` percentage (`"3.25%"` or `"3.2"`) into a
/// number. Pure, so the sampler's arithmetic is host-tested.
fn parse_percent(text: &str) -> Result<f64, String> {
    let trimmed = text.trim().trim_end_matches('%').trim();
    trimmed
        .parse::<f64>()
        .map_err(|error| format!("cannot parse CPU percentage {text:?}: {error}"))
}

/// Median of the samples, in permille of one core, rounded.
fn median_permille(samples: &mut [f64]) -> u32 {
    if samples.is_empty() {
        return 0;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = samples[samples.len() / 2];
    (median * 10.0).round().max(0.0) as u32
}

/// Sample the live QEMU VM's CPU usage for ~10 s and return the median in
/// permille of one core. The container backend measures the whole container
/// (`docker stats` = current usage, not a lifetime average); the host
/// backend falls back to `ps` (a lifetime average on macOS, which still
/// separates idle from a busy loop by a wide margin).
fn sample_idle_cpu(container: Option<&str>, child: &Child) -> Result<u32, String> {
    let mut samples = Vec::with_capacity(10);
    for _ in 0..10 {
        let mut command = match container {
            Some(name) => {
                let mut command = Command::new("docker");
                command.args(["stats", "--no-stream", "--format", "{{.CPUPerc}}", name]);
                command
            }
            None => {
                let mut command = Command::new("ps");
                command.args(["-o", "%cpu=", "-p", &child.id().to_string()]);
                command
            }
        };
        let output = command
            .output()
            .map_err(|error| format!("pointer: cannot sample idle CPU: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "pointer: idle CPU sample failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text
            .lines()
            .find(|line| !line.trim().is_empty())
            .ok_or("pointer: idle CPU sample was empty")?;
        samples.push(parse_percent(line)?);
        std::thread::sleep(Duration::from_millis(900));
    }
    Ok(median_permille(&mut samples))
}

/// Run one command in the guest through the container's real OpenSSH client
/// (the `smoke-ssh` interop flags), or the host's `ssh` on the host backend.
fn run_guest_ssh(
    container: Option<&str>,
    key: &str,
    command: &str,
) -> Result<std::process::Output, String> {
    let mut cmd = match container {
        Some(name) => {
            let mut cmd = Command::new("docker");
            cmd.args(["exec", "-e", "LANG=en_US.UTF-8", name, "ssh"]);
            cmd
        }
        None => Command::new("ssh"),
    };
    cmd.args([
        "-i",
        key,
        "-p",
        "2222",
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
        command,
    ]);
    cmd.output()
        .map_err(|error| format!("cannot run the guest ssh: {error}"))
}

/// Issue #65: a remote `ping` that nobody answers waits ten seconds, and the
/// person at the machine opens, uses and closes a tab meanwhile.
fn ping_while_a_tab_opens(
    iso_dir: &Path,
    container: Option<&str>,
    hmp: &mut Hmp,
    observer: &mut Observer,
    session: Instant,
) -> Result<(), String> {
    let key = interop_key(iso_dir, container);
    let name = container.map(str::to_string);
    let ping = std::thread::spawn(move || run_guest_ssh(name.as_deref(), &key, "ping 10.0.2.77"));
    observer.wait(
        "ping: ICMP echo -> 10.0.2.77",
        bounded(session, STEP_TIMEOUT),
    )?;
    let begun = Instant::now();
    for (key, marker) in [
        ("ret", format!("{} app", model::MARK_OPEN)),
        ("z", "TABSHELL_KEY_ROUTED 7a".to_string()),
        ("delete", model::MARK_CLOSE.to_string()),
    ] {
        hmp.key(key)
            .map_err(|error| format!("send {key} during the ping: {error}"))?;
        observer.wait(&marker, bounded(session, STEP_TIMEOUT))?;
    }
    if ping.is_finished() {
        return Err(format!(
            "the remote ping stopped the tabs: they answered after {:?}",
            begun.elapsed()
        ));
    }
    println!(
        "tabshell: a tab opened, took a key and closed in {:?} during a remote ping",
        begun.elapsed()
    );
    let out = ping
        .join()
        .map_err(|_| "the remote ping's thread panicked".to_string())??;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() || !text.contains("ping: no reply (timeout)") {
        return Err(format!("the remote ping said {text:?}"));
    }
    // What the others printed meanwhile is not the command's output.
    if text.contains("TABSHELL_") {
        return Err(format!(
            "the remote ping answered somebody else's lines: {text:?}"
        ));
    }
    Ok(())
}

fn interop_key(iso_dir: &Path, container: Option<&str>) -> String {
    match container {
        Some(_) => "/iso/interop_key".into(),
        None => iso_dir.join(INTEROP_KEY_FILE).display().to_string(),
    }
}

/// Packet 46 increment 5 / §3: the real screenshot scene. An authenticated
/// `ssh … screenshot` ARMS the one-shot port for this peer; the PPM is then
/// fetched off the raw port (never an HMP `screendump`), and its header,
/// exact length (`header + w*h*3`) and the lane's own Home-scene probes are
/// asserted against the streamed bytes.
fn screenshot_scene(iso_dir: &Path, container: Option<&str>) -> Result<(), String> {
    let key = interop_key(iso_dir, container);
    let deadline = Instant::now() + SCREENSHOT_TIMEOUT;
    loop {
        let out = run_guest_ssh(container, &key, "screenshot")?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        for line in text.lines() {
            println!("tabshell|screenshot| {line}");
        }
        if out.status.success() && text.contains("screenshot: armed") {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the screenshot exec never armed :{SHOT_PORT} within {SCREENSHOT_TIMEOUT:?}"
            ));
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    let path = iso_dir.join("tabshell-shot.ppm");
    let _ = std::fs::remove_file(&path);
    match container {
        Some(name) => {
            let script =
                format!("exec 3<>/dev/tcp/127.0.0.1/{SHOT_PORT}; cat <&3 > /iso/tabshell-shot.ppm");
            let out = Command::new("docker")
                .args([
                    "exec",
                    name,
                    "timeout",
                    &FETCH_TIMEOUT_SECS.to_string(),
                    "bash",
                    "-c",
                    &script,
                ])
                .output()
                .map_err(|error| format!("cannot run the PPM fetch: {error}"))?;
            if !out.status.success() {
                return Err(format!(
                    "the PPM fetch failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        None => {
            let mut stream = TcpStream::connect(("127.0.0.1", SHOT_PORT))
                .map_err(|error| format!("cannot connect :{SHOT_PORT}: {error}"))?;
            stream
                .set_read_timeout(Some(Duration::from_secs(FETCH_TIMEOUT_SECS)))
                .map_err(|error| format!("cannot bound the PPM read: {error}"))?;
            let mut bytes = Vec::new();
            stream
                .read_to_end(&mut bytes)
                .map_err(|error| format!("cannot read the PPM: {error}"))?;
            std::fs::write(&path, &bytes)
                .map_err(|error| format!("cannot save {}: {error}", path.display()))?;
        }
    }
    let bytes =
        std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let frame =
        Ppm::parse(&bytes).map_err(|error| format!("the fetched dump is not a P6 PPM: {error}"))?;
    let header = format!("P6\n{} {}\n255\n", frame.width, frame.height);
    if !bytes.starts_with(header.as_bytes()) {
        return Err("the fetched dump's header is not `P6\\n<w> <h>\\n255\\n`".into());
    }
    let expected = header.len() + frame.width * frame.height * 3;
    if bytes.len() != expected {
        return Err(format!(
            "PPM length {} != header + w*h*3 ({expected})",
            bytes.len()
        ));
    }
    // The lane's own Home scene must hold in the **streamed** image: the
    // content background and the tab bar, not an HMP screendump.
    let probes = [
        (
            model::PROBE_CONTENT.0,
            model::PROBE_CONTENT.1,
            model::HOME_BG,
        ),
        (model::PROBE_BAR_BG.0, model::PROBE_BAR_BG.1, model::BAR_BG),
    ];
    wmtest::assert_pixels(&frame, &probes).map_err(|error| format!("screenshot: {error}"))?;
    println!(
        "tabshell: screenshot: {}x{} P6, {} bytes, Home probes exact",
        frame.width,
        frame.height,
        bytes.len()
    );
    Ok(())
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
        // Packet 46: combined mode's first real service step — the lazy DHCP
        // proof prints its marker once (and never `DHCP_OK`).
        //
        // Stream order matters: the observer scans its pending queue from the
        // front, and the lease is produced by the shell's own first
        // `sys_yield`s, i.e. **after** the shell's boot markers. The
        // self-test's resume marker is printed by `run()` before the loop, so
        // it is asserted first; waiting for it after the lease would have
        // dropped it while scanning to `TABSHELL_DHCP_OK` (the packet's
        // original order predated the module actually being in the ISO).
        // D-54: the timer-path pump. IRQ0 carries the bounded network slice, so
        // the parked shell keeps pumping at the tick rate; the kernel prints
        // this marker once the IRQ0 path has taken its 200th step (~2 s). The
        // shell's resume marker, the lease and the timer marker race each other
        // (the lease is emitted by whichever pump path gets the OFFER first), so
        // all three are asserted order-independently.
        let timer_pump = "TABSHELL_TIMER_PUMP_OK";
        observer.wait_all(
            &[
                model::MARK_FAULT_RESUME,
                // The lease's address is asserted here: the bar keeps only
                // `dhcp: OK` (the row is 80 cells and the thermal fields
                // need the space), so the marker is the address's proof.
                "TABSHELL_DHCP_OK 10.0.2.15",
                timer_pump,
            ],
            bounded(session, STEP_TIMEOUT),
        )?;
        // D-53: the periodic boot-ring report. The lazy DHCP lease has just
        // been proven, so the wire carried frames both ways: `tx` and `rx` must
        // be non-zero (zero would mean the counters never ran or the OFFER/ACK
        // path broke), and `err` must be zero (QEMU's e1000 never fails a
        // transmit; a failure here is a driver regression, not a flaky run).
        // The first report of the boot may predate the lease, so a report is
        // only accepted once it carries real traffic — bounded by one deadline.
        // The percentage's exact value depends on QEMU's scheduling, so only
        // its range is pinned; the quantitative idle gate is the existing
        // `TABSHELL_IDLE_CPU_PM` sample below.
        let report_deadline = bounded(session, STEP_TIMEOUT);
        let mut first_report = observer.wait_idle_report(report_deadline)?;
        while first_report.tx == 0
            || first_report.rx == 0
            || first_report.dhcp != "OK"
            || first_report.sshd != "up"
            || first_report.temp.is_none()
            || first_report.fan.is_none()
        {
            if Instant::now() >= report_deadline {
                return Err(format!(
                    "no bar report carrying traffic + the lease + sshd up + the thermal fields: {first_report:?}"
                ));
            }
            first_report = observer.wait_idle_report(report_deadline)?;
        }
        if first_report.percent > 100 {
            return Err(format!(
                "idle report percentage out of range: {}",
                first_report.percent
            ));
        }
        if first_report.err != 0 {
            return Err(format!(
                "idle report counts {} failed transmits on an e1000 that cannot fail",
                first_report.err
            ));
        }
        println!(
            "TABSHELL_IDLE_REPORT idle={}% tx={} rx={} err={} dhcp={} sshd={} temp={} fan={}",
            first_report.percent,
            first_report.tx,
            first_report.rx,
            first_report.err,
            first_report.dhcp,
            first_report.sshd,
            first_report.temp.as_deref().unwrap_or("-"),
            first_report.fan.as_deref().unwrap_or("-")
        );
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

        // Both app slots are taken, so a third role is refused before any
        // spawn. Esc puts the selector on row 0 and Up wraps to the last row
        // (Agent, not open). Left from Home wraps to the last tab, the crash
        // tab, which must still be there.
        hmp.key("esc")
            .map_err(|error| format!("send Esc (tab cap): {error}"))?;
        observer.wait(model::MARK_FOCUS_HOME, bounded(session, STEP_TIMEOUT))?;
        hmp.key("up")
            .map_err(|error| format!("send Up (tab cap): {error}"))?;
        hmp.key("ret")
            .map_err(|error| format!("send Enter (tab cap): {error}"))?;
        observer.wait(model::MARK_TAB_CAP, bounded(session, STEP_TIMEOUT))?;
        hmp.key("left")
            .map_err(|error| format!("send Left (tab cap): {error}"))?;
        observer.wait(
            &format!("{} crash", model::MARK_TAB_ACTIVE),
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
            APP_AFTER_CRASH_SCENE,
            "app-survives-crash",
            bounded(session, STEP_TIMEOUT),
        )?;

        // Post-crash re-open (issue #12 / lane gap): prove the crashed role's
        // PCB/surface/IPC slot was reclaimed by reopening it.
        hmp.key("esc")
            .map_err(|error| format!("send Esc (post-crash reopen): {error}"))?;
        observer.wait(model::MARK_FOCUS_HOME, bounded(session, STEP_TIMEOUT))?;
        hmp.key("down")
            .map_err(|error| format!("send Down (post-crash reopen): {error}"))?;
        hmp.key("ret")
            .map_err(|error| format!("send Enter (post-crash reopen): {error}"))?;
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
            "crash-reopened-after-crash",
            bounded(session, STEP_TIMEOUT),
        )?;
        hmp.key("delete")
            .map_err(|error| format!("send Delete (post-crash reopen): {error}"))?;
        observer.wait(model::MARK_CLOSE, bounded(session, STEP_TIMEOUT))?;
        // `Tabs::close` hands focus to the closed slot's neighbour, so the
        // surviving demo tab becomes the focused content — not Home. (Home is
        // the empty-list case; the final close below proves that one.)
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
            "app-restored-after-reopen",
            bounded(session, STEP_TIMEOUT),
        )?;

        // F1.5 increment 4: the pointer scene. Capture the cursor at its
        // initial centre, send one HMP relative move, and require the cursor
        // at centre + delta with **every** changed pixel inside the old∪new
        // 12×18 cursor rectangles (nothing else may move). HMP `mouse_move`
        // reaches whichever pointer QEMU routes (PS/2 AUX or the USB HID
        // mouse the lane attaches); both feed the same compositor cursor.
        // Warm-up: clamp the cursor to the top-left corner. The first mouse
        // record also prints `TABSHELL_MOUSE_OK 1`, and the present it
        // triggers performs a **full** flush (the cursor dirties an empty
        // damage tracker), which normalises any rows a previous partial
        // flush left stale. Capturing the baseline after that flush is what
        // makes "only the cursor rects change" a true invariant.
        // A +200 down warm-up is one PS/2 packet (the 9-bit delta range is
        // −256..255), moves the cursor **below the mirrored console band**
        // into static content, and its present flushes the scene once.
        hmp.command("mouse_move 0 200")
            .map_err(|error| format!("pointer: warm-up move: {error}"))?;
        observer.wait(model::MARK_MOUSE_OK, bounded(session, STEP_TIMEOUT))?;
        std::thread::sleep(Duration::from_millis(400));
        let pre = capture_window(&mut hmp, dump_host, dump_monitor)
            .map_err(|error| format!("pointer: pre-move capture: {error}"))?;
        let old = ((pre.width / 2) as i32, (pre.height / 2) as i32 + 200);
        hmp.command("mouse_move 40 20")
            .map_err(|error| format!("pointer: mouse_move: {error}"))?;
        expect_cursor_moved(
            &mut hmp,
            dump_host,
            dump_monitor,
            &pre,
            old,
            (40, 20),
            bounded(session, STEP_TIMEOUT),
        )?;

        // D-54, the trail: twelve small steps — overlapping pointer rects, so
        // the damage tracker merges on every report — walk a closed loop and
        // must leave the frame pixel-identical below the band. The upward
        // segment is **last**: a merge that loses the erased rect's bottom
        // rows (the D-54 defect) then stays visible in the comparison instead
        // of being repainted by the next downward stroke.
        let before_loop = capture_window(&mut hmp, dump_host, dump_monitor)
            .map_err(|error| format!("trail: pre-loop capture: {error}"))?;
        for (dx, dy) in [
            (4, 0),
            (4, 0),
            (4, 0),
            (0, 4),
            (0, 4),
            (0, 4),
            (-4, 0),
            (-4, 0),
            (-4, 0),
            (0, -4),
            (0, -4),
            (0, -4),
        ] {
            hmp.command(&format!("mouse_move {dx} {dy}"))
                .map_err(|error| format!("trail: mouse_move {dx} {dy}: {error}"))?;
        }
        expect_no_trail(
            &mut hmp,
            dump_host,
            dump_monitor,
            &before_loop,
            bounded(session, STEP_TIMEOUT),
        )?;

        // F1.5 increment 4: the idle sample. The Demo tab is open (the
        // measured two-poller case); sample the QEMU process CPU for ~10 s
        // and require the median to stay under one tenth of a core.
        let permille = sample_idle_cpu(container.as_deref(), &child)?;
        println!("TABSHELL_IDLE_CPU_PM {permille}");
        if permille > IDLE_CPU_PERMILLE_MAX {
            return Err(format!(
                "idle CPU {permille}‰ exceeds the {IDLE_CPU_PERMILLE_MAX}‰ bound (two live pollers?)"
            ));
        }

        // D-53: a **second** periodic report proves the line is on a cadence
        // and that the frame counters are cumulative (they only grow). This
        // runs after the 10 s CPU sample, so at least one more window elapsed.
        let later_report = observer.wait_idle_report(bounded(session, STEP_TIMEOUT))?;
        if later_report.tx < first_report.tx || later_report.rx < first_report.rx {
            return Err(format!(
                "the frame counters went backwards: {first_report:?} -> {later_report:?}"
            ));
        }
        println!(
            "TABSHELL_IDLE_REPORT_2 idle={}% tx={} rx={} err={} dhcp={} sshd={}",
            later_report.percent,
            later_report.tx,
            later_report.rx,
            later_report.err,
            later_report.dhcp,
            later_report.sshd
        );

        // §8-#10(c), F2: re-open the crash tab — a **fresh spawn after the
        // crash**, with the shell's two surfaces and the demo's one already
        // live. It exercises three reclamation invariants at once:
        //   * the crashed tab's surface is pruned by `prune_dead`. Since the
        //     registry holds ten surfaces (issue #42) a missed prune no longer
        //     fails this create; `the_kernel_holds_no_program_and_frees_a_
        //     finished_one` pins the prune at reap instead;
        //   * the crashed PCB slot is recycled with a new generation, so the
        //     masked IPC handle is exercised again on a second recycled slot;
        //   * the PCB slot itself is reused by the new spawn.
        hmp.key("esc")
            .map_err(|error| format!("send Esc: {error}"))?;
        observer.wait(model::MARK_FOCUS_HOME, bounded(session, STEP_TIMEOUT))?;
        hmp.key("down")
            .map_err(|error| format!("send Down (crash row): {error}"))?;
        hmp.key("ret")
            .map_err(|error| format!("send Enter (re-open crash): {error}"))?;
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
            "crash-reopened",
            bounded(session, STEP_TIMEOUT),
        )?;
        // The re-opened tab lives on the crashed slot's next generation: a key
        // round-trip proves the recycled-slot IPC handle again.
        hmp.key("y").map_err(|error| format!("send y: {error}"))?;
        observer.wait("TABSHELL_KEY_ROUTED 79", bounded(session, STEP_TIMEOUT))?;

        // Close the re-opened crash tab: the demo becomes the neighbour again.
        hmp.key("delete")
            .map_err(|error| format!("send Delete (re-opened crash): {error}"))?;
        observer.wait(model::MARK_CLOSE, bounded(session, STEP_TIMEOUT))?;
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
            "app-after-reopen-close",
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

        // Post-marker negative drain (issue #12 lane gap): after the final
        // marker the guest must not report FATAL/PANIC or reboot.
        observer.expect_no_reboot(Duration::from_millis(500))?;
        observer.pump();
        if observer.fatal {
            return Err("guest reported FATAL/PANIC after final marker".into());
        }

        ping_while_a_tab_opens(
            iso_dir,
            container.as_deref(),
            &mut hmp,
            &mut observer,
            session,
        )?;
        expect_scene(
            &mut hmp,
            &mut observer,
            dump_host,
            dump_monitor,
            HOME_SCENE,
            "home-after-ping",
            bounded(session, STEP_TIMEOUT),
        )?;

        // Packet 46 increment 5: the screenshot over the real port. The
        // Home scene is on screen, the authenticated exec arms :2226, and
        // the PPM is asserted from the socket read.
        screenshot_scene(iso_dir, container.as_deref())?;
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
    let Some((prog, args, container, mock)) = crate::qemu::qemu_invocation_fw(
        root,
        &iso_path,
        &vm_container(root, "tabshell"),
        &[],
        &[],
        // Combined mode (packet 46): guest sshd and the one-shot screenshot
        // port are published on the container loopback, where the lane's
        // real OpenSSH client (docker exec) and the PPM fetch reach them via
        // slirp's guest address 10.0.2.15.
        &[("0.0.0.0", 2222, 2222), ("0.0.0.0", SHOT_PORT, SHOT_PORT)],
    ) else {
        return false;
    };
    // F1.5b note: `-device usb-mouse` is deliberately NOT added here. QEMU's
    // UHCI puts it behind an emulated hub (Port 2.1) when the boot keyboard
    // already occupies root Port 1, and the kernel's pointer driver has no
    // hub-enumeration support. The lane therefore proves the **AUX/PS-2**
    // pointer path into the compositor (the external-mouse path), and the
    // USB HID pointer driver is validated on the operator's real hardware —
    // where the trackpad is a direct HID device, no hub (D-49 §3).
    match drive(
        root,
        &iso_dir,
        &dump_host,
        &dump_monitor,
        (prog, args, container, mock),
    ) {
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

    /// D-54 replaced the order-sensitive resume→lease pair with one
    /// order-independent `wait_all` (the lease is now emitted by whichever pump
    /// path sees the OFFER first, and the timer marker races both). `Observer`
    /// scans its pending queue from the front and drops what it passes, so the
    /// pairing used to be a real hazard (packet 46's original order dropped the
    /// resume line while scanning to the lease). This pin keeps the rule the
    /// old test protected — no marker may be swallowed — by requiring the
    /// three-way wait and no leftover order-sensitive pair.
    #[test]
    fn the_boot_markers_are_waited_order_independently() {
        let source = include_str!("lane_tabshell.rs");
        let all = source
            .find("observer.wait_all(")
            .expect("the order-independent marker wait");
        let window = &source[all..];
        for marker in [
            "model::MARK_FAULT_RESUME",
            // The lease marker carries the address now: the bar's 80-column
            // row keeps only `dhcp: OK`, so the lease's address is asserted
            // on the marker itself.
            "\"TABSHELL_DHCP_OK 10.0.2.15\"",
            "timer_pump",
        ] {
            assert!(
                window[..window.find(")?;").unwrap_or(window.len())].contains(marker),
                "the combined wait must include {marker}"
            );
        }
        assert!(
            !source
                .contains("observer.wait(\"TABSHELL_DHCP_OK\", bounded(session, STEP_TIMEOUT))?;"),
            "the order-sensitive lease wait would drop the timer marker"
        );
    }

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
        assert_eq!(model::PROBE_CONTENT, (512, 684));
        assert_eq!(model::BAR_BG, 0x1B_24_30);
        assert_eq!(model::APP_BG, 0x20_40_20);
        assert_eq!(model::CRASH_APP_BG, 0x4A_20_20);
        assert_eq!(model::EDITOR_BG, 0x20_30_4A);
        assert_eq!(model::AGENT_BG, 0x3A_2A_10);
        // The row probes and the chip probe used by the scenes are the
        // crate's own arithmetic, pinned here so a geometry edit fails loudly.
        assert_eq!(model::list_row_probe(0), (414, 535));
        assert_eq!(model::list_row_probe(1), (414, 571));
        assert_eq!(model::chip_probe(model::HOME_CHIP_INDEX), (116, 441));
        assert_eq!(HOME_SCENE.len(), 6);
        assert_eq!(HOME_SCENE_ROW2.len(), 2);
        assert_eq!(model::chip_probe(model::tab_chip_index(0)), (244, 441));
        assert_eq!(model::chip_probe(model::tab_chip_index(1)), (372, 441));
        assert_eq!(APP_SCENE.len(), 4);
        // F4: the crash scene probes the bar zone while the crash app owns the
        // content, and the closed crash chip slot is asserted in the
        // post-crash/post-close scenes.
        assert_eq!(CRASH_SCENE.len(), 5);
        assert!(CRASH_SCENE.contains(&(
            model::PROBE_BAR_BG.0,
            model::PROBE_BAR_BG.1,
            model::BAR_BG
        )));
        assert_eq!(CLOSED_CRASH_CHIP, (372, 441, model::BAR_BG));
        assert!(APP_AFTER_CRASH_SCENE.contains(&CLOSED_CRASH_CHIP));
        assert!(HOME_SCENE.contains(&CLOSED_CRASH_CHIP));
        assert_eq!(APP_AFTER_CRASH_SCENE.len(), 5);
        // Lane gap names (issue #12): host-only marker names exist.
        assert_eq!(model::MARK_OPEN_FAILED, "TABSHELL_OPEN_FAILED");
        assert_eq!(model::MARK_TAB_WEDGED, "TABSHELL_TAB_WEDGED");
        // Manifest (F2): 4 compiled-in roles, singleton, spawn_path-ready.
        assert_eq!(model::MANIFEST.len(), 4);
        assert!(model::MANIFEST.iter().all(|s| s.singleton));
        // The singleton line the lane waits for is the crate's own format.
        let mut line = model::role_line(model::MARK_SINGLETON, model::Role::App);
        assert_eq!(line.finish(), "TABSHELL_SINGLETON_OK app\n");
        let mut line = model::crash_closed(1);
        assert_eq!(line.finish(), "TABSHELL_CRASH_TAB_CLOSED code=1\n");
    }

    /// A child that refuses to start sends its errno and exits at once, so the
    /// shell can see the death first. The errno is still in the inbox then: the
    /// death branch must read it before reporting, and only the open path may
    /// use it.
    #[test]
    fn a_refused_start_keeps_its_errno_when_the_death_is_seen_first() {
        use crate::f15_pins::tests::{block_after, code, index_of};

        let shell = code("user/tabshell/src/shell.rs");
        let wait = block_after(&shell, "fn await_ack(", "shell.rs");
        let dead = block_after(wait, "if code != sys::EBUSY {", "await_ack");
        assert!(
            index_of(dead, "self.drain(None)", "await_ack")
                < index_of(dead, "return Ack::Dead { code, refused }", "await_ack")
        );
        let spawn = block_after(&shell, "fn spawn_role(", "shell.rs");
        index_of(spawn, "model::start_error(code, refused)", "spawn_role");
        assert_eq!(shell.matches("Ack::Dead { code, .. }").count(), 2);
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

    /// D-54: a boot-time timer marker and the shell's own marker arrive in the
    /// order the emulator decides. `wait_any` must report the first and keep
    /// the other queued, so both are assertable — the alternative (a fixed
    /// order) drops one of them and times out.
    #[test]
    fn wait_any_keeps_the_other_marker_queued_in_both_orders() {
        for (first, second) in [
            ("TABSHELL_TIMER_PUMP_OK", model::MARK_FAULT_RESUME),
            (model::MARK_FAULT_RESUME, "TABSHELL_TIMER_PUMP_OK"),
        ] {
            let (tx, rx) = mpsc::channel();
            tx.send("hw: tabshell combined mode".to_string()).unwrap();
            tx.send(first.to_string()).unwrap();
            tx.send(second.to_string()).unwrap();
            drop(tx);
            let mut observer = Observer::new(rx);
            let deadline = Instant::now() + Duration::from_secs(1);
            let index = observer
                .wait_any(
                    &[model::MARK_FAULT_RESUME, "TABSHELL_TIMER_PUMP_OK"],
                    deadline,
                )
                .unwrap();
            assert_eq!(index, usize::from(first != model::MARK_FAULT_RESUME));
            let other = if index == 0 {
                "TABSHELL_TIMER_PUMP_OK"
            } else {
                model::MARK_FAULT_RESUME
            };
            observer
                .wait(other, deadline)
                .expect("the other marker must still be queued");
            assert!(observer.pending.is_empty());
        }
    }

    /// The negative window rejects **every** reboot signature after the
    /// shell-alive marker — a second `BOOT_OK`, the idle path's    /// `USER_RETURN_OK`, and the reboot banner — and passes a quiet window.
    /// Each line is its own case so dropping any one clause turns this red
    /// (the reviewer's TM5/TM6/TM7 mutations).
    #[test]
    fn observer_no_reboot_window_rejects_every_reboot_signature() {
        for line in [
            "BOOT_OK",
            "USER_RETURN_OK — user process exited",
            "user: demo finished — rebooting to the previous system",
        ] {
            let (tx, rx) = mpsc::channel();
            tx.send(model::MARK_SHELL_ALIVE.to_string()).unwrap();
            let mut observer = Observer::new(rx);
            observer
                .wait(
                    model::MARK_SHELL_ALIVE,
                    Instant::now() + Duration::from_secs(1),
                )
                .unwrap();
            tx.send(line.to_string()).unwrap();
            let result = observer.expect_no_reboot(Duration::from_millis(500));
            assert!(result.is_err(), "{line:?} must fail the negative window");
            drop(tx);
        }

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

    /// §7-F1 / F1: the `has_parent` gate must be **consulted** at the fault
    /// path, not merely exist. The kernel is cross-built and never
    /// host-tested (D-11), so this reads its source and pins the call shape:
    /// `on_user_fault` must route the resume decision through
    /// `mmpolicy::fault_resume(super::spawn::has_parent(pid), …)` and handle
    /// both variants. Resuming unconditionally — the reviewer's LM1 — turns
    /// this red (and the mmpolicy decision matrix red if the predicate itself
    /// drops the gate).
    #[test]
    fn fault_path_consults_the_has_parent_gate() {
        fn block_after<'a>(source: &'a str, anchor: &str, context: &str) -> &'a str {
            let anchor_at = source
                .find(anchor)
                .unwrap_or_else(|| panic!("{context}: missing {anchor:?}"));
            let after = &source[anchor_at + anchor.len()..];
            let open = after
                .find('{')
                .unwrap_or_else(|| panic!("{context}: no block after {anchor:?}"));
            let body = &after[open + 1..];
            let mut depth = 1usize;
            for (offset, character) in body.char_indices() {
                match character {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return &body[..offset];
                        }
                    }
                    _ => {}
                }
            }
            panic!("{context}: unclosed block after {anchor:?}")
        }

        let source =
            std::fs::read_to_string(crate::repo_root().join("kernel/src/userland/sched.rs"))
                .expect("kernel/src/userland/sched.rs must be readable");
        let body = block_after(&source, "pub fn on_user_fault", "on_user_fault");
        let decision_at = body
            .find("fault_resume(")
            .unwrap_or_else(|| panic!("on_user_fault no longer consults mmpolicy::fault_resume"));
        let after = &body[decision_at + "fault_resume(".len()..];
        let close = after.find(')').expect("fault_resume call must close");
        let arguments = &after[..close];
        assert!(
            arguments.contains("has_parent("),
            "the resume decision must consult has_parent, not a constant: {arguments:?}"
        );
        assert!(
            body.contains("FaultResume::Ready"),
            "the fault path must handle the Ready branch"
        );
        assert!(
            body.contains("FaultResume::Idle"),
            "the fault path must handle the Idle fallback branch"
        );
    }

    /// §8-#10(b) / F5: the lane itself must run the drain exactly once. The
    /// needle is assembled at run time so this assertion cannot be satisfied
    /// by its own literal text; deleting the call site turns it red (LM3).
    #[test]
    fn lane_runs_the_post_marker_negative_drain() {
        let source = include_str!("lane_tabshell.rs");
        let needle = ["expect_no_reboot(", "NO_REBOOT_WINDOW"].concat();
        assert_eq!(
            source.matches(&needle).count(),
            1,
            "the crash sequence must call the post-marker negative drain exactly once"
        );
    }

    /// §7-F4: the amendment says **>= 6 s**, not "> 5 s". A 5.5 s window
    /// must fail this pin (the reviewer's LM2 mutation).
    #[test]
    fn no_reboot_window_is_at_least_six_seconds() {
        assert!(
            NO_REBOOT_WINDOW >= Duration::from_secs(6),
            "the §7-F4 amendment requires >= 6 s; a 5.5 s window races the 5 s reboot timer"
        );
    }

    /// F1.5: the pointer marker is pinned exactly (`TABSHELL_MOUSE_OK 1`);
    /// the shell prints it once, on the first mouse record.
    #[test]
    fn mouse_marker_format_is_pinned_in_the_lane() {
        let mut line = model::mouse_ok(1);
        assert_eq!(line.finish(), "TABSHELL_MOUSE_OK 1\n");
        assert_eq!(model::MARK_MOUSE_OK, "TABSHELL_MOUSE_OK");
    }

    /// F1.5: the idle bound is one tenth of a core, and the sampler's
    /// arithmetic is pure and pinned.
    #[test]
    fn idle_cpu_bound_and_median_arithmetic() {
        assert_eq!(IDLE_CPU_PERMILLE_MAX, 100);
        assert_eq!(parse_percent("3.25%\n").expect("percent"), 3.25);
        assert_eq!(parse_percent(" 12 ").expect("bare percent"), 12.0);
        assert!(parse_percent("n/a").is_err());
        assert_eq!(median_permille(&mut [1000.0, 0.0, 0.0]), 0);
        assert_eq!(median_permille(&mut [250.0, 150.0, 50.0]), 1500);
        assert_eq!(median_permille(&mut []), 0);
    }

    /// D-54: the fixed bar's exact shape is parsed by the lane, so the
    /// parser is pinned here — a format drift makes the lane wait forever
    /// instead of silently passing. A marker line is not a bar, and a
    /// half-written bar is refused rather than accepted.
    #[test]
    fn idle_report_line_is_parsed_exactly() {
        let report = parse_idle_report(
            "idle: 94%  net: tx=12 rx=3 err=0  dhcp: OK  sshd: up  temp: 58C fan: 1793rpm\r\n",
        )
        .expect("the shipped shape must parse (CRLF included)");
        assert_eq!(
            report,
            IdleReport {
                percent: 94,
                tx: 12,
                rx: 3,
                err: 0,
                dhcp: "OK".to_string(),
                sshd: "up".to_string(),
                temp: Some("58C".to_string()),
                fan: Some("1793rpm".to_string()),
            }
        );
        assert_eq!(
            parse_idle_report(
                "idle: 0%  net: tx=0 rx=0 err=0  dhcp: pending  sshd: down  temp: -- fan: --"
            ),
            Some(IdleReport {
                percent: 0,
                tx: 0,
                rx: 0,
                err: 0,
                dhcp: "pending".to_string(),
                sshd: "down".to_string(),
                temp: Some("--".to_string()),
                fan: Some("--".to_string()),
            })
        );
        assert_eq!(
            parse_idle_report("idle: 7%  net: tx=1 rx=2 err=0  dhcp: TIMEOUT  sshd: up"),
            Some(IdleReport {
                percent: 7,
                tx: 1,
                rx: 2,
                err: 0,
                dhcp: "TIMEOUT".to_string(),
                sshd: "up".to_string(),
                temp: None,
                fan: None,
            })
        );
        // A row truncated after the temperature still parses; the lane only
        // requires the thermal fields on the first (short) report.
        assert_eq!(
            parse_idle_report("idle: 7%  net: tx=1 rx=2 err=0  dhcp: pending  sshd: up  temp: 58C")
                .map(|report| (report.temp, report.fan)),
            Some((Some("58C".to_string()), None))
        );
        assert!(parse_idle_report("TABSHELL_DHCP_OK 10.0.2.15").is_none());
        assert!(
            parse_idle_report("idle: 94%  net: tx=12 rx=3 err=0").is_none(),
            "a bar without the dhcp/sshd fields is refused"
        );
        assert!(
            parse_idle_report("idle: 94%  net: tx=12 rx=3 err=0  dhcp: OK 10.0.2.15").is_none(),
            "a bar without the sshd field is refused"
        );
        assert!(
            parse_idle_report("idle: 94%  net: tx=x rx=3 err=0  dhcp: pending  sshd: up").is_none()
        );
        assert!(
            parse_idle_report("idle: 101%  net: tx=1 rx=1 err=0  dhcp: pending  sshd: up")
                .is_some(),
            "range is the caller's check"
        );
        assert!(parse_idle_report("idle: 94%").is_none());
    }

    /// F1.5: the cursor-motion assertion accepts only changes inside the
    /// old∪new 12×18 rectangles.
    #[test]
    fn cursor_rects_are_the_compositor_bitmap() {
        assert!(in_cursor(512, 384, (512, 384)));
        assert!(in_cursor(523, 401, (512, 384)));
        assert!(!in_cursor(524, 402, (512, 384)));
        assert!(!in_cursor(511, 384, (512, 384)));
        assert_eq!((CURSOR_W, CURSOR_H), (12, 18));
    }

    /// A P6 fixture with `pixels` painted on an otherwise black frame.
    fn pointer_fixture(width: usize, height: usize, pixels: &[(i32, i32, u32)]) -> Ppm {
        let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
        let mut raster = vec![0u8; width * height * 3];
        for &(x, y, rgb) in pixels {
            let at = (y as usize * width + x as usize) * 3;
            raster[at] = (rgb >> 16) as u8;
            raster[at + 1] = (rgb >> 8) as u8;
            raster[at + 2] = rgb as u8;
        }
        bytes.extend(raster);
        Ppm::parse(&bytes).expect("valid pointer fixture")
    }

    /// D-44 / layer-B F3 (B): the cursor scene's **exclusivity** half is a
    /// pure assertion over two frames, so it is host-tested here. Deleting the
    /// "nothing outside the old∪new cursor rects may change" check (MUT-B)
    /// turns this red, and with it the lane's only pixel proof of the
    /// motion-only rule.
    #[test]
    fn cursor_exclusivity_rejects_a_change_outside_the_cursor_rects() {
        let old = (600, 500);
        let delta = (40, 20);
        let new = (old.0 + delta.0, old.1 + delta.1);
        let pre = pointer_fixture(1280, 800, &[]);

        // A change inside the new cursor rect only: accepted.
        let moved = pointer_fixture(1280, 800, &[(new.0 + 2, new.1 + 2, 0x0000_FF00)]);
        assert_cursor_moved(&pre, &moved, old, delta).expect("a cursor-only change must pass");

        // One extra pixel far outside both rects: refused by the exclusivity
        // half (this is the assertion MUT-B deletes).
        let leak = pointer_fixture(
            1280,
            800,
            &[(new.0 + 2, new.1 + 2, 0x0000_FF00), (100, 500, 0x0000_00FF)],
        );
        let error = assert_cursor_moved(&pre, &leak, old, delta)
            .expect_err("a change outside the cursor rects must fail");
        assert!(error.contains("outside"), "{error}");

        // Nothing changed inside the new rect: also refused (the motion half).
        let stale = pointer_fixture(1280, 800, &[(200, 640, 0x0000_00FF)]);
        assert!(assert_cursor_moved(&pre, &stale, old, delta).is_err());
    }

    /// D-54: the closed-loop trail assertion accepts only a pixel-identical
    /// frame and refuses any leftover pixel below the console band. Deleting
    /// the comparison (the regression that let `67b11f2` ship) turns this red.
    #[test]
    fn a_closed_pointer_loop_must_leave_no_trail() {
        let clean = pointer_fixture(1280, 800, &[(700, 640, 0x0000_FF00)]);
        assert_no_trail(&clean, &clean).expect("an unchanged frame has no trail");

        // One stale pixel where an erased pointer used to be: the trail.
        let trailed = pointer_fixture(
            1280,
            800,
            &[(700, 640, 0x0000_FF00), (704, 648, 0x00FF_FFFF)],
        );
        let error = assert_no_trail(&clean, &trailed)
            .expect_err("a leftover pointer pixel must fail the closed loop");
        assert!(error.contains("trail"), "{error}");

        // The mirrored console band is excluded: a serial line there is not a
        // pointer trail.
        let band_only = pointer_fixture(
            1280,
            800,
            &[(700, 640, 0x0000_FF00), (3, model::BAR_Y - 1, 0x00FF_FFFF)],
        );
        assert_no_trail(&clean, &band_only).expect("the band is not the pointer's scene");
    }

    /// D-54: a boot-time timer marker, the shell's resume marker and the lease
    /// arrive in the order the emulator decides. `wait_all` must see all three
    /// without dropping the ones a later wait passed over.
    #[test]
    fn wait_all_accepts_every_marker_order() {
        for order in [
            [
                model::MARK_FAULT_RESUME,
                "TABSHELL_DHCP_OK",
                "TABSHELL_TIMER_PUMP_OK",
            ],
            [
                "TABSHELL_TIMER_PUMP_OK",
                "TABSHELL_DHCP_OK",
                model::MARK_FAULT_RESUME,
            ],
            [
                "TABSHELL_DHCP_OK",
                model::MARK_FAULT_RESUME,
                "TABSHELL_TIMER_PUMP_OK",
            ],
        ] {
            let (tx, rx) = mpsc::channel();
            for line in order {
                tx.send(line.to_string()).unwrap();
            }
            drop(tx);
            let mut observer = Observer::new(rx);
            let deadline = Instant::now() + Duration::from_secs(1);
            observer
                .wait_all(
                    &[
                        model::MARK_FAULT_RESUME,
                        "TABSHELL_DHCP_OK",
                        "TABSHELL_TIMER_PUMP_OK",
                    ],
                    deadline,
                )
                .expect("every marker must be seen in any order");
            assert!(observer.pending.is_empty());
        }
    }

    /// The built ELF (when present) must satisfy the loader and the link
    /// contract the ISO stages; this is the same validator the ISO build runs.
    #[test]
    fn built_tabshell_satisfies_the_loader_contract_when_present() {
        let root = repo_root();
        let uroot = crate::lane_common::userland_root(&root)
            .unwrap_or_else(|_| root.join("vendor/userland"));
        let elf = uroot.join("user/tabshell/target/x86_64-unknown-none/release/user-tabshell");
        if elf.is_file() {
            let bytes = std::fs::read(&elf).expect("built tab-shell ELF");
            crate::desktop::validate_user_elf(&bytes).expect("tab-shell ring-3 layout");
        }
    }
}
