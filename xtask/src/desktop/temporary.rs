//! TEMPORARY (issue #96): `smoke-dualboot`, the install beside Debian that lets
//! the operator go back. It goes away with `iso-temporary`.
//!
//! NEEDS DOCKER AND QEMU: `cargo xtask check` only compiles it and runs its host
//! tests; the orchestrator runs the lane.
//!
//! A disk has a boot partition, an ext4 with `/boot/grub` and GRUB's own
//! modules, a swap and free space. The lane runs twice: with an empty partition
//! `reemplazo-temp` too, which has to be the one used although the free space is
//! enough, and without it. The temporary ISO installs there. Then: nothing
//! changed outside what may change (with `reemplazo-temp`, not one byte of the
//! table), `/ROLLBACK.TXT` names exactly what was used or is new in the table, a
//! second install is refused, the menu shows both systems, Debian's own menu
//! opens with its own modules, and this system starts by default. Last, the
//! record's own `sgdisk` and `dd` lines, on a copy, give the old table back.
//! Its `grub-install` is not run: that needs a real Debian.

use mmpolicy::rollback::{
    MAGIC, MAGIC_AT, OLD_START_FILE, OTHER_TITLE, PARTITION_NAME, RECORD_FILE, SYSTEM_TITLE,
};

use super::installed::{from_the_disk, restricted};
use super::video::{TEXT_WINDOW, boot, expect_text, keys};
use super::*;
use crate::disk::{MemImage, PartSlice, installed_programs, verify_grub_image};
use crate::lane_common::{monitor_port, monitor_port_n};
use crate::qemu::{qemu_invocation, qemu_invocation_disk};

const LANE: &str = "smoke-dualboot";
const SECTORS: u64 = 192 << 11;
const EXT4: (u64, u64) = (4096, 102_399);
const SWAP: (u64, u64) = (102_400, 110_591);
/// The partition [`PARTITION_NAME`]. The free space after it is enough too.
const TEMPORARY: (u64, u64) = (110_592, 282_623);
const ENTRIES: usize = 128 * 128;
/// Only a GRUB that runs with Debian's modules shows this entry: `hello` is a
/// command that `core.img` does not have.
const DEBIAN_CFG: &str = "\
set timeout=-1
if hello; then
menuentry \"Debian GNU/Linux\" { true }
fi
";
const DEBIAN_ENTRY: &str = "Debian GNU/Linux";

pub(crate) fn smoke_dualboot(root: &Path) -> bool {
    match run(root) {
        Ok(()) => {
            println!("{LANE}: PASS — installed beside Debian, and the record undoes it, both ways");
            true
        }
        Err(e) => {
            eprintln!("{LANE}: FAIL — {e}");
            false
        }
    }
}

fn run(root: &Path) -> Result<(), String> {
    if !build::iso_temporary(root) {
        return Err("cannot build the temporary ISO".into());
    }
    let iso_dir = root.join("target/iso-root");
    let ext4 = ext4(root, &iso_dir)?;
    for (named, what) in [(true, PARTITION_NAME), (false, "the free space")] {
        println!("{LANE}: installing in {what}");
        both(root, &iso_dir, debian(&ext4, named)?).map_err(|e| format!("in {what}: {e}"))?;
    }
    Ok(())
}

/// Everything, on the disk `before`.
fn both(root: &Path, iso_dir: &Path, before: Vec<u8>) -> Result<(), String> {
    let target = iso_dir.join("target.img");
    std::fs::write(&target, &before).map_err(|e| e.to_string())?;

    install(root, iso_dir, &target)?;
    let after = std::fs::read(&target).map_err(|e| e.to_string())?;
    let record = check(&before, &after, iso_dir)?;
    println!("{LANE}: the record matches the table, and Debian is as it was");

    refused(root, iso_dir, &target)?;
    if std::fs::read(&target).map_err(|e| e.to_string())? != after {
        return Err("the refused install wrote on the disk".into());
    }
    println!("{LANE}: a second install is refused and writes nothing");

    menus(root, iso_dir, &target)?;
    println!("{LANE}: the menu has both systems, and Debian's own opens");
    starts(root, iso_dir, &target)?;
    let used = std::fs::read(&target).map_err(|e| e.to_string())?;
    check(&before, &used, iso_dir).map_err(|e| format!("after starting it: {e}"))?;
    println!("{LANE}: the new system starts by default and leaves Debian alone");

    roll_back(root, iso_dir, &before, &used, &record)
}

