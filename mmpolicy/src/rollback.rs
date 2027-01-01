//! TEMPORARY (issue #96): the two texts that the temporary install leaves on
//! its partition, so that the operator can go back to the system that was on
//! the disk. Having two systems is not a feature: this module, the kernel
//! feature `temporary-install` and `cargo xtask iso-temporary` go away when the
//! permanent install is decided.

use core::fmt::{Result, Write};

/// In the boot sector of the partition with the system, where FAT has nothing.
/// It is not the wipe marker of a whole disk, and gives no permission to erase.
/// Version 2 divides the partition in another way (the files' piece grows with
/// it), and nothing else says where the pieces are: with the magic of version 1
/// the kernel would look for them in the wrong place, and must not.
pub const MAGIC: &[u8] = b"reemplazo-temporary-v2";
/// Where it goes, followed by [`magic_sum`].
pub const MAGIC_AT: usize = 62;

pub const fn magic_sum() -> u8 {
    let mut sum = 0u8;
    let mut at = 0;
    while at < MAGIC.len() {
        sum = sum.wrapping_add(MAGIC[at]);
        at += 1;
    }
    sum
}

/// The GPT name of the only partition that is already there and that the install
/// may write. The operator makes it, empty, with this name.
pub const PARTITION_NAME: &str = "reemplazo-temp";

/// The boot menu and the record, at the root of that partition.
pub const MENU_FILE: &str = "GRUB.CFG";
pub const RECORD_FILE: &str = "ROLLBACK.TXT";
/// The disk's first 2 MiB as they were.
pub const OLD_START_FILE: &str = "OLDSTART.BIN";

pub const SYSTEM_TITLE: &str = "reemplazo";
pub const OTHER_TITLE: &str = "Debian (temporary, for the rollback)";

/// A partition by its number, with its first and last sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub number: u32,
    pub first: u64,
    pub last: u64,
}

/// Where the system went.
#[derive(Debug, Clone, Copy)]
pub enum Place<'a> {
    /// Into partitions that the install made. The first one has the system.
    Created(&'a [(&'a str, Range)]),
    /// Into one that was there, called [`PARTITION_NAME`]. The table did not
    /// change. `parts` are its pieces, and the system's is the first one.
    Used {
        partition: Range,
        parts: &'a [(&'a str, Range)],
    },
}

/// The boot menu. `others` are the numbers of the partitions that may have the
/// other system's `/boot`; GRUB shows the ones that do. The other system's
/// modules come from its own directory, hence `prefix`.
pub fn menu(out: &mut dyn Write, desktop: bool, others: &[u32]) -> Result {
    write!(
        out,
        "# TEMPORARY (issue #96): this menu exists to go back to the system that was\n\
         # on this disk. {RECORD_FILE} says how; that also removes this file.\n\
         set default=0\n\
         set timeout=10\n\
         menuentry \"{SYSTEM_TITLE}\" {{\n\
         \x20   search --no-floppy --file /{RECORD_FILE} --set=root\n\
         \x20   multiboot2 /KERNEL.ELF\n"
    )?;
    if desktop {
        for name in ["hello", "desktop", "account"] {
            writeln!(out, "    module2 /DESKTOP.ELF {name}")?;
        }
    }
    writeln!(out, "    boot\n}}")?;
    writeln!(out, "regexp --set=1:disk '^(hd[0-9]+),' \"$root\"")?;
    for number in others {
        // With `/boot` on the root partition, or on one of its own.
        for dir in ["/boot/grub", "/grub"] {
            write!(
                out,
                "if [ -f ($disk,gpt{number}){dir}/grub.cfg ]; then\n\
                 # TEMPORARY: only for the rollback.\n\
                 menuentry \"{OTHER_TITLE}\" {{\n\
                 \x20   set root=$disk,gpt{number}\n\
                 \x20   set prefix=($disk,gpt{number}){dir}\n\
                 \x20   configfile ($disk,gpt{number}){dir}/grub.cfg\n\
                 }}\n\
                 fi\n"
            )?;
        }
    }
    Ok(())
}

