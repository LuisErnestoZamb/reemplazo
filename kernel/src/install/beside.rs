//! TEMPORARY (issue #96, feature `temporary-install`): install on a disk that
//! has Debian, so that the operator can go back if this system fails. It is not a feature of the system: no image for people has it,
//! and this file goes away when the permanent install is decided.
//!
//! Where: in the partition called `reemplazo-temp`, if the operator made one.
//! It has to be empty, and then the table does not change at all: the system,
//! the files and the drivers are pieces of that partition, and [`own_parts`]
//! finds them. With that name on the disk and any doubt about it, nothing is
//! installed. Only without that name: in new partitions, in the largest free
//! range, and the entries of the GPT that are there stay byte by byte.
//!
//! What else it writes: `core.img` in the `bios_grub` partition that Debian's
//! GRUB used, and the boot sector. The boot code goes last, after everything
//! was read back. Until then, Debian starts as before.
//!
//! # Going back
//!
//! It needs none of this project's code. `/ROLLBACK.TXT` on the new partition
//! has the numbers and the sectors of what was created or used, and the commands with
//! those numbers. From Debian, as root, with DISK the whole disk:
//!
//! 1. copy `/OLDSTART.BIN` and `/ROLLBACK.TXT` from the system's partition,
//! 2. `grub-install --target=i386-pc DISK` and `update-grub`: Debian's own boot,
//! 3. `sgdisk -d N` for each line `created N` or `used N`,
//! 4. `dd if=OLDSTART.BIN of=DISK bs=1 skip=446 seek=446 count=64
//!    conv=notrunc,fsync`: the boot sector's own table, as it was.

use alloc::{format, string::String, vec::Vec};

use fat::BlockDevice;
use mmpolicy::rollback::{
    MAGIC, MAGIC_AT, MENU_FILE, OLD_START_FILE, PARTITION_NAME, Place, RECORD_FILE, Range,
    magic_sum, menu, record,
};

use super::disk::{
    DESKTOP_FILE, DRIVERS_TYPE, MIN_SECTORS_PER_CLUSTER, P2_MAX_SECTORS, VERIFY, VERIFY_LEN,
    VOLUME_ID, VOLUME_LABEL, checked_grub, fits, p2_window, read_sector_at, read_table, with_table,
    write_grub,
};
use super::offline::old_start;
use super::*;
use crate::keyboard::{self, Key};
use crate::shell::{Entry, Marker, inventory};
use crate::userland::apps;

const WORD: &str = "INSTALAR";
const ALIGN: u64 = 2048;
/// FAT16 needs more than 32 MiB with clusters of 8 KiB; `fits` says the rest.
const SYSTEM_MIN: u64 = 70_000;
const SYSTEM_GUID: Guid = Guid::from_bytes([0xC2; 16]);
const FILES_GUID: Guid = Guid::from_bytes([0xC3; 16]);
const DRIVERS_GUID: Guid = Guid::from_bytes([0xC4; 16]);

