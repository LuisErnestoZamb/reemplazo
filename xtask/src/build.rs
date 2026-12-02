use super::*;

pub(crate) fn check(root: &Path) -> bool {
    // Host crates (xtask, mbi, net, …) and kernel are linted separately: the
    // kernel is no_std and only valid for x86_64-unknown-none, never host.
    sh(root, "cargo", &["fmt", "--all", "--check"])
        && sh(
            root,
            "cargo",
            &[
                "clippy",
                "-p",
                "xtask",
                "-p",
                "ahci-wire",
                "-p",
                "aiwire",
                "-p",
                "git-pktline",
                "-p",
                "ssh-wire",
                "-p",
                "editorbuf",
                "-p",
                "usbwire",
                "-p",
                "sky2-wire",
                "-p",
                "mbi",
                "-p",
                "mmpolicy",
                "-p",
                "net",
                "-p",
                "pci",
                "-p",
                "rtc",
                "-p",
                "fat",
                "-p",
                "git-pack",
                "-p",
                "gptwire",
                "-p",
                "git-store",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        )
        && sh(
            root,
            "cargo",
            &[
                "clippy",
                "-p",
                "kernel",
                "--release",
                "--target",
                "x86_64-unknown-none",
                "--",
                "-D",
                "warnings",
            ],
        )
        && sh(
            root,
            "cargo",
            &[
                "clippy",
                "-p",
                "user-hello",
                "--release",
                "--target",
                "x86_64-unknown-none",
                "--",
                "-D",
                "warnings",
            ],
        )
        && sh(
            root,
            "cargo",
            &[
                "test",
                "-p",
                "xtask",
                "-p",
                "ahci-wire",
                "-p",
                "aiwire",
                "-p",
                "git-pktline",
                "-p",
                "ssh-wire",
                "-p",
                "editorbuf",
                "-p",
                "usbwire",
                "-p",
                "sky2-wire",
                "-p",
                "mbi",
                "-p",
                "mmpolicy",
                "-p",
                "net",
                "-p",
                "pci",
                "-p",
                "rtc",
                "-p",
                "fat",
                "-p",
                "git-pack",
                "-p",
                "gptwire",
                "-p",
                "git-store",
            ],
        )
        && build_kernel(root)
}

pub(crate) fn build_kernel(root: &Path) -> bool {
    sh(
        root,
        "cargo",
        &[
            "build",
            "-p",
            "kernel",
            "--release",
            "--target",
            "x86_64-unknown-none",
        ],
    )
}

/// Cross-compile the first userland ELF and stage it at
/// `target/iso-root/boot/hello.elf`. The integrator adds the
/// `module2 /boot/hello.elf hello` line to the **new smoke-user** GRUB
/// config; this command deliberately does not touch the existing
/// `iso()`/`smoke*` paths, so their ISOs stay byte-identical.
pub(crate) fn build_user(root: &Path) -> bool {
    // The user ELF is linked at USER_BASE = 0x8000_0000_0000 (512 GiB),
    // outside the small code model's signed-32-bit absolute relocation
    // range. `code-model=large` is scoped to THIS cargo invocation via
    // RUSTFLAGS — setting it in the global .cargo/config.toml changed the
    // kernel's codegen (2.4 -> 3.6 MiB) and broke boot. Keep the two
    // targets strictly separate.
    let status = Command::new("cargo")
        .args([
            "build",
            "-p",
            "user-hello",
            "--release",
            "--target",
            "x86_64-unknown-none",
        ])
        .env(
            "RUSTFLAGS",
            "-C target-cpu=x86-64 -C relocation-model=static -C code-model=large",
        )
        .current_dir(root)
        .status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("xtask user: cargo build failed with {s}");
            return false;
        }
        Err(e) => {
            eprintln!("xtask user: cannot run cargo: {e}");
            return false;
        }
    }
    let elf = root.join("target/x86_64-unknown-none/release/user-hello");
    let boot = root.join("target/iso-root/boot");
    if let Err(e) = std::fs::create_dir_all(&boot) {
        eprintln!("xtask user: cannot create {}: {e}", boot.display());
        return false;
    }
    let dest = boot.join("hello.elf");
    if let Err(e) = std::fs::copy(&elf, &dest) {
        eprintln!(
            "xtask user: cannot copy {} → {}: {e}",
            elf.display(),
            dest.display()
        );
        return false;
    }
    println!("xtask user: {} → {}", elf.display(), dest.display());
    true
}