/// Run `script` in the tools image, with the ISO's directory as `/iso`.
fn in_tools(root: &Path, iso_dir: &Path, script: &str) -> Result<(), String> {
    let volume = format!("{}:/iso", iso_dir.display());
    let args = ["run", "--rm", "-v", &volume, TOOLS_IMAGE, "sh", "-ec"];
    if sh(root, "docker", &[&args[..], &[script]].concat()) {
        Ok(())
    } else {
        Err("a command in the tools image failed".into())
    }
}

/// Debian's root: `/boot/grub` with a menu and the modules that go with it.
fn ext4(root: &Path, iso_dir: &Path) -> Result<Vec<u8>, String> {
    std::fs::write(iso_dir.join("debian.cfg"), DEBIAN_CFG).map_err(|e| e.to_string())?;
    let kib = (EXT4.1 - EXT4.0).div_ceil(2);
    in_tools(
        root,
        iso_dir,
        &format!(
            "mkdir -p /d/boot/grub
             cp -r /usr/lib/grub/i386-pc /d/boot/grub/
             cp /iso/debian.cfg /d/boot/grub/grub.cfg
             rm -f /iso/ext4.img
             mke2fs -q -t ext4 -d /d /iso/ext4.img {kib}k"
        ),
    )?;
    let bytes = std::fs::read(iso_dir.join("ext4.img")).map_err(|e| e.to_string())?;
    if bytes.len() as u64 != kib * 1024 || bytes[1080..1082] != [0x53, 0xEF] {
        return Err("mke2fs did not make the ext4".into());
    }
    Ok(bytes)
}

/// The whole disk, with something in every sector that nobody may change. With
/// `named`, it has the partition that the operator makes for the install.
fn debian(ext4: &[u8], named: bool) -> Result<Vec<u8>, String> {
    let guid = |id: u8| gptwire::Guid::from_bytes([id; 16]);
    let part = |id: u8, (first, last): (u64, u64)| {
        gptwire::Partition::new(guid(0xF0 + id), guid(id), first, last).with_name(b"debian")
    };
    let mut grub = part(1, (2048, 4095)).map_err(|e| format!("{e:?}"))?;
    grub.type_guid = gptwire::TYPE_BIOS_GRUB;
    let image = MemImage::from_vec((0..SECTORS * 512).map(|at| (at % 251) as u8 + 1).collect());
    let parts = [
        grub,
        part(2, EXT4).map_err(|e| format!("{e:?}"))?,
        part(3, SWAP).map_err(|e| format!("{e:?}"))?,
    ];
    gptwire::write(&image, guid(9), &parts).map_err(|e| format!("GPT: {e:?}"))?;
    if named {
        // `add` puts the name where `sgdisk` does, and `write` does not.
        let (first, last) = TEMPORARY;
        let part = gptwire::Partition::new(gptwire::TYPE_LINUX, guid(4), first, last)
            .with_name(PARTITION_NAME.as_bytes());
        let added = part.and_then(|part| gptwire::add(&image, &mut gptwire::Gpt::empty(), &[part]));
        added.map_err(|e| format!("GPT: {e:?}"))?;
    }
    let mut bytes = image
        .range(0, (SECTORS * 512) as usize)
        .ok_or("the image is short")?;
    bytes[EXT4.0 as usize * 512..][..ext4.len()].copy_from_slice(ext4);
    if named {
        // Only its start is blank, as when it was made where others had been.
        let blank = gptwire::BLANK_SECTORS as usize * 512;
        bytes[TEMPORARY.0 as usize * 512..][..blank].fill(0);
    }
    // As the MacBook's: Debian is the partition to start from.
    let table = gptwire::hybrid_records(EXT4.0, EXT4.1, 0x83).ok_or("no hybrid table")?;
    bytes[446..510].copy_from_slice(&table);
    Ok(bytes)
}

