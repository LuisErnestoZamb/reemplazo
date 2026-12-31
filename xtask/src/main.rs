//! xtask: build, package, and run the OS.
//!
//! Usage (from repo root): `cargo xtask <command>`
//!   check   fmt --check + clippy + host tests + kernel cross-build
//!   build   cross-compile the kernel (x86_64-unknown-none, release)
//!   user    cross-compile user-hello and copy it to boot/hello.elf
//!   iso     package target image as bootable ISO (GRUB i386-pc)
//!   smoke   boot the ISO headless; assert serial markers in order,
//!           then type a command through QEMU's monitor (KEYBOARD_OK)
//!   smoke-install  boot with a FAT16 source disk + a blank target disk;
//!           assert BLK_OK + FAT_OK + FS_WRITE_OK + FS_TREE_OK + INST_OK
//!           + GIT_CHECKOUT_OK + GIT_STORE_OK + GIT_PUSH_OK + NETINST_OK,
//!           verify the pushed pack on the host (git-pack + real git),
//!           then re-verify target.img on the host
//!   smoke-ssh  boot TWO VMs in one container: the first runs the sshd
//!           from its disk, the second authenticates and execs through
//!           QEMU's hostfwd (SSHD_OK + SSHD_EXEC_OK)
//!   smoke-git  boot the real user-git ELF; assert spawn/wait/IPC plus
//!           foreign-PID socket denial and stale generations
//!   run     build + iso + boot interactively (serial on stdio; keys
//!           can also be injected via the printed monitor address)
//!   lowmem       the desktop on a machine with little memory, and a program
//!                that takes all of it
//!   desktoptest  boot the real ring-3 desktop; open, use, crash and close
//!           its programs with mouse and keys, and compare the panel's texts,
//!           the saved files and the free memory
//!   wmtest  boot the kernel compositor; drive real HMP mouse/keyboard input
//!           and assert captured PPM pixels through shell return
//!   stdhello-test  boot the real `user/stdhello` ALLOC_P0 ELF; assert the
//!           page-backed allocator in ring 3 (exact errnos, no address
//!           reuse, EFAULT holes), twice with identical results, then the
//!           unchanged `smoke`
//!   stdsrc  run the std port preparer twice (userland checkout) and require
//!           the same patched rust-src tree and digest both times (issue #78)
//!   stdharness  run stdsrc and then every host harness of the std port
//!           (user/stdpal/*-harness); one summary line each, about 3 minutes
//!
//! Backends: grub-mkrescue always runs in the `reemplazo-tools` container
//! (no native macOS build). QEMU prefers a host `qemu-system-x86_64` and
//! falls back to the same container (Homebrew can't build QEMU on macOS 13).

// The crate root's shared prelude. The sibling submodules (`build`, `qemu`,
// `desktop`, `wmtest`, `log`, `production`, `stdhello_test`, `disk`, `git`,
// `mocks`) reach these through `use super::*`, so after the lane split the
// std surface they depend on stays exported here instead of being stranded in
// whichever lane used to import it.
pub(crate) use std::io::{Read, Seek, SeekFrom, Write};
pub(crate) use std::net::TcpStream;
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::process::{Child, Command, Stdio, exit};
pub(crate) use std::sync::mpsc;
pub(crate) use std::time::{Duration, Instant};

mod abi;
mod account_mock;
mod apps;
mod ath_pins;
#[cfg(test)]
mod bigstack_asm_test;
#[cfg(test)]
mod bigstack_pins;
mod build;
mod d53_pins;
mod desktop;
mod disk;
mod display_pins;
mod driver_module;
mod driver_service;
mod exit_guard;
mod f15_pins;
mod git;
mod git_real;
mod gpui_font_guard;
mod hwauto_pins;
mod install_pins;
mod isolation_pins;
mod lane_common;
mod lane_install;
mod lane_q35;
mod lane_smoke;
mod lane_ssh;
mod lane_user;
mod log;
mod mocks;
mod power_pins;
mod production;
mod qemu;
#[cfg(test)]
mod socket_pins;
mod stack_budget;
mod stdharness;
mod stdhello_test;
mod stdsrc;
mod surface_release_pins;
mod ual6_pins;
mod userland_guard;
mod visual2_pins;
mod visual_pins;
mod wmtest;

// Every crate-root name the pre-existing submodules inherit through
// `use super::*` (and `git_real` through `crate::`) is re-exported here, so the
// lane split leaves all of their call sites untouched.
pub(crate) use build::iso;
pub(crate) use build::{build_kernel, build_user, check, iso_inner};
pub(crate) use disk::{DISK_IMAGE_BYTES, README_CONTENT, write_disk_image};
/// `disk`'s host suite reaches the per-checkout discriminator through the
/// crate root, so it stays exported for the test build only.
#[cfg(test)]
pub(crate) use lane_common::checkout_hash;
pub(crate) use lane_common::{
    INSTALL_TIMEOUT, boot_assert, drive_vm, is_guest_halt, monitor_port, monitor_port_n,
    spawn_line_reader, vm_container,
};
pub(crate) use lane_smoke::smoke;
pub(crate) use lane_ssh::{INTEROP_KEY_FILE, generate_ssh_smoke_keys, parse_openssh_ed25519};
/// `desktop`'s host suite maps a line to QEMU key names through the root.
#[cfg(test)]
pub(crate) use lane_user::key_names;
pub(crate) use lane_user::type_line;
pub(crate) use log::{logtest, provision_log, read_log};
pub(crate) use mocks::serve_chat_mock;
pub(crate) use qemu::{
    Invocation, host_qemu, qemu_invocation, qemu_std_args_ex, qemu_std_args_fw, rm_container,
    stop_vm,
};