/// Hito 5: cross-compile `user-net` (its own tiny workspace, so the root
/// member list stays owned by the integrator) and leave the ELF at
/// `target/x86_64-unknown-none/release/user-net`. `stage_net_module`
/// then copies it into the ISO under the multiboot module name `hello`,
/// which is the one name the kernel's U1 loader captures today. This ELF
/// carries the hito-3 console preamble and the hito-4 FS/editor proofs as
/// well as the new network proof, so the existing
/// `USER_CONSOLE_OK`/`USER_SHELL_OK`/`USER_FS_OK`/`USER_EDITOR_OK` markers
/// keep working. Same `code-model=large` scoping rule as `build_user` —
/// never set it globally.
fn build_user_net(root: &Path) -> bool {
    let manifest = root.join("user/net/Cargo.toml");
    let status = Command::new("cargo")
        .args([
            "build",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--release",
            "--target",
            "x86_64-unknown-none",
        ])
        .env(
            "RUSTFLAGS",
            "-C target-cpu=x86-64 -C relocation-model=static -C code-model=large",
        )
        .env("CARGO_TARGET_DIR", root.join("target"))
        .current_dir(root)
        .status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("xtask user-net: cargo build failed with {s}");
            return false;
        }
        Err(e) => {
            eprintln!("xtask user-net: cannot run cargo: {e}");
            return false;
        }
    }
    let elf = root.join("target/x86_64-unknown-none/release/user-net");
    if !elf.is_file() {
        eprintln!("xtask user-net: no ELF at {}", elf.display());
        return false;
    }
    println!("xtask user-net: built {}", elf.display());
    true
}

/// Build the committed four-tab desktop in its own workspace. Its target dir
/// is deliberately crate-local (the demo staging rule), and its ELF is
/// validated before it can become a boot module.
fn build_user_desktop(root: &Path) -> Option<PathBuf> {
    let manifest = root.join("user/desktop/Cargo.toml");
    let target_dir = root.join("user/desktop/target");
    let status = Command::new("cargo")
        .args([
            "build",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--release",
            "--target",
            "x86_64-unknown-none",
        ])
        .env(
            "RUSTFLAGS",
            "-C target-cpu=x86-64 -C relocation-model=static -C code-model=large",
        )
        .env("CARGO_TARGET_DIR", &target_dir)
        .current_dir(root)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("xtask desktop: cargo build failed with {status}");
            return None;
        }
        Err(e) => {
            eprintln!("xtask desktop: cannot run cargo: {e}");
            return None;
        }
    }
    let elf = target_dir.join("x86_64-unknown-none/release/user-desktop");
    let bytes = match std::fs::read(&elf) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask desktop: cannot read {}: {e}", elf.display());
            return None;
        }
    };
    if let Err(e) = super::desktop::validate_user_elf(&bytes) {
        eprintln!("xtask desktop: invalid user ELF {}: {e}", elf.display());
        return None;
    }
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask desktop: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return None;
    }
    println!("xtask desktop: built and validated {}", elf.display());
    Some(elf)
}

/// Build the hito-6 parent/child executable in its own workspace and target
/// directory. Reusing the desktop's strict ELF validator enforces the same
/// seeded-static contract: exactly one writable, fully file-backed PT_LOAD
/// and no non-empty NOBITS/.bss section for the U1 loader to trip over.
fn build_user_git(root: &Path) -> Option<PathBuf> {
    let manifest = root.join("user/git/Cargo.toml");
    let target_dir = root.join("user/git/target");
    let status = Command::new("cargo")
        .args([
            "build",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--release",
            "--target",
            "x86_64-unknown-none",
        ])
        .env(
            "RUSTFLAGS",
            "-C target-cpu=x86-64 -C relocation-model=static -C code-model=large",
        )
        .env("CARGO_TARGET_DIR", &target_dir)
        .current_dir(root)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("xtask user-git: cargo build failed with {status}");
            return None;
        }
        Err(e) => {
            eprintln!("xtask user-git: cannot run cargo: {e}");
            return None;
        }
    }
    let elf = target_dir.join("x86_64-unknown-none/release/user-git");
    let bytes = match std::fs::read(&elf) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask user-git: cannot read {}: {e}", elf.display());
            return None;
        }
    };
    if let Err(e) = super::desktop::validate_user_elf(&bytes) {
        eprintln!("xtask user-git: invalid user ELF {}: {e}", elf.display());
        return None;
    }
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask user-git: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return None;
    }
    println!("xtask user-git: built and validated {}", elf.display());
    Some(elf)
}

