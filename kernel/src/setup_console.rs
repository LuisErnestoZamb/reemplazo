//! The account console. It opens before the desktop on a system nobody has
//! signed in to (issue #35), or with devices without a driver that the service
//! was not told about yet. It is also all a machine shows when its screen cannot
//! hold the graphical desktop (issue #34).
//!
//! In that last case it shows on a text screen, and on a graphics screen `fb`
//! can draw on but the desktop does not fit. In a graphics mode `fb` refuses,
//! nothing shows.
//!
//! It takes the account's email and code, exchanges them with the service, and
//! then sends the list of devices without a driver, without asking (operator,
//! ledger D-63). It shows what it sends. Only the sign-in is mandatory:
//! nothing about the list keeps anybody out of the desktop.
//!
//! What is typed goes straight into the text cells and never through
//! `serial_println!`, which also feeds the serial port, the persistent log and
//! the network log. The code is covered with asterisks once it is sent. The email
//! stays readable: it is what somebody has to check when the service says no.
//!
//! On a boot with remote access (`crate::services`) the service runs while this
//! console waits for a key, and not while it uses the network or the disk.
//! Nobody gets a picture of this screen (`crate::screenshot`).

use alloc::vec::Vec;
use core::fmt::Write as _;

use driver_wire::record::Choice;
use driver_wire::request::{MAX_DEVICES, PciId};
use mmpolicy::setup::{
    Form, Input, List, ListAction, ListInput, ListStep, Outcome, Problem, Screen, Step, is_retry,
    tail,
};
use mmpolicy::steps::{Kind, Mark, Step as Doing, Task};

use crate::keyboard::Key;
use crate::netstack::{self, Stack};
use crate::userland::{socket, turn};
use crate::{account, clock, drivers, keyboard, pci, session, steplog, vga};

pub(crate) const NORMAL: u8 = 0x07;
pub(crate) const BRIGHT: u8 = 0x0F;
pub(crate) const GOOD: u8 = 0x0A;
pub(crate) const BAD: u8 = 0x0C;

/// First row of the device list.
const LIST_ROW: usize = 13;
/// Steps shown of what the system is doing, above the key help.
const STEPS: usize = 6;
/// Rows that the steps take, with their title and an empty one below.
const STEP_ROWS: usize = STEPS + 2;
/// The longest that one request may take. Each step has its own limit, but a
/// bad network can use up several.
const ATTEMPT_MS: u64 = 60_000;
/// Column where a field's text starts.
const FIELD_X: usize = 10;

/// One screen row being written, left to right.
pub(crate) struct Row {
    pub(crate) x: usize,
    y: usize,
    attr: u8,
}

impl Row {
    pub(crate) fn at(x: usize, y: usize, attr: u8) -> Self {
        Row { x, y, attr }
    }

    pub(crate) fn put(&mut self, glyph: u8) {
        // Off the right edge `put_cell` writes nothing.
        vga::put_cell(self.x, self.y, glyph, self.attr);
        self.x += 1;
    }

    /// Blank what is left of the row.
    pub(crate) fn finish(mut self, cols: usize) {
        self.attr = NORMAL;
        while self.x < cols {
            self.put(b' ');
        }
    }
}

impl core::fmt::Write for Row {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for byte in text.bytes() {
            self.put(byte);
        }
        Ok(())
    }
}

/// Is there something to do here before the desktop? Without a network nothing
/// can be sent, so then only a missing session counts.
pub(crate) fn is_needed(stack: Option<&Stack>) -> bool {
    !session::exists() || (stack.is_some_and(|stack| stack.dev.has_link()) && is_list_new())
}

/// Are there devices to send? Not when exactly these were sent already, or when
/// somebody said no to them on an older system, which asked.
fn is_list_new() -> bool {
    let sendable = Missing::find().sendable;
    !sendable.is_empty() && session::choice(&sendable).is_none()
}