/// Containerized grub-mkrescue + qemu-system-x86_64 (tools/Dockerfile).
const TOOLS_IMAGE: &str = "reemplazo-tools";

/// The user-facing subcommand list; the usage line and the dispatch `match`
/// below must agree (pinned by `usage_lists_every_dispatch_word`).
const USAGE: &str = "usage: cargo xtask <check|build|user|iso|iso-user|smoke|smoke-user|smoke-git|smoke-git-real|smoke-production|smoke-install|smoke-q35|smoke-urepo|smoke-ssh|smoke-desktop-ssh|smoke-netinstall-real|run|hwtest|demo|shelltest|desktoptest|lowmem|smoke-desktop-install|smoke-drivers|smoke-driver-load|smoke-trial|smoke-dualboot|iso-temporary|videotest|wmtest|stdhello-test|stdsrc|stdharness|provisionlog|readlog|logtest>";

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    let root = repo_root();
    if cmd == "chat-mock" {
        // Internal subcommand: the host-backend mock server (spawned
        // by qemu_invocation, see spawn_chat_mock). Never fails the
        // caller's argument check.
        serve_chat_mock(&root);
        return;
    }
    let ok = match cmd.as_str() {
        "check" => check(&root),
        "build" => build_kernel(&root),
        "user" => build_user(&root),
        "smoke-user" => lane_user::smoke_user(&root),
        "smoke-git" => git::smoke_git(&root),
        "smoke-production" => production::smoke_production(&root),
        "demo" => lane_user::demo_qemu(&root),
        "shelltest" => lane_user::shelltest(&root),
        "desktoptest" => desktop::desktoptest(&root),
        "lowmem" => desktop::lowmem::lowmem(&root),
        "smoke-desktop-install" => desktop::installed::smoke_desktop_install(&root),
        "smoke-drivers" => desktop::downloads::smoke_drivers(&root),
        "smoke-driver-load" => desktop::driver_load::smoke_driver_load(&root),
        "smoke-trial" => desktop::trial::smoke_trial(&root),
        // TEMPORARY (issue #96), both.
        "smoke-dualboot" => desktop::temporary::smoke_dualboot(&root),
        "iso-temporary" => build::iso_temporary(&root),
        "videotest" => desktop::video::videotest(&root),
        "wmtest" => wmtest::wmtest(&root),
        "stdhello-test" => stdhello_test::stdhello_test(&root),
        "stdsrc" => stdsrc::stdsrc(&root),
        "stdharness" => stdharness::stdharness(&root),
        "iso" => iso(&root),
        "iso-user" => build::iso_user(&root),
        "smoke" => lane_smoke::smoke(&root),
        "smoke-install" => lane_install::smoke_install(&root),
        "smoke-q35" => lane_q35::smoke_q35(&root),
        "smoke-urepo" => lane_install::smoke_urepo(&root),
        "smoke-ssh" => lane_ssh::smoke_ssh(&root),
        "smoke-desktop-ssh" => desktop::remote::smoke_desktop_ssh(&root),
        "smoke-git-real" => git_real::smoke_git_real(&root),
        "smoke-netinstall-real" => lane_install::smoke_netinstall_real(&root),
        "run" => lane_smoke::run(&root),
        "hwtest" => lane_user::hwtest(&root),
        "provisionlog" => provision_log(&root),
        "readlog" => read_log(&root),
        "logtest" => logtest(&root),
        _ => {
            eprintln!("{USAGE}");
            false
        }
    };
    if !ok {
        exit(1);
    }
}

fn repo_root() -> PathBuf {
    // xtask lives at <root>/xtask/src/main.rs.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live one level below the repo root")
        .to_path_buf()
}

fn sh(root: &Path, program: &str, args: &[&str]) -> bool {
    let status = Command::new(program).args(args).current_dir(root).status();
    match status {
        Ok(s) if s.success() => true,
        Ok(s) => {
            eprintln!("xtask: `{program} {}` failed with {s}", args.join(" "));
            false
        }
        Err(e) => {
            eprintln!("xtask: failed to run `{program}`: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The usage line and the dispatch table are one contract: every
    /// user-facing subcommand must be named, and the usage line must not
    /// promise a word nothing dispatches. A lane added or renamed without its
    /// usage entry costs an operator a failed run.
    #[test]
    fn usage_lists_every_dispatch_word() {
        let dispatched = [
            "check",
            "build",
            "user",
            "iso",
            "iso-user",
            "smoke",
            "smoke-user",
            "smoke-git",
            "smoke-git-real",
            "smoke-production",
            "smoke-install",
            "smoke-q35",
            "smoke-urepo",
            "smoke-ssh",
            "smoke-desktop-ssh",
            "smoke-netinstall-real",
            "run",
            "hwtest",
            "demo",
            "shelltest",
            "desktoptest",
            "lowmem",
            "smoke-desktop-install",
            "smoke-drivers",
            "smoke-driver-load",
            "smoke-trial",
            "smoke-dualboot",
            "iso-temporary",
            "videotest",
            "wmtest",
            "stdhello-test",
            "stdsrc",
            "stdharness",
            "provisionlog",
            "readlog",
            "logtest",
        ];
        let mut documented: Vec<&str> = USAGE
            .trim_start_matches("usage: cargo xtask <")
            .trim_end_matches('>')
            .split('|')
            .collect();
        documented.sort_unstable();
        let mut expected = dispatched.to_vec();
        expected.sort_unstable();
        assert_eq!(documented, expected);
    }
}
