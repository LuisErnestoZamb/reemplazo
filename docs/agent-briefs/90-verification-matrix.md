# The verification matrix — and the real-hardware list

**This file is the operator's.** An agent runs the host-side gates; the
Docker/QEMU lanes are exclusive and are run by the operator, one at a time,
with the containers reaped on every exit path.

## Host-side gates (any agent may run these)

| Command | Proves | Typical exit |
|---|---|---|
| `cargo xtask check` | fmt + clippy (host crates **and** the kernel target) + host tests + the kernel release cross-build | 0 |
| `cargo test -p mmpolicy` | the memory/surface policy, host-testable, `no_std` | 0 |
| `cargo test -p xtask` | the host harness, the ABI drift guard, the hostile-ELF suite | 0 |
| `cargo fmt --all -- --check` | formatting | 0 |
| `cargo clippy -p xtask --all-targets -- -D warnings` | the harness's own lints | 0 |
| `git diff --check` | whitespace | 0 |
| `git status --porcelain` | the tree contains only what the brief allows | — |

**Known pre-existing failure:** `cargo clippy --workspace --all-targets -- -D
warnings` fails in the untouched `user/hello` crate (a host-test `no_std`
unwinding / duplicate `panic_impl` problem). `user/hello` is excluded from
`default-members`, so `cargo xtask check` does not hit it. **Do not fix it as a
side effect of another slice**; if a slice must touch it, say so first.

**Known hole (H2) — the ring-3 crates are not in the host gate.** Only
`user/hello` is a member of the root workspace; `user/shell`, `user/edit`,
`user/logger`, `user/net`, `user/git`, `user/desktop` and `user/stdhello` are
**standalone workspaces** with their own `[workspace]` table, and
`cargo xtask check` compiles **none** of them. A ring-3 compile error is
therefore invisible to the host gate and surfaces only as a failed boot inside
the operator's exclusive Docker/QEMU lane. Until brief
`33-ual5-host-gate-ring3-builds.md` lands, a ring-3 slice **must** build its
own crate explicitly, with the load-bearing flags:

```sh
cd user/<crate> && \
  RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large" \
  CARGO_TARGET_DIR=/tmp/reemplazo-ring3-target \
  cargo build --release --target x86_64-unknown-none
```

The `RUSTFLAGS` are **not** optional: the bare command fails at the link step
with dozens of `relocation R_X86_64_32S out of range` errors, because each
crate's `build.rs` adds only `-T user.ld` and the code model is deliberately
scoped to the xtask cargo invocation (`xtask/src/build.rs:219-222`).

**Two facts about the hole's shape.** (1) Brief `33-ual5-host-gate-ring3-builds.md`
(the H2 slice) is **under cross-review** and owns `xtask/src/build.rs`; until
it lands, no agent may refactor that file. (2) The list above will grow by
**one** crate — `user/gpui`, from UAL-10's G1 — and G1 contributes exactly
**one line** to H2's pinned list; it must not touch `xtask/src/build.rs`
itself.

## The operator's lane matrix (exclusive, one at a time)