/// Run the console. `desktop` says that the desktop comes next: then it returns
/// once there is a session. There is no other way past the sign-in, and Escape
/// restarts the machine, or while the service is being asked stops that.
///
/// `network`: a card is registered with [`socket::register`].
pub(crate) fn run(network: bool, desktop: bool) {
    // On a graphics screen too small or too large for the desktop, the text
    // cells reach the panel through the mirror.
    crate::fb::enable_mirror();
    #[cfg(feature = "lane-account")]
    serial_println!("{}", account::LANE_MARK);
    // The last line the log writes: from here on the screen is the form's.
    serial_println!("SETUP_CONSOLE_OK");
    vga::set_owned(true);
    let mut next = Screen::first(session::exists(), network && is_list_new());
    loop {
        next = match next {
            Screen::SignIn => {
                let signed_in = sign_in(network, desktop);
                Screen::after_sign_in(signed_in, network && is_list_new())
            }
            Screen::List if network => Screen::after_list(send_list()),
            // Nothing can be sent without a network.
            Screen::List | Screen::Leave => {
                if desktop {
                    wait_for_services();
                    vga::clear_screen();
                    vga::set_owned(false);
                    return;
                }
                rest(network);
                Screen::SignIn
            }
        };
    }
}

/// The next key pressed.
fn wait_key() -> Key {
    loop {
        vga::idle_flush();
        if let Some(key) = keyboard::next_event() {
            return key;
        }
        if !turn::from_boot() {
            crate::power::idle();
        }
    }
}

/// Wait until no remote command is half done. From then to the next
/// [`wait_key`] this console has the network, the disk and the deep stack to
/// itself.
fn wait_for_services() {
    while netstack::in_use() {
        if !turn::from_boot() {
            crate::power::idle();
        }
    }
}

/// Ask the service through `f`, for as long as one attempt may take.
fn ask(f: impl FnOnce(&mut Stack) -> Outcome) -> Outcome {
    vga::idle_flush();
    wait_for_services();
    // The timer keeps off the stack too.
    netstack::hold(true);
    let (outcome, cancelled) = netstack::cancellable(ATTEMPT_MS, || {
        socket::with_stack(f).unwrap_or(Outcome::NoCard)
    });
    netstack::hold(false);
    // Keys typed while it was busy were not meant for what comes next.
    while keyboard::next_event().is_some() {}
    outcome.or_cancelled(cancelled)
}

/// Returns with a session: `true` for a new one, and `false` for the one there
/// was, when the user leaves.
fn sign_in(network: bool, desktop: bool) -> bool {
    // Somebody whose old session is no longer good may go on with it.
    let optional = session::exists();
    let mut form = Form::new();
    vga::clear_screen();
    draw(&form, network, desktop, optional);
    loop {
        let input = match wait_key() {
            Key::Esc if optional => {
                // Nobody may find what was typed in part, here or on the panel.
                form.wipe();
                vga::clear_screen();
                return false;
            }
            Key::Esc => {
                form.wipe();
                crate::power::reboot();
            }
            Key::Char(c) => Input::Char(c),
            Key::Backspace | Key::Delete => Input::Backspace,
            Key::Enter | Key::Tab => Input::Enter,
            _ => continue,
        };
        let send = form.apply(input, clock::now_ms());
        if send {
            steplog::push(Doing::SigningIn);
        }
        draw(&form, network, desktop, optional);
        if !send {
            continue;
        }
        let outcome = if network {
            ask(|stack| account::login(stack, form.email.as_bytes(), form.code.as_bytes()))
        } else {
            Outcome::NoCard
        };
        serial_println!("setup: sign-in {outcome:?}");
        steplog::push(match outcome {
            Outcome::Accepted => Doing::SignedIn,
            _ => Doing::Failed(Task::SignIn, outcome),
        });
        form.finish(outcome, clock::now_ms());
        draw(&form, network, desktop, optional);
        if form.step == Step::Done {
            // The code is spent: they have to know that they need another.
            while !session::is_saved() && !matches!(wait_key(), Key::Enter) {}
            return true;
        }
    }
}

