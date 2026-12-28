//! What the system is doing for the person right now, as short lines: signing
//! in, sending the list of devices, and getting their drivers. This is the pure
//! part; `kernel/src/steplog.rs` keeps the one log and prints it.
//!
//! A line is made from a [`Step`] only, which has no room for text of anybody
//! else: no email, code, credential or name that the service sent can get into
//! the log. The texts are ASCII, as everything on the account console.

use core::fmt;

use crate::drivers::Reason;
use crate::setup::Outcome;

/// Steps the log keeps.
pub const STEPS_KEPT: usize = 16;
/// Columns of the longest line, its mark included, for builds of up to nine
/// digits. The screen cuts a longer one at its edge.
pub const LINE_MAX: usize = 78;
/// Bytes that hold any line of [`Steps::write_lines`], its line feed included.
pub const LINE_BYTES: usize = 96;
/// Bytes that hold every line at once.
pub const LOG_BYTES: usize = STEPS_KEPT * LINE_BYTES;

/// What a device is to a person, by its PCI class and subclass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    pub class: u8,
    pub subclass: u8,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `pad`, so that a table can give it a width.
        f.pad(match (self.class, self.subclass) {
            (0x01, _) => "Disco",
            (0x02, 0x00) => "Red",
            (0x02, _) | (0x0D, _) => "Red inalambrica",
            (0x03, _) => "Video",
            (0x04, _) => "Audio",
            (0x0C, 0x00) => "FireWire",
            (0x0C, 0x03) => "USB",
            (0x0C, 0x05) => "SMBus",
            _ => "Otro",
        })
    }
}

/// What a request to the service was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    SignIn,
    List,
    Drivers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    SigningIn,
    SignedIn,
    SendingList,
    /// With how many devices.
    ListSent(usize),
    /// A request that did not end well.
    Failed(Task, Outcome),
    /// The service is making drivers for this many devices.
    Preparing(usize),
    /// The service is asked again in these seconds.
    Retry(u32),
    Downloading(Kind, u64),
    /// The rest of a download comes later.
    Cut(Kind),
    Checking,
    /// On the disk. Nothing loads it yet (issue #46).
    Stored(Kind, u64),
    /// Checked, and it waits for the person to say yes or no. This closes the
    /// check, so that no line is still "running" while the person decides.
    Asked(Kind, u64),
    /// It passed every check and the disk did not take it: the next round or
    /// the next boot tries again.
    NotStored(Kind),
    /// Not used, for this reason.
    Refused(Kind, Reason),
    /// The service says that nobody will write one.
    Unsupported(Kind),
}

/// How a line is marked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Running,
    /// It was running, and what came of it is in a later line.
    Past,
    Done,
    Error,
}

impl Mark {
    pub const fn word(self) -> &'static str {
        match self {
            Mark::Running => "en curso",
            Mark::Past => "",
            Mark::Done => "listo",
            Mark::Error => "error",
        }
    }
}

impl Step {
    pub const fn mark(self) -> Mark {
        match self {
            Step::SigningIn
            | Step::SendingList
            | Step::Preparing(_)
            | Step::Retry(_)
            | Step::Downloading(..)
            | Step::Checking => Mark::Running,
            Step::SignedIn | Step::ListSent(_) | Step::Stored(..) | Step::Asked(..) => Mark::Done,
            Step::Failed(..)
            | Step::Cut(_)
            | Step::NotStored(_)
            | Step::Refused(..)
            | Step::Unsupported(_) => Mark::Error,
        }
    }

    /// Is it an action, which is news each time, and not a state that every
    /// question to the service finds again?
    const fn is_action(self) -> bool {
        matches!(
            self,
            Step::SigningIn | Step::SendingList | Step::Downloading(..) | Step::Checking
        )
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Step::SigningIn => f.write_str("Comprobando la cuenta..."),
            Step::SignedIn => f.write_str("Cuenta verificada"),
            Step::SendingList => f.write_str("Enviando la lista de dispositivos sin driver..."),
            Step::ListSent(1) => f.write_str("Lista enviada (1 dispositivo)"),
            Step::ListSent(count) => write!(f, "Lista enviada ({count} dispositivos)"),
            Step::Failed(task, outcome) => failed(f, task, outcome),
            Step::Preparing(1) => f.write_str("El servicio esta preparando 1 driver"),
            Step::Preparing(count) => write!(f, "El servicio esta preparando {count} drivers"),
            Step::Retry(seconds) => {
                write!(f, "Esperando al servicio, nuevo intento en {seconds} s")
            }
            Step::Downloading(kind, build) => {
                write!(f, "Descargando el driver de {kind} (version {build})...")
            }
            Step::Cut(kind) => write!(f, "Descarga sin terminar: {kind}. Sigue mas tarde"),
            Step::Checking => f.write_str("Comprobando la firma..."),
            Step::Stored(kind, build) => write!(f, "Guardado: {kind} (version {build})"),
            Step::Asked(kind, build) => {
                write!(f, "Comprobado, falta tu decision: {kind} (version {build})")
            }
            Step::NotStored(kind) => {
                write!(f, "Sin guardar: {kind}, el disco fallo. Se reintenta.")
            }
            Step::Refused(kind, reason) => write!(f, "Rechazado: {kind}, {}", why(reason)),
            Step::Unsupported(kind) => write!(f, "No habra driver para {kind}"),
        }
    }
}