/// Start the ISO's install screen, and then `drive` it.
fn screen(
    root: &Path,
    iso_dir: &Path,
    target: &Path,
    label: &str,
    then: impl FnOnce(&mut Observer, &mut Hmp) -> Result<(), String>,
) -> Result<(), String> {
    let container = vm_container(root, LANE);
    let iso = iso_dir.join("os.iso");
    let invocation =
        qemu_invocation(root, &iso, &container, &[target], &[]).ok_or("cannot prepare QEMU")?;
    let drive = |observer: &mut Observer, monitor_dir: &str| {
        let mut hmp = Hmp::connect_to(monitor_port(root), Instant::now() + KEY_STEP_TIMEOUT)
            .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
        let menu = ["Instalar reemplazo TEMPORALMENTE"];
        let name = "install.bin";
        expect_text(&mut hmp, TEXT_WINDOW, iso_dir, monitor_dir, name, &menu)?;
        for key in ["down", "ret"] {
            hmp.key(key).map_err(|e| format!("sendkey {key}: {e}"))?;
        }
        then(observer, &mut hmp)
    };
    boot(root, iso_dir, label, true, invocation, drive)
        .map(drop)
        .map_err(|e| format!("{label}: {e}"))
}

fn install(root: &Path, iso_dir: &Path, target: &Path) -> Result<(), String> {
    screen(
        root,
        iso_dir,
        target,
        "dualboot-install",
        |observer, hmp| {
            observer.wait_line("TEMPORARY_INSTALL_READY", Instant::now() + BOOT_TIMEOUT)?;
            // The word that erases a whole disk does nothing here.
            keys(hmp, "BORRAR\n")?;
            let wrong = "La palabra no coincide. No se ha tocado nada.";
            observer.wait_line(wrong, Instant::now() + KEY_STEP_TIMEOUT)?;
            keys(hmp, "INSTALAR\n")?;
            observer.wait_line("TEMPORARY_INSTALL_DONE", Instant::now() + INSTALL_TIMEOUT)
        },
    )
}

/// The disk already has this system: the screen offers nothing.
fn refused(root: &Path, iso_dir: &Path, target: &Path) -> Result<(), String> {
    screen(root, iso_dir, target, "dualboot-refused", |observer, _| {
        observer.wait_line("TEMPORARY_INSTALL_REFUSED", Instant::now() + BOOT_TIMEOUT)
    })
}

/// The entry of partition `number`, from the first copy of the table.
fn entry(image: &[u8], number: usize) -> &[u8] {
    &image[1024 + (number - 1) * 128..][..128]
}

/// Number, first and last sector, and what for.
type Piece<'a> = (usize, u64, u64, &'a str);

/// What the record says about where the system went.
#[derive(Debug, PartialEq)]
struct Placed<'a> {
    /// The partition that was there, if it was that.
    used: Option<Piece<'a>>,
    /// The partitions that were made, or the pieces of the one that was there.
    pieces: Vec<Piece<'a>>,
}

impl Placed<'_> {
    /// The partitions that may have changed.
    fn partitions(&self) -> &[Piece<'_>] {
        self.used
            .as_ref()
            .map_or(&self.pieces, std::slice::from_ref)
    }
}

fn placed(record: &str) -> Result<Placed<'_>, String> {
    let number = |text: &str| {
        text.parse::<u64>()
            .map_err(|e| format!("the record has {text:?}: {e}"))
    };
    let partitions = |start: &str| {
        record
            .lines()
            .filter_map(|line| line.strip_prefix(start))
            .map(|line| {
                let [at, first, last, name] = line.split(' ').collect::<Vec<_>>()[..] else {
                    return Err(format!("the record has the line {line:?}"));
                };
                let at = number(at)? as usize;
                if !(1..=128).contains(&at) {
                    return Err(format!("{line:?}: there is no such number"));
                }
                Ok((at, number(first)?, number(last)?, name))
            })
            .collect::<Result<Vec<Piece<'_>>, _>>()
    };
    let created = partitions("created ")?;
    let used = match partitions("used ")?[..] {
        [] => {
            return Ok(Placed {
                used: None,
                pieces: created,
            });
        }
        [used] if created.is_empty() => used,
        _ => return Err("the record has more than one place".into()),
    };
    let pieces = record
        .lines()
        .filter_map(|line| line.strip_prefix("inside "))
        .map(|line| match line.split(' ').collect::<Vec<_>>()[..] {
            [first, last, name] => Ok((used.0, number(first)?, number(last)?, name)),
            _ => Err(format!("the record has the line {line:?}")),
        })
        .collect::<Result<_, String>>()?;
    Ok(Placed {
        used: Some(used),
        pieces,
    })
}

