//! The install screen of the user ISO (issue #41): choose a disk, see what is
//! on it, type a word, install.
//!
//! It runs before the desktop, so nothing has a disk in use. A disk that
//! carries the wipe marker needs one word. One without it may hold somebody's
//! data, so it needs another word first (D-62). The installer's own source and
//! a disk that cannot be read are listed and refused.

use alloc::{string::String, vec::Vec};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};

use gptwire::Guid;
use mmpolicy::installer::{Action, Input, MARK_WORD, Permission, Problem, Step, WORD, Wizard};

use crate::install::{self, GptDev, Payloads, Permit, SHOWN_BYTES};
use crate::keyboard::Key;
use crate::setup_console::{BAD, BRIGHT, GOOD, NORMAL, Row};
use crate::shell::{Entry, Marker, inventory};
use crate::{ata, keyboard, vga};

const LIST_ROW: usize = 5;
/// Rows a disk takes: what it is, and what is on it.
const DISK_ROWS: usize = 2;
/// What fits of a disk's contents, with room to say that there is more.
const CONTENTS_CHARS: usize = 64;

pub(crate) fn run(payloads: &Payloads) -> ! {
    crate::fb::enable_mirror();
    // Listing the AHCI disks takes their ports over, and the log may be on one.
    let entries: &'static [Entry] = inventory().leak();
    crate::logdisk::replace_handle(entries.iter().map(|entry| &entry.disk));
    let permits: Vec<Option<Start>> = entries.iter().map(start_of).collect();
    let contents: Vec<String> = entries.iter().map(|entry| contents(&entry.disk)).collect();
    let disks: Vec<Permission> = entries
        .iter()
        .zip(&permits)
        .map(|(entry, start)| match (entry.marker, start) {
            (Marker::Target, _) => Permission::Marked,
            (Marker::Unmarked, Some(_)) => Permission::Unmarked,
            _ => Permission::Never,
        })
        .collect();
    let mut wizard = Wizard::new(&disks);
    let mut refusal = String::new();
    // The last line the log writes: from here on the screen is the form's.
    serial_println!("INSTALL_CONSOLE_OK");
    vga::set_owned(true);
    vga::clear_screen();
    draw(&wizard, entries, &contents, &refusal);
    loop {
        vga::idle_flush();
        let Some(key) = keyboard::next_event() else {
            crate::power::idle();
            continue;
        };
        let input = match key {
            Key::Up => Input::Up,
            Key::Down => Input::Down,
            Key::Enter => Input::Enter,
            Key::Esc => Input::Escape,
            Key::Char(c) => Input::Char(c),
            Key::Backspace | Key::Delete => Input::Backspace,
            _ => continue,
        };
        match wizard.apply(input) {
            Action::Nothing => {}
            Action::Restart => crate::power::reboot(),
            Action::Install(at) => {
                // The installer reports on the console, and a failure once it
                // is writing stops the machine there.
                vga::clear_screen();
                vga::set_owned(false);
                serial_println!("Instalando. No apagues el equipo.");
                let permit = match &permits[at] {
                    Some(start) => Permit::Shown(start),
                    None => Permit::Marked,
                };
                INSTALLING.store(true, Ordering::Relaxed);
                let result = install::guided_install(&entries[at].disk, permit, payloads, None);
                INSTALLING.store(false, Ordering::Relaxed);
                if let Err(e) = &result {
                    serial_println!("install: {e}");
                } else {
                    serial_println!("INSTALL_CONSOLE_DONE");
                }
                vga::set_owned(true);
                vga::clear_screen();
                wizard.finish(result.is_ok());
                refusal = result.err().unwrap_or_default();
                // Keys pressed meanwhile were not for this screen. A release
                // also comes out as `None`, hence the fixed count.
                for _ in 0..256 {
                    let _ = keyboard::next_event();
                }
            }
        }
        draw(&wizard, entries, &contents, &refusal);
    }
}

/// The installer is writing on the disk.
static INSTALLING: AtomicBool = AtomicBool::new(false);