fn failed(f: &mut fmt::Formatter<'_>, task: Task, outcome: Outcome) -> fmt::Result {
    f.write_str(match task {
        Task::SignIn => "Sin iniciar sesion: ",
        Task::List => "Lista sin enviar: ",
        Task::Drivers => "Sin respuesta util: ",
    })?;
    f.write_str(match outcome {
        Outcome::Rejected if task == Task::SignIn => "el correo o el codigo no valen",
        Outcome::Rejected => "la sesion ya no es valida",
        Outcome::TooMany(seconds) => {
            return write!(f, "demasiados intentos, espera {seconds} s");
        }
        Outcome::Unavailable(seconds) => {
            return write!(f, "servicio no disponible, espera {seconds} s");
        }
        Outcome::NoCard => "no hay tarjeta de red",
        Outcome::NoAddress => "la red no dio una direccion",
        Outcome::NoServer => "no se encontro el servicio",
        Outcome::NoSecureConnection => "no hubo conexion segura",
        Outcome::NoAnswer => "no llego la respuesta",
        // An acceptance is no failure; nothing makes a step of it.
        Outcome::NoSession | Outcome::Accepted => "la respuesta no sirve",
        Outcome::ServerError(_) => "el servicio respondio con un error",
        Outcome::Cancelled => "cancelado",
    })
}

fn why(reason: Reason) -> &'static str {
    match reason {
        Reason::None => "sin motivo",
        Reason::NoAnswer => "no llego la respuesta",
        Reason::SignIn => "la sesion ya no es valida",
        Reason::Service => "el servicio no lo entrega",
        Reason::NoKey => "este sistema no puede comprobar firmas",
        Reason::NoPlace => "el disco no tiene sitio para drivers",
        Reason::NoRoom => "no queda espacio en el disco",
        Reason::Disk => "el disco fallo",
        Reason::Size => "el tamano no es el anunciado",
        Reason::Revocations => "falta la lista de drivers retirados",
        Reason::Other => "no es el driver ofrecido",
        Reason::Format => "el archivo no es un driver",
        Reason::Key => "clave de firma desconocida",
        Reason::Signature => "la firma no es valida",
        Reason::System => "es para otra version del sistema",
        Reason::Device => "no es para este dispositivo",
        Reason::Revoked => "fue retirado",
        Reason::SetAside => "ya fallo en este equipo",
        Reason::Old => "es mas antiguo que el instalado",
        Reason::Damaged => "el archivo esta danado",
    }
}

/// The last [`STEPS_KEPT`] steps. It never allocates.
#[derive(Debug)]
pub struct Steps {
    ring: [Option<Step>; STEPS_KEPT],
    /// Where the next one goes.
    next: usize,
}

impl Steps {
    pub const fn new() -> Self {
        Steps {
            ring: [None; STEPS_KEPT],
            next: 0,
        }
    }

    /// The step `back` places before the newest.
    fn back(&self, back: usize) -> Option<Step> {
        if back >= STEPS_KEPT {
            return None;
        }
        self.ring[(self.next + STEPS_KEPT - 1 - back) % STEPS_KEPT]
    }

    /// Add a step. `false` when it says nothing new: the service is asked every
    /// minute, and the same answer must not push everything else out.
    pub fn push(&mut self, step: Step) -> bool {
        let last = self.back(0);
        if last == Some(step) {
            return false;
        }
        if matches!(last, Some(Step::Retry(_))) {
            if matches!(step, Step::Retry(_)) {
                self.ring[(self.next + STEPS_KEPT - 1) % STEPS_KEPT] = Some(step);
                return false;
            }
            if !step.is_action() && self.back(1) == Some(step) {
                return false;
            }
        }
        self.ring[self.next] = Some(step);
        self.next = (self.next + 1) % STEPS_KEPT;
        true
    }

