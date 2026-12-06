# 46 — hardware automation: network in tabshell, the remote screenshot, the sshd reboot (D-47 feature packet)

**Status:** ready for dispatch. **Source decisions:** D-50 item 2 (this slice's
spec), D-49 (the first real-hardware boot: the tab shell ran on the real
GMA950, the real i8042 keyboard worked), D-9 (Debian stays the default; no
install without confirmation), D-40/D-44/D-47 (one author, every file, one
review, lanes at the boundary).

**Packet provenance.** Authored 2026-12-06 by **DeepSeek V4.1 Flash 1017**
(`opencode-go/deepseek-v4.1-flash`, D-39). The code it describes is authored by
the D-30 author (GLM-5.3-Flash or the recorded chain) and reviewed by a
different family (D-13). This is not a decision record: the ledger wins.

**Anchor note.** Every `file:line` was re-read at **`4126f09`**. The working
tree is dirty (packet 45's F1.5 work, the uncommitted D-49/D-50 ledger
entries); no anchor below depends on an uncommitted hunk. **No Docker/QEMU
lane was run by this author**, so every lane claim is a plan, not a result.
Two premises of the D-50 dispatch did not survive contact with the code and
are marked **CORRECTED**.

## §0 Scope — three deliverables, one of them smaller than the dispatch thought

**(a) Network in the tab-shell branch.** The `tabshell` branch gets a
**combined mode**: it consumes the existing `sshd` key module, registers the
kernel stack for userland, keeps a deterministic static address, runs a
**non-blocking** DHCP proof, and arms the existing sshd (`:2222`), netlog
(`:2224`) and a new one-shot screenshot listener (`:2226`). A bounded
**service pump** — driven from the ring-3 park path, ≤ once per PIT tick —
keeps them alive while the shell runs. The sky2 driver is used
**unmodified**; this is the first **frame** test (TX/RX/DMA) of it on real
silicon, not the first probe (see §1).

**(b) A framebuffer screenshot over the network.** A read-only P6 PPM dump of
the validated framebuffer, streamed by a one-shot listener. It is **armed
only by an authenticated ssh exec** (`screenshot`), bound to the ssh peer and
disarmed after one transfer — the transport is fast and the authorization is
the sshd's.

**(c) `reboot` via sshd.** **CORRECTED:** the command already exists
(`kernel/src/sshd/channel.rs:381-386`) over the existing self-reboot
(`kernel/src/power.rs:92-118`). The missing piece is **reachability from the
tab-shell boot**, which (a) delivers, plus a QEMU proof that the machine
actually resets and returns to the next boot entry. It reboots; it never
installs.

**Out of scope, named so nobody adds it:** any edit to `kernel/src/sky2.rs`
(its real-silicon bugs are findings this slice, not fixes); a non-blocking
rewrite of the sshd session state machine; kernel threads; the trackpad
(packet 45); any install, partition, GRUB or wipe-marker write (D-9); a GUI
screenshot button; the >60 ABI block.

## §1 What exists (verified at `4126f09`)