/// The table is the old one, with nothing more than what is `placed`.
fn check_table(before: &[u8], after: &[u8], placed: &Placed<'_>) -> Result<(), String> {
    let word = |entry: &[u8], at: usize| u64::from_le_bytes(std::array::from_fn(|i| entry[at + i]));
    if let Some((number, first, last, name)) = placed.used {
        // The headers too: nothing had to change.
        let backup = before.len() - 512 - ENTRIES;
        for part in [512..1024 + ENTRIES, backup..before.len()] {
            if before[part.clone()] != after[part] {
                return Err("the partition table changed".into());
            }
        }
        let old = entry(before, number);
        if name != PARTITION_NAME || (word(old, 32), word(old, 40)) != (first, last) {
            return Err(format!("the table does not have {:?}", placed.used));
        }
        let mut next = first;
        for (_, from, to, _) in &placed.pieces {
            if *from != next || to < from || *to > last {
                return Err(format!("{:?} are not inside it", placed.pieces));
            }
            next = to + 1;
        }
        return Ok(());
    }
    for number in 1..=128 {
        let (old, new) = (entry(before, number), entry(after, number));
        match placed.pieces.iter().find(|(n, ..)| *n == number) {
            None if old == new => {}
            None => {
                return Err(format!(
                    "the entry {number} changed, and it is not recorded"
                ));
            }
            Some((_, first, last, _))
                if old[..16] == [0; 16] && (word(new, 32), word(new, 40)) == (*first, *last) => {}
            Some(recorded) => return Err(format!("the table does not have {recorded:?}")),
        }
    }
    Ok(())
}

/// Compare the record with the table, and the disk with what it was. Returns
/// the record.
fn check(before: &[u8], after: &[u8], iso_dir: &Path) -> Result<String, String> {
    let image = MemImage::from_vec(after.to_vec());
    gptwire::read(&image).map_err(|e| format!("GPT: {e:?}"))?;
    // The system is at the start of the operator's partition, or it is the only
    // one of its type.
    let named = gptwire::named(&image, &mut gptwire::Gpt::empty(), PARTITION_NAME).ok();
    let first = match named {
        Some(part) => part.first_lba,
        None => only_system(&image)?,
    };
    let part = PartSlice(&image, first * 512, (SECTORS - first) * 512);
    let volume = fat::Fat16::mount(&part).map_err(|e| format!("the system's volume: {e:?}"))?;
    let read = |name: &str| {
        let mut out = vec![0; 8 << 20];
        let n = volume
            .read_file(&format!("/{name}"), &mut out)
            .map_err(|e| format!("{name}: {e:?}"))?;
        out.truncate(n);
        Ok::<_, String>(out)
    };

    let record = String::from_utf8(read(RECORD_FILE)?).map_err(|e| e.to_string())?;
    let placed = placed(&record)?;
    if placed.used.is_some() != named.is_some() {
        return Err("the partition with the name was not preferred".into());
    }
    let names: Vec<_> = placed.pieces.iter().map(|(.., name)| *name).collect();
    if names != ["system", "files", "drivers"] {
        return Err(format!("the record says that it has {names:?}"));
    }
    let (_, system_first, system_last, _) = placed.pieces[0];
    if system_first != first {
        return Err("the record's system is somewhere else".into());
    }
    for line in [
        format!("disk-sectors {SECTORS}"),
        "bios-grub 1 2048 4095".into(),
    ] {
        if !record.lines().any(|have| have == line) {
            return Err(format!("the record does not say {line:?}"));
        }
    }
    check_table(before, after, &placed)?;

    let magic = first as usize * 512 + MAGIC_AT;
    if after[magic..][..MAGIC.len()] != *MAGIC {
        return Err("the system's partition does not have its magic".into());
    }
    if read(OLD_START_FILE)? != before[..2 << 20] {
        return Err("the old start of the disk was not kept".into());
    }
    let boot = iso_dir.join("boot");
    for (name, file) in [("KERNEL.ELF", "kernel.elf"), ("DESKTOP.ELF", "desktop.elf")] {
        if read(name)? != std::fs::read(boot.join(file)).map_err(|e| e.to_string())? {
            return Err(format!("{name} is not the ISO's"));
        }
    }
    let archive = std::fs::read(boot.join("apps.tar")).map_err(|e| e.to_string())?;
    installed_programs(&volume, &archive)?;
    let zero = gptwire::Guid::ZERO;
    let system = gptwire::Partition::new(zero, zero, system_first, system_last);
    verify_grub_image(&image, 2048, &system)?;

    // With what may change put back, the disk is the old one.
    let mut undone = after.to_vec();
    let end = before.len();
    let mut put_back = |from: usize, to: usize| undone[from..to].copy_from_slice(&before[from..to]);
    put_back(0, 512);
    if placed.used.is_none() {
        put_back(512, 1024 + ENTRIES);
        put_back(end - 512 - ENTRIES, end);
    }
    put_back(2048 * 512, 4096 * 512);
    for (_, first, last, _) in placed.partitions() {
        put_back(*first as usize * 512, (*last as usize + 1) * 512);
    }
    if let Some(at) = undone.iter().zip(before).position(|(a, b)| a != b) {
        return Err(format!("sector {} changed", at / 512));
    }
    let debian = EXT4.0 as usize * 512..(SWAP.1 as usize + 1) * 512;
    if after[debian.clone()] != before[debian] {
        return Err("Debian's partitions changed".into());
    }
    Ok(record)
}

