//! `videotest`: the desktop on a computer whose display has no driver
//! (issue #34). Four boots of the desktop ISO, each with what a different
//! machine's firmware could hand over:
//!
//! - a 16-bit framebuffer, and a 24-bit one with no network card: the tabs
//!   are drawn and a program opens in one;
//! - a framebuffer too small for the desktop, and none at all: the setup console takes the email and the token,
//!   the token reaches neither the screen nor the serial port, the account
//!   service answers over HTTPS when there is a network, and Escape
//!   restarts the machine.

use super::drive::{Bench, Desk};
use super::*;

/// The service's own example address; nothing real is ever sent.
const EMAIL: &str = "ana@example.com";
pub(super) const TOKEN: &str = "tok-7f3q";
pub(super) const TEXT_WINDOW: u64 = 0xb8000;
/// DHCP, DNS, the TLS handshake under emulation and the reply.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(45);
const TEXT_BYTES: usize = 80 * 25 * 2;

struct Case {
    label: &'static str,
    /// GRUB's `gfxpayload`, set after the kernel's own request for 32 bits.
    payload: &'static str,
    /// What the kernel must say it got.
    mode: Option<&'static str>,
    network: bool,
    /// The desktop fits, so the tabs must show; otherwise the console.
    desktop: bool,
}

const CASES: [Case; 4] = [
    Case {
        label: "video-16",
        payload: "1024x768x16",
        mode: Some("fb: 1024x768x16 "),
        network: true,
        desktop: true,
    },
    Case {
        label: "video-24",
        payload: "1024x768x24",
        mode: Some("fb: 1024x768x24 "),
        network: false,
        desktop: true,
    },
    Case {
        label: "video-small",
        payload: "640x480x32",
        mode: Some("fb: 640x480x32 "),
        network: false,
        desktop: false,
    },
    Case {
        label: "video-text",
        payload: "text",
        mode: None,
        network: true,
        desktop: false,
    },
];

pub(crate) fn videotest(root: &Path) -> bool {
    if !build::iso_desktop(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let cfg_path = iso_dir.join("boot/grub/grub.cfg");
    let base = match std::fs::read_to_string(&cfg_path) {
        Ok(base) => base,
        Err(e) => {
            eprintln!("videotest: cannot read {}: {e}", cfg_path.display());
            return false;
        }
    };
    let passed = CASES.iter().all(|case| {
        let result = with_payload(&base, case.payload).and_then(|cfg| {
            std::fs::write(&cfg_path, cfg)
                .map_err(|e| format!("cannot write {}: {e}", cfg_path.display()))?;
            if !build::repack_iso(root) {
                return Err("cannot pack the ISO".into());
            }
            run(root, &iso_dir, case)
        });
        if let Err(e) = result {
            eprintln!("videotest: FAIL — {}: {e}", case.label);
            return false;
        }
        println!("videotest: {}: passed", case.label);
        true
    });
    // Leave the ordinary desktop ISO behind, not the last case's.
    if let Err(e) = std::fs::write(&cfg_path, &base) {
        eprintln!("videotest: cannot restore {}: {e}", cfg_path.display());
        return false;
    }
    if !build::repack_iso(root) {
        return false;
    }
    if passed {
        println!(
            "videotest: PASS — tabs at 16 and 24 bits (24 without a network card); setup console on a small and on a text screen, token hidden"
        );
    }
    passed
}

/// `multiboot2` sets `gfxpayload` from the kernel's header, so the override
/// goes right before `boot`.
fn with_payload(cfg: &str, payload: &str) -> Result<String, String> {
    if !cfg.contains("    boot\n") {
        return Err("grub.cfg no longer has a boot line".into());
    }
    // Every entry gets it, so it does not matter which one is the default.
    Ok(cfg.replace(
        "    boot\n",
        &format!("    set gfxpayload={payload}\n    boot\n"),
    ))
}

/// Take the network card out of a QEMU command line.
fn without_network(args: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        let card = arg == "-netdev"
            || (arg == "-device" && args.peek().is_some_and(|v| v.starts_with("e1000,")));
        if card {
            args.next();
        } else {
            out.push(arg);
        }
    }
    out.extend(["-nic".into(), "none".into()]);
    out
}