/// Build the ALLOC_P0 ring-3 ELF (`user/stdhello`) in its own workspace.
///
/// Same baseline flags as every other user ELF in this repo
/// (`target-cpu=x86-64`, `relocation-model=static`, `code-model=large`) —
/// never `target-cpu=native`: the 2007 MacBook's Merom would SIGILL on
/// anything above x86-64-v1, and `code-model=large` is scoped to *this*
/// cargo invocation because `USER_BASE` (512 GiB) is outside the signed
/// 32-bit absolute relocation range.
///
/// The ELF is validated with the desktop's strict contract before it can
/// become a boot module: exactly one writable, fully file-backed `PT_LOAD`,
/// no NOBITS/.bss state, and the entry point inside an executable load.
/// That is the same shape the kernel's loader (`kernel/src/userland/elf.rs`)
/// accepts, so no kernel change is needed to boot it.
fn build_user_stdhello(root: &Path) -> Option<PathBuf> {
    let manifest = root.join("user/stdhello/Cargo.toml");
    let target_dir = root.join("user/stdhello/target");
    let status = Command::new("cargo")
        .args([
            "build",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--release",
            "--target",
            "x86_64-unknown-none",
        ])
        .env(
            "RUSTFLAGS",
            "-C target-cpu=x86-64 -C relocation-model=static -C code-model=large",
        )
        .env("CARGO_TARGET_DIR", &target_dir)
        .current_dir(root)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("xtask stdhello: cargo build failed with {status}");
            return None;
        }
        Err(e) => {
            eprintln!("xtask stdhello: cannot run cargo: {e}");
            return None;
        }
    }
    let elf = target_dir.join("x86_64-unknown-none/release/user-stdhello");
    let bytes = match std::fs::read(&elf) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask stdhello: cannot read {}: {e}", elf.display());
            return None;
        }
    };
    if let Err(e) = super::desktop::validate_user_elf(&bytes) {
        eprintln!("xtask stdhello: invalid user ELF {}: {e}", elf.display());
        return None;
    }
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask stdhello: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return None;
    }
    println!("xtask stdhello: built and validated {}", elf.display());
    Some(elf)
}

/// Where the ALLOC_P0 ELF is built. The lane's ISA scan reads this exact
/// file, so the scanned bytes are the bytes that get staged.
pub(crate) fn stdhello_elf_path(root: &Path) -> PathBuf {
    root.join("user/stdhello/target/x86_64-unknown-none/release/user-stdhello")
}

/// Hito 5 counterpart of [`stage_hello_module`]: stage the `user-net` ELF
/// as the `hello` multiboot module for the dedicated `smoke-user` ISO.
/// Reuses the existing capture path in `kernel/src/userland/module.rs`, so
/// no kernel loader change is needed to run the network process. The
/// module carries U3/U4 proofs too because U1 still has one capture slot.
fn stage_net_module(root: &Path, iso_root: &Path, cfg_path: &Path) {
    let relative = root.join("target/x86_64-unknown-none/release/user-net");
    let bytes = match std::fs::read(&relative) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask user-net: cannot read {}: {e}", relative.display());
            return;
        }
    };
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask user-net: ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return;
    }
    if let Err(e) = std::fs::write(iso_root.join("boot/hello.elf"), bytes) {
        eprintln!("xtask user-net: cannot write boot/hello.elf: {e}");
        return;
    }
    let cfg = match std::fs::read_to_string(cfg_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("xtask user-edit: cannot read {}: {e}", cfg_path.display());
            return;
        }
    };
    if cfg.contains("module2 /boot/hello.elf hello") {
        return;
    }
    let cfg = cfg.replacen(
        "    boot\n",
        "    module2 /boot/hello.elf hello\n    boot\n",
        1,
    );
    if let Err(e) = std::fs::write(cfg_path, cfg) {
        eprintln!("xtask user-net: cannot write {}: {e}", cfg_path.display());
    }
}