/// What a piece is for, and where it is.
type Piece = (&'static str, Range);

/// All that will be written, decided before the first write.
struct Plan {
    /// The boot sector and the GPT header, whose checksum covers the entries.
    start: [u8; SHOWN_BYTES],
    bios_grub: Range,
    kept: Vec<Range>,
    /// The ones of `kept` with an ext filesystem.
    others: Vec<u32>,
    /// The partition that was there for this. Without it, `new` has the ones to
    /// add to the table.
    used: Option<Range>,
    new: Vec<Partition>,
    /// The system's is the first one.
    pieces: Vec<Piece>,
}

/// First and last sector of each piece of the partition [`PARTITION_NAME`].
pub(crate) struct Parts {
    pub(crate) system: (u32, u32),
    pub(crate) files: (u32, u32),
    pub(crate) drivers: (u32, u32),
}

/// How the partition is divided. It depends only on its limits, because nothing
/// on the disk says it.
fn divide(first: u64, last: u64) -> Option<Parts> {
    let room = last.checked_sub(first)?;
    let rest = [files_sectors(room), drivers_sectors(room)];
    let (system, [files, drivers]) =
        gptwire::place((first, last), ALIGN, (SYSTEM_MIN, P2_MAX_SECTORS), rest)?;
    // The driver takes 32-bit sector numbers.
    let run = |(a, b)| Some((u32::try_from(a).ok()?, u32::try_from(b).ok()?));
    Some(Parts {
        system: run(system)?,
        files: run(files?)?,
        drivers: run(drivers?)?,
    })
}

fn files_sectors(room: u64) -> u64 {
    u64::from(filestore::partition_sectors(room))
}

fn drivers_sectors(room: u64) -> u64 {
    use driver_wire::store::{LARGE_DISK_SECTORS, LARGE_SECTORS, SMALL_SECTORS};
    u64::from(if room >= LARGE_DISK_SECTORS {
        LARGE_SECTORS
    } else {
        SMALL_SECTORS
    })
}

/// The pieces of the partition [`PARTITION_NAME`] of `disk`, once this install
/// put its magic there. The name alone says nothing about what is inside.
pub(crate) fn own_parts(disk: &ata::Disk) -> Option<Parts> {
    let part = with_table(|gpt| gptwire::named(&GptDev(disk), gpt, PARTITION_NAME))?.ok()?;
    let mut boot = [0u8; 512];
    (read_sector_at(disk, part.first_lba, &mut boot) && has_magic(&boot))
        .then(|| divide(part.first_lba, part.last_lba))?
}

fn has_magic(boot: &[u8; 512]) -> bool {
    boot[MAGIC_AT..][..MAGIC.len()] == *MAGIC && boot[MAGIC_AT + MAGIC.len()] == magic_sum()
}

/// The empty partition [`PARTITION_NAME`]. `None` when no partition has that
/// name; any other doubt is an error, never a reason to install elsewhere.
fn prepared(disk: &ata::Disk) -> Result<Option<Range>, String> {
    use gptwire::Unfit;
    let found = with_table(|gpt| gptwire::empty_named(&GptDev(disk), gpt, PARTITION_NAME));
    let why = match found.unwrap_or(Err(Unfit::Disk(gptwire::Error::Read))) {
        Ok(part) => {
            return Ok(Some(Range {
                number: part.number,
                first: part.first_lba,
                last: part.last_lba,
            }));
        }
        Err(Unfit::Missing) => return Ok(None),
        Err(Unfit::Disk(e)) => format!("no se puede leer: {e:?}"),
        Err(Unfit::Repeated) => "hay mas de una con ese nombre".into(),
        Err(Unfit::Type) => "no es de tipo Linux (8300)".into(),
        Err(Unfit::Filesystem(kind)) => format!("ya tiene {kind}"),
        Err(Unfit::NotEmpty(at)) => format!("no esta vacia: hay algo en su sector {at}"),
    };
    Err(format!("la particion {PARTITION_NAME}: {why}"))
}

/// The screen of the temporary install.
pub(crate) fn run(payloads: &Payloads) -> ! {
    crate::fb::enable_mirror();
    // Listing the AHCI disks takes their ports over, and the log may be on one.
    let entries: &'static [Entry] = inventory().leak();
    crate::logdisk::replace_handle(entries.iter().map(|entry| &entry.disk));
    crate::vga::clear_screen();
    serial_println!("reemplazo - instalacion TEMPORAL junto al otro sistema");
    let mut found = Vec::new();
    for entry in entries {
        let mut name = [0u8; 40];
        let name = entry.disk.model_name(&mut name);
        serial_println!("{} {name} {} sectores", entry.id, entry.disk.sectors());
        match plan(entry, payloads) {
            Ok(plan) => found.push((entry, plan)),
            Err(e) => serial_println!("  no sirve: {e}"),
        }
    }
    // With two there is a choice, and this screen offers none.
    let [(entry, plan)] = &found[..] else {
        serial_println!("Tiene que servir un disco, y sirven {}.", found.len());
        serial_println!("TEMPORARY_INSTALL_REFUSED");
        restart_on_key();
    };
    show(entry, plan);
    serial_println!("TEMPORARY_INSTALL_READY");
    if !word_typed() {
        crate::power::reboot();
    }
    serial_println!("Instalando. No apagues el equipo.");
    let mut boot_code = false;
    match install(&entry.disk, plan, payloads, &mut boot_code) {
        Ok(()) => {
            serial_println!("Instalado. Para volver atras: /{RECORD_FILE} en la particion nueva.");
            serial_println!("TEMPORARY_INSTALL_DONE");
        }
        Err(e) => {
            serial_println!("install: {e}");
            if boot_code {
                serial_println!("El arranque quedo a medias: repara GRUB desde un Debian live.");
            } else {
                serial_println!("El otro sistema arranca como antes.");
            }
            serial_println!("TEMPORARY_INSTALL_FAILED");
        }
    }
    restart_on_key();
}

fn show(entry: &Entry, plan: &Plan) {
    for Range {
        number,
        first,
        last,
    } in &plan.kept
    {
        serial_println!("  se queda  {number}: {first}..{last}");
    }
    if let Some(at) = &plan.used {
        serial_println!(
            "  se usa    {}: {}..{} {PARTITION_NAME}, que esta vacia",
            at.number,
            at.first,
            at.last
        );
    }
    let verb = if plan.used.is_some() {
        "  dentro de"
    } else {
        "  se crea  "
    };
    for (name, at) in &plan.pieces {
        serial_println!("{verb} {}: {}..{} {name}", at.number, at.first, at.last);
    }
    serial_println!(
        "En {} tambien cambian el sector de arranque y la particion {} (GRUB).",
        entry.id,
        plan.bios_grub.number
    );
    serial_println!("Escribe {WORD} y Enter para instalar. Esc: reiniciar sin instalar.");
}

fn next_key() -> Key {
    loop {
        crate::vga::idle_flush();
        match keyboard::next_event() {
            Some(key) => return key,
            None => crate::power::idle(),
        }
    }
}

fn restart_on_key() -> ! {
    serial_println!("Enter: reiniciar");
    // Keys pressed meanwhile were not for this. A release also comes out as
    // `None`, hence the fixed count.
    for _ in 0..256 {
        let _ = keyboard::next_event();
    }
    while !matches!(next_key(), Key::Enter | Key::Esc) {}
    crate::power::reboot()
}

/// Wait for the whole word. `false` when the person leaves.
fn word_typed() -> bool {
    let mut typed = String::new();
    loop {
        match next_key() {
            Key::Esc => return false,
            Key::Char(c) if c.is_ascii_graphic() && typed.len() < 32 => {
                typed.push(c);
                serial_print!("{c}");
            }
            Key::Enter => {
                serial_println!();
                if typed == WORD {
                    return true;
                }
                typed.clear();
                serial_println!("La palabra no coincide. No se ha tocado nada.");
            }
            // No editing: a wrong word is typed again.
            _ => {}
        }
    }
}

/// Only reads. Any doubt about the disk is an error.
///
/// `#[inline(never)]`, as [`install`]: the two are never on the stack together.
#[inline(never)]
fn plan(entry: &Entry, payloads: &Payloads) -> Result<Plan, String> {
    if entry.marker != Marker::Unmarked {
        return Err("lleva una marca del instalador, o no se puede leer".into());
    }
    let disk = &entry.disk;
    let start = read_start(disk)?;
    let dev = GptDev(disk);
    let gpt_error = |e: gptwire::Error| format!("GPT: {e:?}");
    read_table(disk, |_| ()).map_err(gpt_error)?;

    let mut kept = Vec::new();
    let mut types = Vec::new();
    gptwire::numbered(&dev, |number, part| {
        kept.push(Range {
            number,
            first: part.first_lba,
            last: part.last_lba,
        });
        types.push(part.type_guid);
    })
    .map_err(gpt_error)?;
    let of_type = |kind: Guid| {
        kept.iter()
            .zip(&types)
            .filter(move |(_, t)| **t == kind)
            .map(|(at, _)| *at)
    };
    let mut grub = of_type(TYPE_BIOS_GRUB);
    let (Some(bios_grub), None) = (grub.next(), grub.next()) else {
        return Err("no tiene una sola particion bios_grub".into());
    };
    checked_grub(payloads, bios_grub.last - bios_grub.first + 1)?;
    // The installed system takes the first one of this type for its own.
    if of_type(TYPE_BASIC_DATA).next().is_some() {
        return Err("ya tiene una particion de datos, o reemplazo: deshazlo antes".into());
    }
    let used = prepared(disk)?;
    let mut others = Vec::new();
    for at in &kept {
        if is_ext(disk, at)? {
            others.push(at.number);
        }
    }
    if others.is_empty() {
        return Err("no hay otro sistema en ext4 que se pueda conservar".into());
    }

    // The log keeps its sectors at the end of the disk (`logdisk`).
    let limit = disk
        .sectors()
        .checked_sub(crate::logdisk::LOG_LBA_FROM_END + 1)
        .ok_or("es demasiado pequeno")?;
    if let Some(partition) = used {
        if partition.last > u64::from(limit) {
            return Err(format!(
                "la particion {PARTITION_NAME} llega a los sectores del registro"
            ));
        }
        let pieces = pieces_of(&partition)?;
        kept.retain(|at| at.number != partition.number);
        return Ok(Plan {
            start,
            bios_grub,
            kept,
            others,
            used,
            new: Vec::new(),
            pieces,
        });
    }
    let free = read_table(disk, |gpt| {
        gptwire::largest_free(gpt, ALIGN, u64::from(limit))
    })
    .map_err(gpt_error)?
    .ok_or("no hay espacio libre")?;
    // One made by `tools/files-partition.sh` is used as it is.
    let missing = |kind: Guid, least: u32, new: u64| match of_type(kind).next() {
        None => Ok(new),
        Some(at) if at.last - at.first + 1 >= u64::from(least) => Ok(0),
        Some(_) => Err("la particion de archivos o de drivers es demasiado pequena"),
    };
    use driver_wire::store::SMALL_SECTORS;
    let room = free.1 - free.0;
    let rest = [
        missing(
            filestore::PARTITION_TYPE,
            filestore::MIN_SECTORS,
            files_sectors(room),
        )?,
        missing(DRIVERS_TYPE, SMALL_SECTORS, drivers_sectors(room))?,
    ];
    let (system, [files, drivers]) =
        gptwire::place(free, ALIGN, (SYSTEM_MIN, P2_MAX_SECTORS), rest)
            .ok_or("no hay espacio libre suficiente")?;

    let mut new = Vec::new();
    let mut names = Vec::new();
    for (name, kind, guid, title, at) in [
        (
            "system",
            TYPE_BASIC_DATA,
            SYSTEM_GUID,
            &b"REEMPLAZO"[..],
            Some(system),
        ),
        (
            "files",
            filestore::PARTITION_TYPE,
            FILES_GUID,
            b"FILES",
            files,
        ),
        ("drivers", DRIVERS_TYPE, DRIVERS_GUID, b"DRIVERS", drivers),
    ] {
        let Some((first, last)) = at else { continue };
        // The driver takes 32-bit sector numbers.
        u32::try_from(last).map_err(|_| "el espacio libre esta demasiado lejos")?;
        let part = Partition::new(kind, guid, first, last)
            .with_name(title)
            .map_err(gpt_error)?;
        new.push(part);
        names.push(name);
    }
    let numbers = with_table(|gpt| gptwire::check_add(&dev, gpt, &new))
        .unwrap_or(Err(gptwire::Error::Read))
        .map_err(gpt_error)?;
    let pieces = names
        .into_iter()
        .zip(&new)
        .zip(numbers)
        .map(|((name, part), number)| {
            let (first, last) = (part.first_lba, part.last_lba);
            let at = Range {
                number,
                first,
                last,
            };
            (name, at)
        })
        .collect();
    Ok(Plan {
        start,
        bios_grub,
        kept,
        others,
        used,
        new,
        pieces,
    })
}

/// The pieces of the partition that was there, all with its number.
fn pieces_of(partition: &Range) -> Result<Vec<Piece>, String> {
    let parts = divide(partition.first, partition.last)
        .ok_or_else(|| format!("la particion {PARTITION_NAME} es demasiado pequena"))?;
    let piece = |name, (first, last): (u32, u32)| {
        let at = Range {
            number: partition.number,
            first: first.into(),
            last: last.into(),
        };
        (name, at)
    };
    Ok(Vec::from([
        piece("system", parts.system),
        piece("files", parts.files),
        piece("drivers", parts.drivers),
    ]))
}

fn read_start(disk: &ata::Disk) -> Result<[u8; SHOWN_BYTES], String> {
    let mut start = [0; SHOWN_BYTES];
    if !disk.read_sectors(0, &mut start) {
        return Err("no se puede leer".into());
    }
    Ok(start)
}

/// The magic number of ext2, 3 and 4, in the superblock at byte 1024.
fn is_ext(disk: &ata::Disk, at: &Range) -> Result<bool, String> {
    if at.last - at.first < 3 {
        return Ok(false);
    }
    let mut sector = [0u8; 512];
    if !read_sector_at(disk, at.first + 2, &mut sector) {
        return Err(format!("no se puede leer la particion {}", at.number));
    }
    Ok(sector[56..58] == [0x53, 0xEF])
}

/// Write what `plan` says. `boot_code` is set right before the other system's
/// boot code starts to change.
#[inline(never)]
fn install(
    disk: &ata::Disk,
    plan: &Plan,
    payloads: &Payloads,
    boot_code: &mut bool,
) -> Result<(), String> {
    // The disk may have been changed for another since it was listed.
    if read_start(disk)? != plan.start {
        return Err("no es el disco que se mostro".into());
    }
    if prepared(disk)? != plan.used {
        return Err(format!(
            "la particion {PARTITION_NAME} no es la que se mostro"
        ));
    }
    let [(_, system), rest @ ..] = &plan.pieces[..] else {
        return Err("no hay particion para el sistema".into());
    };
    let kernel = payloads
        .kernel_image()
        .ok_or("the image has no kernel to install")?;
    let desktop = payloads.desktop_image();
    let before = old_start(disk)?;
    let (mut menu_text, mut record_text) = (String::new(), String::new());
    menu(&mut menu_text, desktop.is_some(), &plan.others)
        .and_then(|()| {
            let sectors = u64::from(disk.sectors());
            let place = match plan.used {
                Some(partition) => Place::Used {
                    partition,
                    parts: &plan.pieces,
                },
                None => Place::Created(&plan.pieces),
            };
            record(&mut record_text, sectors, plan.bios_grub, place)
        })
        .map_err(|_| "cannot write the texts")?;
    let mut files = Vec::from([
        PayloadFile {
            name: OLD_START_FILE,
            data: &before,
        },
        PayloadFile {
            name: RECORD_FILE,
            data: record_text.as_bytes(),
        },
        PayloadFile {
            name: MENU_FILE,
            data: menu_text.as_bytes(),
        },
        PayloadFile {
            name: "KERNEL.ELF",
            data: kernel,
        },
    ]);
    files.extend(desktop.map(|data| PayloadFile {
        name: DESKTOP_FILE,
        data,
    }));

    // An empty partition, or free space until the table names it.
    write_system(disk, system, &files, payloads)?;
    for (name, at) in rest {
        let first = u32::try_from(at.first).map_err(|_| "the partition is too far")?;
        let empty = match *name {
            "files" => u32::try_from(at.last - at.first + 1)
                .is_ok_and(|sectors| crate::userland::storage::format(disk, first, sectors)),
            _ => crate::userland::driver_work::format(disk, first),
        };
        if !empty {
            return Err(format!("writing the empty partition for {name}"));
        }
    }
    flush(disk)?;

    if plan.used.is_some() {
        table_is_the_same(disk, plan)?;
    } else {
        add_partitions(disk, plan)?;
    }

    *boot_code = true;
    write_grub(
        disk,
        payloads,
        (plan.bios_grub.first, plan.bios_grub.last),
        (system.first, system.last),
    )?;
    flush(disk)
}

/// Nothing was written there, and the boot code only goes in if that is so.
fn table_is_the_same(disk: &ata::Disk, plan: &Plan) -> Result<(), String> {
    read_table(disk, |_| ()).map_err(|e| format!("GPT: {e:?}"))?;
    if read_start(disk)? != plan.start {
        return Err("the partition table changed during the install".into());
    }
    serial_println!("install: GPT ok (not changed)");
    Ok(())
}

fn add_partitions(disk: &ata::Disk, plan: &Plan) -> Result<(), String> {
    let numbers = with_table(|gpt| gptwire::add(&GptDev(disk), gpt, &plan.new))
        .unwrap_or(Err(gptwire::Error::Read))
        .map_err(|e| format!("GPT: {e:?}"))?;
    if !plan
        .pieces
        .iter()
        .zip(numbers)
        .all(|((_, at), number)| at.number == number)
    {
        return Err("the partitions got other numbers than the record says".into());
    }
    flush(disk)?;
    serial_println!("install: GPT ok ({} partitions added)", plan.new.len());
    Ok(())
}

fn flush(disk: &ata::Disk) -> Result<(), String> {
    if disk.flush() {
        Ok(())
    } else {
        Err("the disk did not confirm its last writes".into())
    }
}

/// Puts the magic into the boot sector that the formatter writes, so that the
/// partition never has a volume without it.
struct Marked<'a>(Part<'a>);