fn run(root: &Path, iso_dir: &Path, case: &Case) -> Result<(), String> {
    let invocation = qemu_invocation(
        root,
        &iso_dir.join("os.iso"),
        &vm_container(root, "videotest"),
        &[],
        &[],
    )
    .ok_or("cannot prepare QEMU")?;
    let port = monitor_port(root);
    let observer = boot(
        root,
        iso_dir,
        case.label,
        case.network,
        invocation,
        |observer, monitor_dir| {
            if case.desktop {
                let bench = Bench {
                    port,
                    iso_dir,
                    monitor_dir,
                    label: case.label,
                    programs: &LANE_PROGRAMS,
                    // The step between two neighbouring 5-bit levels.
                    tolerance: 8,
                };
                tabs(bench, observer).map(drop)
            } else {
                console(root, iso_dir, monitor_dir, case, observer)
            }
        },
    )?;
    if let Some(mode) = case.mode
        && !observer.lines.iter().any(|line| line.starts_with(mode))
    {
        return Err(format!("the kernel did not report {mode:?}"));
    }
    Ok(())
}

/// Run one machine through `drive`, which gets the directory QEMU knows
/// `iso_dir` by. Returns everything it said, once nothing in it was fatal.
pub(super) fn boot(
    root: &Path,
    iso_dir: &Path,
    label: &str,
    network: bool,
    (prog, mut args, container, mut mock): Invocation,
    drive: impl FnOnce(&mut Observer, &str) -> Result<(), String>,
) -> Result<Observer, String> {
    if !network {
        args = without_network(args);
    }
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
        Err(e) => {
            if let Some(mock) = mock.as_mut() {
                let _ = mock.kill();
                let _ = mock.wait();
            }
            return Err(format!("cannot start {prog}: {e}"));
        }
    };
    let mut observer = Observer::new(spawn_line_reader(&mut child));
    observer.serial = child.stdin.take();
    let monitor_dir = if host_qemu() {
        iso_dir.display().to_string()
    } else {
        "/iso".into()
    };
    let verdict = drive(&mut observer, &monitor_dir);
    stop_vm(&mut child, container.as_deref(), &mut mock);
    observer.drain();
    let log = iso_dir.join(format!("{label}-serial.log"));
    if let Err(e) = std::fs::write(&log, observer.lines.join("\n")) {
        eprintln!("xtask: cannot save {}: {e}", log.display());
    }
    if observer.lines.iter().any(|line| line.contains(TOKEN)) {
        return Err("the token reached the serial port".into());
    }
    // How the header of every JSON web token starts.
    if observer.lines.iter().any(|line| line.contains("eyJ")) {
        return Err("the access token reached the serial port".into());
    }
    verdict?;
    if observer.fatal {
        return Err("fatal marker in the serial log".into());
    }
    let offline = "hw: desktop: no supported NIC — running without a network";
    if network == observer.lines.iter().any(|line| line.contains(offline)) {
        return Err("the network card's presence was misreported".into());
    }
    Ok(observer)
}

/// Fill in the account console that comes before the tabs. With `network` the
/// service has to accept the account; without it, nothing opens the tabs.
pub(super) fn sign_in(
    root: &Path,
    port: u16,
    iso_dir: &Path,
    monitor_dir: &str,
    network: bool,
    observer: &mut Observer,
) -> Result<(), String> {
    observer.wait_line("SETUP_CONSOLE_OK", Instant::now() + BOOT_TIMEOUT)?;
    let mut hmp = Hmp::connect_to(port, Instant::now() + KEY_STEP_TIMEOUT)
        .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
    let cells = vga_text_address(root)?;
    let expect = |hmp: &mut Hmp, wanted: &[&str]| {
        expect_text(hmp, cells, iso_dir, monitor_dir, "account.bin", wanted)
    };
    expect(&mut hmp, &["Inicia sesion para entrar", "Correo:  _"])?;
    keys(&mut hmp, &format!("{EMAIL}\n{TOKEN}"))?;
    let hidden = "*".repeat(TOKEN.len());
    expect(&mut hmp, &[EMAIL, &hidden])?;
    keys(&mut hmp, "\n")?;
    observer.wait_line("SETUP_SIGN_IN_DONE", Instant::now() + SIGN_IN_TIMEOUT)?;
    if network {
        let accepted = |line: &String| line.contains("setup: sign-in Accepted");
        if !observer.lines.iter().any(accepted) {
            return Err("the account service did not accept the example account".into());
        }
        return Ok(());
    }
    // Keys that do something elsewhere, and time for the tabs to open.
    keys(&mut hmp, "\t\nx")?;
    std::thread::sleep(Duration::from_secs(3));
    expect(&mut hmp, &["No hay red", &hidden])?;
    observer.drain();
    if observer
        .lines
        .iter()
        .any(|line| line.contains(WINDOW_MARKER))
    {
        return Err("the tabs opened without an account".into());
    }
    Ok(())
}