| Concern | Anchor | State |
|---|---|---|
| The NIC probe runs for **every** mode, before any branch | `kernel/src/main.rs:427-437` (`e1000::init` then `sky2::init`) | **CORRECTED:** the tabshell branch does not skip the NIC — it skips IP assignment and services. The probe precedes the branch and D-49 reached the shell, so on that build `sky2::init` did not halt: `SKY2_OK`, rings, PHY and link are already silicon-proven; **no frame** was ever exchanged. |
| Tab-shell branch | `kernel/src/main.rs:579-601` | keyboard+mouse, `mouse::init` + USB pointer availability, then `userland::boot_proof()` — which **never returns** (`kernel/src/userland/load.rs:334-426`). No stack use, no DHCP, no listener. |
| The `sshd` module branch precedes it | `kernel/src/main.rs:469-486` | a boot carrying both `sshd` and `tabshell` today runs **hwtest**, not the shell. The combined mode must invert this for tabshell. |
| sky2 bring-up | `kernel/src/sky2.rs:571-797` | BARs, reset, MAC, rings, PHY, link wait, `SKY2_OK` (:794). `fatal()` (:415-418) **halts** on any failure; the link deadline ends in `fatal` (:753-763). |
| sky2 has no QEMU model | `kernel/src/sky2.rs:1-5`, `:26-29`, `:90-118` | the driver is silent when absent; the only test is the MacBook. The module docs already describe the expected on-hardware line sequence and name the follow-up ("DHCP first, then sshd for remote validation"). |
| Socket storage | `kernel/src/netstack.rs:279`, `:340` | **14** slots (9 boot TCP + sshd + netlog + icmp + dns); a screenshot listener is a 15th (+8 KiB rx/tx — name the cost, D-37). |
| sshd listener | `kernel/src/netstack.rs:598-607`; `kernel/src/sshd.rs:91` (`:2222`) | closed-until-listen; 45 s accept window, 3 per call (`kernel/src/sshd.rs:105`, `:117`). |
| netlog listener | `kernel/src/netstack.rs:616-626`; `kernel/src/netlog.rs:35` (`:2224`), `:210-213` | one client, 32 KiB serial ring, early return when not armed. |
| Stack poll | `kernel/src/netstack.rs:631-635` | `iface.poll` then `netlog::pump`; the single place a new service pump belongs. |
| DHCP | `kernel/src/netstack.rs:732-819` | **asserts slirp's exact lease** (:760-765), **clears** the address list (:786-789), prints `DHCP_OK` (:812) and `fatal`s on timeout (:815-817). Not reusable on a real LAN. |
| Hardware static address | `kernel/src/hwtest.rs:31-36`, `:49-92` | `192.168.1.79/24`, gw `.1`; arms sshd + netlog; **no DHCP**. |
| sshd accept | `kernel/src/sshd/accept.rs:78-103`, `:107-158` | **blocks up to 45 s per window even with no client** — cannot be called from a park path as-is. |
| sshd exec handler | `kernel/src/sshd/channel.rs:227-390` | `echo|sh|logstatus|showcase|reboot`; whole output buffered in `EXEC_COMMAND_MAX` = **256 B** (`ssh-wire/src/lib.rs:2368`); packets sent from a 512 B buffer (:9). |
| `reboot` command | `kernel/src/sshd/channel.rs:381-386`; `kernel/src/power.rs:92-118` | **CORRECTED: exists.** 8042 `0xFE` → port `0x92` → triple fault → halt; no disk or bootloader write. |
| Entering ring 3 | `kernel/src/userland/load.rs:334-426`; ring-0 resume `:436-446` | the boot stack does not continue; the shell's idle loop is the user process. |
| Tab-shell loop | `user/tabshell/src/shell.rs:691-736` | `gfx_wait_event(&mut record, 10)` + `key_read` + `yield_now()` **every** iteration. |
| Park paths | `kernel/src/userland/syscall.rs:264-307` (park :293-305); `kernel/src/userland/gfx_event.rs:254-274` | both end in `power::idle_syscall()`; both are IF=0 syscall contexts. |
| The unused pump helper | `kernel/src/userland/net.rs:230-235` | `pump()` exists, documented for exactly this, and has **no caller** (grep-verified). |
| Framebuffer | `kernel/src/fb.rs:45-62` (`FramebufferInfo`), `:131-150` (`read_row`), `:200-202` (`framebuffer()`) | validated direct-RGB view; `read_row` is the bounded read the dump uses. |
| Compositor | `kernel/src/gfx/compositor.rs:502-506`, `:1009` | `present` = render + flush; the hardware framebuffer holds the last flushed frame — no compositor hook is needed to screenshot. |
| Module kinds | `kernel/src/bootinfo.rs:190-226` | `sshd` and `tabshell` are independent exact-match flags. |
| Key module | `kernel/src/keyfile.rs:359`, `:365-377` | 64 B = host seed ‖ client public key; no disk needed. |
| Interop lane | `xtask/src/lane_ssh.rs:194-196`, `:708-770`; `xtask/src/qemu.rs:102` | real OpenSSH runs `echo INTEROP_OK`; QEMU runs `-no-reboot` (a guest reset exits the process). |
| Staging | `docs/hardware.md:884-908`; `xtask/src/build.rs:945-976` | kernel entry + `hello` + `tabshell.flag`; **no `sshd.bin` stage exists yet** — the combined mode needs one. |