/// Without a desktop to go to. Returns to sign in with another account.
fn rest(network: bool) {
    let mut form = Form::new();
    form.finish(Outcome::Accepted, 0);
    vga::clear_screen();
    draw(&form, network, false, false);
    if let Some((_, rows)) = vga::dims() {
        let keys = "Enter: usar otra cuenta   Esc: reiniciar";
        line(rows.saturating_sub(1), NORMAL, keys);
    }
    loop {
        match wait_key() {
            Key::Enter => return,
            Key::Esc => crate::power::reboot(),
            _ => {}
        }
    }
}

/// Show the list and send it at once: no key is needed, not even to go on once
/// it arrived. `true` when the user wants to sign in again first.
fn send_list() -> bool {
    let missing = Missing::find();
    let mut list = List::new();
    let mut top = 0;
    vga::clear_screen();
    serial_println!("setup: {} devices to send", missing.sendable.len());
    let mut action = ListAction::Send;
    loop {
        match action {
            ListAction::Nothing => {}
            ListAction::Send => {
                steplog::push(Doing::SendingList);
                draw_list(&list, &missing, top);
                let outcome = ask(|stack| {
                    session::with(|session| {
                        account::send_list(stack, session.credential, &missing.sendable)
                    })
                    .unwrap_or(Outcome::Rejected)
                });
                if outcome == Outcome::Accepted {
                    session::choose(Choice::Sent, &missing.sendable);
                }
                serial_println!("setup: list {outcome:?}");
                steplog::push(match outcome {
                    Outcome::Accepted => Doing::ListSent(missing.sendable.len()),
                    _ => Doing::Failed(Task::List, outcome),
                });
                if list.finish(outcome, clock::now_ms()) == ListAction::Leave {
                    return false;
                }
            }
            ListAction::Leave => return false,
            ListAction::SignIn => return true,
        }
        top = draw_list(&list, &missing, top);
        vga::idle_flush();
        let input = match wait_key() {
            Key::Up => {
                top = top.saturating_sub(1);
                action = ListAction::Nothing;
                continue;
            }
            Key::Down => {
                top += 1;
                action = ListAction::Nothing;
                continue;
            }
            Key::Enter => ListInput::Retry,
            Key::Char(c) if is_retry(c) => ListInput::Retry,
            Key::Esc => ListInput::Escape,
            _ => ListInput::Other,
        };
        action = list.apply(input, clock::now_ms());
    }
}

/// Write one line of the form, up to the right edge.
fn line(y: usize, attr: u8, text: &str) {
    line_of(y, attr, format_args!("{text}"));
}

fn line_of(y: usize, attr: u8, text: core::fmt::Arguments<'_>) {
    let Some((cols, _)) = vga::dims() else {
        return;
    };
    let mut row = Row::at(1, y, attr);
    let _ = row.write_fmt(text);
    row.finish(cols);
}