/// The kernel stops for good. If it was installing, the disk is left half
/// written and its reason is on the screen: let the person restart from there.
/// It returns at once otherwise, and on a second failure.
pub(crate) fn restart_instead_of_halt() {
    if !INSTALLING.swap(false, Ordering::Relaxed) || !crate::power::interrupts_enabled() {
        return;
    }
    serial_println!("La instalacion no termino: ese disco no arrancara hasta instalar otra vez.");
    serial_println!("Enter: reiniciar");
    loop {
        vga::idle_flush();
        match keyboard::next_event() {
            Some(Key::Enter | Key::Esc) => crate::power::reboot(),
            Some(_) => {}
            None => crate::power::idle(),
        }
    }
}

type Start = [u8; SHOWN_BYTES];

/// How an unmarked disk starts, to know it again before erasing it.
fn start_of(entry: &Entry) -> Option<Start> {
    let mut start = [0; SHOWN_BYTES];
    (entry.marker == Marker::Unmarked && entry.disk.read_sectors(0, &mut start)).then_some(start)
}

fn draw(wizard: &Wizard, entries: &[Entry], contents: &[String], refusal: &str) {
    let Some((cols, rows)) = vga::dims() else {
        return;
    };
    let line = |y: usize, attr: u8, text: &str| {
        let mut row = Row::at(1, y, attr);
        let _ = row.write_str(text);
        row.finish(cols);
    };
    for y in 0..rows {
        line(y, NORMAL, "");
    }
    line(1, BRIGHT, "reemplazo - instalar en el disco");
    if wizard.step == Step::Done {
        line(
            3,
            GOOD,
            "Instalado. El disco ya arranca reemplazo por si solo.",
        );
        line(4, NORMAL, "Saca el DVD o el USB antes de reiniciar.");
        line(rows.saturating_sub(1), NORMAL, "Enter: reiniciar");
        return;
    }
    line(
        3,
        NORMAL,
        "Elige el disco. Se borrara entero, con todo lo que contiene.",
    );
    if entries.is_empty() {
        line(LIST_ROW, BAD, "No se encontro ningun disco compatible.");
    }
    // The chosen disk stays on the screen however many there are.
    let room = (rows.saturating_sub(LIST_ROW + 6) / DISK_ROWS).max(1);
    let first = (wizard.selected + 1).saturating_sub(room);
    for (i, (entry, contents)) in entries
        .iter()
        .zip(contents)
        .enumerate()
        .skip(first)
        .take(room)
    {
        let y = LIST_ROW + (i - first) * DISK_ROWS;
        let chosen = i == wizard.selected;
        let mut name = [0u8; 40];
        let mut row = Row::at(1, y, if chosen { BRIGHT } else { NORMAL });
        let _ = write!(
            row,
            "{} {}  {}  {}",
            if chosen { '>' } else { ' ' },
            entry.id,
            entry.disk.model_name(&mut name),
            Size(u64::from(entry.disk.sectors())),
        );
        row.finish(cols);
        let mut row = Row::at(5, y + 1, NORMAL);
        let _ = row.write_str(contents);
        row.finish(cols);
    }
    let y = rows.saturating_sub(5);
    let id = entries.get(wizard.selected).map_or("", |e| e.id.as_str());
    if matches!(wizard.step, Step::Mark | Step::Confirm) {
        let mut row = Row::at(1, y, BAD);
        let _ = if wizard.step == Step::Mark {
            write!(
                row,
                "{id} no lleva la marca de borrado: puede tener datos tuyos."
            )
        } else {
            write!(
                row,
                "Se borrara todo lo que hay en {id}. No se puede deshacer."
            )
        };
        row.finish(cols);
        let mut row = Row::at(1, y + 1, BRIGHT);
        let _ = if wizard.step == Step::Mark {
            write!(row, "Escribe {MARK_WORD} si se puede borrar: ")
        } else {
            write!(row, "Escribe {WORD} para instalar: ")
        };
        for &byte in wizard.typed() {
            row.put(byte);
        }
        row.put(b'_');
        row.finish(cols);
    }
    match wizard.problem {
        Some(Problem::NotAllowed) => {
            line(
                y + 2,
                BAD,
                "En este disco no se puede instalar. No se ha tocado.",
            );
        }
        Some(Problem::WrongWord) => {
            line(y + 2, BAD, "La palabra no coincide. No se ha tocado nada.")
        }
        Some(Problem::Refused) => {
            line(
                y + 1,
                BAD,
                "No se puede instalar en este disco. No se ha tocado nada.",
            );
            line(y + 2, NORMAL, refusal);
        }
        None => {}
    }
    line(
        rows.saturating_sub(1),
        NORMAL,
        match wizard.step {
            Step::Mark => "Enter: continuar   Esc: volver",
            Step::Confirm => "Enter: instalar   Esc: volver",
            _ => "Flechas: elegir   Enter: continuar   Esc: reiniciar sin instalar",
        },
    );
}