## §2 The build — five increments, tests in the same commits

**Increment 1 — the pure core (`mmpolicy`, host-tested, D-12).**

```rust
pub const fn service_due(last: u64, now: u64) -> bool  // now != 0 && last != now
pub fn ppm_header(width: usize, height: usize, out: &mut [u8]) -> Option<usize> // P6
pub fn ppm_row(pixels: &[u32], out: &mut [u8]) -> Option<usize> // 0x00RRGGBB -> R,G,B
```

`service_due` mirrors `mmpolicy:2267-2295` (`should_park_yield`): a frozen or
backwards tick never fires. Tests: tick gate vectors; the exact header bytes at
1024×768 and 1280×800; row packing (`0x00123456` → `12 34 56`); a short `out`
is refused, never truncated silently. A new crate for ~40 lines is rejected
under D-37.

**Increment 2 — the combined mode (`kernel/src/main.rs`).** Parse the
already-captured `SSHD_MODULE` with `module_config` in the tabshell branch (the
hwtest branch does the same at `:476`) and make the hwtest branch
**tabshell-exclusive** (`if sshd_len.is_some() && !tabshell`), so `tabshell`
wins when both are staged. In the tabshell branch, before `boot_proof()`: `userland::net::register(stack)`; `set_static_ipv4_at(ADDR,
PREFIX, GW)` (the existing `hwtest` constants — the deterministic reachability
contract); `sshd::listen`, `netlog_listen`, `screenshot::listen`; each failure
is **one serial line**, never a halt; `services::arm(mode)`; then the existing
`boot_proof()`. No `sshd` module → the current keyboard-only boot, byte-identical
(zero new lines) — every other lane is neutral because none enters this branch.

**Increment 3 — the lazy DHCP proof and the service pump.** A new
`Stack::poll_services()` (one `poll()`; no marker) plus `services::tick()`,
gated by `service_due`:

