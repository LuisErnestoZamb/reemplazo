//! `videotest`: the desktop on a computer whose display has no driver
//! (issue #34). Four boots of the desktop ISO, each with what a different
//! machine's firmware could hand over:
//!
//! - a 16-bit framebuffer, and a 24-bit one with no network card: the tabs
//!   are drawn and a program opens in one;
//! - a framebuffer too small for the desktop, and none at all: the setup
//!   console takes the code, and Escape restarts the machine. With a network
//!   the lane's own account service (`account_mock`) refuses it, hangs up, asks
//!   to wait and accepts it, and then takes the list of devices. The code is
//!   not readable on the screen once it is sent, nor ever on the serial port.

use super::drive::{Bench, Desk};
use super::*;
use crate::account_mock::{
    self, EMAIL, GOOD, OLD_CREDENTIAL, Reply, Request, SECOND, TYPED, WRONG,
};

pub(super) const TEXT_WINDOW: u64 = 0xb8000;
/// DHCP, the TLS handshake under emulation and the reply.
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
    if !build::iso_desktop(root) || !account_mock::stage_lane_kernel(root) {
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
    // Leave the ordinary desktop ISO behind, not the last case's, and the
    // pictures beside it.
    if let Err(e) = std::fs::write(&cfg_path, &base) {
        eprintln!("videotest: cannot restore {}: {e}", cfg_path.display());
        return false;
    }
    if !build::iso_with_ordinary_kernel(root) {
        return false;
    }
    if passed {
        println!(
            "videotest: PASS — tabs at 16 and 24 bits (24 without a network card); setup console on a small and on a text screen: code hidden, every answer of the service understood, list sent"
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
    let container = vm_container(root, "videotest");
    let invocation = qemu_invocation(root, &iso_dir.join("os.iso"), &container, &[], &[])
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
                // On a graphics screen the cells live in kernel RAM and are
                // drawn as pixels.
                let cells_at = if case.mode.is_some() {
                    vga_text_address(root)?
                } else {
                    TEXT_WINDOW
                };
                let place = Place {
                    root,
                    container: &container,
                    port,
                    iso_dir,
                    monitor_dir,
                    cells_at,
                };
                console(Console::open(place, observer)?, case)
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
    let said = |secret: &str| observer.lines.iter().any(|line| line.contains(secret));
    if TYPED.into_iter().any(said) {
        return Err("an email or a code reached the serial port".into());
    }
    if said(account_mock::credential()) || said(OLD_CREDENTIAL) {
        return Err("the credential reached the serial port".into());
    }
    // How the header of every JSON web token starts.
    if said("eyJ") {
        return Err("an access token reached the serial port".into());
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

/// Where a machine is, and how to reach it.
#[derive(Clone, Copy)]
pub(super) struct Place<'a> {
    pub(super) root: &'a Path,
    /// QEMU's, where the account service listens too.
    pub(super) container: &'a str,
    pub(super) port: u16,
    pub(super) iso_dir: &'a Path,
    pub(super) monitor_dir: &'a str,
    /// Address of the text cells.
    pub(super) cells_at: u64,
}

/// The account console of a machine.
pub(super) struct Console<'a> {
    place: Place<'a>,
    hmp: Hmp,
    pub(super) observer: &'a mut Observer,
}

impl<'a> Console<'a> {
    /// Wait for it to open.
    pub(super) fn open(place: Place<'a>, observer: &'a mut Observer) -> Result<Self, String> {
        observer.wait_line("SETUP_CONSOLE_OK", Instant::now() + BOOT_TIMEOUT)?;
        let hmp = Hmp::connect_to(place.port, Instant::now() + KEY_STEP_TIMEOUT)
            .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
        Ok(Console {
            place,
            hmp,
            observer,
        })
    }

    fn expect(&mut self, step: &str, wanted: &[&str]) -> Result<(), String> {
        let Place {
            cells_at,
            iso_dir,
            monitor_dir,
            ..
        } = self.place;
        let name = "account.bin";
        expect_text(&mut self.hmp, cells_at, iso_dir, monitor_dir, name, wanted)
            .map_err(|e| format!("{step}: {e}"))
    }

    fn keys(&mut self, text: &str) -> Result<(), String> {
        keys(&mut self.hmp, text)
    }

    pub(super) fn mark(&mut self) -> usize {
        self.observer.drain();
        self.observer.lines.len()
    }

    /// Wait for what the console says after `mark` about a request.
    fn outcome(&mut self, mark: usize, wanted: &str) -> Result<(), String> {
        let (about, _) = wanted.rsplit_once(' ').ok_or("no outcome")?;
        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        let line = self.observer.wait_after(mark, about, deadline)?;
        if line != wanted {
            return Err(format!("{wanted:?} expected, and it says {line:?}"));
        }
        Ok(())
    }

    /// Press `key`, which sends a request, have the service answer `reply`, and
    /// check what the console says came of it.
    fn exchange(&mut self, key: &str, reply: Reply, wanted: &str) -> Result<Request, String> {
        let server = account_mock::listen(self.place.root, self.place.container, 1)?;
        let mark = self.mark();
        self.keys(key)?;
        let request = server.answer(reply, SIGN_IN_TIMEOUT)?;
        self.outcome(mark, wanted)?;
        println!("account: {reply:?}: {wanted}");
        Ok(request)
    }

    /// Keep what the screen shows now as `<name>.ppm`, for somebody to look at.
    fn picture(&mut self, name: &str) -> Result<(), String> {
        let name = format!("{name}.ppm");
        let Place {
            iso_dir,
            monitor_dir,
            ..
        } = self.place;
        let guest = format!("{monitor_dir}/{name}");
        capture_stopped(&mut self.hmp, &iso_dir.join(&name), &guest).map(drop)
    }

    /// Fill in an empty form.
    pub(super) fn type_licence(&mut self, code: &str) -> Result<(), String> {
        self.expect("empty form", &["Correo:  _", "La @ se escribe con"])?;
        self.picture("account-email")?;
        self.keys(EMAIL)?;
        self.expect("typed email", &[&format!("Correo:  {EMAIL}_")])?;
        self.keys("\n")?;
        self.type_code(code)
    }

    /// Type a code in lower case, and see it in upper case.
    fn type_code(&mut self, code: &str) -> Result<(), String> {
        let empty = [&format!("Correo:  {EMAIL} "), "Codigo:  _"];
        self.expect("empty code", &empty)?;
        self.picture("account-code")?;
        self.keys(&code.to_lowercase())?;
        self.expect("typed code", &[&format!("Codigo:  {code}_")])
    }

    /// Sign in from an empty form with a code the service accepts. `saved` says whether this
    /// machine has a disk for the session; without one the console warns.
    pub(super) fn sign_in(&mut self, code: &str, saved: bool) -> Result<(), String> {
        self.type_licence(code)?;
        self.granted(code, saved)
    }

    /// The rest of [`Self::sign_in`], once the code is typed.
    pub(super) fn granted(&mut self, code: &str, saved: bool) -> Result<(), String> {
        self.exchange("\n", Reply::Grant, "setup: sign-in Accepted")?
            .is_login(code)?;
        if saved {
            return self.observer.wait_line("session: saved", Instant::now());
        }
        let memory = "session: not on the disk, only in memory";
        self.observer.wait_line(memory, Instant::now())?;
        let warning = [
            "la sesion no se pudo guardar en el disco",
            "reiniciar hara falta un codigo nuevo",
        ];
        self.expect("not saved", &warning)?;
        self.keys("\n")
    }

    /// The console asks about the only device of QEMU's without a driver.
    fn list(&mut self) -> Result<(), String> {
        let wanted = [
            "dispositivos sin driver",
            "Video           1234:1111",
            "Se envian 1 de 1.",
            "USB no se envian",
            "Enviar la lista?",
            "S: enviarla   N o Esc: no enviarla",
        ];
        self.expect("list", &wanted)?;
        self.picture("account-list")
    }

    /// Say no to the list.
    pub(super) fn decline_list(&mut self) -> Result<(), String> {
        self.list()?;
        let mark = self.mark();
        self.keys("n")?;
        self.outcome(mark, "setup: list declined")
    }

    /// Leave the monitor to somebody else: QEMU serves one connection.
    pub(super) fn leave(self) -> &'a mut Observer {
        self.observer
    }

    /// The same, as the help says that Escape does.
    pub(super) fn decline_list_with_escape(&mut self) -> Result<(), String> {
        self.list()?;
        let mark = self.mark();
        self.command("sendkey esc")?;
        self.outcome(mark, "setup: list declined")
    }

    /// Send the list with `key`: what arrives is what the screen shows.
    fn send_list(&mut self, key: &str, reply: Reply, outcome: &str) -> Result<(), String> {
        let request = self.exchange(key, reply, outcome)?;
        let devices = request.is_list(account_mock::credential())?;
        let [id] = devices[..] else {
            return Err(format!("{} devices were sent", devices.len()));
        };
        let ids = format!(
            "{:04x}:{:04x}  {:04x}:{:04x}",
            id.vendor, id.device, id.subsystem_vendor, id.subsystem
        );
        let class = format!(
            "{:02x}.{:02x}.{:02x}  {:02x}",
            id.class, id.subclass, id.prog_if, id.revision
        );
        self.expect("what was sent", &[&ids, &class])
    }

    /// Send the list of `count` devices to a service that is already there.
    pub(super) fn send_devices(&mut self, count: usize) -> Result<(), String> {
        let wanted = format!("Se envian {count} de {count}.");
        self.expect("list", &[&wanted, "Enviar la lista?"])?;
        let mark = self.mark();
        self.keys("s")?;
        self.outcome(mark, "setup: list Accepted")?;
        self.expect("list sent", &["Lista enviada", "Enter: continuar"])?;
        self.keys("\n")
    }

    /// The service does not know the credential any more: go to sign in again.
    fn refused_list(&mut self) -> Result<(), String> {
        self.list()?;
        self.send_list("s", Reply::Status(401), "setup: list Rejected")?;
        let offer = [
            "Tu sesion ya no es valida",
            "Enter: iniciar sesion",
            "Esc: seguir sin enviarla",
        ];
        self.expect("session refused", &offer)?;
        self.keys("\n")?;
        self.expect("again", &["Correo:  _", "Esc: seguir sin cambiarla"])
    }

    /// Signing in again with `code` leads back to the question.
    pub(super) fn sign_in_again(&mut self, code: &str) -> Result<(), String> {
        self.refused_list()?;
        self.sign_in(code, false)
    }

    /// Going on without signing in again neither asks about the list once more
    /// nor takes it for a no.
    pub(super) fn abandon_sign_in(&mut self) -> Result<(), String> {
        self.refused_list()?;
        let mark = self.mark();
        self.command("sendkey esc")?;
        let deadline = Instant::now() + BOOT_TIMEOUT;
        while !self.said(mark, WINDOW_MARKER) {
            if Instant::now() >= deadline {
                return Err("the tabs did not open after leaving the sign-in".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if self.said(mark, "setup: ") {
            return Err("leaving the sign-in said something about the list".into());
        }
        Ok(())
    }

    fn said(&mut self, mark: usize, wanted: &str) -> bool {
        self.observer.drain();
        self.observer.lines[mark..]
            .iter()
            .any(|line| line.contains(wanted))
    }

    /// Without a network card nothing opens the tabs.
    pub(super) fn cannot_sign_in(&mut self) -> Result<(), String> {
        self.expect("first screen", &["Inicia sesion para entrar"])?;
        self.type_licence(GOOD)?;
        let mark = self.mark();
        self.keys("\n")?;
        self.outcome(mark, "setup: sign-in NoCard")?;
        // Keys that do something elsewhere, and time for the tabs to open.
        self.keys("\t\nx")?;
        std::thread::sleep(Duration::from_secs(3));
        self.expect("no network", &["No hay red", HIDDEN])?;
        self.observer.drain();
        let opened = |line: &String| line.contains(WINDOW_MARKER);
        if self.observer.lines.iter().any(opened) {
            return Err("the tabs opened without an account".into());
        }
        Ok(())
    }

    /// Without a cable nobody answers, and one attempt takes long. The screen
    /// says how to stop it, Escape does it at once, and the code is kept.
    fn cancel_a_sign_in(&mut self) -> Result<(), String> {
        self.command("set_link net0 off")?;
        let mark = self.mark();
        self.keys("\n")?;
        let checking = ["Comprobando la licencia", "Esc: cancelar", HIDDEN];
        self.expect("checking", &checking)?;
        let begun = Instant::now();
        self.command("sendkey esc")?;
        self.outcome(mark, "setup: sign-in Cancelled")?;
        let took = begun.elapsed();
        if took > KEY_STEP_TIMEOUT {
            return Err(format!("Escape took {took:?}"));
        }
        println!("sign-in: Escape ended it in {took:?}");
        self.expect("cancelled", &["Cancelado", HIDDEN])?;
        self.command("set_link net0 on")
    }

    fn command(&mut self, line: &str) -> Result<(), String> {
        self.hmp
            .command(line)
            .map(drop)
            .map_err(|e| format!("{line}: {e}"))
    }

    /// Every answer of the service to a code, up to a good one.
    fn every_answer(&mut self) -> Result<(), String> {
        self.exchange("\n", Reply::Cut, "setup: sign-in NoAnswer")?
            .is_login(GOOD)?;
        self.expect("cut connection", &["No llego la respuesta", HIDDEN])?;
        // The code was spent, as the message warns.
        self.exchange("\n", Reply::Status(401), "setup: sign-in Rejected")?
            .is_login(GOOD)?;
        self.expect("used code", &["el codigo ya se uso", EMAIL, "Codigo:  _"])?;

        const WAIT_S: u32 = 12;
        self.type_code(WRONG)?;
        let busy = format!("setup: sign-in TooMany({WAIT_S})");
        self.exchange("\n", Reply::TooMany(WAIT_S), &busy)?;
        let begun = Instant::now();
        let wait = format!("Espera {WAIT_S} segundos");
        self.expect("too many", &["Demasiados intentos", &wait, HIDDEN])?;
        // Nobody listens now: a request would end as `NoSecureConnection`.
        let mark = self.mark();
        self.keys("\n")?;
        self.expect("too soon", &["el servidor pide esperar"])?;
        if begun.elapsed() >= Duration::from_secs(WAIT_S.into()) {
            return Err("the lane was too slow to see the wait".into());
        }
        self.observer.drain();
        let asked = |line: &String| line.starts_with("setup: sign-in");
        if self.observer.lines[mark..].iter().any(asked) {
            return Err("it asked again before the service's wait was over".into());
        }
        let over = Duration::from_secs(u64::from(WAIT_S) + 1);
        std::thread::sleep(over.saturating_sub(begun.elapsed()));
        self.exchange("\n", Reply::Status(401), "setup: sign-in Rejected")?
            .is_login(WRONG)?;
        self.type_code(SECOND)?;
        self.exchange("\n", Reply::GrantTooLong, "setup: sign-in NoSession")?
            .is_login(SECOND)?;
        let spent = ["puede estar gastado", "Pide otro codigo", "Codigo:  _"];
        self.expect("useless session", &spent)?;
        self.type_code(SECOND)?;
        self.granted(SECOND, false)
    }
}

/// The code once it was sent.
const HIDDEN: &str = "Codigo:  ******";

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

fn console(mut console: Console<'_>, case: &Case) -> Result<(), String> {
    console.expect(
        "first screen",
        &[
            "configuracion inicial",
            "Correo:  _",
            if case.network {
                "Red: tarjeta detectada."
            } else {
                "Red: ninguna tarjeta compatible."
            },
            "Dispositivos sin driver: 1",
            "Video           1234:1111",
        ],
    )?;
    console.keys("lane")?;
    console.keys(" ")?;
    let refused = ["Un correo no lleva ese caracter", "Correo:  lane_"];
    console.expect("a character no email has", &refused)?;
    console.keys("\n")?;
    console.expect("half an email", &["Revisa el correo", "Correo:  lane_"])?;
    let (_, rest) = EMAIL.split_at(4);
    console.keys(rest)?;
    console.keys("\n")?;
    let help = ["Codigo:  _", "Retroceso: volver al correo"];
    console.expect("no code yet", &help)?;
    console.command("sendkey backspace")?;
    console.expect("back at the email", &[&format!("Correo:  {EMAIL}_")])?;
    console.keys("\n")?;
    let (start, rest) = GOOD.split_at(2);
    console.keys(&start.to_lowercase())?;
    for never in ["0", "o", "-"] {
        console.keys(never)?;
        let refused = ["no llevan ese caracter", &format!("Codigo:  {start}_")];
        console.expect("a character no code has", &refused)?;
    }
    console.keys("\n")?;
    console.expect("short code", &["Faltan caracteres"])?;
    console.keys(rest)?;
    console.expect("typed code", &[&format!("Codigo:  {GOOD}_")])?;
    if case.network {
        console.cancel_a_sign_in()?;
        console.every_answer()?;
        console.list()?;
        console.send_list("s", Reply::Cut, "setup: list NoAnswer")?;
        let retry = ["No llego la respuesta", "Esc: seguir sin enviarla"];
        console.expect("cut list", &retry)?;
        console.send_list("\n", Reply::Preparing, "setup: list Accepted")?;
        console.expect("list sent", &["Lista enviada"])?;
        console.keys("\n")?;
        console.expect("at rest", &["Enter: usar otra cuenta"])?;
        // Another account, or not: the same list is not asked about again.
        console.keys("\n")?;
        console.expect("another account", &["Correo:  _", "seguir sin cambiarla"])?;
        console.command("sendkey esc")?;
        console.expect("at rest again", &["Enter: usar otra cuenta"])?;
    } else {
        let mark = console.mark();
        console.keys("\n")?;
        console.outcome(mark, "setup: sign-in NoCard")?;
        console.expect("no network", &["No hay red", HIDDEN])?;
        // A stray key must not hide the reason.
        console.keys("x")?;
        std::thread::sleep(Duration::from_millis(300));
        console.expect("reason kept", &["No hay red", HIDDEN])?;
    }
    let frame = capture_window(
        &mut console.hmp,
        &console.place.iso_dir.join(format!("{}.ppm", case.label)),
        &format!("{}/{}.ppm", console.place.monitor_dir, case.label),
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
    let _ = console.hmp.key("esc");
    console.observer.wait_line(
        "power: reboot via the 8042 reset line",
        Instant::now() + KEY_STEP_TIMEOUT,
    )
}

/// Wait until the text cells at `cells_at` hold all of `wanted`. A code may be
/// there only while the lane types it, which is when it is wanted.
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
        if text.contains(account_mock::credential()) || text.contains(OLD_CREDENTIAL) {
            return Err("the credential is on the screen".into());
        }
        let typing = |code: &str| wanted.iter().any(|want| want.contains(code));
        let uncovered = TYPED
            .into_iter()
            // The email stays readable.
            .any(|code| code != EMAIL && text.contains(code) && !typing(code));
        match wanted.iter().find(|want| !text.contains(**want)) {
            None if !uncovered => return Ok(()),
            None if Instant::now() >= deadline => {
                return Err("the code is readable on the screen".into());
            }
            None => std::thread::sleep(Duration::from_millis(200)),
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