/// First sector of the partition that an installed system starts from.
fn only_system(image: &MemImage) -> Result<u64, String> {
    let gpt = gptwire::read(image).map_err(|e| format!("GPT: {e:?}"))?;
    let mut systems = (gpt.partitions().iter())
        .filter(|part| part.type_guid == gptwire::TYPE_BASIC_DATA)
        .map(|part| part.first_lba);
    match (systems.next(), systems.next()) {
        (Some(first), None) => Ok(first),
        _ => Err("there is not one system partition".into()),
    }
}

/// The new menu, and from it Debian's.
fn menus(root: &Path, iso_dir: &Path, target: &Path) -> Result<(), String> {
    let container = vm_container(root, LANE);
    let invocation =
        qemu_invocation_disk(root, iso_dir, &container, target).ok_or("cannot prepare QEMU")?;
    let drive = |_: &mut Observer, monitor_dir: &str| {
        let mut hmp = Hmp::connect_to(monitor_port_n(root, 2), Instant::now() + KEY_STEP_TIMEOUT)
            .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
        let both = [SYSTEM_TITLE, OTHER_TITLE];
        let name = "menu.bin";
        expect_text(&mut hmp, TEXT_WINDOW, iso_dir, monitor_dir, name, &both)?;
        for key in ["down", "ret"] {
            hmp.key(key).map_err(|e| format!("sendkey {key}: {e}"))?;
        }
        let own = [DEBIAN_ENTRY];
        expect_text(&mut hmp, TEXT_WINDOW, iso_dir, monitor_dir, name, &own)
    };
    boot(root, iso_dir, "dualboot-menu", true, invocation, drive)
        .map(drop)
        .map_err(|e| format!("menu: {e}"))
}

/// Without a key, the menu starts this system from its partition.
fn starts(root: &Path, iso_dir: &Path, target: &Path) -> Result<(), String> {
    let container = vm_container(root, LANE);
    // It is a kernel for people: it must not reach the real service.
    let invocation = qemu_invocation_disk(root, iso_dir, &container, target)
        .and_then(restricted)
        .ok_or("cannot prepare QEMU without a way out")?;
    let drive = |observer: &mut Observer, _: &str| {
        observer.wait_line("SETUP_CONSOLE_OK", Instant::now() + BOOT_TIMEOUT)?;
        let files = "files: 0 loaded from ide0, 0 damaged copies";
        observer.wait_line(files, Instant::now())?;
        from_the_disk(observer, USER_IMAGE_PROGRAMS)
    };
    boot(root, iso_dir, "dualboot-start", true, invocation, drive)
        .map(drop)
        .map_err(|e| format!("start: {e}"))
}

