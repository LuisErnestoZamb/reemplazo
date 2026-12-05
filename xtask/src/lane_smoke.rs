//! The plain boot lanes: `smoke` (the 27-marker chain, with the HMP keyboard
//! echo) and `run` (the same ISO booted interactively on the serial console).

use std::path::Path;
use std::process::Command;

use crate::build::iso;
use crate::lane_common::{SMOKE_TIMEOUT, boot_assert, monitor_port, vm_container};
use crate::qemu::{qemu_invocation, rm_container};

/// The plain lane's full marker chain, in emission order: the boot proofs,
/// the network/git/SSH chain, the A1/A2/A3 screens and the HMP keyboard echo.
pub(crate) const BASE_MARKERS: [&str; 27] = [
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "E1000_OK",
    "NET_OK",
    "PING_OK",
    "DHCP_OK",
    "DNS_OK",
    "TCP_OK",
    "TLS_OK",
    "HTTP_OK",
    "GIT_LSREMOTE_OK",
    "GIT_FETCH_OK",
    "SSH_KEXINIT_OK",
    "SSH_KEX_OK",
    "INT_OK",
    "TUI_OK",
    "EDITOR_OK",
    "AI_CHAT_OK",
    "AI_EDIT_OK",
    "SHELL_OK",
    "KEYBOARD_OK",
];

/// Machine-checked boot test: boot the ISO headless and require each
/// milestone's serial marker in order: Multiboot2/framebuffer/memory/heap,
/// RTC/PCI/UHCI keyboard, e1000/ARP/IPv4/ICMP/DHCP/DNS/TCP/TLS/HTTP,
/// git fetch/push, SSH KEX/auth, interrupts, the A1 screen layer, the A2
/// editor, the A3/A5 AI chat+editor integration, the serial shell and the
/// HMP-injected keyboard echo. The four former browser markers were removed
/// by explicit user request; all other assertions remain fail-closed.
///
/// `KEYBOARD_OK` must be the shell's exact echo output, not the input echo.
/// The QEMU/slirp constants, network requirements, and local AI mock policy
/// are documented in AGENTS.md. This test also fails on broken boot, VGA,
/// paging, MBI parsing, DMA, driver, parser, renderer, or keyboard paths.
///
/// It runs **without a disk**, so the `ata::probe` that sits between
/// `PCI_OK` and `E1000_OK` stays silent here.
pub(crate) fn smoke(root: &Path) -> bool {
    // The U1 marker is only meaningful when the ISO actually carries the
    // `hello` module. Before `user/hello/` lands (or on a boot without it)
    // the chain stays exactly the original 27 markers.
    // The normal smoke never stages the hello module, so its marker
    // chain is the original 27 — byte-identical, no ELF_OK.
    let markers: Vec<&str> = BASE_MARKERS.to_vec();
    if !iso(root) {
        return false;
    }
    boot_assert(
        root,
        "smoke",
        &markers,
        &["gfx: ring-3 compositor"],
        &[],
        SMOKE_TIMEOUT,
        &[],
        &[],
        true,
    )
}

/// `cargo xtask run` — build + ISO + boot interactively: serial on stdio, and
/// the printed HMP monitor address for injected keys. Ctrl-C quits; a stale
/// container from a previous interrupt is force-removed first.
pub(crate) fn run(root: &Path) -> bool {
    if !iso(root) {
        return false;
    }
    let iso_path = root.join("target/iso-root/os.iso");
    let Some((prog, args, container, mut mock)) =
        qemu_invocation(root, &iso_path, &vm_container(root, "run"), &[], &[])
    else {
        return false;
    };
    if let Some(name) = &container {
        rm_container(name); // stale VM from a previous Ctrl-C
    }
    // The keyboard path besides the serial console: inject keys through
    // QEMU's HMP monitor (`sendkey`), e.g.
    //   printf 'sendkey h\nsendkey i\nret\n' | nc 127.0.0.1 <port>
    // Letters are key names as-is, `spc` is space, `ret` is Enter and
    // `shift-k` types an uppercase K (QEMU's QKeyCode names).
    let port = monitor_port(root);
    println!("xtask: QEMU monitor on 127.0.0.1:{port} — type keys with e.g.");
    println!("  printf 'sendkey h\\nsendkey i\\nret\\n' | nc 127.0.0.1 {port}");
    let status = Command::new(&prog).args(&args).current_dir(root).status();
    if let Some(name) = &container {
        rm_container(name);
    }
    if let Some(mock) = mock.as_mut() {
        let _ = mock.kill();
        let _ = mock.wait();
    }
    match status {
        Ok(s) if s.success() => true,
        Ok(s) => {
            eprintln!("xtask: qemu exited with {s}");
            false
        }
        Err(e) => {
            eprintln!("xtask: cannot start {prog}: {e}");
            false
        }
    }
}