/// Sectors as people read a disk's size.
struct Size(u64);

impl core::fmt::Display for Size {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let bytes = self.0 * 512;
        if bytes >= 1_000_000_000 {
            write!(f, "{} GB", bytes / 1_000_000_000)
        } else {
            write!(f, "{} MB", bytes / 1_000_000)
        }
    }
}

/// The partitions on `disk`, in words. Only reads.
fn contents(disk: &ata::Disk) -> String {
    let mut out = String::new();
    let mut hidden = 0;
    let mut add = |name: &str, sectors: u64| {
        let part = alloc::format!("{name} {}", Size(sectors));
        if hidden > 0 || out.len() + part.len() + 2 > CONTENTS_CHARS {
            hidden += 1;
            return;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&part);
    };
    let mut mbr = [0u8; 512];
    if !disk.read_sectors(0, &mut mbr) {
        return "No se puede leer.".into();
    }
    if let Ok(gpt) = gptwire::read(&GptDev(disk)) {
        for part in gpt.partitions() {
            add(gpt_name(part.type_guid), part.last_lba - part.first_lba + 1);
        }
    } else if mbr[510..] == [0x55, 0xAA] {
        for entry in mbr[446..510].as_chunks::<16>().0 {
            let sectors = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]);
            if entry[4] != 0 && sectors != 0 {
                add(mbr_name(entry[4]), u64::from(sectors));
            }
        }
    }
    if out.is_empty() {
        out.push_str("Sin particiones reconocidas.");
    }
    if hidden > 0 {
        let _ = write!(out, " y {hidden} mas");
    }
    out
}

fn gpt_name(kind: Guid) -> &'static str {
    const LINUX: Guid = Guid::from_bytes([
        0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D,
        0xE4,
    ]);
    const SWAP: Guid = Guid::from_bytes([
        0x6D, 0xFD, 0x57, 0x06, 0xAB, 0xA4, 0xC4, 0x43, 0x84, 0xE5, 0x09, 0x33, 0xC8, 0x4B, 0x4F,
        0x4F,
    ]);
    const EFI: Guid = Guid::from_bytes([
        0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9,
        0x3B,
    ]);
    const MAC: Guid = Guid::from_bytes([
        0x00, 0x53, 0x46, 0x48, 0x00, 0x00, 0xAA, 0x11, 0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC,
        0xAC,
    ]);
    const DRIVERS: Guid = Guid::from_bytes(driver_wire::store::PARTITION_TYPE);
    match kind {
        LINUX => "Linux",
        SWAP => "intercambio de Linux",
        EFI | gptwire::TYPE_BIOS_GRUB => "arranque",
        MAC => "macOS",
        gptwire::TYPE_BASIC_DATA => "datos",
        filestore::PARTITION_TYPE => "archivos de reemplazo",
        DRIVERS => "drivers de reemplazo",
        _ => "otra",
    }
}

fn mbr_name(kind: u8) -> &'static str {
    match kind {
        0x07 => "Windows",
        0x82 => "intercambio de Linux",
        0x83 => "Linux",
        0xAF => "macOS",
        0xEF => "arranque",
        _ => "otra",
    }
}