fn draw(form: &Form, network: bool, desktop: bool, optional: bool) {
    let Some((cols, rows)) = vga::dims() else {
        return;
    };
    line(1, BRIGHT, "reemplazo - configuracion inicial");
    line(
        3,
        NORMAL,
        if desktop {
            "Inicia sesion para entrar en el sistema."
        } else {
            "Este equipo todavia no puede mostrar el escritorio."
        },
    );
    line(
        4,
        NORMAL,
        "Escribe el correo de tu licencia y su codigo, que sirve una sola vez.",
    );
    let typing = form.step == Step::Email;
    // Room for the cursor. A longer address shows its end.
    let email = tail(form.email.as_bytes(), cols.saturating_sub(FIELD_X + 1));
    field(6, "Correo:", email, false, typing, cols);
    let typing = form.step == Step::Code;
    // The code: readable while it is typed, and covered from then on.
    let covered = matches!(form.step, Step::Ready | Step::Done);
    field(7, "Codigo:", form.code.as_bytes(), covered, typing, cols);

    match (form.problem, form.step) {
        (Some(Problem::EmailCharacter), _) => {
            line(
                9,
                BAD,
                "Un correo no lleva ese caracter, o ya es demasiado largo.",
            );
        }
        (Some(Problem::Email), _) => {
            line(9, BAD, "Revisa el correo: debe ser como nombre@dominio.com");
        }
        (Some(Problem::Character), _) => {
            line(
                9,
                BAD,
                "Los codigos no llevan ese caracter, ni I, O, 0 o 1.",
            );
        }
        (Some(Problem::Short), _) => line(9, BAD, "Faltan caracteres: el codigo tiene 6."),
        (Some(Problem::Wait(seconds)), _) => wait_line(9, seconds),
        (Some(Problem::SignIn(outcome)), _) => outcome_line(9, outcome, SIGN_IN_WORDS),
        (None, Step::Ready) => line(9, NORMAL, "Comprobando la licencia..."),
        (None, Step::Done) if session::is_saved() => line(9, GOOD, "Cuenta verificada."),
        (None, Step::Done) => line(
            9,
            BAD,
            "Cuenta verificada, pero la sesion no se pudo guardar en el disco: al",
        ),
        // The layout is the American one, whatever is printed on the keys.
        (None, Step::Email) => line(9, NORMAL, "La @ se escribe con Mayusculas+2."),
        (None, Step::Code) => line(9, NORMAL, ""),
    }
    if form.step == Step::Done && !session::is_saved() {
        line(10, BAD, "reiniciar hara falta un codigo nuevo.");
    } else {
        line(
            10,
            NORMAL,
            if network {
                "Red: tarjeta detectada."
            } else if has_known_card() {
                // sky2 comes up only with a link.
                "Red: sin conexion. Revisa el cable y reinicia."
            } else {
                "Red: ninguna tarjeta compatible."
            },
        );
    }
    devices(cols, rows);
    draw_steps(cols, rows);
    let escape = if optional {
        "seguir sin cambiarla"
    } else {
        "reiniciar"
    };
    let keys = match form.step {
        Step::Ready if form.problem.is_none() => format_args!("Esc: cancelar"),
        Step::Ready => format_args!("R: reintentar   Retroceso: corregir   Esc: {escape}"),
        Step::Done => format_args!("Enter: continuar"),
        Step::Code if form.code.as_bytes().is_empty() => {
            format_args!("Enter: continuar   Retroceso: volver al correo   Esc: {escape}")
        }
        Step::Email | Step::Code => format_args!("Enter: continuar   Esc: {escape}"),
    };
    line_of(rows.saturating_sub(1), NORMAL, keys);
}

/// What the two uses of the service say differently.
#[derive(Clone, Copy)]
struct Words {
    rejected: &'static str,
    no_answer: &'static str,
    cancelled: &'static str,
}

const SIGN_IN_WORDS: Words = Words {
    rejected: "El correo o el codigo no son correctos, o el codigo ya se uso.",
    no_answer: "No llego la respuesta. Reintenta; si dice que ya se uso, pide otro codigo.",
    cancelled: "Cancelado. No se ha enviado nada.",
};
const LIST_WORDS: Words = Words {
    rejected: "Tu sesion ya no es valida: hay que iniciar sesion otra vez para enviarla.",
    no_answer: "No llego la respuesta. Se puede reintentar.",
    cancelled: "Cancelado. La lista no se ha enviado.",
};

