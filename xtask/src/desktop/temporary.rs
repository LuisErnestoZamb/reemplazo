//! TEMPORARY (issue #96): `smoke-dualboot`, the install beside Debian that lets
//! the operator go back. It goes away with `iso-temporary`.
//!
//! NEEDS DOCKER AND QEMU: `cargo xtask check` only compiles it and runs its host
//! tests; the orchestrator runs the lane.
//!
//! A disk has a boot partition, an ext4 with `/boot/grub` and GRUB's own
//! modules, a swap and free space. The temporary ISO installs there. Then:
//! nothing changed outside what may change, `/ROLLBACK.TXT` names exactly the
//! partitions that the table has new, the menu shows both systems, Debian's own
//! menu opens with its own modules, and this system starts by default. Last,
//! the record's own `sgdisk` and `dd` lines, on a copy, give the old table back.
//! Its `grub-install` is not run: that needs a real Debian.

use mmpolicy::rollback::{MAGIC, MAGIC_AT, OLD_START_FILE, OTHER_TITLE, RECORD_FILE, SYSTEM_TITLE};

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
            println!("{LANE}: PASS — installed beside Debian, and the record undoes it");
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
    let target = iso_dir.join("target.img");
    let before = debian(ext4(root, &iso_dir)?)?;
    std::fs::write(&target, &before).map_err(|e| e.to_string())?;

    install(root, &iso_dir, &target)?;
    let after = std::fs::read(&target).map_err(|e| e.to_string())?;
    let record = check(&before, &after, &iso_dir)?;
    println!("{LANE}: the record matches the table, and Debian is as it was");

    menus(root, &iso_dir, &target)?;
    println!("{LANE}: the menu has both systems, and Debian's own opens");
    starts(root, &iso_dir, &target)?;
    let used = std::fs::read(&target).map_err(|e| e.to_string())?;
    check(&before, &used, &iso_dir).map_err(|e| format!("after starting it: {e}"))?;
    println!("{LANE}: the new system starts by default and leaves Debian alone");

    roll_back(root, &iso_dir, &before, &used, &record)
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

/// The whole disk, with something in every sector that nobody may change.
fn debian(ext4: Vec<u8>) -> Result<Vec<u8>, String> {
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
    let mut bytes = image
        .range(0, (SECTORS * 512) as usize)
        .ok_or("the image is short")?;
    bytes[EXT4.0 as usize * 512..][..ext4.len()].copy_from_slice(&ext4);
    // As the MacBook's: Debian is the partition to start from.
    let table = gptwire::hybrid_records(EXT4.0, EXT4.1, 0x83).ok_or("no hybrid table")?;
    bytes[446..510].copy_from_slice(&table);
    Ok(bytes)
}

fn install(root: &Path, iso_dir: &Path, target: &Path) -> Result<(), String> {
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
        observer.wait_line("TEMPORARY_INSTALL_READY", Instant::now() + BOOT_TIMEOUT)?;
        // The word that erases a whole disk does nothing here.
        keys(&mut hmp, "BORRAR\n")?;
        let wrong = "La palabra no coincide. No se ha tocado nada.";
        observer.wait_line(wrong, Instant::now() + KEY_STEP_TIMEOUT)?;
        keys(&mut hmp, "INSTALAR\n")?;
        observer.wait_line("TEMPORARY_INSTALL_DONE", Instant::now() + INSTALL_TIMEOUT)?;
        Ok(())
    };
    boot(root, iso_dir, "dualboot-install", true, invocation, drive)
        .map(drop)
        .map_err(|e| format!("install: {e}"))
}

/// The entry of partition `number`, from the first copy of the table.
fn entry(image: &[u8], number: usize) -> &[u8] {
    &image[1024 + (number - 1) * 128..][..128]
}

