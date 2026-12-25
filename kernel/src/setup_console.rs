//! The account console. It opens before the desktop on a system nobody has
//! signed in to (issue #35), and it is all a machine shows when its screen
//! cannot hold the graphical desktop (issue #34).
//!
//! In the second case it shows on a text screen, and on a graphics screen `fb` can draw on but
//! the desktop does not fit. In a graphics mode `fb` refuses, nothing shows.
//!
//! It asks for the account's email and token, checks them with the account
//! service and lists the devices that have no driver. The list is not sent yet:
//! that part of the service is still to be defined (issue #35), and the screen
//! says so.
//!
//! What is typed goes straight into the text cells and never through
//! `serial_println!`, which also feeds the serial port, the persistent log and
//! the network log. The token is shown as asterisks.

use core::fmt::Write as _;

use mmpolicy::setup::{Form, Input, Outcome, Problem, Step, tail};

use crate::keyboard::Key;
use crate::netstack::{self, Stack};
use crate::{account, drivers, keyboard, pci, vga};

pub(crate) const NORMAL: u8 = 0x07;
pub(crate) const BRIGHT: u8 = 0x0F;
pub(crate) const GOOD: u8 = 0x0A;
pub(crate) const BAD: u8 = 0x0C;

/// First row of the device list.
const LIST_ROW: usize = 13;
/// The longest that one attempt to sign in may take. Each step has its own
/// limit, but a bad network can use up several.
const SIGN_IN_MS: u64 = 60_000;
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

/// Run the console. `desktop` says that the desktop comes next: then it returns
/// once the service accepted the account. There is no other way past it, and
/// Escape restarts the machine, or while an account is being checked stops that.
pub(crate) fn run(mut stack: Option<&mut Stack>, desktop: bool) {
    let network = stack.is_some();
    // On a graphics screen too small or too large for the desktop, the text
    // cells reach the panel through the mirror.
    crate::fb::enable_mirror();
    // The last line the log writes: from here on the screen is the form's.
    serial_println!("SETUP_CONSOLE_OK");
    vga::set_owned(true);
    vga::clear_screen();
    let mut form = Form::new();
    draw(&form, network, desktop);
    loop {
        vga::idle_flush();
        let Some(key) = keyboard::next_event() else {
            crate::power::idle();
            continue;
        };
        let input = match key {
            Key::Esc => {
                form.token.wipe();
                crate::power::reboot();
            }
            Key::Char(c) => Input::Char(c),
            Key::Backspace | Key::Delete => Input::Backspace,
            Key::Enter | Key::Tab => Input::Enter,
            _ => continue,
        };
        let sign_in = form.apply(input);
        draw(&form, network, desktop);
        if sign_in {
            vga::idle_flush();
            let outcome = match stack.as_deref_mut() {
                Some(stack) => {
                    let (outcome, cancelled) = netstack::cancellable(SIGN_IN_MS, || {
                        account::login(stack, form.email.as_bytes(), form.token.as_bytes())
                    });
                    // The answer may have come just before the key.
                    if cancelled && outcome != Outcome::Accepted {
                        Outcome::Cancelled
                    } else {
                        outcome
                    }
                }
                None => Outcome::NoCard,
            };
            serial_println!("setup: sign-in {outcome:?}");
            serial_println!("SETUP_SIGN_IN_DONE"); // `cargo xtask videotest` waits for it
            form.finish(outcome);
            // Keys typed while it was busy were not meant for the next field.
            while keyboard::next_event().is_some() {}
            if desktop && form.step == Step::Done {
                vga::clear_screen();
                vga::set_owned(false);
                return;
            }
            draw(&form, network, desktop);
        }
    }
}