/// The desktop starts empty, its menu lists every program, and one of them
/// opens in a tab.
pub(super) fn tabs<'a>(bench: Bench<'a>, observer: &'a mut Observer) -> Result<Desk<'a>, String> {
    let mut desk = Desk::start(bench, observer)?;
    desk.home()?;
    desk.open_menu("menu")?;
    desk.nothing_started()?;
    desk.open_row(DRIVERS)?;
    desk.drivers("drivers")?;
    Ok(desk)
}

/// Without a cable nobody answers, and one attempt takes long. The screen says
/// how to stop it, Escape does it at once, and what was typed is kept.
fn cancel_a_sign_in(
    hmp: &mut Hmp,
    observer: &mut Observer,
    expect: &impl Fn(&mut Hmp, &str, &[&str]) -> Result<(), String>,
) -> Result<(), String> {
    hmp.command("set_link net0 off")
        .map_err(|e| format!("set_link off: {e}"))?;
    observer.drain();
    let mark = observer.lines.len();
    keys(hmp, "\n")?;
    expect(hmp, "checking", &["Comprobando la cuenta", "Esc: cancelar"])?;
    let begun = Instant::now();
    hmp.key("esc").map_err(|e| format!("send Escape: {e}"))?;
    let line = observer.wait_after(mark, "setup: sign-in", begun + KEY_STEP_TIMEOUT)?;
    if !line.contains("Cancelled") {
        return Err(format!("Escape did not cancel: {line:?}"));
    }
    println!("sign-in: Escape ended it in {:?}", begun.elapsed());
    let token = "*".repeat(TOKEN.len());
    expect(hmp, "cancelled", &["Cancelado", EMAIL, &token])?;
    hmp.command("set_link net0 on")
        .map_err(|e| format!("set_link on: {e}"))?;
    Ok(())
}

fn console(
    root: &Path,
    iso_dir: &Path,
    monitor_dir: &str,
    case: &Case,
    observer: &mut Observer,
) -> Result<(), String> {
    observer.wait_line("SETUP_CONSOLE_OK", Instant::now() + BOOT_TIMEOUT)?;
    let mut hmp = Hmp::connect(root, Instant::now() + KEY_STEP_TIMEOUT)
        .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
    // On a graphics screen the cells live in kernel RAM and are drawn as pixels.
    let cells_at = if case.mode.is_some() {
        vga_text_address(root)?
    } else {
        TEXT_WINDOW
    };
    let name = format!("{}.bin", case.label);
    let expect = |hmp: &mut Hmp, label: &str, wanted: &[&str]| {
        expect_text(hmp, cells_at, iso_dir, monitor_dir, &name, wanted)
            .map_err(|e| format!("{label}: {e}"))
    };
    expect(
        &mut hmp,
        "first screen",
        &[
            "configuracion inicial",
            "Correo:  _",
            if case.network {
                "Red: tarjeta detectada."
            } else {
                "Red: ninguna tarjeta compatible."
            },
            "Dispositivos sin driver: ",
            "Video           1234:1111",
        ],
    )?;
    let (user, domain) = EMAIL.split_at(3);
    keys(&mut hmp, user)?;
    keys(&mut hmp, "\n")?;
    expect(&mut hmp, "bad email", &["Revisa el correo"])?;
    keys(&mut hmp, domain)?;
    keys(&mut hmp, "\n")?;
    keys(&mut hmp, TOKEN)?;
    let masked = format!("Token:   {}_", "*".repeat(TOKEN.len()));
    expect(&mut hmp, "token", &[EMAIL, &masked])?;
    if case.network {
        cancel_a_sign_in(&mut hmp, observer, &expect)?;
    }
    observer.drain();
    let mark = observer.lines.len();
    keys(&mut hmp, "\n")?;
    if case.network {
        // Either answer proves the whole path. Which one the service gives to
        // an example account is its own business.
        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        observer.wait_after(mark, "SETUP_SIGN_IN_DONE", deadline)?;
        let answered = |outcome: &str| observer.lines.iter().any(|l| l.contains(outcome));
        let answer = if answered("setup: sign-in Accepted") {
            "Cuenta verificada."
        } else if answered("setup: sign-in Rejected") && answered("http: status 4") {
            "El servidor no acepto"
        } else {
            return Err("the account service did not answer (it needs internet)".into());
        };
        expect(&mut hmp, "sign-in", &[EMAIL, answer])?;
    } else {
        let refused = ["No hay red", &"*".repeat(TOKEN.len())];
        expect(&mut hmp, "sign-in", &refused)?;
        // A stray key must not hide the reason.
        keys(&mut hmp, "x")?;
        std::thread::sleep(Duration::from_millis(300));
        expect(&mut hmp, "reason kept", &refused)?;
    }
    let frame = capture_window(
        &mut hmp,
        &iso_dir.join(format!("{}.ppm", case.label)),
        &format!("{monitor_dir}/{}.ppm", case.label),
    )?;
    if case.mode.is_some() {
        // Row 1 holds the title in white, drawn at 8 pixels a cell.
        let lit = (8..16)
            .flat_map(|y| (8..400).map(move |x| (x, y)))
            .filter(|&(x, y)| frame.pixel(x, y) == Some(0xFF_FFFF))
            .count();
        if lit < 100 {
            return Err(format!("the title is not drawn: {lit} white pixels"));
        }
    }
    // The monitor closes with the machine, so the key's own reply is moot.
    let _ = hmp.key("esc");
    observer.wait_line(
        "power: reboot via the 8042 reset line",
        Instant::now() + KEY_STEP_TIMEOUT,
    )
}