    /// The newest `count`, oldest first, with how each is marked: only the
    /// newest can still be going on.
    pub fn last(&self, count: usize) -> impl Iterator<Item = (Mark, Step)> + '_ {
        (0..count.min(STEPS_KEPT)).rev().filter_map(|back| {
            let step = self.back(back)?;
            let mark = match step.mark() {
                Mark::Running if back > 0 => Mark::Past,
                mark => mark,
            };
            Some((mark, step))
        })
    }

    /// Write the newest lines that fit whole in `out`, oldest first, each as the
    /// console shows it: the mark in eight columns, a space, the text and a line
    /// feed. Returns the bytes written, and leaves the rest of `out` alone.
    pub fn write_lines(&self, out: &mut [u8]) -> usize {
        let mut fit = 0;
        let mut bytes = 0;
        for back in 0..STEPS_KEPT {
            // How long a line is does not depend on its place: the mark is padded.
            let Some(step) = self.back(back) else { break };
            let mut length = Length(0);
            let _ = write_line(&mut length, step.mark(), step);
            bytes += length.0;
            if bytes > out.len() {
                break;
            }
            fit += 1;
        }
        let mut lines = Lines { out, written: 0 };
        for (mark, step) in self.last(fit) {
            // It was measured, so it fits.
            let _ = write_line(&mut lines, mark, step);
        }
        lines.written
    }
}

fn write_line(to: &mut impl fmt::Write, mark: Mark, step: Step) -> fmt::Result {
    writeln!(to, "{:<8} {step}", mark.word())
}

struct Length(usize);

impl fmt::Write for Length {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0 += text.len();
        Ok(())
    }
}

struct Lines<'a> {
    out: &'a mut [u8],
    written: usize,
}

impl fmt::Write for Lines<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.written + text.len();
        let room = self.out.get_mut(self.written..end).ok_or(fmt::Error)?;
        room.copy_from_slice(text.as_bytes());
        self.written = end;
        Ok(())
    }
}

impl Default for Steps {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::string::{String, ToString};
    use std::vec::Vec;
    use std::{format, vec};

    use super::*;

    const AUDIO: Kind = Kind {
        class: 4,
        subclass: 3,
    };
    const WIFI: Kind = Kind {
        class: 2,
        subclass: 0x80,
    };

    fn texts(steps: &Steps, count: usize) -> Vec<String> {
        let line = |(mark, step): (Mark, Step)| format!("{}|{step}", mark.word());
        steps.last(count).map(line).collect()
    }

    #[test]
    fn a_person_reads_what_happened_in_order() {
        let mut steps = Steps::new();
        assert!(texts(&steps, 6).is_empty());
        for step in [
            Step::SendingList,
            Step::ListSent(3),
            Step::Downloading(AUDIO, 8),
            Step::Checking,
            Step::Stored(AUDIO, 8),
            Step::Refused(WIFI, Reason::Signature),
            Step::Retry(60),
        ] {
            assert!(steps.push(step));
        }
        assert_eq!(
            texts(&steps, 7),
            [
                "|Enviando la lista de dispositivos sin driver...",
                "listo|Lista enviada (3 dispositivos)",
                "|Descargando el driver de Audio (version 8)...",
                "|Comprobando la firma...",
                "listo|Guardado: Audio (version 8)",
                "error|Rechazado: Red inalambrica, la firma no es valida",
                "en curso|Esperando al servicio, nuevo intento en 60 s",
            ]
        );
        assert_eq!(texts(&steps, 2), texts(&steps, 7)[5..]);
        assert_eq!(texts(&steps, usize::MAX).len(), 7);
    }

    #[test]
    fn the_oldest_goes_when_it_is_full() {
        let mut steps = Steps::new();
        for build in 0..STEPS_KEPT as u64 * 2 + 3 {
            assert!(steps.push(Step::Stored(AUDIO, build)));
        }
        let kept: Vec<_> = steps.last(STEPS_KEPT).map(|(_, step)| step).collect();
        let newest = STEPS_KEPT as u64 * 2 + 3;
        let want: Vec<_> = (newest - STEPS_KEPT as u64..newest)
            .map(|build| Step::Stored(AUDIO, build))
            .collect();
        assert_eq!(kept, want);
    }

