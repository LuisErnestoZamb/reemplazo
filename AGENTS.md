# AGENTS.md

## Start here: the open issues

- **Open work = the open GitHub issues** (`gh issue list`). Landed work lives
  in `git log`. Work that needs a plan gets it in its issue, not in a file.
- The repository keeps three files: this one, `README.md` and
  `docs/syscall-abi.md` (the syscall table that `cargo xtask check` reads).
- The decisions still binding are below, under "Binding decisions". Do not
  relitigate them; a new decision needs the operator's word, recorded here.

## What this is

- From-scratch OS written in **Rust** for **any x86-64 computer** (operator, 2026-12-24, ledger D-60). The 2007 MacBook2,1 (hardware below) is the **reference machine**: the one real computer it is tested on, and the floor for speed and memory.
- **The image carries the minimum to boot and reach the network** — screen, keyboard, disk and wired network, through generic drivers. Every other driver is requested from a service, downloaded compiled and signed, and loaded without a reboot (the driver protocol: request, package, verification, trial, revocation). Prefer a driver for a device class over one for a model; never assume the MacBook's devices are present. You are establishing structure, build, and test conventions; document them here as they land.
- Required deliverables, all in Rust in this workspace: kernel + low-level OS services, a command line (shell with **minimal builtins only** — not BusyBox/GNU/FreeBSD parity; grow on demand), an **opencode-like AI client with a VSCode-like editor**, **git** (clone/commit/fetch/push vs GitHub over ssh or https), **ssh client + server**, and an **installer**: bootable ISO **plus a network installer** (fetch the system over the network with the OS's own stack — sky2, DHCP, DNS, TCP/TLS).
- Dev happens on the **modern Mac (this checkout)**; the 2007 MacBook is the *target*, cross-compiled for. (opencode itself cannot run on the target — that's the point of the project.)

## Reference machine — hard constraints

The ISA baseline binds every build, downloaded drivers included. The rest describes this machine, not every target.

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
  - Disk transport: the 120 GB SATA disk hangs off the ICH7 south bridge in **IDE mode with PCI-assigned ports** (`8086:27c4`, class `01h/01h/8Fh`; seen on the machine 2026-12-24, not AHCI). `kernel/src/ata_pci.rs` drives it (LBA28; DMA, or PIO when that fails; `ide-wire` crate) as `pci-ide<n>`; QEMU has no controller in that mode, so `smoke-install` exercises the driver on the secondary ISA channel. For machines in AHCI mode (class `01h/06h/01h`, BAR5 = ABAR), `kernel/src/ahci.rs` + the `ahci-wire` crate drive the disk (port bring-up, `IDENTIFY DEVICE`, LBA48 `READ/WRITE DMA EXT`, one command in flight, bounded polls, PRDT over 4 KiB frames); QEMU's `ich9-ahci` is the test model (`smoke-install` asserts `AHCI_OK`), real-hardware validation/IRQ/NCQ pending — see the AHCI notes in the comments of `kernel/src/ahci.rs`.
- Network dev split (from the QEMU smoke scan): QEMU's NIC is **e1000** (`8086:100e`) — develop the TCP/IP stack against it; the MacBook's **sky2** (Marvell 88E8053, `11ab:4362`, constant `pci::SKY2_88E8053`) is *not* in QEMU, so the sky2 driver can only be validated on real hardware.

## Mistakes to avoid

- **Never build with `-C target-cpu=native`** or any host-feature detection: the build host is a modern Mac, the target is a T7400. Native code will emit SSE4+/AVX and die with SIGILL on the target. Pin the baseline explicitly (x86-64-v1 / no SSE4+ flags) and prefer `x86_64-unknown-none` (rustup-installable, `no_std`) over ad-hoc targets.
- **Don't replace the MacBook2,1 BIOS boot path with an x86_64 UEFI bootloader or ESP.** Firmware is 32-bit EFI in BIOS-emulation mode; the reference boot chain is GRUB i386-pc → kernel, and `x86_64-unknown-uefi` is the wrong path **for that machine**. UEFI x86-64 is needed for modern machines (D-60, issue #22); it and AArch64 are additive milestones tracked in issues #21 and #22; they must not replace or weaken the reference BIOS build and tests.
- **Don't assume headroom, and don't hard-code it.** Size memory from what the machine reports (issue #90), not from the MacBook's 2.9 GB. Keep the resident cost at rest small on every machine (5400 rpm disk, little RAM): no heavy runtimes at boot, no chatty logging at rest.
- **Networking is on the early critical path** (not "later"): clone/push vs GitHub, sshd, and the network installer all need sky2 → DHCP → DNS → TCP/IP → TLS 1.2+ / ssh (GitHub rejects legacy sha1 ssh-rsa). Prioritize the network stack accordingly.

## Model routing policy

- **Only Claude models are used (operator decision, 2026-12-23, ledger D-59; amended by D-68, 2026-12-26).** **Opus** writes the code (delegated to a subagent); **Sonnet** does design, research and documentation; **Haiku** does the routine work; **Opus** alone repairs a persistent bug that Sonnet could not fix (exceptional, and the reason is recorded in the commit message). No NVIDIA, OpenRouter, OpenCode or other third-party route is used, not even as a fallback. This supersedes every earlier model roster, fallback chain and Kimi cap.
- **A failed attempt is retried, never silently replaced.** Name the model and the error in the same turn. If the successor is another model, it judges the interrupted attempt's **untrusted draft** against the packet, and the change is recorded.
- **Every `unsafe` block carries a concrete `// SAFETY:` comment** stating the exact invariant it relies on; `mmpolicy` is `#![forbid(unsafe_code)]`.
- **Commit hygiene on the shared branch:** commit with **explicit paths only** (`git add -- <paths>` for new files, then `git commit -F <msg> -- <paths>`); **never** `git commit --amend`, `git stash`, `git reset`, `git checkout --`, or `git add -A` — six tree sweeps on 2026-12-05 destroyed agents' in-flight work, and the rule existed only in dispatch prompts until the 2026-12-05 dedup moved it here. The M3 split's amend (2026-12-05) is the recorded exception.
- **Docker/QEMU lanes are exclusive per lane (D-43 M4 pending): one lane at a time on this machine** (fixed shared host ports force it structurally today); always reap containers and VMs on every exit path.
- **Do not replace Debian on the target machine.** No wipe marker, no partition write, no GRUB/bootloader write, no install over the running Debian without the operator's explicit confirmation in this session (D-9/D-35; the machine-side backstop is the `reemplazo-target-v1` refusal of the shell and the boot proofs; the user ISO's install screen can erase an unmarked disk after two typed words, D-62, so no agent drives that screen there).
- **Never weaken a fail-closed gate.** Every refusal stays a loud panic or an explicit errno; a marker's meaning never softens to pass.
- **The gates verify a slice: tests, `cargo xtask check` and its lanes.** No model reviews another model's work (D-68).

## The model fleet — Claude only

**This section is the binding roster** (ledger D-59, amended by D-68).

| Role | Model | Writes |
|---|---|---|
| **Routine work** (edits, commands, lanes, mechanical changes) | Haiku | Yes |
| **Code generation** (writing code), delegated to a subagent on Opus; the main session stays on Haiku | Opus | Yes |
| **Design and other delegated work** that Haiku cannot do alone | Sonnet | Yes |
| **Research, audits, brief critique** | Sonnet | **No — report only** |
| **Documentation** | Haiku or Sonnet | **Docs only** |
| **Visual QA** of the `cargo xtask desktoptest` dumps | Sonnet | **No — report only** |
| **Persistent bug** that Sonnet could not fix | Opus | Yes, exceptional |

### Dispatching

- **Set `model` explicitly on every dispatch.** Use the current release of each
  tier.
- Launch independent read-only lanes in parallel, in one turn.
- **Spend few tokens.** No agent for what a script or a few commands settle (logs,
  searches, small edits). One agent per slice, kept until it is done; a second only
  for work that truly runs in parallel. Give it the files and the diff, not the
  whole repository, and ask for a short report.
- Agents on **disjoint files** may share the checkout. Agents that could touch
  the **same file** get their own worktree or are **sequenced** (D-28).

### Hard gates

- A slice is **done** only after `cargo xtask check` passes (**Docker must be
  running**). Boot-path changes also need the relevant operator lane
  (`cargo xtask smoke` / `smoke-install` / `smoke-ssh`).
- `tools/secret-scan.sh <the commit's paths>` passes before any commit. No model repeats it.
- Commits are **conventional** and record **what was actually verified**, with
  the **author**.

## Workflow

- **Keep moving (operator, 2026-12-27):** never stop idle. Continue with the work already queued. If a step needs a decision from the operator, do not wait: advance another open issue that does not depend on that decision (in its own worktree, sequenced with the Docker/QEMU lanes), and report the open decision in the final message. Ask only for actions that are hard to reverse or outward-facing (pushes, merges into shared branches, deletions).
- **Autonomous loop (operator, 2027-01-01):** the work runs under `/loop` in
  dynamic mode, so the session wakes up when a VM lane or a subagent finishes
  instead of waiting. An agent that has nothing to do until a wakeup says so in
  one line and schedules the next check; it never asks whether to continue.
- **Decide, then record.** When a decision is already in this file, an issue or
  the ledger, act on it. When it is not, take the recommended option, write the
  choice in the commit message or the issue, and report it in the final message.
  Ask the operator only for actions that are irreversible or leave the project:
  deleting branches, changing the VM's state without reporting it, changing
  `docs/syscall-abi.md` or `ABI_VERSION`, weakening a fail-closed gate, touching
  the target machine's disk, or publishing outside GitHub.
- **A failing lane is fixed before it runs again.** If the fix would change a
  fail-closed guarantee, the lane stays red, the two options go to the issue, and
  the rest of the queue keeps moving.
- **Stop only when the queue is empty** or every open issue waits on an
  operator-only decision. Then say which issue, and what decision, in one line.

- **Standing priority: the std (operator, 2026-12-31).** The std port (issue #78) must be
  finished and kept working: 100% functional in ring 3 on the `smoke-user` lane, with no
  limit left that the operator has not accepted in writing. Work on it continuously and
  before the other open issues. Every other open issue is also resolved: verify it on the
  lanes, then close it. A decision that blocks one item is asked once, and the rest of the
  queue keeps moving.
- **Standing authorization (operator, 2026-12-28):** work the open-issue queue on your own, urgent issues first (priority labels, then the rest). Commit, run the lanes and fix failures without asking. Push to `integra` and merge when the lanes for that change pass. Do not delete branches, and do not change the instabox VM's state without saying so in the report. Report only when a milestone closes or a real blocker appears. The operator's decisions in the ledger still bind you.
- **Two lanes, in parallel (operator, 2026-12-28):** run one lane on the Mac and one on the instabox VM (`reemplazo-lanes`, 4 vCPU, 8 GiB) at the same time, so work moves faster. The two lanes must test different things, never the same check twice: give the Mac the local commits and the host-side proofs (`cargo test`, `cargo xtask check`, the tests of the crate being changed), and the VM a full lane of the queue (`desktoptest`, `smoke-ssh`, and so on) on the commit in `origin/integra`. The VM can only test commits that are on GitHub, so push a verified commit before sending it there. Keep each lane's logs in its own file, and suspend the VM when no lane remains. **Return the VM result (operator, 2026-12-28):** when a VM lane ends, the agent reports its verdict line (`PASS` or `FAIL` with the failing step and the pixel or marker), the commit and userland commit it ran on, the log path inside the VM, and whether the VM was suspended afterwards. A lane that fails there is not reported as done; the failure is handed to a fix before the same lane runs again.
- **Commit identity (FIXED RULE, operator 2026-12-07):** the ONLY author and committer on every commit, in every repository of this project (kernel + userland), is `Luis Zambrano <luisezamb@gmail.com>` signed with `CB1299043CCBC609` — i.e. the local git defaults. No agent overrides `user.email`/`user.signingkey`; no commit message may carry `Co-authored-by` or any model/service attribution trailer (fabricated `noreply@anthropic.com` trailers were stripped TWICE — kernel and userland); a push is rejected if any commit in the pushed range fails an email/signer/trailer scan.
- Git: branch `main`, remote `git@github.com:LuisErnestoZamb/reemplazo.git`. Commits: conventional (`feat:`, `fix:`, `docs:`, `build:`), one milestone per commit, message records what was actually verified.
- **Portability:** the milestones are tracked in issues #21 (PORT-5), #22 (PORT-6 to PORT-8) and #79 (PORT-1 to PORT-4). Keep the MacBook2,1 working as the reference and do not mix the UEFI/AArch64 ports into the reference target's boot chain.
- **Before every commit:** `cargo xtask check` (fmt + clippy for host crates *and* kernel target + host tests + kernel cross-build). Kernel is never linted/tested for the host — it is `x86_64-unknown-none` only.
- **Boot smoke test:** `cargo xtask smoke` — builds the ISO, boots it headless, and asserts this 27-marker chain in order (`BOOT_OK → VGA_OK → FB_OK → MEM_OK → ALLOC_OK → RTC_OK → PCI_OK → USB_KBD_OK → E1000_OK → NET_OK → PING_OK → DHCP_OK → DNS_OK → TCP_OK → TLS_OK → HTTP_OK → GIT_LSREMOTE_OK → GIT_FETCH_OK → SSH_KEXINIT_OK → SSH_KEX_OK → INT_OK → TUI_OK → EDITOR_OK → AI_CHAT_OK → AI_EDIT_OK → SHELL_OK → KEYBOARD_OK`) within 30s (boot phase) + 15s (keyboard phase). It covers the Multiboot2/VBE/framebuffer/memory/RTC/PCI/UHCI/e1000/network/DHCP/DNS/TCP/TLS/HTTP/git/ssh/interrupt/screen/editor/AI paths and serial shell/keyboard. `KEYBOARD_OK` is typed by xtask over QEMU HMP `sendkey` and must be the shell echo output, not input echo. QEMU uses slirp (guest 10.0.2.15, gateway 10.0.2.2, DNS 10.0.2.3); outbound GitHub/SSH/HTTP tests need network access, while AI_CHAT/AI_EDIT use the local mock on 10.0.2.2:8099/8098 and need no credentials. The browser subsystem and its four former markers were removed by explicit user request; the other proofs remain fail-closed and unchanged.
- **Installer smoke test:** `cargo xtask smoke-install` — same ISO plus **two** 64 MiB images in `target/iso-root`: `disk.img`, a **valid FAT16 source volume** (magic pattern at LBA0 in the boot sector's boot-code area, offset 62 — see `kernel/src/ata.rs`; the BPB at 11..62 and the `55 AA` at 510 stay spec-shaped), and `target.img`, a blank target carrying only the wipe-marker magic `reemplazo-target-v1` (the installer refuses to format a disk without it — an unmarked second disk is ignored, never wiped). Both attach with `-drive file=/iso/<img>,if=ide,format=raw`, in order: source = master (unit 0), target = slave (unit 1), asserting `BLK_OK` … `AHCI_OK` (a **third** image, `target/iso-root/disk-ahci.img`, a byte copy of the source volume, attaches through QEMU's AHCI controller — `-device ich9-ahci,id=sata` + `-drive file=/iso/disk-ahci.img,if=none,id=ahci0,format=raw` + `-device ide-hd,drive=ahci0,bus=sata.1` — and `kernel/src/ahci.rs` probes PCI class 01h/06h/01h, brings port 1 up (PxSIG/PxSSTS, bounded PxCMD ST/FRE handshakes), runs `IDENTIFY DEVICE`, reads LBA0 over LBA48 `READ DMA EXT` with a 4-frame scatter/gather PRDT and validates the installer magic; the marker sits right after `BLK_OK` and the FS/GPT/install proofs keep running on the IDE disks — the AHCI disk becomes the *source* only when no IDE disk answered; no AHCI controller → no line at all, so the main 27-marker smoke is untouched) … `FAT_OK` … `FS_WRITE_OK` … `FS_TREE_OK` … `INST_OK` … `GIT_CHECKOUT_OK` … `GIT_STORE_OK` … `GIT_PUSH_OK` … `NETINST_OK` (the ATA PIO probe of the legacy primary channel; the FAT mount + byte-exact `/README.TXT` read in `kernel/src/fs/` over the `fat` crate; the **write path**: the kernel writes `/RESULT.TXT`, re-mounts from scratch — a fresh `fat::Fat16` over a fresh block handle — and reads it back byte-exact while re-checking `/README.TXT` for clobbering; then the **I1 install flow** in `kernel/src/install.rs`: GPT written to the target with `gptwire` — protective MBR, CRC32 headers, entry-array caps, backup mirror — re-read and validated through the same parser, p2 formatted FAT16 through the **shared** `fat::format_fat16`, `/README.TXT`+`/RESULT.TXT` copied from the source volume, p2 re-mounted from scratch and read back byte-exact; the FS3 proof creates a three-directory LFN path and reads it back after a fresh re-mount (`FS_TREE_OK`), and G3's fetch checks the whole depth-1 tree out into the source volume (`GIT_CHECKOUT_OK`, 112 files / 53 dirs, byte-exact re-reads); G4/G5 then write the local object store on that volume (`GIT_STORE_OK`: one loose zlib object per fetched object plus one local commit on the fetched head, refs/HEAD, `.git/shallow`, the checksummed v2 index, rebuilt trees compared byte-exact, everything re-read and re-hashed from a fresh mount); **G6/G5 pushes it** (`GIT_PUSH_OK`): `git-pack`'s **encoder** writes a pack v2 of **full (non-delta) objects** — the local commit's whole graph (trees and blobs), read back from `.git/objects` one object at a time, oid-sorted, **8 MiB** pack cap (`PUSH_PACK_CAP`, mirrored as `PACK_CAP` and tied by a compile-time `assert!`), 10 000-object cap, SHA-1 trailer — after fetching the v0 advertisement (`GET /info/refs?service=git-receive-pack`, in-container mock on `10.0.2.2:8090`) and takes its advertised `old` + `report-status`; the kernel then POSTs the classic command list `<old> <new> refs/heads/main\0report-status` + flush + pack (no side-band) to `:8091` and asserts the reply is exactly `unpack ok` / `ok refs/heads/main` / flush. The mock is **not a repository**: it advertises a fixed placeholder `old` (`c0ffee…`, a static `nc` cannot know GitHub's HEAD), ACKs and captures the request; the real validation is host-side after QEMU exits — `git-pack` decodes the **captured upload** and requires exactly the local commit's reachable graph (commit → trees → blobs, parent = `.git/shallow`, no extra objects), then real host `git index-pack --strict` (with the advertised head seeded as a loose object + shallow boundary, so connectivity passes for the same reason a real server's would), `cat-file` and `ls-tree -r` accept it. Two mock ports (8090 advertisement / 8091 POST) because a shell `nc` loop cannot vary its canned response by request method — a documented deviation; real GitHub push needs credentials, and delta/side-band encoding is explicitly deferred; then, after the boot network chain, `NETINST_OK` — the **network installer**: the kernel fetches `payload.tar` (the built kernel + README, served by the in-container `nc` responder on `10.0.2.2:8080` from `payload-http.txt`) **over its own stack** (smoltcp + `net::http`'s incremental parser into a bounded 2 MiB static), walks the ustar headers (checksum-validated, capped), reinstalls onto the same target and reads every file back byte-exact) within 30s. The target is probed **once before either proof** (the first install's protective MBR overwrites the wipe marker at LBA0). After QEMU exits, xtask **re-verifies `target.img` on the host** (GPT parsed independently + p2 mounted + the installed `/KERNEL.ELF` byte-exact against the **built kernel binary**). The main `smoke` runs with **no disk** — `ata::probe` prints nothing when no drive answers, `ahci::probe` prints nothing when no AHCI controller exists (that machine has none), `fs::prove`/`install::prove` are never reached (and `install::prove`/`netprove` return silently without a *marked* target), so its 27-marker chain is untouched. The driver is PIO/LBA28 reads *and writes*, **one single-sector command per transfer** (the multi-sector DRQ handshake is deliberately never assumed — I1 hit exactly that QEMU behavior), with every poll bounded, so it can never hang boot; `fat`'s writes are write-through (FAT → data → directory entry, no crash consistency yet — see `fat::write`). **I1b — the installed target is bootable** (installer milestones I1b; comments in `kernel/src/install.rs`): `xtask iso()` builds GRUB's `boot.img` (512 B, copied from `grub-pc-bin`) and `core.img` (`grub-mkimage -O i386-pc -p '(hd0,gpt2)/boot/grub' -c <early.cfg>` with `biosdisk part_gpt fat multiboot2 normal search search_fs_file`) in the tools image, concatenates them as `grubpayload.bin` (`boot.img ‖ core.img` — the documented split at 512 B) and the ISO GRUB config loads it plus the kernel as multiboot2 **modules** (`module2 … grubpayload`, `module2 /boot/kernel.elf payload`). The kernel captures both into statics **before `memory::init`** (GRUB module frames are not reserved in the MBI memory map, so the heap would otherwise reuse them; `mbi::check_module` validates every range against a consumer cap — 1 MiB p1 for GRUB, the download bound for the kernel), and `install::install_grub` writes `core.img` to p1 with the block list recomputed (`start = 2048+1`, `len = sectors-1`, `segment = 0x820`, terminator at 488) and `boot.img` to LBA0 with a hybrid partition table (`0xEE` up to p2, p2 active, the shape that starts Debian on the MacBook2,1; ours is untried there) and the same LBA patched at `0x5c` (unaligned u64 LE, `boot_drive=0xFF`, `0x66..0x68` = `nop;nop`) — `grub-setup`'s patch set except for the table — reading both back and re-checking `0xEE`/`55 AA`. Both installs (offline `INST_OK`, network `NETINST_OK`) end with that commit point; the offline install also writes `/KERNEL.ELF` from the ISO's `payload` module, so a disk installed without network still boots. After the install QEMU exits and `verify_installed_image` re-checks GPT + p2 + `/KERNEL.ELF` + the GRUB bytes against the ISO artifact, `smoke-install` runs a **second QEMU with `target.img` alone** (no ISO, `-boot order=c`, same e1000/USB devices, the chat mock still up for the kernel's fail-closed AI phase) and asserts `BOOT_OK → VGA_OK → FB_OK → MEM_OK → ALLOC_OK → RTC_OK → PCI_OK → E1000_OK → SHELL_OK` from the installed system (45 s; `SHELL_OK` implies every earlier fail-closed network/AI phase passed). That boot has no installer source magic at LBA0 (GRUB's `boot.img` is there now), so `ata::probe` returns `None` and every disk marker is correctly absent — the neutrality rule seen from the other side. The guided shell builtins `disks` (read-only inventory: id, model, size, wipe-marker state), `install <device> yes` and `netinstall <device> yes` (see `kernel/src/shell.rs`) live in `kernel/src/shell.rs` over `install::guided_install`/`install::netinstall_run`: they print the exact device line before acting, require the literal `yes`, and **refuse any disk without the `reemplazo-target-v1` wipe marker even with that confirmation** — pre-flight failures return to the prompt, disk failures mid-write stay `FATAL:` + halt like the boot proofs. Remaining installer work: a userland architecture (kernel-only + apps separated by syscalls; **hito 1 done** in `e53295e`, `cargo xtask smoke-user`, see the userland boundary notes in `kernel/src/userland/mod.rs`) and, still pending: an editable p2 `/boot/grub/grub.cfg` + menu (the embedded early config boots the one entry directly, no `normal` UI), AHCI validation on real hardware (QEMU's model is `ich9-ahci`; the smoke's AHCI proof is read-only — the driver's LBA48 write path runs only when AHCI is the source disk, so an AHCI write-round-trip proof and IRQ-driven/NCQ I/O are open), the real `api.github.com` HTTPS payload fetch (so `netinstall` works outside QEMU's mock), and crash consistency around the GRUB write.
- **SSH server smoke test:** `cargo xtask smoke-ssh` — the two-VM end-to-end proof. The SSH server is a **ring-3 process** (`user/sshd`, D-57), carried by an image as the boot module `sshd3`; the kernel only starts it, gives it the keys once (ABI 77) and runs its remote commands (ABI 80, `kernel/src/sshd/exec.rs`). There is no server in ring 0: a boot without that module has no remote access and says so. One container runs **two** QEMUs started together. **VM1 (server)** boots the `sshd3` ISO with a FAT16 disk carrying `/HOST.BIN` (a per-run ed25519 host-key seed) and `/AUTH.KEY` (one `ssh-ed25519 <blob>` line: the *client* key), and hands the machine to the service on guest `:22`. **VM2 (client)** boots the ordinary ISO with the matching `/CLIENT.BIN` seed; after its normal network chain it dials `10.0.2.2:2223` (VM1's `hostfwd` on the container loopback, where VM2's slirp gateway leads), authenticates, execs `echo SSHD_EXEC_OK`, and prints `SSHD_OK` then `SSHD_EXEC_OK`. Then xtask `docker exec`s the tools container's **real OpenSSH client** against the same server: the banner, three sessions, an unauthorized key (must be `Permission denied`), a burst of dropped connections, the "previous session" banner after a broken one, 19 remote commands with their exit status, `ls` and `cat` on a second disk whose files' partition has `/remote` (exact output, and a file outside it that no session may read), the screenshot over `:2226`, and last `reboot`, which must end VM1. Server markers: `SSHD_LISTEN_OK → SSHD_ACCEPT_OK → SSHD_KEXINIT_OK → SSHD_SESSION_OK → SSHD_INTEROP_OK`; the last one is keyed by the **authenticated user** (`reemplazo`), so the kernel's own client (user `git`) cannot mint it. A third-party client is required because our two ends can share a bug (2026-11-22: both signed the *raw* session id, while RFC4252 §7 wants it as a length-prefixed string). The per-run keypair comes from **one** host `ssh-keygen` invocation: VM2's `/CLIENT.BIN` seed, VM1's `/AUTH.KEY` line and the interop client's `target/iso-root/interop_key` OpenSSH private file all carry the same key (the file's `openssh-key-v1` private block is `seed ‖ pub`, parsed and cross-checked in xtask), and none of it is printed or committed; VM1's serial goes to the bind-mounted `target/iso-root/sshd-server-serial.log` (asserted by xtask), VM2's is the container stdout drained like `boot_assert`. Both QEMUs die with `docker rm -f` on every exit path. The server serves one connection at a time; one more waits for its turn, and the port always listens. In the bring-up mode (`hwtest`) the machine reboots when the service ends, and after ten minutes without a remote command, from the timer; next to the desktop the service can end without taking the desktop down.
- **Desktop smoke test:** `cargo xtask desktoptest` — boots the desktop ISO (`user/desktop` as the `hello` module, the `desktop` flag, and the programs as the module `apps`). The desktop starts with no program open or loaded (issue #42); each program is a process of its own in a tab. The lane reads the panel and compares every text with what the shipped font draws: empty home, the menu, opening `DRIVERS` and `TESTAPP`, switching, typing (also while the mouse moves), save and readback by another process, a shorter save (`O_TRUNC`), a crash that closes only its tab, the menu 300 times, and each program opened and closed over and over with `0 kept` and the same count of free frames. A second boot (`desktop-many`, issue #68) has 60 copies of `TESTAPP`: forty open at once, then more until there is no memory, which the desktop says, and all of it back at the end. `TESTAPP` exists only on the lanes' images: `iso-user` refuses an image that has it.
- SSH sessions are confined to /remote (empty at boot; `ls` and `cat` only).
- **SSH beside the desktop:** `cargo xtask smoke-desktop-ssh` — a desktop boot that carries both the keys (module `sshd`) and the service (`sshd3`) has remote access, already at the sign-in; with only one of them it has none, and `iso-user` refuses an image with either. The netlog needs its own module, `netlog`. The lane also checks the picture over `:2226`, that the sign-in code is in no picture, command or log, a tab opened, used and closed during a remote command, `SERVICES_TIMER_OK`, the remote restart, and the CPU at rest: that one is held to its limit in a second run of the same image without the instruction clock, which measures no latency.
- **Display fallback test:** `cargo xtask videotest` — boots the desktop ISO as a computer without a display driver would (issue #34): 16-bit and 24-bit framebuffers show the desktop and open a program (the 24-bit boot has no NIC), a 640x480 framebuffer and plain text mode show the setup console (`kernel/src/setup_console.rs`), which asks for the licence's email and one-time code, then sends the list of devices without a driver by itself. The code must never reach the serial port, nor stay readable on the screen once it is sent. No lane talks to the real account service: `xtask/src/account_mock.rs` answers in the container, with a certificate made for that run, and only a kernel built with the feature `lane-account` trusts it. `iso-user` refuses an image with such a kernel.
- **User ISO and its install test:** `cargo xtask iso-user` writes `target/reemplazo.iso`, the image for people, apart from the test ISOs: it starts the desktop, and so does a disk installed from it (`/DESKTOP.ELF` beside `/KERNEL.ELF`, loaded by `DESKTOP_EARLY_CFG` in `xtask/src/build.rs`, and its programs in `/APPS`). In desktop mode the address comes from DHCP when the sign-in or a program first needs the network. `cargo xtask smoke-desktop-install` installs it in QEMU through that screen, next to an unmarked disk that must not change, and opens a program from the installed disk; then it puts the lanes' kernel in the ISO, tries it with a session that the service stops accepting, without writing on any disk, adds `TESTAPP`, installs that one, and boots the disk alone with a network, without a cable (a network that never answers) and without a network card (issue #39). Before the tabs both ask for an account (issue #35, D-63), with an email and a code that works once, and then send the list of devices without a driver without asking (PCI only for now, once per list). The test signs in to `account_mock`, which gets the list without a key press, and needs no internet or account; the saved session opens the other boots. The disk of the unmodified user ISO gets its session from the test instead. The ISO's menu tries the system without writing on any disk (except the files and the session of a disk that already has reemplazo installed), or opens the install screen (`kernel/src/install_console.rs`, issue #41), which erases a disk after typing `BORRAR`, and one without the wipe marker only after typing `MARCAR` first (D-62).
- **Drivers in the background:** `cargo xtask smoke-drivers` — a disk installed from the user ISO with the lanes' kernel, on a machine with a sound card nobody drives (issue #44). The list goes by itself after the sign-in, and while the tabs run the kernel (`kernel/src/userland/driver_work.rs`) asks `xtask/src/driver_service.rs` for the driver, downloads it, checks it and asks in the Drivers tab: preparing, a wrong signature, a wrong size, a cut download that goes on, a declined one, an approved one, an older one, a 401. While it asks, `TESTAPP` tries to send DRIVERS a message, to answer for the person (82, 83) and to open a window above it, and is refused each time. With 64 more programs than the desktop has open it still opens one (issue #93). Then the disk alone without a network still has it, and says so when it is damaged. What the service gives there is no module, so the system refuses to start it. The packages are signed with a key made for each run, which only the lanes' kernel has; the kernel for people has none and downloads nothing.
- **Drivers without a restart:** `cargo xtask smoke-driver-load` — `driver-example` (for QEMU's `edu`, built position-independent by `xtask/src/driver_module.rs`) as signed boot modules beside the desktop (drivers#15, `kernel/src/driver_host.rs`). A wrong signature, another `driver_abi` and an import are refused before the driver runs, a failed start gives all its memory back, and so do 100 loads and unloads; then the driver works while a program opens and closes. Only the lanes' kernel has this proof.
- **Drivers on trial:** `cargo xtask smoke-trial` — an installed disk whose stored driver never returns from `start` (the trial rule in `kernel/src/userland/driver_work/trial.rs`): two boots hang inside the module (the lane reads `RIP` and the interrupt flag over QEMU's monitor), the third sets it aside and runs the previous build. Also a proof after a minute, one by a clean power off, a `start` that fails twice, and two boots cut in their first minute, after which only built-in drivers start. After each boot the lane reads the record on the disk. It recovers at the next boot only: nothing ends a driver that hangs.
- Interactive boot: `cargo xtask run` (Ctrl-C quits; stale VM containers are force-cleaned on next run) drops into the serial shell — type `help`. Local terminals line-buffer, so for live echo run `stty raw -echo` in the terminal first. `run` also prints QEMU's monitor address (`127.0.0.1:<port>`) — inject keystrokes with `printf 'sendkey h\nret\n' | nc 127.0.0.1 <port>` (the QEMU `sendkey` path; the MacBook's real keyboard needs the UHCI/HID milestone).
- Single test: `cargo test -p mbi <name>`.
- **Slice unit (D-47, operator, 2026-12-05):** the default slice is a COMPLETE feature — one packet, one author building every file, lanes once at the feature boundary; tests are written with the code in the same commits; the author commits 3–5 increments (never leave work uncommitted); mutations are reserved for the feature's critical invariants. Micro-slices remain for surgical post-review fixes and ABI/unsafe changes.
- **Push policy (operator, 2026-12-05):** push to `origin/main` **only at VERIFIED milestones** — a slice is verified when its gates and lanes pass, (no second-model review, D-68). No scheduled/auto push (the 2026-12-05 auto-push experiment was reverted the same day); the history records author and reviewer per commit.
- Toolchain quirk (macOS 13, verified): no native `grub-mkrescue`, and Homebrew **cannot** build QEMU (Tier 3 → source build fails). Everything runs in the `reemplazo-tools` image (`tools/Dockerfile`: grub + xorriso + qemu); xtask prefers a host `qemu-system-x86_64` if one ever exists. Docker daemon must be running.
- `kernel` never builds with bare `cargo build` (excluded via `default-members`); it is built via `cargo xtask build` with `--target x86_64-unknown-none`.
- Verify against QEMU first; validate on real hardware via Option/C DVD or USB boot.

## Driver code location (operator, 2026-12-08)

- **Driver issues live in `LuisErnestoZamb/drivers`** (D-67). Drivers for one device are made by the service; only the generic ones needed to start, install and reach the network are written by hand.

- **New driver code goes in `git@github.com:LuisErnestoZamb/drivers.git`** (sibling clone at `../drivers`; the GMA950 display driver is the first consumer — its research/plan lives in the tracking issue). The kernel-side consumption pattern was decided there: a **git dependency pinned by full `rev`** (landed in `9186786`, precedent in `kernel/Cargo.toml`'s `drivers` entry) — follow it, do not invent a second mechanism **for drivers built into the image**. Every other driver is a signed module loaded at run time (D-60; the protocol is in the comments of `driver-wire/src/lib.rs`).
- **WiFi is the exception: `git@github.com:LuisErnestoZamb/ar5418-wire.git`** (existing repo, needs more work — tracked in its own issue).
- Existing in-repo drivers (`sky2-wire`, `ahci-wire`, `usbwire`, the e1000/ata glue): migration policy is an open question in the same issue — until decided, they stay put.

## Documentation policy (operator, 2026-12-27)

The repository keeps no design notes, briefs or reports. Their open items are
GitHub issues; their history is `git log`. Keep it that way:

1. A finding, audit or research result goes into an issue or into the commit
   message. It never enters the tree as a file.
2. A new `.md` file needs the operator's word first.
3. Code comments explain a non-obvious rule where the code is. They do not
   point to a file that may disappear.

## Binding decisions

These were settled in the decisions ledger, which was removed on 2026-12-27.
Each line is a rule that still holds. The ledger's history is in `git log`.

- **Minimum memory and CPU** is the purpose (D-37). Proven crates first; a
  from-scratch part only where no crate fits. Adding or removing an OS subsystem
  needs the operator's confirmation before the change.
- **Per-process memory grows with the machine** (operator, 2026-12-29; issue #90).
  A process's data, tables and mmap size come from the RAM the firmware reports,
  with a global kernel ceiling and an explicit error when a limit is reached. The
  fixed 512 KiB cap (`MAX_USER_PAGES`) is temporary: new code must not copy that
  number, and the MacBook2,1 is the reference, not the only size the code may
  assume.
- **Excluded for good** (D-38): POSIX signals, swap or paging to disk,
  termios/PTY as a POSIX API, fork with copy-on-write, full locale support,
  syslog/journald, and the full POSIX binary ABI. A new decision is needed to
  add any of them. IPv6 and filesystem journaling were left undecided.
- **Own compositor** (D-1): the native `gfx` stays ours. The ring-3 API is
  GPUI-shaped, not GPUI-compatible.
- **`std` is upstream, patched**, never reimplemented (D-2). The syscall ABI is
  three representations that must agree: kernel, `userlib` and
  `docs/syscall-abi.md`. `xtask/src/abi.rs` enforces it (D-4).
- **Debian stays the default** on the real MacBook (D-9).
- **Credentials and target repositories stay out of the tree**, not even as a
  placeholder naming them. Lanes read them from the environment at run time and
  fail closed without them (D-35, D-41).
- **Desktop with a tab bar**, not floating windows (D-44). A tab is an ordinary
  program (D-65). The desktop's terminal tab is gone.
- **System calls that wait let the others run** (D-66).
- **The kernel comes first; drivers come from the service** (D-67). Drivers for
  any x86-64 computer, loaded on demand (D-60).
- **SMP is approved** (operator, 2026-12-25; issue #69, the second core after
  threads and priorities; the ledger's D-67 entry was removed on 2026-12-27).
- **Only Claude models.** Opus writes code; Sonnet does design, research and
  documentation; Haiku does routine work. Opus alone repairs a persistent bug
  that Sonnet could not fix, and the commit says why (D-59, D-68).
- **No model reviews another model's work** (D-68). The gates (tests, `cargo xtask check`, the lanes) verify a slice; D-64's costly-slice review is superseded.
- **A signed-in account is required**, and its session is on disk (D-63). An
  unmarked disk on the install screen needs the explicit `MARCAR` step first
  (D-62).
- **Pushes happen only at verified milestones** (D-45). Slices are complete
  features, not micro-slices (D-47). The git-guard rules in "Mistakes to avoid"
  are enforced by the harness (D-43 M5).
- **Limits are dynamic** (operator, 2026-12-29): no fixed count of threads,
  processes or pipes is a design value; a program is limited by the memory that
  is free (issue #90) and by the address space it can still use, and that space
  is reused. Each remaining fixed cap is a bug to remove, not a design.
- **Lane exclusivity** is per lane, so two different lanes can run at once. Two
  of the same lane: the second one fails closed (D-43 M4).
