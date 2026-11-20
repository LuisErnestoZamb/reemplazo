# AGENTS.md

## What this is

- From-scratch OS written in **Rust** for a 2007 MacBook2,1 (hardware below). You are establishing structure, build, and test conventions; document them here as they land.
- Required deliverables, all in Rust in this workspace: kernel + low-level OS services, a command line (shell with **minimal builtins only** — not BusyBox/GNU/FreeBSD parity; grow on demand), an **opencode-like AI client with a VSCode-like editor**, a browser, **git** (clone/commit/fetch/push vs GitHub over ssh or https), **ssh client + server**, and an **installer**: bootable ISO **plus a network installer** (fetch the system over the network with the OS's own stack — sky2, DHCP, DNS, TCP/TLS).
- Dev happens on the **modern Mac (this checkout)**; the 2007 MacBook is the *target*, cross-compiled for. (opencode itself cannot run on the target — that's the point of the project.)

## Target hardware — hard constraints

- **CPU:** Core2 Duo T7400 (Merom, family 6 model 15), 2C/2T @ 2.16 GHz, x86-64 + VT-x, 4 MB L2.
- **ISA ceiling: SSSE3.** No SSE4.1, no SSE4.2, no POPCNT, no AVX → baseline is **x86-64-v1**. This is the single most important constraint in the repo.
- **RAM:** 2.9 GB DDR2-667 (2 slots, 4 GB max).
- **Disk:** 120 GB SATA 5400 rpm — the bottleneck. Budget runtime I/O accordingly.
- **Boot:** 32-bit Apple EFI running BIOS emulation → **GPT + `bios_grub` + GRUB i386-pc**. No macOS on disk; current Debian 13 install (~450 MB idle, the lightweight WM + lightDM) is what this OS replaces.
- **Peripherals** (verified working under Debian — use these as hardware IDs when writing drivers):
  - GPU: Intel GMA950 (Xorg `intel`), 13.3" 1280x800
  - NIC: Marvell 88E8053 GbE (`sky2`) — wired + DHCP is the reliable dev path
  - WiFi: Atheros AR5418 a/bgn (`ath9k`) — radio OK, no credentials configured yet
  - Audio: HDA (`PipeWire` on Debian) · SMC/fan: `applesmc` + `coretemp`
  - DVD SuperDrive boots ISOs via **Option/C** — the primary way to test on real hardware
  - Bluetooth: present, disabled

## Mistakes to avoid

- **Never build with `-C target-cpu=native`** or any host-feature detection: the build host is a modern Mac, the target is a T7400. Native code will emit SSE4+/AVX and die with SIGILL on the target. Pin the baseline explicitly (x86-64-v1 / no SSE4+ flags) and prefer `x86_64-unknown-none` (rustup-installable, `no_std`) over ad-hoc targets.
- **Don't plan an x86_64 UEFI bootloader or ESP.** Firmware is 32-bit EFI in BIOS-emulation mode; the boot chain is GRUB i386-pc → kernel. `x86_64-unknown-uefi` is the wrong path.
- **Don't assume headroom.** 2.9 GB RAM and a 5400 rpm disk rule out heavyweight runtimes, large indexes, and chatty logging at rest.
- **Networking is on the early critical path** (not "later"): clone/push vs GitHub, sshd, and the network installer all need sky2 → DHCP → DNS → TCP/IP → TLS 1.2+ / ssh (GitHub rejects legacy sha1 ssh-rsa). Prioritize the network stack accordingly.

## Workflow

- Git: fresh repo, branch `main`, remote `git@github.com:LuisErnestoZamb/reemplazo.git`.
- No build/test/lint commands exist yet. Once added, record the exact commands (including how to run a single test and how to produce a bootable image) in this file.
- Verify against QEMU first; validate on real hardware via Option/C DVD or USB boot.
