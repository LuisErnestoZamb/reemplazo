//! The `apps` boot module of an image (issue #42): the programs its desktop
//! can open, which the installer also copies to `/APPS` on the disk.
//!
//! A lane, or `iso-user`, calls [`stage`] when the ISO's tree and its
//! `grub.cfg` are complete and before the image is packed: with an image that
//! exists already, `stage(..) && repack_iso(root)`.

use std::path::Path;

use mmpolicy::apps::{ARCHIVE_CAP, read_archive};

/// The module's line in GRUB's configuration. The kernel knows it by `apps`.
const MODULE_LINE: &str = "    module2 /boot/apps.tar apps\n";

/// Put `programs`, each a name without `.ELF` and the path of its ELF, into
/// `target/iso-root` as the module `apps` of every entry of the boot menu.
pub(crate) fn stage(root: &Path, programs: &[(&str, &Path)]) -> bool {
    match stage_in(&root.join("target/iso-root/boot"), programs) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("xtask: the programs of the image: {e}");
            false
        }
    }
}

fn stage_in(boot: &Path, programs: &[(&str, &Path)]) -> Result<(), String> {
    let at = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    let mut files = Vec::new();
    for (name, path) in programs {
        files.push((*name, std::fs::read(path).map_err(|e| at(path, e))?));
    }
    let archive = archive(&files)?;
    let cfg_path = boot.join("grub/grub.cfg");
    let cfg = std::fs::read_to_string(&cfg_path).map_err(|e| at(&cfg_path, e))?;
    let cfg = with_module(&cfg)?;
    let tar = boot.join("apps.tar");
    std::fs::write(&tar, archive).map_err(|e| at(&tar, e))?;
    std::fs::write(&cfg_path, cfg).map_err(|e| at(&cfg_path, e))
}

/// Every entry of `cfg` with the module's line before its `boot`.
fn with_module(cfg: &str) -> Result<String, String> {
    if cfg.contains(MODULE_LINE) {
        return Ok(cfg.into());
    }
    let entries = cfg.matches("menuentry ").count();
    if entries == 0 || cfg.matches("\n    boot\n").count() != entries {
        return Err("grub.cfg no longer has one `boot` in each entry".into());
    }
    Ok(cfg.replace("\n    boot\n", &format!("\n{MODULE_LINE}    boot\n")))
}

