# reemplazo

**A from-scratch operating system in Rust for a 2007 MacBook2,1.**

*reemplazo* (Spanish for "replacement") replaces the Debian 13 install on a 2007
MacBook with an OS written from zero — kernel, network stack, shell, git, ssh,
and an AI-assisted editor. The goal is not to mimic a modern distribution, but
to prove that one focused Rust codebase can take aging hardware from power-on
to a usable, network-connected developer machine. opencode itself cannot run on
the target; bringing an opencode-like client there *is* the point of the project.

## Target hardware

| Component | Device | Constraint |
|---|---|---|
| CPU | Core2 Duo T7400 (Merom), 2C/2T @ 2.16 GHz | ISA ceiling **SSSE3** → baseline **x86-64-v1** (no SSE4.1/4.2, POPCNT, AVX) |
| RAM | 2.9 GB DDR2-667 | No heavyweight runtimes, large indexes, or chatty logging |
| Disk | 120 GB SATA, 5400 rpm | The bottleneck — budget runtime I/O |
| Boot | 32-bit Apple EFI in BIOS emulation | GPT + `bios_grub` + GRUB i386-pc (**no UEFI/ESP** on this machine) |
| GPU | Intel GMA950, 13.3" 1280x800 | |
| NIC | Marvell 88E8053 GbE (`sky2`, `11ab:4362`) | Not in QEMU — real-hardware validation pending |
| WiFi | Atheros AR5418 a/bgn (`ath9k`) | Radio OK, credentials pending |
| Audio / SMC | HDA · `applesmc` + `coretemp` | |
| Optical | DVD SuperDrive | Boots ISOs via **Option/C** — primary real-hardware test path |

Development happens on a **modern Mac**; the 2007 MacBook is the *target*,
cross-compiled for with a pinned toolchain (`x86_64-unknown-none`).

## Deliverables

All in Rust:

- **Kernel + low-level services** — Multiboot2 → long mode, memory management,
  interrupts (IDT/PIC/PIT), PCI enumeration, drivers.
- **Networking** — e1000 (QEMU) / sky2 (MacBook) → smoltcp TCP/IP → DHCP → DNS →
  ICMP → TLS 1.3 (pinned root certificate) → HTTP/1.1, plus modern ssh
  (GitHub rejects legacy sha1 `ssh-rsa`).
- **Shell** — minimal builtins only; grows on demand (no BusyBox/GNU parity).
- **opencode-like AI client** with a VSCode-like editor.
- **git** — clone/commit/fetch/push against GitHub over ssh or https.
- **ssh** — client and server.
- **Installer** — bootable ISO **plus** a network installer that fetches the
  system over the network with the OS's own stack.

## Repository layout

| Path | Role |
|---|---|
| `kernel/` | `no_std` kernel, built only for `x86_64-unknown-none` |
| `xtask/` | Build/test orchestration (`cargo xtask …`) |
| `mbi/`, `pci/`, `rtc/`, `net/` | Multiboot2 handoff contract, PCI IDs, CMOS clock, HTTP/1.1 parsing |
| `ahci-wire/`, `sky2-wire/`, `usbwire/` | `no_std` wire-level driver logic |
| `fat/`, `gptwire/` | FAT16 reader/writer/formatter, GPT reader/writer |
| `git-pack/`, `git-pktline/`, `git-store/` | Packfile v2 decode/encode, pkt-line, local git object store |
| `ssh-wire/`, `aiwire/`, `editorbuf/`, `fontkit/`, `fdtable/`, `proctable/`, `mmpolicy/` | Protocol, editor, font, descriptor, process-table, and memory-policy crates |
| `iso/`, `tools/` | Bootable ISO assembly; Docker image with grub + xorriso + qemu |
| `docs/syscall-abi.md` | The syscall table (checked by `cargo xtask check`) |

Ring-3 applications and `userlib` live in the sibling `userland` repository;
`xtask` resolves them via a gitignored `vendor/userland` copy.

## Building and testing

```sh
cargo xtask check           # fmt + clippy (host and kernel) + tests + cross-build
cargo xtask smoke           # build ISO, boot headless, assert ordered serial markers
cargo xtask smoke-install   # installer, FAT/GPT, git store/push, network install, disk boot
cargo xtask smoke-ssh       # ssh client + server + real OpenSSH interop
cargo xtask run             # interactive boot in QEMU (Ctrl-C quits)
cargo test -p mbi <name>    # single host test
```

