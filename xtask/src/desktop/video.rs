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
//!
//! Then the text screen with other network cards (issue #99): with each that
//! the image has a driver for, the sign-in and the list go over DHCP and HTTPS;
//! with one it has none for, the console says so.

use super::drive::{Bench, Desk};
use super::*;
use crate::account_mock::{
    self, EMAIL, GOOD, Listener, OLD_CREDENTIAL, Reply, Request, SECOND, TYPED, WRONG,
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
    card: Card,
    /// The desktop fits, so the tabs must show; otherwise the console.
    desktop: bool,
}

/// The machine's network card.
#[derive(Clone, Copy)]
enum Card {
    /// The one of every other lane.
    Usual,
    None,
    /// QEMU's name for one the image can drive, and what its driver says.
    Driven(&'static str, &'static [&'static str]),
    /// One that it cannot.
    Unknown(&'static str),
}

impl Card {
    fn works(self) -> bool {
        matches!(self, Card::Usual | Card::Driven(..))
    }

    /// Put it in a QEMU command line, in the place of the usual one.
    fn replace(self, args: &mut [String]) -> Result<(), String> {
        let (model, connected) = match self {
            Card::Usual | Card::None => return Ok(()),
            Card::Driven(model, _) => (model, true),
            Card::Unknown(model) => (model, false),
        };
        let usual = args
            .iter_mut()
            .find(|arg| arg.starts_with("e1000,"))
            .ok_or("QEMU's command line has no e1000")?;
        // Nothing starts from the network, so the card needs no ROM.
        *usual = match usual.split_once(',') {
            Some((_, rest)) if connected => format!("{model},romfile=,{rest}"),
            _ => format!("{model},romfile="),
        };
        Ok(())
    }
}

const CASES: [Case; 7] = [
    Case {
        label: "video-16",
        payload: "1024x768x16",
        mode: Some("fb: 1024x768x16 "),
        card: Card::Usual,
        desktop: true,
    },
    Case {
        label: "video-24",
        payload: "1024x768x24",
        mode: Some("fb: 1024x768x24 "),
        card: Card::None,
        desktop: true,
    },
    Case {
        label: "video-small",
        payload: "640x480x32",
        mode: Some("fb: 640x480x32 "),
        card: Card::None,
        desktop: false,
    },
    Case {
        label: "video-text",
        payload: "text",
        mode: None,
        card: Card::Usual,
        desktop: false,
    },
    Case {
        label: "nic-rtl8139",
        payload: "text",
        mode: None,
        card: Card::Driven("rtl8139", &["RTL8139_OK"]),
        desktop: false,
    },
    Case {
        label: "nic-e1000e",
        payload: "text",
        mode: None,
        card: Card::Driven("e1000e", &["E1000_OK", "net: card 82574"]),
        desktop: false,
    },
    Case {
        label: "nic-unknown",
        payload: "text",
        mode: None,
        card: Card::Unknown("pcnet"),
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
            "videotest: PASS — tabs at 16 and 24 bits (24 without a network card); setup console on a small and on a text screen: code hidden, every answer of the service understood, list sent; the same over an RTL8139 and an e1000e, and a card without a driver said so"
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
    let mut invocation = qemu_invocation(root, &iso_dir.join("os.iso"), &container, &[], &[])
        .ok_or("cannot prepare QEMU")?;
    case.card.replace(&mut invocation.1)?;
    let port = monitor_port(root);
    let observer = boot(
        root,
        iso_dir,
        case.label,
        case.card.works(),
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
    if let Card::Driven(model, said) = case.card
        && let Some(missing) = said
            .iter()
            .find(|said| !observer.lines.iter().any(|line| line == *said))
    {
        return Err(format!("with {model} the kernel did not say {missing:?}"));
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

    /// Sign in from an empty form, on a machine without a disk for the session.
    /// The console warns, and Enter there sends the list.
    pub(super) fn sign_in(&mut self, code: &str) -> Result<(), String> {
        self.type_licence(code)?;
        self.granted(code)
    }

    /// The rest of [`Self::sign_in`], once the code is typed.
    pub(super) fn granted(&mut self, code: &str) -> Result<(), String> {
        self.exchange("\n", Reply::Grant, "setup: sign-in Accepted")?
            .is_login(code)?;
        let memory = "session: not on the disk, only in memory";
        self.observer.wait_line(memory, Instant::now())?;
        let warning = [
            "la sesion no se pudo guardar en el disco",
            "reiniciar hara falta un codigo nuevo",
        ];
        self.expect("not saved", &warning)
    }

    /// Sign in from an empty form, on a machine whose disk keeps the session.
    /// Its list follows without a key, so whoever takes that already listens:
    /// the listener returned, for `more` requests.
    pub(super) fn sign_in_on_disk(&mut self, code: &str, more: u32) -> Result<Listener, String> {
        let Place {
            root, container, ..
        } = self.place;
        self.sign_in_with(code, || account_mock::listen(root, container, 1 + more))
    }

    /// The same, with a listener that also sends real drivers.
    pub(super) fn sign_in_for_drivers(
        &mut self,
        code: &str,
        more: u32,
    ) -> Result<Listener, String> {
        let Place {
            root, container, ..
        } = self.place;
        self.sign_in_with(code, || {
            account_mock::listen_any_bytes(root, container, 1 + more)
        })
    }

    fn sign_in_with(
        &mut self,
        code: &str,
        listen: impl FnOnce() -> Result<Listener, String>,
    ) -> Result<Listener, String> {
        self.type_licence(code)?;
        let mut server = listen()?;
        let mark = self.mark();
        self.keys("\n")?;
        server
            .answer_next(Reply::Grant, SIGN_IN_TIMEOUT)?
            .is_login(code)?;
        self.outcome(mark, "setup: sign-in Accepted")?;
        self.observer.wait_line("session: saved", Instant::now())?;
        Ok(server)
    }

    /// The same, and the service takes the list.
    pub(super) fn sign_in_and_list(&mut self, code: &str) -> Result<(), String> {
        let server = self.sign_in_on_disk(code, 1)?;
        self.answer_list(server, Reply::Preparing)?;
        self.list_taken(1)
    }

    /// The service gets the list and answers `reply`. The screen is looked at
    /// before the answer: once the list arrived nothing holds it.
    fn answer_list(&mut self, mut server: Listener, reply: Reply) -> Result<(), String> {
        let request = server.request(SIGN_IN_TIMEOUT)?;
        self.arrived(&request)?;
        server.finish(reply, &request)
    }

    /// What arrived is what the screen shows: the only device of QEMU's without
    /// a driver.
    fn arrived(&mut self, request: &Request) -> Result<(), String> {
        let devices = request.is_list(account_mock::credential())?;
        if devices != [account_mock::VGA] {
            return Err(format!("this was sent: {devices:?}"));
        }
        let wanted = [
            "dispositivos sin driver",
            "Video           1234:1111  1af4:1100",
            "03.00.00  02",
            "Se envian 1 de 1.",
            "USB no se envian",
            "Enviando la lista...",
        ];
        self.expect("what was sent", &wanted)?;
        self.picture("account-list")
    }

    /// Leave the monitor to somebody else: QEMU serves one connection.
    pub(super) fn leave(self) -> &'a mut Observer {
        self.observer
    }

    /// `key` on the screen before sends the list, or sends it again.
    fn send_list(&mut self, key: &str, reply: Reply, outcome: &str) -> Result<(), String> {
        let server = account_mock::listen(self.place.root, self.place.container, 1)?;
        let mark = self.mark();
        self.keys(key)?;
        self.answer_list(server, reply)?;
        self.outcome(mark, outcome)?;
        println!("account: {reply:?}: {outcome}");
        Ok(())
    }

    /// The service took the list of `count` devices, which no key sent. None is
    /// needed to go on either, so whoever calls this sees what comes next.
    pub(super) fn list_taken(&mut self, count: usize) -> Result<(), String> {
        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        self.observer.wait_line("setup: list Accepted", deadline)?;
        let sent = format!("setup: {count} devices to send");
        self.observer.wait_line(&sent, Instant::now())?;
        let plural = if count == 1 { "" } else { "s" };
        let step = format!("step: [listo] Lista enviada ({count} dispositivo{plural})");
        self.observer
            .wait_line(&step, Instant::now() + KEY_STEP_TIMEOUT)
    }

    /// The service fails when the list arrives, and Escape goes on without it,
    /// as the help says.
    pub(super) fn go_on_without_the_list(&mut self) -> Result<(), String> {
        self.send_list("\n", Reply::Status(500), "setup: list ServerError(500)")?;
        self.escape_from_the_list("El servidor respondio con un error")
    }

    fn escape_from_the_list(&mut self, why: &str) -> Result<(), String> {
        self.expect(
            "list not sent",
            &[why, "R: reintentar   Esc: seguir sin enviarla"],
        )?;
        self.command("sendkey esc")
    }

    /// Nobody can be reached: the console tries to send the list by itself, says
    /// why it could not, and Escape goes on.
    pub(super) fn list_finds_nobody(&mut self) -> Result<(), String> {
        self.outcome(0, "setup: list NoServer")?;
        self.escape_from_the_list("No se encontro api.nidevaina.com")
    }

    /// The service does not know the credential any more: go to sign in again.
    fn refused_list(&mut self) -> Result<(), String> {
        self.send_list("\n", Reply::Status(401), "setup: list Rejected")?;
        let offer = [
            "Tu sesion ya no es valida",
            "R: reintentar, con otro inicio de sesion",
            "Esc: seguir sin enviarla",
        ];
        self.expect("session refused", &offer)?;
        self.keys("r")?;
        self.expect("again", &["Correo:  _", "Esc: seguir sin cambiarla"])
    }

    /// The first session is refused, and `code` gives another.
    pub(super) fn sign_in_again(&mut self, code: &str) -> Result<(), String> {
        self.refused_list()?;
        self.sign_in(code)
    }

    /// Going on without signing in again does not send the list once more.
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
        self.expect(
            "cut connection",
            &["No llego la respuesta", "R: reintentar", HIDDEN],
        )?;
        // The code was spent, as the message warns.
        self.exchange("r", Reply::Status(401), "setup: sign-in Rejected")?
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
        self.granted(SECOND)
    }
}

/// The code once it was sent.
const HIDDEN: &str = "Codigo:  ******";

/// The desktop starts empty, its menu lists every program that a person opens,
/// and the first of them opens in a tab, if there is any.
pub(super) fn tabs<'a>(bench: Bench<'a>, observer: &'a mut Observer) -> Result<Desk<'a>, String> {
    let mut desk = Desk::start(bench, observer)?;
    desk.home()?;
    desk.open_menu("menu")?;
    desk.nothing_started()?;
    if desk
        .shown
        .menu
        .as_ref()
        .is_some_and(|menu| menu.rows.is_empty())
    {
        desk.key("esc")?;
        desk.shown.menu = None;
        desk.look("menu-closed")?;
        return Ok(desk);
    }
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
            if case.card.works() {
                "Red: tarjeta detectada."
            } else {
                "Red: ninguna tarjeta compatible."
            },
            if matches!(case.card, Card::Unknown(_)) {
                "Dispositivos sin driver: 2"
            } else {
                "Dispositivos sin driver: 1"
            },
            "Video           1234:1111",
        ],
    )?;
    match case.card {
        Card::Usual | Card::None => {}
        Card::Driven(..) => {
            // Only the card is new: the other boots try every answer.
            console.sign_in(GOOD)?;
            console.send_list("\n", Reply::Preparing, "setup: list Accepted")?;
            return console.list_taken(1);
        }
        Card::Unknown(_) => {
            console.type_licence(GOOD)?;
            let mark = console.mark();
            console.keys("\n")?;
            console.outcome(mark, "setup: sign-in NoCard")?;
            return console.expect("no network", &["No hay red", HIDDEN]);
        }
    }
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
    if case.card.works() {
        console.cancel_a_sign_in()?;
        console.every_answer()?;
        console.send_list("\n", Reply::Cut, "setup: list NoAnswer")?;
        let retry = [
            "No llego la respuesta",
            "error    Lista sin enviar",
            "R: reintentar   Esc: seguir sin enviarla",
        ];
        console.expect("cut list", &retry)?;
        // Without a new sign-in.
        console.send_list("r", Reply::Preparing, "setup: list Accepted")?;
        console.list_taken(1)?;
        let rest = [
            "listo    Lista enviada (1 dispositivo)",
            "Enter: usar otra cuenta",
        ];
        console.expect("at rest", &rest)?;
        // Another account, or not: the same list is not sent again.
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
    fn a_card_takes_the_place_of_the_usual_one() {
        let usual = ["-netdev", "user,id=net0", "-device", "e1000,netdev=net0"];
        let with = |card: Card| {
            let mut args = usual.map(String::from).to_vec();
            card.replace(&mut args).unwrap();
            args
        };
        assert_eq!(with(Card::Usual), usual);
        assert_eq!(
            with(Card::Driven("rtl8139", &[]))[3],
            "rtl8139,romfile=,netdev=net0"
        );
        // `boot` takes the network away and the card stays.
        assert_eq!(
            without_network(with(Card::Unknown("pcnet"))),
            ["-device", "pcnet,romfile=", "-nic", "none"]
        );
        assert!(Card::Unknown("pcnet").replace(&mut []).is_err());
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