| Lane | What it proves | Notes |
|---|---|---|
| `cargo xtask smoke` | the 27-marker boot chain, unchanged | no disk → the installer markers are correctly absent |
| `cargo xtask smoke-user` | the **36**-marker chain, including `USER_SURFACE_OK` and `USER_WINDOW_OK` | the ring-3 userland lane. The marker vector holds **37** entries; `gfx: ring-3 compositor installed` is a **non-marker** log line. `USER_WINDOW_OK` sits between `USER_SURFACE_OK` and `USER_NET_OK`. |
| `cargo xtask smoke-install` | the installer: source/target disks, FAT16, GPT, GRUB, the git store, the push verification, the network installer, and the **second boot from the installed target** | the longest lane; the host verifier re-checks `target.img` after QEMU exits |
| `cargo xtask smoke-git` | the git fetch/store/push path against the in-container mock | |
| `cargo xtask smoke-ssh` | the two-VM SSH end-to-end, including the **real OpenSSH interop** client | two QEMUs at once |
| `cargo xtask stdhello-test` | the ring-3 allocator proof (`ALLOC_P0_OK probes=17 errno=exact`) | run twice |
| `cargo xtask wmtest` | the window-manager path | |
| `cargo xtask desktoptest` | the desktop: nothing open at the start, programs opened, switched, saved from, crashed and closed in their tabs, memory given back, **exact text on the panel**; nothing waits longer than `mmpolicy::latency` allows | it measures time: run nothing heavy beside it |
| `cargo xtask smoke-desktop-ssh` | the SSH service beside the desktop and during its sign-in: only with both modules, no code in a picture, a command or the netlog, a tab used during a remote command, idle CPU, a remote restart | measures time too |
| `cargo xtask smoke-desktop-install` | the same desktop installed on a disk, with a slow disk, silent servers and no DHCP (issue #65): the rest goes on, and a program ended in the middle leaves the disk and the memory whole | needs internet; measures time too |
| `cargo xtask smoke-drivers` | drivers in the background on an installed disk (issue #44): refused by signature, size or age, cut and resumed, declined, stored, there after a boot without a network, and noticed when damaged | the service is the lane's own; measures time too |
| `cargo xtask smoke-production` | the **production** profile: no GitHub, no mocks, no disks, no slirp | the guest must be left **stopped** |

**Rules for the lanes:**

- **One lane at a time.** Two lanes at once produce flaky, meaningless results.
- **Always reap.** Every lane must leave no container and no QEMU process.
  `target/measure-idle-cpu.sh` has a known failure mode: an abort left the VM
  running at 86 % CPU for hours. Its kill path is now on every exit.
- **The idle measurement** must use the `wm` or `production` boot profile, and
  the VM must always be stopped afterwards.
- **Never mutate the target machine.** The Debian install on the real
  MacBook2,1 is the user's daily driver; nothing in a lane writes to it.

## Real-hardware validation (needs a person, not an agent)

| Item | State | What it needs |
|---|---|---|
| **Native idle-CPU duty cycle** | the QEMU figure is 19.88 %; the native number is unknown | someone at the MacBook. The native boot is a **one-way trip**: no keyboard (USB/UHCI), no serial, no network. Debian stays the default via `grub-reboot`. |
| **The `sky2` driver (Marvell 88E8053)** | QEMU's NIC is `e1000`; the MacBook's `sky2` is not in QEMU, so the driver can only be validated on real hardware | the real machine |
| **AHCI write path / IRQ / NCQ** | the QEMU model is `ich9-ahci`; the MacBook's ICH7 is not in AHCI mode | a machine with AHCI |
| **IDE with PCI-assigned ports (`ata_pci.rs`)** | the MacBook's disk path; QEMU has no such controller, so the lanes run the driver on the secondary ISA channel. Untried there: DMA, the reset, and writing. `disks check pci-ide<n> write` tries them | the real machine |
| **The DVD boot (Option/C)** | the primary way to test on real hardware | an ISO and a burned disc |
| **Physical install over Debian** | **blocked until the human explicitly confirms** | an explicit, separate confirmation |

The Debian host is `luis@192.168.1.67` (key `~/.ssh/mac_legacy_rescue`); our OS
is `192.168.1.79`; the persistent log is read with
`REEMPLAZO_LOG_HOST=luis@192.168.1.67 cargo xtask readlog`. At the time of
writing the Debian host was unreachable, which is why the native measurement is
pending.

## The toolchain quirk

Everything runs in the `reemplazo-tools` image (`tools/Dockerfile`: grub +
xorriso + qemu). The host Mac has **no native `grub-mkrescue`** and Homebrew
**cannot build QEMU** (Tier 3 → the source build fails). The Docker daemon
must be running. `xtask` prefers a host `qemu-system-x86_64` if one ever
exists.

## After every commit or milestone

The summary must include the **"what remains"** table (deliverable → milestone
state → what's left), so the distance to "todo terminado" stays visible at
every step. The canonical table lives at the end of `docs/roadmap.md`.