fn outcome_line(y: usize, outcome: Outcome, words: Words) {
    let text = match outcome {
        Outcome::Rejected => words.rejected,
        Outcome::TooMany(seconds) => {
            return line_of(
                y,
                BAD,
                format_args!("Demasiados intentos. Espera {seconds} segundos y reintenta."),
            );
        }
        Outcome::Unavailable(seconds) => {
            return line_of(
                y,
                BAD,
                format_args!("El servidor no esta disponible. Reintenta en {seconds} segundos."),
            );
        }
        Outcome::NoCard => "No hay red: no se puede comprobar la cuenta en este equipo.",
        Outcome::NoAddress => "La red no dio una direccion a este equipo. Revisa el cable.",
        Outcome::NoServer => "No se encontro api.nidevaina.com. Revisa la conexion a internet.",
        Outcome::NoSecureConnection => {
            "No hubo una conexion segura. Revisa la red y la fecha del equipo."
        }
        Outcome::NoAnswer => words.no_answer,
        Outcome::NoSession => {
            "La respuesta no sirve y el codigo puede estar gastado. Pide otro codigo."
        }
        Outcome::ServerError(_) => "El servidor respondio con un error. Intentalo mas tarde.",
        Outcome::Cancelled => words.cancelled,
        Outcome::Accepted => "",
    };
    line(y, BAD, text);
}

fn wait_line(y: usize, seconds: u32) {
    line_of(
        y,
        BAD,
        format_args!("Todavia no: el servidor pide esperar {seconds} segundos mas."),
    );
}