/// A ustar archive with one `<NAME>.ELF` for each program. It is made here and
/// not with the host's `tar`, which on macOS may add files of its own; the same
/// programs always give the same bytes.
pub(crate) fn archive(programs: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for (name, elf) in programs {
        if !elf.starts_with(b"\x7fELF") {
            return Err(format!("{name} is not an ELF file"));
        }
        let file = format!("{name}.ELF");
        if file.len() > 100 {
            return Err(format!("the name {name} is too long"));
        }
        let mut header = [0u8; 512];
        let mut put = |at: usize, text: &[u8]| header[at..at + text.len()].copy_from_slice(text);
        put(0, file.as_bytes());
        put(100, b"0000644\0"); // mode
        put(108, b"0000000\0"); // owner
        put(116, b"0000000\0"); // group
        put(124, format!("{:011o}\0", elf.len()).as_bytes());
        put(136, b"00000000000\0"); // time
        put(148, b"        "); // the checksum counts itself as spaces
        put(156, b"0"); // a regular file
        put(257, b"ustar\x0000");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend(header);
        out.extend(elf);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    // The kernel's own reader and limits, so that a wrong image is not made.
    let found = read_archive(&out)?.len();
    if out.len() > ARCHIVE_CAP || found != programs.len() {
        return Err("the kernel would not take the archive".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::f15_pins::tests::{block_after, code, index_of};
    use mmpolicy::apps::{APP_FILE_CAP, MAX_APPS, Name};

    fn elf(len: usize) -> Vec<u8> {
        let mut bytes = vec![0xA5; len.max(4)];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes
    }

    #[test]
    fn the_archive_has_every_program_whole() {
        let programs = [("TESTAPP", elf(513)), ("DRIVERS", elf(100_000))];
        let bytes = archive(&programs).unwrap();
        let catalog = read_archive(&bytes).unwrap();
        for (name, elf) in &programs {
            let name = Name::new(name.as_bytes()).unwrap();
            assert_eq!(catalog.find(name), Some(&elf[..]));
        }
        assert!(read_archive(&archive(&[]).unwrap()).unwrap().is_empty());
    }

    /// Another reader of the format than ours.
    #[test]
    fn the_host_s_tar_reads_the_archive() {
        let dir = std::env::temp_dir().join(format!("reemplazo-apps-tar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("apps.tar");
        std::fs::write(&path, archive(&[("A", elf(700)), ("B2", elf(5))]).unwrap()).unwrap();
        let out = std::process::Command::new("tar")
            .arg("-tf")
            .arg(&path)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"A.ELF\nB2.ELF\n");
    }

    #[test]
    fn what_the_kernel_would_refuse_is_not_archived() {
        assert!(archive(&[("A", b"#!/bin/sh".to_vec())]).is_err());
        for name in ["lower", "TOOLONGNAME", "", "A/B"] {
            assert!(archive(&[(name, elf(4))]).is_err(), "{name}");
        }
        assert!(archive(&[("A", elf(4)), ("A", elf(4))]).is_err());
        assert!(archive(&[("A", elf(APP_FILE_CAP))]).is_ok());
        assert!(archive(&[("A", elf(APP_FILE_CAP + 1))]).is_err());
        let names: Vec<_> = (0..=MAX_APPS).map(|n| format!("P{n}")).collect();
        let programs: Vec<_> = names.iter().map(|n| (n.as_str(), elf(4))).collect();
        assert!(archive(&programs[..MAX_APPS]).is_ok());
        assert!(archive(&programs).is_err());
    }

    #[test]
    fn every_entry_of_the_real_menus_gets_the_module_once() {
        let base = include_str!("../../iso/boot/grub/grub.cfg");
        let desktop = crate::desktop::desktop_grub_config(base).unwrap();
        let user = crate::desktop::user_grub_config(&desktop).unwrap();
        for (cfg, entries) in [(base, 2), (&desktop, 1), (&user, 2)] {
            let with = with_module(cfg).unwrap();
            assert_eq!(with.matches(MODULE_LINE).count(), entries);
            assert_eq!(with.replace(MODULE_LINE, ""), cfg);
            assert_eq!(with_module(&with).unwrap(), with);
        }
        assert!(with_module("menuentry \"x\" {\n}\n").is_err());
    }

    #[test]
    fn staging_writes_the_module_and_its_line() {
        let dir = std::env::temp_dir().join(format!("reemplazo-apps-{}", std::process::id()));
        let boot = dir.join("target/iso-root/boot");
        std::fs::create_dir_all(boot.join("grub")).unwrap();
        let cfg = "menuentry \"x\" {\n    multiboot2 /k\n    boot\n}\n";
        std::fs::write(boot.join("grub/grub.cfg"), cfg).unwrap();
        let program = dir.join("user-drivers");
        std::fs::write(&program, elf(10)).unwrap();
        let staged = stage(&dir, &[("DRIVERS", &program)]);
        let missing = stage(&dir, &[("DRIVERS", &dir.join("nothing"))]);
        let cfg = std::fs::read_to_string(boot.join("grub/grub.cfg"));
        let tar = std::fs::read(boot.join("apps.tar"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(staged && !missing);
        assert!(cfg.unwrap().contains(MODULE_LINE));
        assert_eq!(read_archive(&tar.unwrap()).unwrap().len(), 1);
    }

    /// No program costs memory before it is opened, and a closed one gives
    /// back all it had.
    #[test]
    fn the_kernel_holds_no_program_and_frees_a_finished_one() {
        let store = code("kernel/src/userland/apps.rs");
        assert!(!store.contains("ARCHIVE_CAP]"), "a static archive buffer");
        // `capture` runs on every boot with the module: it only keeps slices
        // of it. That the memory of a closed program comes back whole is
        // `desktoptest`'s to prove, from the count of free frames.
        let capture = block_after(&store, "pub(crate) fn capture(", "apps.rs");
        for copy in ["copy_nonoverlapping", "Vec", ".to_vec(", "copy_from_slice"] {
            assert!(!capture.contains(copy), "capture copies with {copy}");
        }
        let desktoptest = include_str!("desktop.rs");
        assert!(desktoptest.contains("(r.freed, r.free) == (rounds[1].freed, rounds[1].free)"));
        assert!(include_str!("desktop/drive.rs").contains("if one.kept == 0"));
        let spawn = code("kernel/src/userland/spawn.rs");
        let reap = block_after(&spawn, "fn reap(", "spawn.rs");
        let surfaces = index_of(reap, "release_dead()", "reap");
        assert!(surfaces < index_of(reap, "memory::free_user_space(", "reap"));
        let memory = code("kernel/src/memory.rs");
        let free = block_after(&memory, "pub fn free_user_space(", "memory.rs");
        let refuse = index_of(free, "current_pml4()? == root", "free_user_space");
        assert!(refuse < index_of(free, "teardown::release(", "free_user_space"));
        // The store answers before the user's files are looked at.
        let path = block_after(&spawn, "fn spawn_path(", "spawn.rs");
        assert!(
            index_of(path, "apps::in_store(path)", "spawn_path")
                < index_of(path, "vfs::lookup(path)", "spawn_path")
        );
    }
}