/// The early config embedded **inside `core.img`** (`grub-mkimage -c`)
/// — this is what boots the *installed* disk (§4, §8.6):
///
/// - `search --no-floppy --file /KERNEL.ELF --set=root` finds the FAT16
///   partition by content, so the installed system does not depend on
///   the BIOS/GRUB drive number or on `(hd0,gpt2)` being the right one
///   (the `-p` prefix baked below still sets that as the fallback root
///   in `grub_set_prefix_and_root`, so even a failed search leaves a
///   working root on a single-disk machine);
/// - `multiboot2 /KERNEL.ELF` loads the kernel the installer wrote;
/// - `boot` transfers control (the `boot` command is a dependency of
///   `multiboot2.mod` in GRUB's `moddep.lst`, so it is in core).
///
/// The config runs from `grub_main` *after* the embedded modules are
/// loaded and after `root`/`prefix` are set (GRUB 2.12
/// `grub-core/kern/main.c`), which is why these commands exist.
const GRUB_EARLY_CFG: &str = "\
search --no-floppy --file /KERNEL.ELF --set=root
multiboot2 /KERNEL.ELF
boot
";

/// Build the I1b artifacts in the tools image, the exact commands
/// `grub-install` would use to obtain them (docs/installer.md §8.6):
///
/// - `grub-mkimage -O i386-pc` builds `core.img` for the BIOS platform
///   with the boot-critical modules only (`biosdisk` to read the disk,
///   `part_gpt` + `fat` to find p2, `multiboot2` to load our kernel,
///   `normal` for the command machinery, `search` + `search_fs_file`
///   for the embedded config), prefix `(hd0,gpt2)/boot/grub` (the
///   single-disk default the early config's `search` self-heals), and
///   the early config embedded;
/// - `boot.img` is copied verbatim from `grub-pc-bin`
///   (`/usr/lib/grub/i386-pc/boot.img`, 512 B); the *installer* patches
///   its LBA field and partition table later (§8.6) — the artifact on
///   the ISO is the pristine one;
/// - both are concatenated as `grubpayload.bin` = `boot.img ‖ core.img`
///   (the documented module layout; the kernel splits at 512 B). The
///   1 MiB check is the `bios_grub` bound: a `core.img` that no longer
///   fits p1 must fail the ISO build, not the install.
const GRUB_ARTIFACTS_SH: &str = "\
set -e
grub-mkimage -O i386-pc -o /work/boot/core.img \
    -p '(hd0,gpt2)/boot/grub' -c /work/boot/early.cfg \
    biosdisk part_gpt fat multiboot2 normal search search_fs_file
