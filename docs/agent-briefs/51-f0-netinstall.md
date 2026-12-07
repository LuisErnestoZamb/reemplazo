# Packet 51 — F0: the GRUB-menu netinstall entry and the installer diagnostics

- Status: **draft packet** (code not started). This brief is a transient working packet (docs policy: delete in the next commit once its slice lands and is cross-reviewed).
- Owner role: **GLM-5.3-Flash** authors the code (D-30); **Kimi K3.1 Pro** does the first cross-model review (D-13/D-31). MiniMax-M3.1-Flash authored this packet (docs lane).
- Date: 2026-12-07.
- Scope: **F0 only** — (1) a GRUB-menu netinstall entry that boots the kernel into the netinstall path directly via a module flag, (2) the installer diagnostics (observable status for the operator's photo protocol), (3) the gates. No other milestone, no installer logic rewrite, no new disk format, no AHCI/sky2 work.

## §0 Scope and hard stops

- **D-9 is absolute (triple-checked, do not weaken):** Debian stays the default boot on the real MacBook; **no install over it without explicit confirmation**. The operator confirms in this session before any physical install; nothing in a lane writes to the Debian install. The machine-side backstop is the wipe-marker refusal (`reemplazo-target-v1`, `kernel/src/ata.rs:91-92`, `TARGET_MARKER_TEXT`) — it is never weakened (see §4).
- **D-35 / AGENTS.md:** never mutate the target machine; do not replace Debian. The MacBook is OFF for this packet; the hardware gate is the operator's session (a person, not an agent).
- **No automatic wipe.** A disk without the wipe marker is refused by `ata::probe_target` (source-marker gate, `kernel/src/ata.rs:369+`) and by the guided builtins (`kernel/src/shell.rs:603-633` refuses `Unreadable`/`Source`/`Unmarked` even with `yes`). The flag-boot path MUST reuse these gates unchanged.
- **Marker meanings never soften** (AGENTS.md): `NETINST_OK`/`INST_OK` keep their existing fail-closed semantics; no new "success-ish" marker.
- Out of scope: real `api.github.com` HTTPS payload fetch (already a separate `netinstall-real` path, `kernel/src/shell.rs:638-648` / `kernel/src/install/mock.rs:107-120`); editable p2 `/boot/grub/grub.cfg`; AHCI IRQ/NCQ; crash consistency around the GRUB write; any bootloader/partition write on the real MacBook.

## §1 What exists (verified anchors)

Verified against this tree (2026-12-07). The tree survived a history rewrite — anchors were re-read, not trusted from memory.

| Fact | Anchor (verified) |
|---|---|
| Boot-mode flags are Multiboot2 modules classified by exact command-line string in `ModuleKind::from_name` (`demo`/`desktop`/`shell`/`tabshell`/`wm`/`production`/`sshd`/`hello`/`grubpayload`/`payload`/`_ => Other`) | `kernel/src/bootinfo.rs:211-229` (enum 190-209, `find`/`contains` 284-291) |
| A flag is staged as a tiny file + a `module2 /boot/<x>.flag <x>` line and/or a dedicated ISO variant (demo/tabshell patterns) | `xtask/src/build.rs:1092-1114` (tabshell flag + grub.cfg insertion), `1205-1213` (demo flag) |
| ISO grub.cfg today: one `menuentry "reemplazo"` loading `grubpayload.bin` + `kernel.elf payload` | `iso/boot/grub/grub.cfg:1-14` |
| Kernel captures install modules before `memory::init` (GRUB module frames not reserved in MBI memory map) then probes disks / runs install proofs | `kernel/src/main.rs:207-215` (`capture_modules`), `272-295` (probe source/target, production-gated), `427-435` (`fs::prove` then `install::prove`), `807-816` (`urepo_fetch_run` then `install::netprove`) |
| Production mode skips installer source/target probes and all network/app proofs, drops to bare shell; it requires a NIC but assigns no IP | `kernel/src/main.rs:160-162`, `272-295`, `634-660` |
| Offline install (I1, `INST_OK`): source FAT16 `/README.TXT`+`/RESULT.TXT` + ISO `payload` module → `install_payload` (GPT → format p2 FAT16 → copy → byte-exact re-read → GRUB last) | `kernel/src/install/offline.rs:56-112` (`prove`), `kernel/src/install/mod.rs:1-120` |
| Network install (I2, `NETINST_OK`): `netinstall_run` = `check_size` + grub-module preflight (soft Err) + HTTP GET `payload.tar` from slirp gateway:8080 (4 MiB cap, static buffers) + `parse_tar` + `preflight` + `install_payload` | `kernel/src/install/mock.rs:14-45` (caps/URL), `64-89` (`netprove`), `90-140` (`netinstall_run`) |
| Wipe-marker / target gating: `prepare`/`check_size`/`prepare_target` report capacity and refuse too-small; actual marker acceptance is `ata::probe_target` + the guided shell's hard rule (marker required even with `yes`) | `kernel/src/install/disk.rs:182-236` (`check_size`/`prepare`/`prepare_target`), `kernel/src/shell.rs:563-660` (`guided_cmd`, rules 1-2) |
| Guided builtins: `disks`, `install <dev> yes`, `netinstall <dev> yes`, `netinstall-real <dev> yes`; pre-flight failures return to prompt, disk failures mid-write halt (`FATAL:`) | `kernel/src/shell.rs:293-297,403-407,517-660` |
| `smoke-install` lane: builds ISO, writes source/target/ahci images, boots QEMU with 2 IDE disks + AHCI copy, asserts the marker chain incl. `BLK_OK AHCI_OK FAT_OK FS_WRITE_OK FS_TREE_OK INST_OK ... NETINST_OK`, then host-verifies the pushed pack and `target.img`, then boots `target.img` standalone and asserts `DISK_BOOT_MARKERS` (`BOOT_OK..SHELL_OK`) | `xtask/src/lane_install.rs:1-210` (constants + start of `smoke_install`) |
| Netinstall-real is opt-in/fallible (HTTPS to api.github.com, pinned root, no credentials) and NOT in the boot/CI smoke chain | `kernel/src/install/mod.rs:113-155`, `kernel/src/shell.rs:638-648` |
| D-9 ledger rule: Debian stays the default boot; no install over it without explicit confirmation | `docs/agent-briefs/91-decisions-ledger.md:18` (D-9) and `472-476` (D-49 context: "Debian remains the default boot, D-9 intact") |

**Anchor corrections / notes (verified):** (a) the "install flag" does NOT exist yet in the tree — there is no `ModuleKind::Install` and no `install.flag`/`netinstall.flag` reference in kernel/xtask/iso (grep confirmed empty). (b) `netprove` currently runs late in the boot chain (after AI proof / urepo), gated on `Some(target)` + `Some(stack)` (`main.rs:813-816`); it is NOT a GRUB-menu mode today. (c) The guided `netinstall` builtin is the existing operator-facing path (`shell.rs:636-658`).

## §2 Increments (each testable; tests land in the same commit as the code)

### I0 — the flag + GRUB menu entry (plumbing only)

- **`kernel/src/bootinfo.rs`**: add `ModuleKind::Install` variant and map `"install"` (exact match, same as `demo`/`tabshell`/`production`) in `ModuleKind::from_name`. Add it to the enum's doc comment. No other behavior change. (Anchor: enum 190-209, `from_name` 211-229.)
- **`xtask/src/build.rs`**: when building the ISO, (1) write `boot/install.flag` (content `install`, mirroring `demo.flag`/`tabshell.flag`), and (2) add a second menuentry to the GRUB config, e.g. `menuentry "reemplazo (netinstall)" { multiboot2 /boot/kernel.elf; module2 /boot/grubpayload.bin grubpayload; module2 /boot/kernel.elf payload; module2 /boot/install.flag install; boot }`. Keep the existing `"reemplazo"` entry first/default (timeout=0) so default boot behavior is byte/semantics-identical. The install entry is an **extra** entry, not a replacement.
- **`iso/boot/grub/grub.cfg`** (source template): add the matching second menuentry (kept in sync with the xtask builder — verify the single source of truth; if xtask generates/overwrites, document which wins).
- **`kernel/src/main.rs`**: add `fn install_mode(info: &BootInfo) -> bool { info.modules.contains(ModuleKind::Install) }` (mirrors `demo_mode`/`tabshell_mode`/`production_mode` at 125-162). Thread the bool; no branch yet beyond the flag being recognized (or wire the branch in I1 — author chooses, but keep the diff small).
- **Tests (same commit):** host-side unit test in `xtask`/build logic (or a small golden-string test) that the generated grub cfg contains both entries and that the netinstall entry carries `module2 /boot/install.flag install` and the two payload modules; host-side test that `ModuleKind::from_name("install") == Install` (in `bootinfo`'s module tests, extending the existing classification tests around `bootinfo.rs`).
- **Doc:** `docs/installer.md` gains a short "F0 GRUB menu entry" note stating the entry name, the flag, and that the default entry is unchanged.

### I1 — kernel install-mode branch + diagnostics

- **Goal:** when booted with the `install` flag, the kernel takes a focused, operator-visible netinstall path instead of the full smoke-proof gauntlet, while reusing the existing install gates.
- **Branch (proposed, to be confirmed by author against boot-order constraints):** in `kernel/src/main.rs`, detect `install_mode` early (alongside the other mode flags). The install path MUST still do: early serial+VGA, `capture_modules`, reserve/init memory+heap, arm interrupts, PCI/USB, `ata::probe`/`ahci::probe` (for source/target discovery) — but MAY skip the heavyweight smoke proofs that are irrelevant to installing (the git/TLS/SSH/AI/TUI proofs) to reduce failure surface and time. It MUST bring up the NIC + DHCP (or the existing static/slirp path used by the net stack) so `netinstall_run` can fetch. It MUST NOT set/behave as `production` (production suppresses probes/proofs in ways that conflict).
- **Target selection (fail-closed, no auto-wipe):** enumerate disks (the same `ata::list`/`ahci::list` + marker read the `disks` builtin uses, `shell.rs:474-515`). Then:
  - if exactly **one** disk is `Marker::Target` (wipe-marked) and a NIC/stack is up: print the device line (`print_entry`-equivalent diagnostic) and run the existing `install::netinstall_run(stack, &disk, &payloads)`; on `Ok` print a clear success line; on `Err` print `FATAL: netinstall: <err>` and halt (same fail-closed posture as `netprove`, `install/mock.rs:64-89`).
  - if **zero** marked targets: print a diagnostic listing disks + `NETINSTALL_NO_TARGET` (or an equally explicit `FATAL:` line) and drop to the shell (so the operator can `disks` / mark / `netinstall <dev> yes`) — but do NOT write anything. This is the "operator's photo protocol" visibility point.
  - if **>1** marked targets: print `FATAL: netinstall: ambiguous — N wipe-marked targets` and halt/drop to shell with no write (never guess).
- **Reuse, don't fork:** the actual install is `install::netinstall_run` / `install_payload` (GPT→FAT16→copy→re-read→GRUB-last). Do not duplicate install logic. The wipe-marker refusal stays inside `probe_target`/guided rules / the existing checks.
- **Diagnostics (observable status discipline):** prefix every step with a stable tag on serial (and VGA where the console already mirrors): `netinstall: mode=flag`, `netinstall: disk <id> <model> <sectors> marker=<state>` per disk, `netinstall: target=<id|none|ambiguous>`, `netinstall: dhcp=<ok|fail>`, `netinstall: fetch <url>`, `netinstall: ok` / `netinstall: err <reason>`. Reuse existing `serial_println!` style; no new allocator-heavy formatting in a hot path. These lines are what the operator photographs. (The existing `install::` / `netinstall:` lines in `install/disk.rs` and `install/mock.rs` are kept; the new ones complement, not replace.)
- **Tests (same commit):** host-side tests for the target-selection decision as a pure function (extract a small helper, e.g. "pick exactly-one marked target from an inventory" returning `Ok/None/Ambiguous`) — this is the fail-closed core and is host-testable with no `unsafe`. Kernel-side: the branch compiles under the x86_64-unknown-none target (covered by check). No weakening of existing marker assertions.

### I2 — smoke-install extension (the flag-boot proof)

- **Extend `cargo xtask smoke-install`** (`xtask/src/lane_install.rs`) with a second boot phase that proves the GRUB-menu flag path:
  - build/stage an ISO (or a grub-cfg variant) whose default/selected entry is the netinstall-flag entry. Two acceptable shapes (author picks one, records it): (A) a dedicated `iso_netinstall()` that makes the netinstall menuentry the default (timeout 0) reusing the same payload modules; or (B) boot the normal ISO but select the netinstall entry via a QEMU/grub mechanism. Shape (A) is preferred (deterministic, mirrors `iso_stdhello`/`iso_git`/tabshell patterns in `xtask/src/build.rs`).
  - boot QEMU with the same disk/machine setup and the in-container payload responder (the responder is already up for the default smoke-install — confirm ordering/reuse in `lane_install.rs`; `lane_common::INSTALL_TIMEOUT` = the budget).
  - assert a netinstall-flag marker set that proves the flag path ran: at minimum `NETINSTALL_MODE_OK` (printed only when the install flag branch is taken) AND the existing `NETINST_OK` (the real install completed) — or an equivalent explicit marker pair. The existing default-boot assertions (`INST_OK`/`NETINST_OK`/`DISK_BOOT_MARKERS` etc.) MUST remain and MUST still pass (the default entry is unchanged).
  - the host-side `verify_installed_image` / `verify_pushed_pack` checks remain; the flag-boot proof may reuse the same target image flow but must not weaken verification.
- **Scope guard:** this extends the existing `smoke-install` lane (the operator's exclusive lane, one at a time). Do not add a second lane name unless necessary; if added, document it in the matrix. Keep the default smoke (`cargo xtask smoke`) untouched.
- **Tests:** the xtask-side config/golden test for the netinstall ISO grub entry (I0) is the host-testable half; the QEMU assertion is the operator-lane half.

## §3 Gates (what "done" means)

- **Host (agent may run):** `cargo xtask check` (or at minimum the kernel cross-build + clippy + the xtask/bootinfo tests that cover I0/I1 helpers) green. `git diff --check` clean. `cargo fmt --all -- --check` clean. The new host-side tests for module classification / grub-cfg content / target-selection helper pass.
- **Operator-exclusive lane (ONE at a time, Docker running, containers/VMs reaped):** `cargo xtask smoke-install` passes with the existing assertions intact AND the new flag-boot netinstall assertion green. The host-side post-QEMU verifiers (`verify_installed_image`, `verify_pushed_pack` as applicable) still pass. (Matrix ref: `docs/agent-briefs/90-verification-matrix.md` — smoke-install is the longest lane; one lane at a time.)
- **Real-hardware gate (OPERATOR SESSION ONLY, MacBook is OFF):** boot the ISO on the real MacBook2,1, select the `reemplazo (netinstall)` GRUB entry, photograph the serial/VGA diagnostics. Required observations: the mode line, per-disk marker state, the target decision, and either `netinstall: ok` + a boot from the installed target, OR an explicit refused/no-target diagnostic with zero writes. **This is not an agent gate.** It cannot run in CI/QEMU-only form for sky2/ICH7.
- **D-9 triple-check (before any physical install, recorded in the session):** (1) the operator explicitly confirms the target device (the printed id/model/size/marker line) is the intended disk and NOT the Debian disk; (2) the disk carries the `reemplazo-target-v1` wipe marker (machine refuses otherwise); (3) Debian remains the default boot — no bootloader/partition write to the Debian disk, no install without that in-session confirmation. A pre-flight that cannot establish (1)-(3) is a STOP.

## §4 Fail-closed rules + STOP conditions

- **No wipe marker → no write, ever.** Keep `ata::probe_target` / `ahci::probe_target` marker gating and `guided_cmd` rule 1 unchanged. The flag-boot path must not introduce any code path that formats/writes a disk before the marker+capacity+identity checks pass.
- **No ambiguous target.** >1 marked target or unresolved target identity => explicit error + no write.
- **No silent fallback.** A missing NIC/stack, DHCP failure, DNS/fetch failure, tar parse failure, or size/module preflight failure => loud diagnostic (`FATAL:` in boot-proof context / `Err` in guided context) and no half-written "success". Reuse `netinstall_run`'s existing fail-closed behavior (it already validates size + grub module + preflights names before `install_payload`).
- **No marker softening.** `INST_OK`/`NETINST_OK`/`SHELL_OK` meanings unchanged. New markers (`NETINSTALL_MODE_OK` or chosen name) are additive and asserted only in the extended lane.
- **No default-entry behavior change.** The existing `"reemplazo"` menuentry remains first/default; the default smoke-install/smoke/smoke-ssh chains must remain green.
- **STOP and report (do not guess) if:** the GRUB config single-source-of-truth is ambiguous (template vs xtask-generated — confirm before editing both inconsistently); the install-flag boot cannot reach the network without reordering boot phases in a way that breaks the existing marker chain (escalate with the exact conflict); a change would touch a file outside this slice's scope; or any real-hardware step is requested without the operator's explicit in-session confirmation of D-9.

## §5 Cross-model review

- **Required (D-13/D-31).** The code slice is authored by **GLM-5.3-Flash** and reviewed by **Kimi K3.1 Pro** (not the author). Kimi attacks: wipe-marker/confirmation bypass, ambiguous-target write, default-menu regression, marker-chain order drift, diagnostics that claim success before `install_payload`+re-read complete, and any path that writes to an unmarked disk.
- The packet itself (this doc) is a docs artifact; implementation commits record `author` and `reviewer`. No slice is "verified" without the cross-model review.
- "Reproduced, not inferred" for any claimed gate result (D-47 style): the review cites the exact command + exit + marker line.

## §6 Operator's blocking decisions (need confirmation before / at hardware gate)

1. **Menuentry naming + default.** Proposed: keep `"reemplazo"` as default (timeout 0) and add `"reemplazo (netinstall)"` as a second entry. Confirm the exact display name the operator wants on the MacBook GRUB screen.
2. **Flag-boot behavior when no marked target exists.** Proposed: print disk inventory + an explicit `NETINSTALL_NO_TARGET` diagnostic and drop to the shell (no write). Alternative: halt. The shell-drop is more useful for the photo protocol but must be unmistakably "nothing written".
3. **Source of the payload in flag mode.** Default proposal: the in-container/mock HTTP source (same as `NETINST_OK` / `netinstall_run`) for the QEMU gate; the real-hardware path uses `netinstall-real <dev> yes` from the shell (or a future flag-mode real-HTTPS variant) because real GitHub needs HTTPS+redirect+certs and is opt-in today (`netinstall_real_run`). Confirm: is F0's hardware proof allowed to use the mock/lab path only, with real-HTTPS left as the existing `netinstall-real` manual path?
4. **Which smoke-install shape.** Proposed: shape (A) — a dedicated `iso_netinstall()` / netinstall-default ISO reused by smoke-install's new phase. Confirm before coding if the owner prefers (B).
5. **Hardware session.** The MacBook is OFF. The operator schedules the boot/photo session and gives the explicit D-9 confirmation at that moment. No agent action substitutes for it.

## Non-goals / deferred (explicit)

- Real-HTTPS auto-netinstall in flag mode (tracked as the existing `netinstall-real`/§8.8 path; needs sky2 + DNS + TLS + a published payload on real hardware).
- Rewriting the installer into a userland service (I1b note in `docs/installer.md` / AGENTS.md says kernel-only for now).
- Editing p2 `/boot/grub/grub.cfg` post-install.
- AHCI write round-trip proof / IRQ/NCQ.
- Any change to the Debian disk or its GRUB default.

*End of packet.*

---

## §7 Critic amendments (2026-12-07, Laguna — verdict READY-WITH-FIXES; the 5 fixes are binding)

1. **The default boot path is SACRED**: `timeout=0`, `menuentry "reemplazo"` first, Debian untouched — the packet must state this with the emphasis §7 of its trip-wires demands; the netinstall entry is ADDITIONAL-ONLY (a secondary menuentry; the ISO variant builds an EXTRA image, never mutates the default grub.cfg).
2. **The anchor line numbers** cited in §2 need correction against the live tree (the critic's verified list).
3. **I2's shape A**: build `iso()` then modify the grub.cfg as a post-step (NOT an 11th parameter on `iso_inner_ex` — avoid the parameter-bloat trip-wire).
4. **`NETINSTALL_NO_TARGET` diagnostic format**: define it explicitly (the print inventory + the drop-to-shell behavior — no write attempt).
5. **`ModuleKind::Install`** documented in the enum's doc comment alongside the other opt-in flags.
6. **Add the `NETINSTALL_MODE_OK` marker**: the proof that the flag path actually ran (the flag-boot proof's assertable line — the implementer's trip-wire #3).

The critic's report: `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/critic-f0netinstall.md`.