impl BlockDevice for Marked<'_> {
    fn size_bytes(&self) -> u64 {
        self.0.size_bytes()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), fat::Error> {
        self.0.read_at(offset, buf)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), fat::Error> {
        if offset != 0 {
            return self.0.write_at(offset, buf);
        }
        let (boot, rest) = buf
            .split_first_chunk::<512>()
            .ok_or(fat::Error::OutOfRange)?;
        let mut boot = *boot;
        boot[MAGIC_AT..][..MAGIC.len()].copy_from_slice(MAGIC);
        boot[MAGIC_AT + MAGIC.len()] = magic_sum();
        self.0.write_at(0, &boot)?;
        if rest.is_empty() {
            return Ok(());
        }
        self.0.write_at(512, rest)
    }
}

/// Format the system's partition, copy the files and the programs, and read
/// everything back from a fresh mount.
fn write_system(
    disk: &ata::Disk,
    at: &Range,
    files: &[PayloadFile<'_>],
    payloads: &Payloads,
) -> Result<(), String> {
    let fat_error = |e: fat::Error| format!("FAT: {e:?}");
    let sectors = u32::try_from(at.last - at.first + 1).map_err(|_| "it is too large")?;
    let hidden_sectors = u32::try_from(at.first).map_err(|_| "it is too far")?;
    let geometry = fat::geometry_with(sectors, MIN_SECTORS_PER_CLUSTER).map_err(fat_error)?;
    // The desktop is in `files` already, and `fits` counts it again: 4 MiB at
    // most, on the safe side.
    fits(geometry, files, payloads)?;
    let part = Marked(p2_window(disk, at.first, at.last));
    let options = fat::FormatOpts {
        label: &VOLUME_LABEL,
        volume_id: VOLUME_ID,
        hidden_sectors,
        min_sectors_per_cluster: MIN_SECTORS_PER_CLUSTER,
    };
    fat::format_fat16(&part, &options).map_err(fat_error)?;
    let part = part.0;
    {
        let volume = fat::Fat16::mount(&part).map_err(fat_error)?;
        let stamp = stamp();
        for file in files {
            let mut path = [0u8; 101];
            let path = qualify(file.name, &mut path).map_err(fat_error)?;
            volume
                .write_file(path, file.data, stamp)
                .map_err(fat_error)?;
        }
        for (name, data) in apps::archived() {
            let mut path = [0; mmpolicy::apps::MAX_PATH];
            volume
                .write_file_all(name.path(&mut path), data, stamp)
                .map_err(fat_error)?;
        }
    }
    let volume = fat::Fat16::mount(&part).map_err(fat_error)?;
    for file in files {
        let mut path = [0u8; 101];
        let path = qualify(file.name, &mut path).map_err(fat_error)?;
        same_on_disk(&volume, path, file.data)?;
    }
    for (name, data) in apps::archived() {
        let mut path = [0; mmpolicy::apps::MAX_PATH];
        same_on_disk(&volume, name.path(&mut path), data)?;
    }
    let mut boot = [0u8; 512];
    if !read_sector_at(disk, at.first, &mut boot) || !has_magic(&boot) {
        return Err("the partition does not have its magic".into());
    }
    serial_println!("install: copied {} files", files.len());
    Ok(())
}

fn same_on_disk(volume: &fat::Fat16<'_, Part<'_>>, path: &str, data: &[u8]) -> Result<(), String> {
    if data.len() > VERIFY_LEN {
        return Err(format!("{path} is larger than what can be read back"));
    }
    // SAFETY: `VERIFY` is only borrowed here and in `install_payload`, which a
    // kernel at this screen never runs: `run` does not return, and there is one
    // core and no other task yet. The borrow ends with this call.
    let scratch = unsafe { &mut *addr_of_mut!(VERIFY) };
    let n = volume
        .read_file(path, scratch)
        .map_err(|e| format!("{path}: {e:?}"))?;
    if n != data.len() || scratch[..n] != *data {
        return Err(format!("{path} reads back different"));
    }
    Ok(())
}