/// Wait until the text cells at `cells_at` hold all of `wanted`.
pub(super) fn expect_text(
    hmp: &mut Hmp,
    cells_at: u64,
    iso_dir: &Path,
    monitor_dir: &str,
    name: &str,
    wanted: &[&str],
) -> Result<(), String> {
    let deadline = Instant::now() + KEY_STEP_TIMEOUT;
    loop {
        let _ = std::fs::remove_file(iso_dir.join(name));
        hmp.command(&format!(
            "pmemsave {cells_at:#x} {TEXT_BYTES} \"{monitor_dir}/{name}\""
        ))
        .map_err(|e| e.to_string())?;
        let cells = match std::fs::read(iso_dir.join(name)) {
            Ok(cells) => cells,
            // Docker shows a new file on the host a little later.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            Err(e) => return Err(format!("cannot read {name}: {e}")),
        };
        let text: String = cells.iter().step_by(2).map(|&b| char::from(b)).collect();
        if text.contains(TOKEN) {
            return Err("the token is readable on the screen".into());
        }
        match wanted.iter().find(|want| !text.contains(**want)) {
            None => return Ok(()),
            Some(want) if Instant::now() >= deadline => {
                return Err(format!("{want:?} is not on the screen:\n{text}"));
            }
            Some(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

pub(super) fn keys(hmp: &mut Hmp, text: &str) -> Result<(), String> {
    for c in text.chars() {
        let key = match c {
            '@' => "shift-2".into(),
            '.' => "dot".into(),
            '-' => "minus".into(),
            ' ' => "spc".into(),
            '\n' => "ret".into(),
            '\t' => "tab".into(),
            '/' => "slash".into(),
            c if c.is_ascii_uppercase() => format!("shift-{}", c.to_ascii_lowercase()),
            c => c.to_string(),
        };
        hmp.key(&key).map_err(|e| format!("sendkey {key}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_payload_goes_right_before_boot() {
        let cfg = "    multiboot2 /boot/kernel.elf\n    boot\n";
        assert_eq!(
            with_payload(cfg, "text").unwrap(),
            "    multiboot2 /boot/kernel.elf\n    set gfxpayload=text\n    boot\n"
        );
        assert!(with_payload("", "text").is_err());
    }

    #[test]
    fn only_the_network_card_is_taken_out() {
        let args = [
            "-netdev",
            "user,id=net0",
            "-device",
            "e1000,netdev=net0",
            "-device",
            "usb-kbd",
        ];
        assert_eq!(
            without_network(args.map(String::from).to_vec()),
            ["-device", "usb-kbd", "-nic", "none"]
        );
    }
}