- one non-blocking DHCP step; on `Configured`, **append** the address and its
  DNS servers (`apply_lease_additive`, a new method — `wait_lease`'s `clear()`
  at `kernel/src/netstack.rs:786-789` would wipe the static address; the
  static default route already names the LAN gateway) and print
  `TABSHELL_DHCP_OK <ip>` **once**. Never `DHCP_OK` (that marker means
  slirp's exact lease, asserted by the 27-marker smoke). A timeout is a silent
  no-op: the static address already works.
- `sshd::serve_ready(stack, cfg)` (increment 4) when the listener is
  `Established`;
- `screenshot::pump(stack)` when a client is connected.

The hook is **one call at the top of `sys_yield`**, after the switch decision,
only when `services::armed()` — the shell calls it every loop iteration
(`user/tabshell/src/shell.rs:735`), and the 10 ms event wait is the natural
rate. **Sequence after packet 45 lands** (D-28, same file as its `sys_yield`
work). No network I/O in an IRQ handler: `poll` with the driver's synchronous
TX must not run with IF=0 inside IRQ0.

**Increment 4 — sshd additions (`kernel/src/sshd/accept.rs`,
`kernel/src/sshd/channel.rs`).**
`serve_ready`: return `false` immediately unless the socket is `Established`,
then run the existing `session()` (the blocking session is the one documented
freeze; the UI is static while it runs). A new `screenshot` exec command,
bounded, that arms the listener **for the authenticated peer only**, prints one
URL line, and returns — the transfer happens after the ssh session closes.
`reboot` stays exactly as it is: no new command, no new path. Tests: the state
guard, the command table, and that an unauthenticated arm is impossible (the
arm lives only inside `run_command`, which only runs post-auth).

**Increment 5 — lanes and pins.** (i) **`smoke-ssh` third window**: the server
already serves `SESSIONS_PER_CALL = 3`; after the interop `echo`, run
`ssh … reemplazo@127.0.0.1 reboot`, assert the server serial carries
`sshd: reboot requested over ssh` and `power: reboot via the 8042 reset line`,
and the QEMU process exits (the `-no-reboot` contract) within 10 s. (ii)
**`tabshell` screenshot scene**: stage the same 64-byte module, add
`hostfwd tcp::2226`, `ssh … screenshot`, read the PPM, assert `P6\n<w> <h>\n255\n`,
`len == header + w*h*3`, and the pixel at the lane's own `HOME_SCENE` probe
equals `HOME_BG` (the model constants are already shared). (iii) **Pins**: the
branch order (tabshell before hwtest), `serve_ready` called from the pump, the
screenshot listener armed only in combined mode, and no `stack.poll` inside an
IRQ handler.

## §3 Acceptance gates

**The real gate (operator, the only one that can accept the feature).** The
operator stages the kernel, `hello`, `tabshell.flag`, the GRUB payload and a
new 64-byte `sshd.bin` (host seed ‖ the operator's public key — produced
**out-of-tree**, D-35), boots the one-shot GRUB entry **with the cable
connected**, then from the host: ssh in (static address or the
`TABSHELL_DHCP_OK` lease), run `screenshot`, read the PPM and see the tab bar
and the Home tab (compare against the D-49 photograph), then run `reboot` and
watch the machine come back to **Debian** (D-9: no install, no bootloader
write; the one-shot entry is consumed). Per-session operator intervention
drops to: boot → touch the trackpad → report.

**QEMU/host gates — everything except sky2, explicitly scoped:**
- `cargo xtask smoke-ssh` green with the third (reboot) window.
- `cargo xtask tabshell` green with the screenshot scene (the PPM asserted
  from a socket read, not an HMP `screendump`).
- `cargo xtask smoke` 27 markers and `smoke-user` 36 **byte-identical**;
  `desktoptest`, `wmtest`, `smoke-install` unchanged (none enters combined
  mode).
- Host: `cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask`,
  `cargo fmt --all -- --check`, `git diff --check` — exit 0.
- **sky2 has no QEMU model**, so no QEMU gate can exercise the DHCP/TX/RX
  path on the real chip: the operator run is that proof, and a QEMU-green
  slice is "mechanism proven", not "hardware verified".

## §4 Fail-closed rules and STOP

1. **The probe's halt is the boundary of "soft failure".** A present-but-broken
   sky2, or an unplugged cable, still `fatal`s at
   `kernel/src/sky2.rs:753-763` **before** the shell. Softening that needs
   `try_init` in `sky2.rs`, which this slice forbids: it is a **named finding**
   and the next slice's first item. The rule "network failure must not block the
   tabshell boot" is met for DHCP, the static address and every service — not
   for the driver probe. Say so in the milestone report; do not claim otherwise.
2. **The screenshot is never unauthenticated.** The listener is armed only
   from a post-auth `exec`, one transfer, peer-address checked, disarmed
   immediately. A raw port that streams without that arm is a STOP.
3. **`reboot` reboots; it never installs.** No partition, bootloader, marker
   or filesystem write. The acceptance is the machine returning to Debian.
4. **No network I/O in IRQ context.** The pump runs in a syscall (IF=0, no
   reentrancy, no IRQ0 TX spin); `idle_syscall` remains the only park.
5. **The pump never blocks.** `serve_ready` returns at once without an
   `Established` peer; DHCP is one step; a screenshot pass is one bounded row
   batch. The one deliberate block is an authenticated ssh session, bounded by
   the existing `SESSION_DEADLINE_MS` (120 s).
6. **Never weaken a gate:** the 27/36 marker vectors, `DHCP_OK`'s slirp
   meaning, the `reemplazo-target-v1` refusal, the existing ABI numbers.
7. **Do not touch** the uncommitted D-49/D-50 ledger entries, and do not edit
   packet 45's in-flight files without sequencing (D-28).
8. **STOP** if: the pump changes any existing marker; a screenshot tears (a
   frame read while `present` runs); a lease clobbers the static address; a
   reboot lands back in the reemplazo entry instead of Debian; a session
   outlives its deadline; or the service tick costs more than one poll per
   tick on the target.

## §5 Review plan

**One cross-model review of the whole feature diff** (D-13/D-47). The author
is DeepSeek V4.1 Flash 1017, so the reviewer is an eligible D-43-pool model
(Kimi K3.1 Pro, else MiniMax-M3.1-Flash, else GLM-as-reviewer — never
DeepSeek). The diff touches the `sys_yield` invariant and a syscall-context
pump, so it gets the **two-layer parallel review** (D-43 M2): one reviewer
attacks scheduling/IF/reentrancy and the fail-closed behavior, the other the
sshd/screenshot protocol, the PPM bytes and the lane assertions. **The
operator's hardware session is the boundary gate** (§3); until it runs the
slice is QEMU-green, not verified.

## §6 Decisions for the operator (only what blocks)

1. **Boot order.** BEFORE the shell (DHCP first, the launcher waits up to the
   10 s lease window) or AFTER (the shell paints immediately, the network
   comes up in the service ticks)? **Recommended: AFTER.** The driver probe and
   link wait already cost up to ~10 s before the shell today
   (`kernel/src/main.rs:427-437`); a blocking DHCP on top only delays the
   launcher, while the lazy path gives the same first-frames proof with no
   added latency and the static address makes the machine reachable from the
   first tick. Choose BEFORE only if the address must be known before the UI
   appears.
2. **Screenshot transport.** Via sshd exec (authenticated; the exec output cap
   is **256 B** at `ssh-wire/src/lib.rs:2368`, so it needs a new streaming
   sender) or a netlog-style raw TCP port (fast; unauthenticated on the LAN)?
   **Recommended: the raw port armed by an authenticated exec** — peer-bound,
   single transfer, disarmed after (§4-2). It keeps the sshd authentication
   boundary and avoids rebuilding the exec output path for a 3 MB body.

---

## §7 Operator decisions (2026-12-06, D-38 confirm-first — ANSWERED)

1. **Boot order: network in BACKGROUND** — the shell starts immediately (zero
   launcher latency); the lazy DHCP + the services pump come up from the
   park path after the shell is live. The static address keeps the machine
   reachable from the first tick.
2. **Screenshot transport: the raw port (:2226) armed by an authenticated
   sshd exec** — peer-bound, single transfer, disarmed after; the 256 B exec
   limit is respected (the exec ARMS, the port STREAMS).

---

## §8 Critic amendments (2026-12-06, Mistral Large — verdict READY-WITH-FIXES)

1. **F1 (must fix — the packet's central claim was false for TX)**: the
   shared `TxToken::consume` (`netstack.rs:220-227`) turns any
   `send_frame` error into `FATAL` + `halt()`. In tabshell mode the pump's
   first frame (ARP/DHCP DISCOVER) would be the FIRST TX ever on real
   silicon — a broken sky2 would freeze the shell inside `sys_yield` with
   no serial. Fix: a **pump-only soft-TX mode** in `netstack.rs` (in
   scope; `sky2.rs` stays frozen) — the pump's frames log-and-drop on
   error instead of halting; every other TX path keeps the fail-closed
   behavior.
2. **F2 (must fix) — the :2226 arm/disarm race spec**: the arm window is
   LAN-exposed; wrong-peer connects abort + re-arm until deadline
   (modeled on `netlog::pump`, `netlog.rs:210-224`); a named arm
   deadline; one transfer → disarm (later connects RST). The PPM dump is
   ~3 MB (3 B/px — not the 4 MB 32-bit framebuffer), row-batched through
   the 4 KiB socket buffer.
3. **F3 (precision pins)**: `service_due` is the *complement* of
   `should_park_yield` (`mmpolicy/src/lib.rs:2267-2269`) — the test
   vector must match the predicate, not contradict it; the pump placement
   in `sys_yield` must avoid the half-switched window between
   `yield_current()` and the park check (the F1-fix's own ordering); pin
   the pump's stack budget (the caller's 16 KiB kernel stack; the D-48
   stack-guard fix is still open); pin lanes' marker vectors rather than
   hardcoded counts.

§7 decisions stand as answered: network in background, the raw :2226 port armed by authenticated exec.