    fn read(steps: &Steps, len: usize) -> String {
        let mut out = vec![b'#'; len];
        let written = steps.write_lines(&mut out);
        assert!(out[written..].iter().all(|&b| b == b'#'));
        out.truncate(written);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_program_reads_the_lines_of_the_console_newest_last() {
        let mut steps = Steps::new();
        assert_eq!(read(&steps, LOG_BYTES), "");
        steps.push(Step::SendingList);
        steps.push(Step::ListSent(3));
        steps.push(Step::Refused(WIFI, Reason::Signature));
        steps.push(Step::Retry(60));
        let all = "         Enviando la lista de dispositivos sin driver...\n\
                   listo    Lista enviada (3 dispositivos)\n\
                   error    Rechazado: Red inalambrica, la firma no es valida\n\
                   en curso Esperando al servicio, nuevo intento en 60 s\n";
        assert_eq!(read(&steps, LOG_BYTES), all);
        assert_eq!(read(&steps, all.len()), all);
        // Without room for all, the oldest go, and no line is cut.
        let (_, newer) = all.split_once('\n').unwrap();
        assert_eq!(read(&steps, all.len() - 1), newer);
        assert_eq!(read(&steps, newer.len()), newer);
        assert_eq!(read(&steps, 10), "");
        assert_eq!(read(&steps, 0), "");
    }

    #[test]
    fn a_full_log_is_read_in_order_and_fits() {
        let mut steps = Steps::new();
        for build in 0..STEPS_KEPT as u64 + 5 {
            steps.push(Step::Downloading(WIFI, u64::MAX - build));
        }
        let text = read(&steps, LOG_BYTES);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), STEPS_KEPT);
        for (at, line) in lines.iter().enumerate() {
            let build = u64::MAX - (at as u64 + 5);
            assert!(line.contains(&format!("(version {build})")), "{line}");
            assert!(line.len() < LINE_BYTES, "{line}");
            assert_eq!(line.starts_with("en curso "), at + 1 == STEPS_KEPT);
        }
    }

    #[test]
    fn asking_every_minute_does_not_fill_it() {
        let mut steps = Steps::new();
        steps.push(Step::Stored(AUDIO, 8));
        assert!(steps.push(Step::Preparing(2)));
        assert!(steps.push(Step::Retry(60)));
        for round in 0..50 {
            assert!(!steps.push(Step::Preparing(2)));
            assert!(!steps.push(Step::Retry(59 + round % 2)));
        }
        assert_eq!(steps.last(STEPS_KEPT).count(), 3);
        // The wait shown is the last one.
        assert_eq!(steps.back(0), Some(Step::Retry(60)));
        // Another answer is news.
        assert!(steps.push(Step::Preparing(1)));
    }

    #[test]
    fn trying_again_is_shown() {
        let failed = Step::Failed(Task::List, Outcome::NoAnswer);
        let mut steps = Steps::new();
        for step in [Step::SendingList, failed, Step::SendingList, failed] {
            assert!(steps.push(step));
        }
        let download = Step::Downloading(AUDIO, 8);
        assert!(steps.push(download));
        // The next part of the same file.
        assert!(!steps.push(download));
        assert!(steps.push(Step::Retry(60)));
        assert!(steps.push(download));
    }

    #[test]
    fn every_line_fits_and_is_ascii() {
        let max = u32::MAX;
        let outcomes = [
            Outcome::Accepted,
            Outcome::Rejected,
            Outcome::TooMany(max),
            Outcome::Unavailable(max),
            Outcome::NoCard,
            Outcome::NoAddress,
            Outcome::NoServer,
            Outcome::NoSecureConnection,
            Outcome::NoAnswer,
            Outcome::NoSession,
            Outcome::ServerError(500),
            Outcome::Cancelled,
        ];
        let mut all = vec![
            Step::SigningIn,
            Step::SignedIn,
            Step::SendingList,
            Step::ListSent(32),
            Step::Preparing(32),
            Step::Retry(max),
            Step::Downloading(WIFI, 999_999_999),
            Step::Cut(WIFI),
            Step::Checking,
            Step::Stored(WIFI, 999_999_999),
            Step::Asked(WIFI, 999_999_999),
            Step::NotStored(WIFI),
            Step::Unsupported(WIFI),
        ];
        for task in [Task::SignIn, Task::List, Task::Drivers] {
            all.extend(outcomes.map(|outcome| Step::Failed(task, outcome)));
        }
        all.extend(crate::drivers::REASONS.map(|reason| Step::Refused(WIFI, reason)));
        for step in all {
            // As the console and the serial port write it.
            let line = format!("[{:<8}] {step}", step.mark().word());
            assert!(line.len() <= LINE_MAX, "{} {line}", line.len());
            assert!(line.bytes().all(|b| matches!(b, b' '..=b'~')), "{line}");
        }
    }

    #[test]
    fn a_checked_package_that_waits_closes_its_check() {
        let mut steps = Steps::new();
        assert!(steps.push(Step::Checking));
        assert!(steps.push(Step::Asked(AUDIO, 8)));
        let lines = texts(&steps, 2);
        assert!(lines[0].starts_with('|'), "the check is over: {}", lines[0]);
        assert_eq!(
            lines[1],
            "listo|Comprobado, falta tu decision: Audio (version 8)"
        );
    }

    #[test]
    fn one_is_not_many() {
        assert_eq!(
            Step::ListSent(1).to_string(),
            "Lista enviada (1 dispositivo)"
        );
        assert!(Step::Preparing(1).to_string().ends_with("1 driver"));
        assert_eq!(format!("{:<8}|", AUDIO), "Audio   |");
    }
}