/// What the install wrote and how to undo it from the other system, with none
/// of this project's code.
pub fn record(out: &mut dyn Write, sectors: u64, bios_grub: Range, place: Place<'_>) -> Result {
    write!(
        out,
        "# reemplazo: TEMPORARY install beside another system (issue #96).\n\
         # What it wrote, in sectors of 512 bytes, the last one included. No other\n\
         # partition was changed. The lines \"created\" have the partition's number,\n\
         # its first and last sector, and what it is for. A line \"used\" says the\n\
         # same of one that was there, and the lines \"inside\" what each piece of it is.\n\
         disk-sectors {sectors}\n\
         boot-sector 0\n\
         bios-grub {} {} {}\n",
        bios_grub.number, bios_grub.first, bios_grub.last
    )?;
    let used;
    let partitions = match place {
        Place::Created(created) => {
            for (name, at) in created {
                writeln!(out, "created {} {} {} {name}", at.number, at.first, at.last)?;
            }
            created
        }
        Place::Used { partition, parts } => {
            let Range {
                number,
                first,
                last,
            } = partition;
            writeln!(out, "used {number} {first} {last} {PARTITION_NAME}")?;
            for (name, at) in parts {
                writeln!(out, "inside {} {} {name}", at.first, at.last)?;
            }
            used = [(PARTITION_NAME, partition)];
            &used
        }
    };
    let system = partitions.first().map_or(0, |(_, at)| at.number);
    write!(
        out,
        "# To go back, start Debian and do this as root. DISK is the whole disk, for\n\
         # example /dev/sda: check that it has disk-sectors with blockdev --getsz.\n\
         # The files saved in reemplazo are lost. Needs the package gdisk.\n\
         #   mount -o ro DISK{system} /mnt\n\
         #   cp /mnt/{OLD_START_FILE} /mnt/{RECORD_FILE} /root/\n\
         #   umount /mnt\n\
         #   sgdisk -p DISK        (the partitions must be the ones above)\n\
         #   grub-install --target=i386-pc DISK\n\
         #   update-grub\n\
         #   sgdisk"
    )?;
    for (_, at) in partitions {
        write!(out, " -d {}", at.number)?;
    }
    write!(
        out,
        " DISK\n\
         #   dd if=/root/{OLD_START_FILE} of=DISK bs=1 skip=446 seek=446 count=64 conv=notrunc,fsync\n\
         # The last line puts the boot sector's own partition table back, which the\n\
         # firmware of the MacBook reads. If Debian does not start from the menu,\n\
         # do the same from a Debian live system, inside a chroot of its partition.\n"
    )
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;

    fn text(write: impl FnOnce(&mut dyn Write) -> Result) -> String {
        let mut out = String::new();
        write(&mut out).unwrap();
        assert!(out.is_ascii());
        out
    }

    #[test]
    fn the_menu_starts_reemplazo_and_marks_the_other_system_as_temporary() {
        let menu = text(|out| menu(out, true, &[2]));
        assert!(menu.starts_with("# TEMPORARY (issue #96)"));
        assert!(menu.contains("set default=0\n"));
        let first = menu.find("menuentry \"reemplazo\" {").unwrap();
        let other = menu
            .find("menuentry \"Debian (temporary, for the rollback)\" {")
            .unwrap();
        assert!(first < other);
        assert!(menu.contains("    configfile ($disk,gpt2)/boot/grub/grub.cfg\n"));
        assert_eq!(menu.matches('{').count(), menu.matches('}').count());
        assert_eq!(
            menu.matches("\nif [").count(),
            menu.matches("\nfi\n").count()
        );
        let without = text(|out| super::menu(out, false, &[]));
        assert!(!without.contains("DESKTOP") && !without.contains("Debian"));
    }

    #[test]
    fn the_record_names_what_was_created_and_deletes_only_that() {
        let range = |number, first, last| Range {
            number,
            first,
            last,
        };
        let created = [
            ("system", range(4, 1000, 1999)),
            ("files", range(6, 2000, 2099)),
        ];
        let record = text(|out| record(out, 5000, range(1, 34, 99), Place::Created(&created)));
        let facts: std::vec::Vec<_> = record.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            facts,
            [
                "disk-sectors 5000",
                "boot-sector 0",
                "bios-grub 1 34 99",
                "created 4 1000 1999 system",
                "created 6 2000 2099 files",
            ]
        );
        assert!(record.contains("#   mount -o ro DISK4 /mnt\n"));
        assert!(record.contains("#   sgdisk -d 4 -d 6 DISK\n"));
    }

    #[test]
    fn the_record_of_a_partition_that_was_there_has_its_number_and_its_pieces() {
        let range = |first, last| Range {
            number: 4,
            first,
            last,
        };
        let place = Place::Used {
            partition: range(1000, 2999),
            parts: &[("system", range(1000, 1999)), ("files", range(2000, 2099))],
        };
        let grub = Range {
            number: 1,
            first: 34,
            last: 99,
        };
        let record = text(|out| record(out, 5000, grub, place));
        let facts: std::vec::Vec<_> = record.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            facts[3..],
            [
                "used 4 1000 2999 reemplazo-temp",
                "inside 1000 1999 system",
                "inside 2000 2099 files",
            ]
        );
        assert!(record.contains("#   mount -o ro DISK4 /mnt\n"));
        assert!(record.contains("#   sgdisk -d 4 DISK\n"));
    }

    #[test]
    fn the_magic_ends_before_the_boot_signature() {
        const { assert!(MAGIC_AT + MAGIC.len() < 510) };
    }
}