Full subcommand list is in `xtask/src/main.rs` (`USAGE`). Notes:

- **Never build with `-C target-cpu=native`** or host-feature detection: the host
  is modern, the target is a T7400 — native code would emit SSE4+/AVX and die
  with SIGILL on the MacBook. Pin the x86-64-v1 baseline explicitly.
- `kernel` never builds with bare `cargo build` (excluded from `default-members`);
  use `cargo xtask build` with `--target x86_64-unknown-none`.
- On macOS, `grub-mkrescue` and QEMU run in the `reemplazo-tools` Docker image
  (`tools/Dockerfile`); the Docker daemon must be running.
- `cargo xtask run` drops into the serial shell (`reemplazo>` — type `help`).
  Run `stty raw -echo` in the terminal first for live echo.
- Verify against QEMU first; validate on real hardware via Option/C DVD or USB.

`cargo xtask smoke` asserts the ordered 27-marker chain
(`BOOT_OK → VGA_OK → FB_OK → MEM_OK → ALLOC_OK → RTC_OK → PCI_OK → USB_KBD_OK → E1000_OK → NET_OK → PING_OK → DHCP_OK → DNS_OK → TCP_OK → TLS_OK → HTTP_OK → GIT_LSREMOTE_OK → GIT_FETCH_OK → SSH_KEXINIT_OK → SSH_KEX_OK → INT_OK → TUI_OK → EDITOR_OK → AI_CHAT_OK → AI_EDIT_OK → SHELL_OK → KEYBOARD_OK`);
timings, mock services, and `KEYBOARD_OK`'s HMP `sendkey` proof are in `AGENTS.md`.

`cargo xtask smoke-install` attaches FAT16 source, marked target, and AHCI images
to prove block/FAT/GPT I/O, offline and network install, and that the installed
disk boots on its own via GRUB I1b. `cargo xtask smoke-ssh` runs two QEMUs plus
the tools image's real OpenSSH client against our ring-3 sshd. Marker-level details
are in `AGENTS.md` and in the installer issue ([#81](https://github.com/LuisErnestoZamb/reemplazo/issues/81)).

## Roadmap

Open work lives in the GitHub issues. Completing MacBook2,1 remains the priority;
q35 ([issue #21](https://github.com/LuisErnestoZamb/reemplazo/issues/21)),
UEFI x86-64 and AArch64 ([issue #22](https://github.com/LuisErnestoZamb/reemplazo/issues/22)) are additive
portability milestones, with SMP deferred. `AGENTS.md` holds the rules and the decisions still binding.

## Status

Proven in QEMU (`cargo xtask check` and the smoke lanes):

- Boot chain, framebuffer, memory/heap, interrupts, RTC, PCI, PS/2 keyboard.
- Networking over smoltcp: e1000, DHCP, DNS, TCP, TLS 1.3, HTTP/1.1.
- Shell, AI client + editor, git (HTTPS fetch, local object store, v2 pack push
  against a local mock), ssh client + server with real OpenSSH interop.
- Installer: ATA PIO + AHCI probes, FAT16 R/W + LFN, GPT, offline and network
  install, bootable installed disk via GRUB I1b, guided shell builtins.
- Ring-3 userland and a desktop whose programs are separate processes, each in a tab (`smoke-user`, `desktoptest`).

Still open: real-hardware validation of sky2, GMA950, AR5418, and the
install on the ICH7's disk ([issues #27](https://github.com/LuisErnestoZamb/reemplazo/issues/27),
[#28](https://github.com/LuisErnestoZamb/reemplazo/issues/28)); physical install
over Debian, gated on explicit operator confirmation
([issue #19](https://github.com/LuisErnestoZamb/reemplazo/issues/19)); real
GitHub/AI credentials, published netinstall payload, and full push protocol
([issue #20](https://github.com/LuisErnestoZamb/reemplazo/issues/20));
and the portability milestones ([issue #79](https://github.com/LuisErnestoZamb/reemplazo/issues/79)).

## License

Copyright © 2026 **Arepitas Technologies Inc**

Licensed under the [GNU Affero General Public License v3.0](LICENSE)
(AGPL-3.0). Versions committed up to `580f394` were released under the
MIT license (still visible in the git history); from this commit the
project is AGPL-3.0 — free to use, modify and serve, provided you
publish your modifications. **Commercial licensing (perpetual, for
closed-source use) from Arepitas Technologies Inc.**