cp /usr/lib/grub/i386-pc/boot.img /work/boot/boot.img
core=$(wc -c < /work/boot/core.img)
[ \"$core\" -le 1048576 ]
cat /work/boot/boot.img /work/boot/core.img > /work/boot/grubpayload.bin
ls -l /work/boot/boot.img /work/boot/core.img /work/boot/grubpayload.bin
";

pub(crate) fn iso(root: &Path) -> bool {
    iso_inner(root, false, false, false, false)
}

/// Dedicated ISO whose one GRUB entry is `reemplazo-desktop` and whose
/// `hello` module is the actual standalone `user-desktop` ELF.
pub(crate) fn iso_desktop(root: &Path) -> bool {
    iso_inner_ex(root, false, false, false, false, true, false, false, false)
}

/// Dedicated kernel-compositor ISO. Only the exact `wm` module argument opts
/// into the WM boot path; the ordinary ISO and all of its assertions stay put.
pub(crate) fn iso_wm(root: &Path) -> bool {
    iso_inner_ex(root, false, false, false, false, false, false, true, false)
}

/// Hito 6: stage the actual `user-git` ELF in the loader's one `hello`
/// slot. `Spawn("/GIT.ELF")` then reloads this same captured image into a
/// second address space; no VFS launcher redesign or second module is needed.
/// The existing direct ring-3 (`desktop` flag) lane registers the user network
/// stack without running unrelated internet proofs; the staged image is still
/// exclusively user-git, not user-desktop.
pub(crate) fn iso_git(root: &Path) -> bool {
    iso_inner_ex(root, false, false, false, false, false, true, false, false)
}

/// Dedicated ALLOC_P0 ISO: the real `user/stdhello` ELF in the loader's one
/// `hello` module slot, plus the `demo` flag that keeps the boot chain free
/// of every internet proof (no network, no credentials, no mocks).
///
/// The staged-module mechanism is the established one: GRUB loads the ELF as
/// the multiboot2 module `hello`, and the kernel captures it into its own
/// 4 MiB static before the frame allocator exists
/// (`kernel/src/userland/module.rs`), exactly like `smoke-user`'s `user-net`
/// image and the desktop's `user-desktop` image.
pub(crate) fn iso_stdhello(root: &Path) -> bool {
    iso_inner_ex(root, false, false, true, false, false, false, false, true)
}

/// Hard cap on the `hello` module: the kernel's capture buffer is 4 MiB
/// (`kernel/src/userland/module.rs::HELLO_MODULE_CAP`). Keep both in sync.
const HELLO_MODULE_CAP: u64 = 4 * 1024 * 1024;

/// Where the userland agent's build puts the first user ELF. The first hit
/// wins; `target/iso-root/hello.elf` lets a caller pre-stage the binary
/// without owning `user/hello/`.
// Retained for `xtask user` / the integrator: hito 3's smoke-user stages
// the shell instead, but the U1 hello path is still a supported build.
#[allow(dead_code)]
const HELLO_SOURCES: &[&str] = &[
    // The real cargo artifact (built by `xtask user` / `iso_inner`).
    "target/x86_64-unknown-none/release/user-hello",
    "user/hello/target/x86_64-unknown-none/release/hello",
    "user/hello/target/x86_64-unknown-none/release/hello.elf",
    "user/hello/hello.elf",
    "target/iso-root/boot/hello.elf",
    "target/iso-root/hello.elf",
];

/// First existing path for the userland `hello` build, if any.
#[allow(dead_code)]
fn hello_source(root: &Path) -> Option<std::path::PathBuf> {
    HELLO_SOURCES
        .iter()
        .map(|src| root.join(src))
        .find(|path| path.is_file())
}

/// Copy the `hello` ELF into the ISO and add `module2 /boot/hello.elf hello`
/// to GRUB's config (the name is the module's command line, matched by the
/// kernel before its frame allocator exists). Missing binary → silent
/// no-op; present but too large → loud ISO-build failure.
#[allow(dead_code)]
fn stage_hello_module(root: &Path, iso_root: &Path, cfg_path: &Path) {
    let Some(relative) = hello_source(root) else {
        eprintln!("xtask: no user hello ELF found; skipping ELF_OK module");
        return;
    };
    let bytes = match std::fs::read(&relative) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask: cannot read {}: {e}", relative.display());
            return;
        }
    };
    if bytes.len() as u64 > HELLO_MODULE_CAP {
        eprintln!(
            "xtask: user hello ELF is {} B, above the {HELLO_MODULE_CAP} B module cap",
            bytes.len()
        );
        return;
    }
    if let Err(e) = std::fs::write(iso_root.join("boot/hello.elf"), bytes) {
        eprintln!("xtask: cannot write boot/hello.elf: {e}");
        return;
    }
    let cfg = match std::fs::read_to_string(cfg_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("xtask: cannot read {}: {e}", cfg_path.display());
            return;
        }
    };
    if cfg.contains("module2 /boot/hello.elf hello") {
        return;
    }
    let cfg = cfg.replacen(
        "    boot\n",
        "    module2 /boot/hello.elf hello\n    boot\n",
        1,
    );
    if let Err(e) = std::fs::write(cfg_path, cfg) {
        eprintln!("xtask: cannot write {}: {e}", cfg_path.display());
    }
}

/// [`iso`] with the hardware bring-up module: when `hwtest` is set,
/// the ISO carries `boot/sshd.bin` (one keypair: host seed ‖ the
/// authorized client's raw public key) and the GRUB config loads it
/// as the multiboot2 module `sshd`, which switches the kernel into
/// `crate::hwtest` (static address, sshd, no smoke chain).
pub(crate) fn iso_inner(
    root: &Path,
    hwtest: bool,
    user_mode: bool,
    demo: bool,
    shell: bool,
) -> bool {
    iso_inner_ex(
        root, hwtest, user_mode, demo, shell, false, false, false, false,
    )
}