/// The partitions that the record says it created: number, first, last, name.
fn created(record: &str) -> Result<Vec<(usize, u64, u64, &str)>, String> {
    record
        .lines()
        .filter_map(|line| line.strip_prefix("created "))
        .map(|line| {
            let [number, first, last, name] = line.split(' ').collect::<Vec<_>>()[..] else {
                return Err(format!("the record has the line {line:?}"));
            };
            let read = |text: &str| text.parse::<u64>().map_err(|e| format!("{line:?}: {e}"));
            let number = read(number)? as usize;
            if !(1..=128).contains(&number) {
                return Err(format!("{line:?}: there is no such number"));
            }
            Ok((number, read(first)?, read(last)?, name))
        })
        .collect()
}

/// Compare the record with the table, and the disk with what it was. Returns
/// the record.
fn check(before: &[u8], after: &[u8], iso_dir: &Path) -> Result<String, String> {
    let image = MemImage::from_vec(after.to_vec());
    let gpt = gptwire::read(&image).map_err(|e| format!("GPT: {e:?}"))?;
    let system = gpt
        .partitions()
        .iter()
        .find(|part| part.type_guid == gptwire::TYPE_BASIC_DATA)
        .ok_or("no system partition")?;
    let bytes = (system.last_lba - system.first_lba + 1) * 512;
    let part = PartSlice(&image, system.first_lba * 512, bytes);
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
    let created = created(&record)?;
    let names: Vec<_> = created.iter().map(|(.., name)| *name).collect();
    if names != ["system", "files", "drivers"] {
        return Err(format!("the record says that it created {names:?}"));
    }
    for line in [
        format!("disk-sectors {SECTORS}"),
        "bios-grub 1 2048 4095".into(),
    ] {
        if !record.lines().any(|have| have == line) {
            return Err(format!("the record does not say {line:?}"));
        }
    }
    let word = |entry: &[u8], at: usize| u64::from_le_bytes(std::array::from_fn(|i| entry[at + i]));
    for number in 1..=128 {
        let (old, new) = (entry(before, number), entry(after, number));
        match created.iter().find(|(n, ..)| *n == number) {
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

    let magic = system.first_lba as usize * 512 + MAGIC_AT;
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
    verify_grub_image(&image, 2048, system)?;

    // With what may change put back, the disk is the old one.
    let mut undone = after.to_vec();
    let end = before.len();
    let mut put_back = |from: usize, to: usize| undone[from..to].copy_from_slice(&before[from..to]);
    put_back(0, 1024 + ENTRIES);
    put_back(end - 512 - ENTRIES, end);
    put_back(2048 * 512, 4096 * 512);
    for (_, first, last, _) in &created {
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
    let same = |from: usize, to: usize| undone[from..to] == before[from..to];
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
    use mmpolicy::rollback::{Range, record};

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
        record(&mut text, SECTORS, range(1, 2048, 4095), &parts).unwrap();
        assert_eq!(
            created(&text).unwrap(),
            [
                (4, 110_592, 300_000, "system"),
                (5, 300_001, 306_144, "files")
            ]
        );
        assert_eq!(
            undo_script(&text, "x.img").unwrap(),
            "sgdisk -d 4 -d 5 /iso/x.img\n\
             dd if=/iso/OLDSTART.BIN of=/iso/x.img bs=1 skip=446 seek=446 count=64 \
             conv=notrunc,fsync"
        );
        assert!(created("created 0 1 2 system").is_err());
        assert!(created("created 4 1 2").is_err());
    }

    /// The lane's disk is one that the installer takes: `gptwire` finds the
    /// free space after the swap.
    #[test]
    fn the_lanes_disk_has_room_after_debian() {
        let ext4 = vec![7; (EXT4.1 - EXT4.0 + 1) as usize * 512];
        let image = MemImage::from_vec(debian(ext4).unwrap());
        let gpt = gptwire::read(&image).unwrap();
        assert_eq!(gpt.partitions().len(), 3);
        let free = gptwire::largest_free(&gpt, 2048, SECTORS - 941).unwrap();
        assert_eq!(free.0, SWAP.1 + 1);
        assert!(free.1 - free.0 > 120_000);
    }
}