fn draw(form: &Form, network: bool, desktop: bool) {
    let Some((cols, rows)) = vga::dims() else {
        return;
    };
    let line = |y: usize, attr: u8, text: &str| {
        let mut row = Row::at(1, y, attr);
        let _ = row.write_str(text);
        row.finish(cols);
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
        if desktop {
            "Escribe el correo y el token de tu cuenta."
        } else {
            "Escribe los datos de tu cuenta para pedir los drivers que faltan."
        },
    );

    // One column stays free for the cursor.
    let width = cols.saturating_sub(FIELD_X + 1);
    field(
        6,
        "Correo:",
        tail(form.email.as_bytes(), width),
        None,
        form.step == Step::Email,
        cols,
    );
    field(
        7,
        "Token:",
        tail(form.token.as_bytes(), width),
        Some(b'*'),
        form.step == Step::Token,
        cols,
    );

    let (attr, text) = match (form.problem, form.step) {
        (Some(Problem::Email), _) => (BAD, "Revisa el correo: debe ser como nombre@dominio.com"),
        (Some(Problem::EmptyToken), _) => (BAD, "Escribe el token."),
        (Some(Problem::SignIn(outcome)), _) => (BAD, sign_in_problem(outcome)),
        (None, Step::Ready) => (NORMAL, "Comprobando la cuenta..."),
        (None, Step::Done) => (
            GOOD,
            "Cuenta verificada. La lista de drivers aun no se puede enviar.",
        ),
        (None, _) => (NORMAL, ""),
    };
    line(9, attr, text);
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
    devices(cols, rows);
    line(
        rows.saturating_sub(1),
        NORMAL,
        match form.step {
            Step::Ready if form.problem.is_none() => "Esc: cancelar",
            Step::Ready => "Enter: reintentar   Retroceso: corregir   Esc: reiniciar",
            Step::Done => "Enter: usar otra cuenta   Esc: reiniciar",
            Step::Email | Step::Token => "Enter: continuar   Esc: reiniciar",
        },
    );
}

fn sign_in_problem(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Rejected => {
            "El servidor no acepto el correo o el token. Escribe el token otra vez."
        }
        Outcome::NoCard => "No hay red: no se puede comprobar la cuenta en este equipo.",
        Outcome::NoAddress => "La red no dio una direccion a este equipo. Revisa el cable.",
        Outcome::NoServer => "No se encontro api.nidevaina.com. Revisa la conexion a internet.",
        Outcome::NoSecureConnection => {
            "No hubo una conexion segura. Revisa la red y la fecha del equipo."
        }
        Outcome::ServerError(_) => "El servidor respondio con un error. Intentalo mas tarde.",
        Outcome::Cancelled => "Cancelado. La cuenta no se ha comprobado.",
        Outcome::Accepted => "",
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

fn field(y: usize, label: &str, text: &[u8], mask: Option<u8>, active: bool, cols: usize) {
    let mut row = Row::at(1, y, NORMAL);
    let _ = row.write_str(label);
    row.attr = BRIGHT;
    while row.x < FIELD_X {
        row.put(b' ');
    }
    for &byte in text {
        row.put(mask.unwrap_or(byte));
    }
    if active {
        row.put(b'_');
    }
    row.finish(cols);
}

/// The devices without a driver, as many as fit above the key help.
fn devices(cols: usize, rows: usize) {
    let missing = || {
        pci::boot_scan()
            .devices
            .iter()
            .flatten()
            .filter(|dev| drivers::is_missing(dev))
    };
    let count = missing().count();
    let mut row = Row::at(1, LIST_ROW - 1, NORMAL);
    let _ = write!(row, "Dispositivos sin driver: {count}");
    row.finish(cols);
    let room = rows.saturating_sub(LIST_ROW + 2);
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

fn kind(dev: &::pci::Device) -> &'static str {
    match (dev.class, dev.subclass) {
        (0x01, _) => "Disco",
        (0x02, 0x00) => "Red",
        (0x02, _) | (0x0D, _) => "Red inalambrica",
        (0x03, _) => "Video",
        (0x04, _) => "Audio",
        (0x0C, 0x00) => "FireWire",
        (0x0C, 0x03) => "USB",
        (0x0C, 0x05) => "SMBus",
        _ => "Otro",
    }
}