#[allow(clippy::too_many_arguments)]
fn iso_inner_ex(
    root: &Path,
    hwtest: bool,
    user_mode: bool,
    demo: bool,
    shell: bool,
    desktop: bool,
    git: bool,
    wm: bool,
    stdhello: bool,
) -> bool {
    if !build_kernel(root) {
        return false;
    }
    // U1: build/stage the userland ELF only in the dedicated smoke-user
    // ISO. The standard smoke/install/ssh/hwtest ISOs stay byte-identical
    // (no hello module -> no ELF_OK -> original marker chains).
    // Hito 5: the smoke-user ISO runs the network process under the
    // existing `hello` module name (the U1 loader's one capture slot). Its
    // ELF also carries the hito-3 console and hito-4 FS/editor proofs, so
    // every earlier marker group stays in the chain.
    if user_mode && !build_user_net(root) {
        return false;
    }
    let desktop_elf = if desktop {
        match build_user_desktop(root) {
            Some(elf) => Some(elf),
            None => return false,
        }
    } else {
        None
    };
    let git_elf = if git {
        match build_user_git(root) {
            Some(elf) => Some(elf),
            None => return false,
        }
    } else {
        None
    };
    let kernel = root.join("target/x86_64-unknown-none/release/kernel");
    let iso_root = root.join("target/iso-root");
    let _ = std::fs::remove_dir_all(&iso_root);
    let boot_dir = iso_root.join("boot/grub");
    if let Err(e) = std::fs::create_dir_all(&boot_dir) {
        eprintln!("xtask: cannot create {}: {e}", boot_dir.display());
        return false;
    }
    if let Err(e) = std::fs::copy(&kernel, iso_root.join("boot/kernel.elf")) {
        eprintln!("xtask: cannot copy {}: {e}", kernel.display());
        return false;
    }
    if let Err(e) = std::fs::copy(
        root.join("iso/boot/grub/grub.cfg"),
        boot_dir.join("grub.cfg"),
    ) {
        eprintln!("xtask: cannot copy grub.cfg: {e}");
        return false;
    }

    if hwtest {
        // Keys + module: one keypair serves as the host key and the
        // authorized client key (self-signed bring-up setup).
        let mut client_seed = [0u8; 32];
        let mut server_seed = [0u8; 32];
        let mut authorized = Vec::new();
        if let Err(e) = generate_ssh_smoke_keys(
            &iso_root,
            &mut client_seed,
            &mut server_seed,
            &mut authorized,
        ) {
            eprintln!("xtask hwtest: cannot write the sshd keys: {e}");
            return false;
        }
        let key_file = iso_root.join(INTEROP_KEY_FILE);
        let raw_key = match std::fs::read(&key_file) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!("xtask hwtest: cannot read {}: {e}", key_file.display());
                return false;
            }
        };
        let (seed, public) = match parse_openssh_ed25519(&raw_key) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("xtask hwtest: cannot parse {}: {e}", key_file.display());
                return false;
            }
        };
        let mut module = [0u8; 64];
        module[..32].copy_from_slice(&seed);
        module[32..].copy_from_slice(&public);
        let module_path = iso_root.join("boot/sshd.bin");
        if let Err(e) = std::fs::write(&module_path, module) {
            eprintln!("xtask hwtest: cannot write {}: {e}", module_path.display());
            return false;
        }
        // Load it as the multiboot2 module `sshd` (the kernel matches
        // the command line, not the file name).
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask hwtest: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        let cfg = cfg.replacen(
            "    boot\n",
            "    module2 /boot/sshd.bin sshd\n    boot\n",
            1,
        );
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask hwtest: cannot write {}: {e}", cfg_path.display());
            return false;
        }
    }
    // U1: stage the first userland ELF as multiboot2 module `hello`.
    // `m-userland-elf` owns `user/hello/`; until that binary lands this is
    // a silent no-op, so diskless/installed-system boots keep their marker
    // chains. With the ELF present the kernel's ELF_OK proof runs after
    // SHELL_OK (the module is captured before `memory::init`).
    if user_mode {
        stage_net_module(root, &iso_root, &boot_dir.join("grub.cfg"));
    }
    if let Some(elf) = git_elf {
        if let Err(e) = std::fs::copy(&elf, iso_root.join("boot/hello.elf")) {
            eprintln!("xtask user-git: cannot stage {}: {e}", elf.display());
            return false;
        }
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask user-git: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        if let Err(e) = std::fs::write(iso_root.join("boot/desktop.flag"), b"desktop") {
            eprintln!("xtask user-git: cannot write direct-user boot flag: {e}");
            return false;
        }
        let cfg = cfg.replacen(
            "    boot\n",
            "    module2 /boot/hello.elf hello\n    module2 /boot/desktop.flag desktop\n    boot\n",
            1,
        );
        if !cfg.contains("module2 /boot/hello.elf hello")
            || !cfg.contains("module2 /boot/desktop.flag desktop")
        {
            eprintln!("xtask user-git: base grub.cfg has no boot insertion point");
            return false;
        }
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask user-git: cannot write {}: {e}", cfg_path.display());
            return false;
        }
    }
    if let Some(elf) = desktop_elf {
        if let Err(e) = std::fs::copy(&elf, iso_root.join("boot/desktop.elf")) {
            eprintln!("xtask desktop: cannot stage {}: {e}", elf.display());
            return false;
        }
        if let Err(e) = std::fs::write(iso_root.join("boot/desktop.flag"), b"desktop") {
            eprintln!("xtask desktop: cannot write desktop.flag: {e}");
            return false;
        }
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask desktop: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        let cfg = match super::desktop::desktop_grub_config(&cfg) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask desktop: {e}");
                return false;
            }
        };
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask desktop: cannot write {}: {e}", cfg_path.display());
            return false;
        }
    }
    if demo {
        if stdhello {
            // ALLOC_P0 lane: the real `user/stdhello` ELF in the loader's
            // one `hello` slot. The staged-module mechanism is the
            // established one — GRUB loads the ELF as the multiboot2 module
            // `hello` and the kernel captures it into its own 4 MiB static
            // before the frame allocator exists
            // (`kernel/src/userland/module.rs`), exactly like `smoke-user`'s
            // `user-net` image and the desktop's `user-desktop` image.
            let Some(elf) = build_user_stdhello(root) else {
                return false;
            };
            if let Err(e) = std::fs::copy(&elf, iso_root.join("boot/hello.elf")) {
                eprintln!("xtask stdhello: cannot stage {}: {e}", elf.display());
                return false;
            }
            let cfg_path = boot_dir.join("grub.cfg");
            let cfg = match std::fs::read_to_string(&cfg_path) {
                Ok(cfg) => cfg,
                Err(e) => {
                    eprintln!("xtask stdhello: cannot read {}: {e}", cfg_path.display());
                    return false;
                }
            };
            let cfg = cfg.replacen(
                "    boot\n",
                "    module2 /boot/hello.elf hello\n    boot\n",
                1,
            );
            if !cfg.contains("module2 /boot/hello.elf hello") {
                eprintln!("xtask stdhello: base grub.cfg has no boot insertion point");
                return false;
            }
            if let Err(e) = std::fs::write(&cfg_path, cfg) {
                eprintln!("xtask stdhello: cannot write {}: {e}", cfg_path.display());
                return false;
            }
        } else {
            // The demo boots a *real* user process (hito 7): either the
            // editor (default) or the persistent log viewer, selected with
            // REEMPLAZO_DEMO_MODULE=logger. Both crates have their own
            // workspace, so CARGO_TARGET_DIR must point at that crate's
            // target dir — reading the root `target/` here used to stage a
            // STALE ELF (the cause of "QEMU passed, hardware showed nothing").
            let use_logger = std::env::var("REEMPLAZO_DEMO_MODULE").as_deref() == Ok("logger");
            let (crate_dir, binary) = if use_logger {
                ("logger", "user-logger")
            } else {
                ("edit", "user-edit")
            };
            let manifest = root.join(format!("user/{crate_dir}/Cargo.toml"));
            let target_dir = root.join(format!("user/{crate_dir}/target"));
            let status = Command::new("cargo")
                .args([
                    "build",
                    "--manifest-path",
                    &manifest.to_string_lossy(),
                    "--release",
                    "--target",
                    "x86_64-unknown-none",
                ])
                .env(
                    "RUSTFLAGS",
                    "-C target-cpu=x86-64 -C relocation-model=static -C code-model=large",
                )
                .env("CARGO_TARGET_DIR", &target_dir)
                .current_dir(root)
                .status();
            if !matches!(status, Ok(s) if s.success()) {
                eprintln!("demo: cannot build user-{crate_dir}");
                return false;
            }
            let elf = target_dir.join("x86_64-unknown-none/release").join(binary);
            match std::fs::read(&elf) {
                Ok(bytes) => {
                    let _ = std::fs::write(iso_root.join("boot/hello.elf"), bytes);
                }
                Err(e) => {
                    eprintln!("demo: cannot read {}: {e}", elf.display());
                    return false;
                }
            }
        }
        // The `demo` flag puts the kernel in its network-free userland mode:
        // no DHCP/DNS/TLS/git/SSH proofs, so the lane needs no external
        // network, no credentials and no mocks.
        let _ = std::fs::write(iso_root.join("boot/demo.flag"), b"demo");
        let cfg_path = boot_dir.join("grub.cfg");
        if let Ok(cfg) = std::fs::read_to_string(&cfg_path) {
            let cfg = cfg.replacen(
                "    boot\n",
                "    module2 /boot/demo.flag demo\n    boot\n",
                1,
            );
            let _ = std::fs::write(&cfg_path, cfg);
        }
    }
    if shell {
        // Interactive bring-up entry (`reemplazo-shell` on the real
        // hardware): the kernel stays at a prompt — no user-ELF handoff,
        // no sshd module, a 10-minute self-reset. Staged as the `shell`
        // module flag the kernel matches by command line.
        let _ = std::fs::write(iso_root.join("boot/shell.flag"), b"shell");
        let cfg_path = boot_dir.join("grub.cfg");
        if let Ok(cfg) = std::fs::read_to_string(&cfg_path) {
            let cfg = cfg.replacen(
                "    boot\n",
                "    module2 /boot/shell.flag shell\n    boot\n",
                1,
            );
            let _ = std::fs::write(&cfg_path, cfg);
        }
    }
    if wm {
        // The payload is deliberately inert: the kernel matches the complete
        // module command line `wm`, not this file's name or contents.
        if let Err(e) = std::fs::write(iso_root.join("boot/wm.flag"), b"wm\n") {
            eprintln!("xtask wm: cannot write wm.flag: {e}");
            return false;
        }
        let cfg_path = boot_dir.join("grub.cfg");
        let cfg = match std::fs::read_to_string(&cfg_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask wm: cannot read {}: {e}", cfg_path.display());
                return false;
            }
        };
        let cfg = match super::wmtest::wm_grub_config(&cfg) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("xtask wm: {e}");
                return false;
            }
        };
        if let Err(e) = std::fs::write(&cfg_path, cfg) {
            eprintln!("xtask wm: cannot write {}: {e}", cfg_path.display());
            return false;
        }
    }
    // I1b: the config embedded in the installed disk's core.img.
    if let Err(e) = std::fs::write(iso_root.join("boot/early.cfg"), GRUB_EARLY_CFG) {
        eprintln!("xtask: cannot write early.cfg: {e}");
        return false;
    }
    // Image tag is cheap to rebuild; Docker layer cache makes re-runs fast.
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }
    // I1b: GRUB's boot.img + core.img, concatenated as the `grubpayload`
    // multiboot2 module (see GRUB_ARTIFACTS_SH). Runs before mkrescue so
    // both files are inside the ISO.
    if !sh(
        root,
        "docker",
        &[
            "run",
            "--rm",
            "-v",
            &format!("{}:/work", iso_root.display()),
            TOOLS_IMAGE,
            "sh",
            "-c",
            GRUB_ARTIFACTS_SH,
        ],
    ) {
        return false;
    }
    sh(
        root,
        "docker",
        &[
            "run",
            "--rm",
            "-v",
            &format!("{}:/work", iso_root.display()),
            TOOLS_IMAGE,
            "grub-mkrescue",
            "-o",
            "/work/os.iso",
            "/work",
        ],
    )
}