/// The commands of the record that need no Debian, for the disk `/iso/<disk>`
/// and with the old start in `/iso`.
fn undo_script(record: &str, disk: &str) -> Result<String, String> {
    ["sgdisk -d ", "dd if="]
        .iter()
        .map(|start| {
            let mut lines = record
                .lines()
                .filter_map(|line| line.strip_prefix("#   "))
                .filter(|line| line.starts_with(start));
            match (lines.next(), lines.next()) {
                (Some(line), None) => Ok(line
                    .replace("/root/", "/iso/")
                    .replace("DISK", &format!("/iso/{disk}"))),
                _ => Err(format!("the record has no single line {start:?}")),
            }
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|lines| lines.join("\n"))
}

/// Do what the record says on a copy of the disk.
fn roll_back(
    root: &Path,
    iso_dir: &Path,
    before: &[u8],
    used: &[u8],
    record: &str,
) -> Result<(), String> {
    let copy = iso_dir.join("rollback.img");
    std::fs::write(&copy, used).map_err(|e| e.to_string())?;
    // `check` compared the file on the disk with these bytes.
    std::fs::write(iso_dir.join(OLD_START_FILE), &before[..2 << 20]).map_err(|e| e.to_string())?;
    in_tools(root, iso_dir, &undo_script(record, "rollback.img")?)?;
    let undone = std::fs::read(&copy).map_err(|e| e.to_string())?;
    gptwire::read(&MemImage::from_vec(undone.clone())).map_err(|e| format!("GPT: {e:?}"))?;
    let last_array = before.len() - 512 - ENTRIES;
    // The record deletes the operator's partition too.
    let mut old = before.to_vec();
    if let Some((number, ..)) = placed(record)?.used {
        for array in [1024, last_array] {
            old[array + (number - 1) * 128..][..128].fill(0);
        }
    }
    let same = |from: usize, to: usize| undone[from..to] == old[from..to];
    if !same(1024, 1024 + ENTRIES) || !same(last_array, last_array + ENTRIES) {
        return Err("the rollback does not give the old partitions back".into());
    }
    if !same(446, 512) {
        return Err("the rollback does not give the boot sector's table back".into());
    }
    if !same(EXT4.0 as usize * 512, (SWAP.1 as usize + 1) * 512) {
        return Err("the rollback changed Debian".into());
    }
    println!("{LANE}: the record's commands give the old table back");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mmpolicy::rollback::{Place, Range, record};

    #[test]
    fn the_lane_reads_the_record_that_the_installer_writes() {
        let range = |number, first, last| Range {
            number,
            first,
            last,
        };
        let parts = [
            ("system", range(4, 110_592, 300_000)),
            ("files", range(5, 300_001, 306_144)),
        ];
        let mut text = String::new();
        let grub = range(1, 2048, 4095);
        record(&mut text, SECTORS, grub, Place::Created(&parts)).unwrap();
        assert_eq!(
            placed(&text).unwrap(),
            Placed {
                used: None,
                pieces: vec![
                    (4, 110_592, 300_000, "system"),
                    (5, 300_001, 306_144, "files")
                ]
            }
        );
        assert_eq!(
            undo_script(&text, "x.img").unwrap(),
            "sgdisk -d 4 -d 5 /iso/x.img\n\
             dd if=/iso/OLDSTART.BIN of=/iso/x.img bs=1 skip=446 seek=446 count=64 \
             conv=notrunc,fsync"
        );
        assert!(placed("created 0 1 2 system").is_err());
        assert!(placed("created 4 1 2").is_err());
        assert!(placed("created 4 1 2 system\nused 5 3 4 x").is_err());

        let place = Place::Used {
            partition: range(4, 110_592, 282_623),
            parts: &[("system", range(4, 110_592, 260_095))],
        };
        let mut text = String::new();
        record(&mut text, SECTORS, grub, place).unwrap();
        assert_eq!(
            placed(&text).unwrap(),
            Placed {
                used: Some((4, 110_592, 282_623, PARTITION_NAME)),
                pieces: vec![(4, 110_592, 260_095, "system")],
            }
        );
        let undo = undo_script(&text, "x.img").unwrap();
        assert!(undo.starts_with("sgdisk -d 4 /iso/x.img\n"));
    }

    /// With the operator's partition not one byte of the table may change, and
    /// the check sees it in every entry and in both copies.
    #[test]
    fn a_change_in_any_entry_is_seen() {
        let before = debian(&ext4(), true).unwrap();
        let (first, last) = TEMPORARY;
        let used = Placed {
            used: Some((4, first, last, PARTITION_NAME)),
            pieces: vec![(4, first, last - 2048, "system")],
        };
        assert_eq!(check_table(&before, &before, &used), Ok(()));
        let backup = before.len() - 512 - ENTRIES;
        let mut after = before.clone();
        for array in [1024, backup] {
            for number in 1..=128 {
                let at = array + (number - 1) * 128 + 60;
                after[at] ^= 1;
                assert!(check_table(&before, &after, &used).is_err(), "{number}");
                after[at] ^= 1;
            }
        }
        for pieces in [
            vec![(4, first, last + 1, "system")],
            vec![(4, first - 1, last, "system")],
        ] {
            let outside = Placed {
                used: used.used,
                pieces,
            };
            assert!(check_table(&before, &before, &outside).is_err());
        }

        // In the free space, only the entries that are recorded.
        let before = debian(&ext4(), false).unwrap();
        let image = MemImage::from_vec(before.clone());
        let id = gptwire::Guid::from_bytes([7; 16]);
        let new = gptwire::Partition::new(gptwire::TYPE_BASIC_DATA, id, first, last);
        gptwire::add(&image, &mut gptwire::Gpt::empty(), &[new]).unwrap();
        let mut after = image.range(0, before.len()).unwrap();
        let created = Placed {
            used: None,
            pieces: vec![(4, first, last, "system")],
        };
        assert_eq!(check_table(&before, &after, &created), Ok(()));
        for number in [1, 2, 3, 5, 128] {
            after[1024 + (number - 1) * 128 + 60] ^= 1;
            assert!(check_table(&before, &after, &created).is_err(), "{number}");
            after[1024 + (number - 1) * 128 + 60] ^= 1;
        }
    }

    fn ext4() -> Vec<u8> {
        let mut bytes = vec![7; (EXT4.1 - EXT4.0 + 1) as usize * 512];
        bytes[1080..1082].copy_from_slice(&[0x53, 0xEF]);
        bytes
    }

    /// The lane's disks are ones that the installer takes: with the operator's
    /// partition, that one is empty and big enough, and so is the free space
    /// after it, so using the partition is a choice.
    #[test]
    fn the_lanes_disks_have_room_after_debian() {
        let sizes = (70_000, 4_000_000);
        for (named, first) in [(true, TEMPORARY.1 + 1), (false, SWAP.1 + 1)] {
            let bytes = debian(&ext4(), named).unwrap();
            let image = MemImage::from_vec(bytes.clone());
            let gpt = gptwire::read(&image).unwrap();
            assert_eq!(gpt.partitions().len(), 3 + usize::from(named));
            let free = gptwire::largest_free(&gpt, 2048, SECTORS - 941).unwrap();
            assert_eq!(free.0, first);
            assert!(gptwire::place(free, 2048, sizes, [6144, 16_384]).is_some());

            let found = gptwire::empty_named(&image, &mut gptwire::Gpt::empty(), PARTITION_NAME);
            if !named {
                assert_eq!(found, Err(gptwire::Unfit::Missing));
                continue;
            }
            let found = found.unwrap();
            assert_eq!(
                (found.number, found.first_lba, found.last_lba),
                (4, TEMPORARY.0, TEMPORARY.1)
            );
            assert!(gptwire::place(TEMPORARY, 2048, sizes, [6144, 16_384]).is_some());
            assert_eq!(image.range(0, bytes.len()).unwrap(), bytes);
        }
    }
}