/// The devices without a driver.
struct Missing {
    /// With what is sent of each, or `None` when it is not sent.
    all: Vec<(&'static ::pci::Device, Option<PciId>)>,
    sendable: Vec<PciId>,
}

impl Missing {
    fn find() -> Self {
        let mut sendable = Vec::new();
        let all = missing()
            .map(|dev| {
                let id = drivers::service_id(dev).filter(|_| sendable.len() < MAX_DEVICES);
                sendable.extend(id);
                (dev, id)
            })
            .collect();
        Missing { all, sendable }
    }
}

/// Draw the list from `top` on, and how sending it goes. Returns the `top` it
/// used, which never leaves empty rows at the end.
fn draw_list(list: &List, missing: &Missing, top: usize) -> usize {
    let Some((cols, rows)) = vga::dims() else {
        return 0;
    };
    line(1, BRIGHT, "reemplazo - dispositivos sin driver");
    line(
        3,
        NORMAL,
        "Esta lista se envia a tu cuenta para pedir los drivers que faltan.",
    );
    line(
        4,
        NORMAL,
        "Va solo lo que se ve aqui: ni numeros de serie ni direcciones MAC.",
    );
    const FIRST: usize = 7;
    line(
        FIRST - 1,
        BRIGHT,
        "  Tipo            Modelo     Fabricante del equipo  Clase     Revision",
    );
    // Below it: how many there are, what is not sent, a message and the keys.
    // Below that, the steps.
    let room = rows.saturating_sub(FIRST + 6 + STEP_ROWS).max(1);
    let top = top.min(missing.all.len().saturating_sub(room));
    for at in 0..room {
        let y = FIRST + at;
        match missing.all.get(top + at) {
            None => line(y, NORMAL, ""),
            Some((dev, Some(id))) => line_of(
                y,
                NORMAL,
                format_args!(
                    "  {:<15} {:04x}:{:04x}  {:04x}:{:04x}              {:02x}.{:02x}.{:02x}  {:02x}",
                    kind(dev),
                    id.vendor,
                    id.device,
                    id.subsystem_vendor,
                    id.subsystem,
                    id.class,
                    id.subclass,
                    id.prog_if,
                    id.revision
                ),
            ),
            Some((dev, None)) => line_of(
                y,
                NORMAL,
                format_args!(
                    "  {:<15} {:04x}:{:04x}  (no se envia)",
                    kind(dev),
                    dev.vendor_id,
                    dev.device_id
                ),
            ),
        }
    }
    let y = FIRST + room;
    let shown = missing.all.len().min(top + room);
    if missing.all.len() > room {
        line_of(
            y,
            NORMAL,
            format_args!(
                "Del {} al {} de {}. Flechas: ver los demas.",
                top + 1,
                shown,
                missing.all.len()
            ),
        );
    } else {
        line(y, NORMAL, "");
    }
    line_of(
        y + 1,
        NORMAL,
        format_args!(
            "Se envian {} de {}. Los dispositivos USB no se envian todavia.",
            missing.sendable.len(),
            missing.all.len()
        ),
    );
    match (list.wait_s, list.step) {
        (Some(seconds), _) => wait_line(y + 3, seconds),
        (None, ListStep::Sending) => line(y + 3, NORMAL, "Enviando la lista..."),
        (None, ListStep::Failed(outcome)) => outcome_line(y + 3, outcome, LIST_WORDS),
        (None, ListStep::SignInAgain) => outcome_line(y + 3, Outcome::Rejected, LIST_WORDS),
    }
    let keys = match list.step {
        ListStep::Sending => "Esc: cancelar",
        ListStep::Failed(_) => "R: reintentar   Esc: seguir sin enviarla",
        ListStep::SignInAgain => {
            "R: reintentar, con otro inicio de sesion   Esc: seguir sin enviarla"
        }
    };
    draw_steps(cols, rows);
    line(rows.saturating_sub(1), NORMAL, keys);
    top
}

/// What the system is doing and what it did last, the newest at the bottom.
fn draw_steps(cols: usize, rows: usize) {
    // The last row is the key help's.
    let title = rows.saturating_sub(1 + STEP_ROWS);
    line(title, BRIGHT, "Que esta haciendo el sistema:");
    let mut y = title + 1;
    steplog::last(STEPS, |mark, step| {
        let mut row = Row::at(1, y, NORMAL);
        row.attr = match mark {
            Mark::Running => BRIGHT,
            Mark::Past => NORMAL,
            Mark::Done => GOOD,
            Mark::Error => BAD,
        };
        let _ = write!(row, "{:<8} ", mark.word());
        if mark != Mark::Running {
            row.attr = NORMAL;
        }
        let _ = write!(row, "{step}");
        row.finish(cols);
        y += 1;
    });
    while y <= title + STEPS {
        line(y, NORMAL, "");
        y += 1;
    }
}

/// Is there a wired card this kernel has a driver for?
fn has_known_card() -> bool {
    pci::boot_scan()
        .devices
        .iter()
        .flatten()
        .any(|dev| (dev.class, dev.subclass) == (0x02, 0x00) && !drivers::is_missing(dev))
}

fn field(y: usize, label: &str, text: &[u8], covered: bool, typing: bool, cols: usize) {
    let mut row = Row::at(1, y, NORMAL);
    let _ = row.write_str(label);
    row.attr = BRIGHT;
    while row.x < FIELD_X {
        row.put(b' ');
    }
    for &byte in text {
        row.put(if covered { b'*' } else { byte });
    }
    if typing {
        row.put(b'_');
    }
    row.finish(cols);
}

fn missing() -> impl Iterator<Item = &'static ::pci::Device> {
    pci::boot_scan()
        .devices
        .iter()
        .flatten()
        .filter(|dev| drivers::is_missing(dev))
}

/// The devices without a driver, as many as fit above the steps.
fn devices(cols: usize, rows: usize) {
    let count = missing().count();
    let mut row = Row::at(1, LIST_ROW - 1, NORMAL);
    let _ = write!(row, "Dispositivos sin driver: {count}");
    row.finish(cols);
    let room = rows.saturating_sub(LIST_ROW + 1 + STEP_ROWS);
    // When they do not all fit, the last row says how many are left out.
    let shown = if count > room {
        room.saturating_sub(1)
    } else {
        count
    };
    for (i, dev) in missing().take(shown).enumerate() {
        let mut row = Row::at(3, LIST_ROW + i, NORMAL);
        let _ = write!(
            row,
            "{:<15} {:04x}:{:04x}",
            kind(dev),
            dev.vendor_id,
            dev.device_id
        );
        row.finish(cols);
    }
    if count > shown {
        let mut row = Row::at(3, LIST_ROW + shown, NORMAL);
        let _ = write!(row, "y {} mas", count - shown);
        row.finish(cols);
    }
}

fn kind(dev: &::pci::Device) -> Kind {
    Kind {
        class: dev.class,
        subclass: dev.subclass,
    }
}
