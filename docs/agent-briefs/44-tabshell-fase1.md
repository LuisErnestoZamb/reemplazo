# 44 — the tab shell, Fase 1 (D-47 feature packet)

**Status:** ready for dispatch. **Source decisions:** D-40 (tab shell: build order,
F1-0 facts, keyboard-first), D-44 (tab-bar interface model, zone ownership, the
the lightweight WM bar), D-47 (feature-complete slice: one author, every file, one review,
lanes once at the boundary), D-33 (preemptive threads, unaffected here).

**Packet provenance.** Authored 2026-12-05 by **DeepSeek V4.1 Flash 1017**
(`opencode-go/deepseek-v4.1-flash`, D-39) after two MiniMax attempts died (D-46).
It needs a non-DeepSeek review before dispatch, and the *code* it describes is
authored by the D-30 author (GLM-5.3-Flash, or the recorded chain) and reviewed
by a different family (D-13). This packet is not a decision record: the ledger
wins wherever they disagree.

**Anchor audit (2026-12-05, MiniMax-M3.1-Flash,
`nvidia/minimaxai/minimax-m3.1-flash`).** Every `file:line` citation in this
packet was re-read against the live tree; the `user/gpui` host count (30
tests) was reproduced with `cargo test` in `user/gpui`. **No Docker/QEMU lane
was run by the auditor**, so the lane claims below remain the author's and the
operator lane is still the gate. The audit added the fault-path anchor (§1.1)
and corrected the band's unit (§1.3); it is **not** the cross-model *semantic*
review of the design that D-13 requires.

**Anchor correction (2026-12-05, MiniMax-M3.1-Flash, second independent
sweep at `ce4b95e`).** The first audit's "every citation confirmed" was **too
strong**. **Four citations were wrong** and are corrected in this commit —
`user/gpui/build.rs:20-28` **does not exist** (`user/gpui` is a library crate
with no `build.rs`; the cross-build gate list is `xtask/src/build.rs:20-29`);
the same list's range was `:20-28`, not `:20-29`; `desktop.rs:327-404` ends at
`:327-402`; and §1.1's `USER_FAULT_OK` attribution was **wrong** — it is the
kernel's own fault-proof child, not the boot process. **Five claims had no
anchor** and now carry one (§1.2's VMA publish, §1.4's claims 2 and 3, §2.1's
`xtask/Cargo.toml`/`gpui_font_guard` precedent, §3 G2's 27-marker count), and
§2.1's three `build.rs` references — which named no file — now name
`xtask/src/build.rs` explicitly. Every other citation was re-read against the
live tree and confirmed. The `user/gpui` host count was **re-run: 30 passed,
0 failed**. **No Docker/QEMU lane was run** — the operator lanes remain the
gate. Separately, §6 is reconciled with the ledger: the operator answered all
three questions on 2026-12-05 and **D-48** records the answers — each one is
this packet's recommended option — so §6 now reads as answered, not open.

## §0 Scope — one sentence

A **new ring-3 crate `user/tabshell/`** that boots into the **Home/Launcher
tab**, lists the launchable apps, opens one on selection (**Spawn 22 → a tab is
created**), draws the **tab bar** in the D-44 zone (the shell draws only the bar
and the Home tab; an app draws everything inside its own area), closes a tab
with **Kill** (the process dies and the app returns to the list), routes
**keyboard** input to the focused tab, and **survives an app crash** (the crash
closes only that tab).

Out of scope, named so nobody adds it: `user/desktop` is not modified (it stays
the `desktoptest` fixture); `user/shell` **still exists on disk** (F0 deletes
it — `README.md:43` owns that row) and is neither imported nor revived; the
browser stays out (D-8); the manifest, `spawn_path` (58), per-app quotas and
permissions are F2 (D-40); no floating/overlapping window and no window drag
exists in any part of this feature (D-44).

## §1 What exists, and what is actually proven

**Reading the State column:** **VERIFIED** means an existing operator lane recorded
it green (source named); **RUN** marks what this packet's author executed while
writing it; **UNVERIFIED** means no lane has exercised it; **CORRECTED** means
the brief that commissioned this packet said otherwise and the live code wins.

### 1.1 The F1-0 supervisor — one landed half, one corrected fact

| Fact | Anchor | State |
|---|---|---|
| `Exit` from a **spawned** child terminates it cleanly and reschedules (real `Exit`, not the hito-1 proof path) | `kernel/src/userland/mod.rs:50-74`; `spawn.rs:186-199`; `9d203c1` | **VERIFIED** (`smoke-user` GREEN) |
| PCB slots are recycled with generation-guarded PIDs; the RR queue keeps its indices | `sched.rs:545-568`; `fce6951`, `17af43f`, `7278287` | **VERIFIED** |
| Console ownership transfers from PID0 to the booted ring-3 process | `load.rs:386-402` | **VERIFIED** |
| **A user fault returns the machine to PID0 and reboots** | `sched.rs:1124-1163` (sets `current_pid = 0`, returns `procs[0].saved_context`), `sched.rs:974-981` (the tick ignores PID0), `load.rs:436-446` (`idle_resume` prints `USER_RETURN_OK` then reboots after 5 s) | **CORRECTED — the prompt's claim that F1-0 landed crash isolation is false for faults.** The code is read, and no lane contradicts it: `smoke-user`'s `USER_FAULT_OK` is printed by `on_user_fault` itself (`sched.rs:1162`) for the **kernel's own fault-proof child** — `exit_current` spawns it with an unmapped RIP precisely to drive a real CPL3 #PF (`sched.rs:772-779`), and `finish_proofs` (`sched.rs:887-907`) retired every other proof process first, so PID0 is the only candidate. That child has no parent to resume; it is **not** the boot process. This feature must fix it (§2.2). |

That correction is the feature's first increment: the fault hook calls
`spawn::terminate(pid, 1)` **before** `on_user_fault`
(`kernel/src/userland/mod.rs:92-97`), so the tombstone is published, the
console is released and the child is already waitable with code 1 — the only
thing wrong is the resume target. The fix is a ready-process scan that
restores the next context and uses PID0's idle frame **only** when no process is
Ready — never `schedule(dead_frame)` (which would `iretq` back into the fault).

### 1.2 The live ABI this feature builds on

| Surface | Anchor | State |
|---|---|---|
| ABI `0..=41`, three representations (kernel, `userlib`, `docs/syscall-abi.md`) | `docs/syscall-abi.md:8-10`, `:81-124`; `xtask/src/abi.rs` (D-4) | **VERIFIED** |
| `spawn` 22 / `waitpid` 23 (`WNOHANG`) / `kill` 24; a fresh child publishes its VMA list | `spawn.rs:250-375`; the VMA publish is `sched.rs:312-314`, `:328-340`; ABI `:105-107`; `userlib`:678,703,716; `5127557` | **VERIFIED** (`smoke-git`) |
| `spawn` resolves exactly **one** path, `/GIT.ELF`, reloading the boot `hello` image | `spawn.rs:66`, `:265-269`; ABI `:167-169` | **VERIFIED** — this is F1's launcher limit (§6.3) |
| IPC 25/26/27 (`ipc_handle(pid)`, bounded inbox, non-blocking recv) | `ipc.rs:73`, `:99-178`; ABI `:108-110`; `userlib`:654,727,742 | **VERIFIED** (`smoke-git`) |
| `MAX_PROCS = 8` | `process.rs:39` | **VERIFIED** |
| `key_read` 30 (console-token-guarded) | `console.rs:104-115`, `:258-264`; ABI `:184-186` | **VERIFIED** (`desktoptest`) |
| Surfaces 33–36: 2 live per process, 4 global, ≤1024 pages each | `gfx_surface.rs:43`; `mmpolicy:102`; ABI `:192-199` | **VERIFIED** (`USER_SURFACE_OK`) |
| Windows 37–39: 8 slots, kernel ids 1/2 not ring-3, frame = client + 2·2 px border + 22 px title, **refused unless the whole frame sits below the console band** | `gfx_window.rs:160-241`, `:186-189`; `mmpolicy:183-186`, `:282-305`, `:326-351`; ABI `:220-230` | **VERIFIED** (`USER_WINDOW_OK`, `desktoptest`) |
| Events 40/41 exist (not used by v1: `key_read` is the keyboard path) | ABI `:231-265` | **VERIFIED** (`USER_EVENT_OK`) |
| Damage tracking (D-44 #1) | `4d99aca`, `2931227`; `compositor.rs:640`, `:751-786` | **PARTIAL — every `render()` ends in `mark_full_damage()`, so every `gfx_window_present` is a full-scene flush.** The tab shell presents only on state change; per-event full repaint is the accepted F1 cost and an F1.5 item (§6, named) |
| `user/desktop` — the 3-tab VGA embryo (chat/editor/terminal), Tab/Esc/digit switching | `user/desktop/src/main.rs:25-30`, `:59-83`, `:145-202`; `xtask/src/desktop.rs:972` | **VERIFIED** (`desktoptest` 2× GREEN) |
| `user/gpui` — `Window` (open/draw/present/poll_event/close), `Canvas`, `Element`, `Entity` | `user/gpui/src/window.rs:79-194`; `canvas.rs:65-199`; `app.rs:37-88` | **RUN on the host**: 30 tests pass unfiltered (`cargo test` in `user/gpui`); cross-builds for `x86_64-unknown-none` via `RING3_GATE_CRATES` (`xtask/src/build.rs:20-29`; the `("gpui", None)` entry is `:28` — `user/gpui` has **no** `build.rs`, it is a library crate) |
| `Application::run` is **not usable** here: it discards the event and has no app state | `user/gpui/src/app.rs:73-88` | **VERIFIED** — the shell owns its loop |
| Lane machinery: `boot_assert`/`MarkerAction::SendKey`, `HMP sendkey`, `screendump` → PPM pixel asserts | `lane_common.rs:91-93`, `:127`; `desktop.rs:327-402`, `:610-635`, `:877`; `wmtest.rs:181`, `:353` | **VERIFIED** |

### 1.3 Geometry this packet is built on (derived, and asserted by the lane)

- QEMU asks GRUB for **1024×768×32** (`fb.rs:4-7`); the MacBook's panel is
  **1280×800** (`fb.rs:14-15`).
- Console band = 25 VGA rows × 8 px × `text_scale`, `text_scale =
  min(w/640, h/400).clamp(1,2)` (`mmpolicy:347-367`, `fb.rs:344-353`; the
  80×25 text mode is `vga.rs:203-212`): **200 px** on QEMU, **400 px**
  (exactly) on the MacBook.
- A ring-3 window must satisfy `frame.y >= band` (`mmpolicy:377-386`) and fit
  the framebuffer (`mmpolicy:326-340`). There is **no framebuffer-geometry or
  band syscall**.
- Therefore the one rectangle that is valid on **both** machines is
  **x = 0, y ≥ 400, width ≤ 1024, height ≤ 768 − y** — the intersection-safe
  area. F1 uses it verbatim: bar `(0, 400, 1024×60)`, content
  `(0, 460, 1024×308)` (both outer frames; client rects are 1020×34 and
  1020×282 — the bar's client is exactly the 34 px minimum height,
  `mmpolicy:193-197`). On the MacBook the right 256 px and bottom 32 px stay
  unused.

### 1.4 Three claims no lane has ever exercised (the feature's proof value)

1. **Two ring-3 processes presenting windows at once.** Every existing proof
   (`USER_WINDOW_OK`, `desktoptest`) has exactly one user window.
2. **A ring-3 crate linked against `user-gpui` executing in the guest.** G1 is
   host-tested only (GPUI packet 31 — deleted, landed, see git log; "G1 stays
   host-only"); G2's `USER_GPUI_OK` was superseded by D-40 (`README.md:45` —
   "G2–G5 superseded by the tab-shell gates").
3. **Three or more live user processes** (shell + two tabs). The scheduler's
   RR proof runs **two** (`sched.rs:815-863` spawns `a` and `b`); its
   `SCHED_RR_OK` marker is asserted by `git.rs:27` and `lane_user.rs:74`.

## §2 The build

### 2.1 Files (one author builds all of them; D-47)

New crate `user/tabshell/`:

| File | Content |
|---|---|
| `Cargo.toml` | standalone workspace (the `user/desktop` pattern); deps `userlib`, `user-gpui` |
| `build.rs`, `start.S`, `user.ld` | copied from `user/desktop` (`build.rs` link args; the same `_start` prologue) |
| `src/lib.rs` | `#![cfg_attr(not(test), no_std)]`: the pure model — `Role`, `TabId`, `Tabs` (open/singleton/close/activate/cap), the key map, the layout constants, the IPC message codec — **and its host `#[cfg(test)]` module** |
| `src/main.rs` | argv dispatch: argc 0 → shell, `app` → demo child, `crash` → faulting child; anything else is a loud `FATAL` + `exit(1)` |
| `src/shell.rs` | boot, bar + content windows, key loop, spawn/kill/waitpid, IPC fan-out, every serial marker |
| `src/app.rs` | the child: argv role, one surface + one window, IPC loop, `shown`/`hidden` acks, key echo, the crash trigger |

Kernel delta: `kernel/src/userland/sched.rs` (fault resume, §1.1),
`kernel/src/bootinfo.rs` + `kernel/src/main.rs` (a `tabshell` boot mode, below).
No console/surface/window/ABI change.

xtask delta: `xtask/src/lane_tabshell.rs` (new, self-contained lane module — the
M3 split `5c850f4`); `xtask/src/main.rs` (+`mod`, dispatch, `USAGE`, the usage
test); `xtask/src/build.rs` (+`("tabshell", Some("user-tabshell"))` in
`RING3_GATE_CRATES` (`xtask/src/build.rs:20-29`), `build_user_tabshell`,
`iso_tabshell`, one more `iso_inner_ex` flag following `iso_desktop`
(`xtask/src/build.rs:567-568`); `xtask/src/desktop.rs`
(visibility only: `Hmp`, `capture_window` → `pub(crate)` — they are lane support,
not kernel); `xtask/Cargo.toml` (a path dep on `user-tabshell` so the lane's host
tests share the crate's constants, exactly as `gpui_font_guard` imports
`user_gpui` — `xtask/Cargo.toml:45`, `gpui_font_guard.rs:14`).

The ISO stages `user-tabshell` as the one `hello` module exactly as `iso_git`
stages `user-git` (`xtask/src/build.rs:577-585`): the shell's
`spawn(b"/GIT.ELF", …)` reloads its own image into a second address space, so
the demo/crash children are the same ELF with a different argv.

The boot mode is a `ModuleKind::TabShell` (`bootinfo.rs:190-225`) + a branch in
`main.rs` **before** the network chain (`main.rs:606`), next to `desktop`
(`:547`): `keyboard::init()` then `crate::userland::boot_proof()`; **no NIC is
required** (the tab shell makes no network call). `boot_proof` already enables
the mirror (`load.rs:336`) and transfers the console token to the child
(`:386-402`), which is exactly what the shell needs.

### 2.2 Increments (4 commits, tests in the same commit)

| # | Lands | Tests written with it |
|---|---|---|
| 1 | The fault-resume fix; `tabshell` boot mode; crate skeleton booting to `TABSHELL_LAUNCH_OK` with the bar window; lane scaffold | crate host tests: role parsing (argc/argv, unknown → loud fail); xtask tests: usage word + the lane marker vector pinned in order; the lane boots and asserts `BOOT_OK … E1000_OK`, `TABSHELL_LAUNCH_OK` |
| 2 | The tab model + Home launcher (bar chips, list, selection) drawn on two windows | host tests: open/singleton/activate/close/cap/neighbour-after-close; the key map (Left/Right/Esc/Up/Down/Enter/Delete), printable keys untouched; layout constants band-safe. Lane: `screendump` pixel asserts of bar and Home |
| 3 | Open = spawn, close = kill, the app protocol + key routing | host tests: the IPC codec (≤2 B), the tab→pid record, the close classification. Lane: Up/Down/Enter opens, Delete closes, `TABSHELL_KEY_ROUTED 78` round trip |
| 4 | Crash isolation + the full gate + `docs/wm.md`'s protocol/key-map section | the lane's crash sequence, the no-reboot negative assertion, the survived re-capture, the crash-code classification (1 ≠ close). This is the commit that must not land without the lane green |

Increment 4 carries the one docs paragraph (`docs/wm.md`): D-44 governs the
model, but the **shell↔app protocol and key map** are new contracts and must
outlive this packet (which is deleted on landing).

### 2.3 The shell↔app contract (v1, no new syscall)

- The child is the same ELF launched with argv: `b"app\0"` or `b"crash\0"`.
  It reads the block the kernel writes at the bottom of its stack
  (`spawn.rs:68-78`, `:204-237`); the constants and the read are the same
  pattern as `user/git/src/main.rs:123-125`, `:284-300`.
- The child creates one surface + one window in the content rect and sends
  `S` (`shown`) after a successful present; `h` asks it to destroy the window
  and ack `H` (`hidden`). A printable key is `k` + the byte; the demo child
  repaints and echoes `k` + the byte, the crash child faults on the byte `b`
  (deliberate null write). Messages are ≤2 bytes; a full inbox is `EPERM` and
  the event is dropped with one diagnostic, never truncated.
- **A child that cannot start never looks like a crash**: if its surface or
  window create is refused it sends `E` + the errno to the parent pid in its
  argv block (`spawn.rs:230`, the `user/git/src/main.rs:322-324` pattern) and
  `exit(0)`; the shell prints `TABSHELL_OPEN_FAILED <errno>` and creates no tab.
  The crash marker can only come from a real nonzero exit. A tab that dies later
  focuses its neighbour (or Home when it was the last one) before the marker.
- **One content window exists at any moment**: transitions are ordered
  `hide → hidden-ack → show → shown-ack` (bounded 2 s of yields; a timeout
  closes that tab with `TABSHELL_TAB_WEDGED`, never a silent overlap). The bar
  is the only permanent window. This is the D-44 "no floating windows" rule in
  its auditable form: two fixed rectangles, no drag, no z-order dependence.
- Caps are enforced in the shell **before** any spawn: **2 app tabs** (the
  shell's bar + content = 2 of the 4 global surfaces, `gfx_surface.rs:43`) and
  8 PIDs (`process.rs:39`). This guard matters even with two roles: without it
  a third child would reach `gfx_surface_create`, get `ENOMEM`, and exit
  nonzero — indistinguishable from a crash. The cap is host-tested with a
  three-role model; v1's two roles cannot reach it, and that is stated rather
  than pretended.

### 2.4 The v1 key map (keyboard-first, D-40 #5)

| Key | Shell (Home focused) | Shell (app focused) |
|---|---|---|
| Up / Down | move the launcher selection | — (app receives nothing) |
| Enter | open the selected app | — |
| Left / Right | previous / next tab | previous / next tab |
| Esc | (already Home) | focus Home |
| Delete | — | close the focused tab (`kill`) |
| printable | ignored | forwarded (`k` + byte) |

The shell is the **only** console reader (`key_read` claims the token,
`console.rs:258-264`); an app that called it would be `EPERM`. Mouse/AUX input is
not read in v1; the pointer does not move.

## §3 Acceptance gates

**G1 — the lane: `cargo xtask tabshell`.** A new operator lane
(`xtask/src/lane_tabshell.rs`), QEMU with the standard device set + `screendump`,
driven by HMP like `smoke-user`/`desktoptest` (same reaping, `qemu_invocation` +
`stop_vm` on every exit). It first runs the crate's host tests
(`cargo test --manifest-path user/tabshell/Cargo.toml --lib`) and fails closed
if they are red, then builds the ISO and:

1. asserts `BOOT_OK … E1000_OK` (the mode branch precedes the network chain) and
   `TABSHELL_LAUNCH_OK`;
2. captures the scene and asserts **Home state**: bar background, Home chip
   active, content = `HOME_BG` (screen probes derived from §1.3, e.g.
   `(82, 436)`, `(512, 600)`);
3. `sendkey ret` (the selector starts on the first row) →
   `TABSHELL_OPEN_OK app`; capture → the app's `APP_BG` at `(512, 600)`,
   the Demo chip active, Home chip inactive;
4. `sendkey x` → `TABSHELL_KEY_ROUTED 78` (the app received it and echoed);
5. `sendkey esc` (Home, selector reset to the first row) then `sendkey down` +
   `ret` → `TABSHELL_OPEN_OK crash`:
   **two live tabs**, only the crash app's `CRASH_APP_BG` shown;
6. `sendkey left` → the Demo tab is active and shown (`APP_BG`), `sendkey
   right` → the crash tab is active again: two live processes, one content
   window, focus follows the tab;
7. `sendkey b` → `TABSHELL_CRASH_TAB_CLOSED code=1` then
   `TABSHELL_SHELL_ALIVE` (the kernel's `USER_FAULT_OK` is expected here; only
   the *return to PID0* is forbidden); capture → the surviving Demo tab is
   active and shown; `sendkey delete` → `TABSHELL_CLOSE_OK`; capture → Home
   again;
8. **negative assertion**: for 3 s after `TABSHELL_SHELL_ALIVE` no
   `USER_RETURN_OK — user process exited` and no second `BOOT_OK` / `rebooting`
   line appears, and the re-captured scene is still the shell's.

**G2 — neutrality.** `cargo xtask smoke` keeps its 27 markers
(`lane_smoke.rs:13`) and `cargo xtask smoke-user` its 39
(`lane_user.rs:24-77`), unchanged in order; the boot mode activates only with
the `tabshell` module flag, and the fault-resume change alters no
reference-chain marker.

**G3 — the host gate.** `cargo xtask check` green (fmt/clippy for host + kernel,
host tests, ring-3 cross-builds including `user/tabshell`; the usage test
`xtask/src/main.rs:181-216` must list `tabshell`).

**G4 — the fail-closed matrix** (feature-level, D-47 #4 — not per-function):

| Mutation injected | Expected red |
|---|---|
| `on_user_fault` returns PID0's frame unconditionally | the lane sees `USER_RETURN_OK`/a reboot before `TABSHELL_SHELL_ALIVE` |
| The shell ignores the crash exit code and calls it a close | `TABSHELL_CRASH_TAB_CLOSED` never appears (a close prints `CLOSE_OK`) |
| Close skips `kill` | the app's window/fill survives, `waitpid` stays `EBUSY`, the lane times out on `CLOSE_OK` |
| Keys are sent to Home instead of the focused tab | `TABSHELL_KEY_ROUTED 78` never appears |
| The singleton check is removed | the host model test fails (a second open spawns), and the lane would show two tabs of one role |
| The tab cap is removed | the crate's host model test (three roles) fails; in the guest the third child reaches `gfx_surface_create`, gets `ENOMEM`, and the shell would report a crash instead of `TABSHELL_TAB_CAP` |

## §4 Fail-closed rules and STOP conditions

1. **Never resume a tombstoned PCB.** The fault path's last resort is PID0's
   idle frame (the existing 5 s reboot); it never resumes the faulting frame and
   never re-enters the faulting instruction.
2. **A tab exists only after a successful `spawn`.** A refused spawn (any
   errno) prints one diagnostic and leaves the list unchanged — no phantom tab,
   no retry loop.
3. **A close is reported only after `waitpid` reaps code 0**; a `kill` `EPERM`
   leaves the tab open. **A crash is reported only after a nonzero code**, and
   code 1 is never called a close (the fault path's code is 1 —
   `kernel/src/userland/mod.rs:92-97`).
4. **One content window at a time**, ordered by acks; a 2 s ack timeout closes
   that tab with `TABSHELL_TAB_WEDGED`. No overlapping-window design is
   acceptable (D-44); a review that finds one rejects it outright.
5. **The app never reads the console** (it would be `EPERM`); the shell prints
   every marker and every diagnosis. An app-FATAL is the app's own `exit(1)` and
   is indistinguishable from a crash by design.
6. **Every unmapped syscall refusal is loud**: `FATAL: tabshell: …` + `exit(1)`
   — never a silent retry that leaves the UI lying about a tab.
7. **A pid is never trusted across a reap.** A stale `waitpid` `EINVAL` closes
   the tab with a diagnostic; a reaped slot is never re-addressed by an old
   handle (`ipc::handle` encodes only the slot, `ipc.rs:73`).
8. **No claim of "verified"** without the cross-review and this lane green
   (D-13/D-45).

**STOP and report, do not work around:** a crash that reboots the machine (the
fault fix is absent or wrong); `gfx_window_create` returning `EINVAL` for the
§1.3 rectangle (the band math is wrong — do not shrink silently); the bar or the
app missing from a captured scene (a compositor/damage regression); any lane
step that passes while its marker is absent (a vacuous pass); `smoke` or
`smoke-user` red (the kernel delta regressed the reference chains).

## §5 Review plan

- **The anchor audit is not the design review.** MiniMax-M3.1-Flash re-verified
  every citation against the live tree (see *Packet provenance*) but did **not**
  attack the design; the D-13 review below is still required before dispatch.
- **One cross-model review of the whole feature diff** (kernel delta + crate +
  xtask), by a model that did not author it (D-13). Because the diff touches the
  scheduler's fault return and the boot path, D-43 M2's **two-layer parallel**
  review applies: layer A — memory/unsafe/scheduler invariants (tombstone
  handling, frame/console release, PID generations, no stale CR3); layer B —
  semantics/tests (does the crash test prove crash isolation, can any marker
  pass vacuously, does the lane's pixel geometry actually match the kernel's
  band math). The reviewer fixes only confirmed defects, surgically, with a
  micro-slice per fix (D-47 #5).
- **The operator lanes run once at the boundary** (D-43 M4: one lane at a time):
  `tabshell`, `smoke-user`, `smoke`, `check`; the operator decides whether the
  untouched heavy lanes need a re-run for the kernel delta.
- **Push only after verified** (D-45): lane green + cross-review landed. The
  milestone report records the author and the reviewer per commit.

## §6 Decisions — answered by the operator (D-48)

**All three questions below were answered on 2026-12-05 and are recorded in
`91-decisions-ledger.md` D-48; the ledger wins over this packet. Each answer
is the option this packet recommended, so the alternatives are kept only as the
record of what was considered — they are NOT open.**

1. **Input delivery — ANSWERED: IPC forwarding, no new syscall.** v1 keeps the
   shell as the sole console owner and forwards keys over IPC 25/26 to the
   focused app. The rejected alternative was ratifying focus/activation numbers
   **61+** now, which would have obliged `docs/syscall-abi.md` §4, `userlib`,
   and `xtask/src/abi.rs` in the same feature (D-4). *(Blocks increment 3.)*
2. **The app list — ANSWERED: the roles compiled into the staged image.** F1
   lists the roles compiled into the one staged image (`spawn` resolves only
   `/GIT.ELF`, `spawn.rs:66,265-269`). The rejected alternative was pulling
   `spawn_path` 58 + the manifest into F1 — F2's defined scope, roughly
   tripling the diff. *(Blocks increment 2, the launcher.)*
3. **Multiplicity and capacity — ANSWERED: singleton per role + 2 app tabs.** A
   second open focuses the existing tab, and the hard cap is **2 app tabs**
   (4 global surfaces, the shell holds 2). More tabs would need a
   surface-policy change (`MAX_SURFACES`/`MAX_LIVE_SURFACES`) — a kernel
   decision, not a UI one. *(Blocks increment 2, the launcher's open behavior.)*

**Named, not blocking the build:** the **window chrome and the band** — every
window carries a 22 px title + 2 px border (`mmpolicy:183-186`, `:282-305`) and
must sit below the mirrored console band (`gfx_window.rs:186-189`), so F1's bar
is a framed window at y=400, not the D-44 the lightweight WM bar; reaching it needs a
chrome-less/panel window kind and a mirror-off band rule, plus a framebuffer
geometry query (no `fb_info` exists). Recommendation: land them as F1.5 before
the visual sign-off, after this lane is green. Also named for later: mouse/AUX
focus and z-order (61+), per-app quotas/permissions (F2), thread/TLS/futex input
(D6), the effective damage tracking for user-window presents (D-44 #1), and
`clock_sleep` 44 for a non-spinning idle loop (D5a) — v1 yields.

---

## §7 Critic amendments (2026-12-05, GLM-5.3-Flash — the pre-implementation gate; verdict READY-WITH-FIXES)

The implementer applies these 8 amendments as part of the increments (the
packet's design is otherwise confirmed: every load-bearing anchor verified
byte-for-byte, no redesign):

1. **F1 (the one real hole) — gate the fault-resume scan on
   `spawn::has_parent(pid)`** (`spawn.rs:136-139`): a **shell** fault keeps
   the old PID0/reboot last-resort (which also makes gate G2 trivially
   safe); a **spawned app** fault resumes the shell. Without this gate a
   shell fault with a Ready app would resume an **orphan app** (live UI, no
   shell, no diagnostics) — the §4.1 violation.
2. **F2 — the fault-resume fix must preserve `schedule()`'s full switch
   body** (`install_context` RSP0+CR3, `fxrstor`, `clear_fs_gs`, per-target
   bookkeeping) — returning only a different frame pointer risks resuming
   the shell with the crash child's FPU state.
3. **F3 — the root `Cargo.toml` gains `exclude = ["user/tabshell"]`** (the
   standalone-workspace precedent is `user/gpui`; D-28) — without it the
   first `cargo xtask check` fails on a nested workspace root.
4. **F4 — the lane's no-reboot window extends to ≥ 6 s** (the reboot timer
   is 5 s; 3 s races it), re-capturing the frame after.
5. **F5 — serialization named**: D-40's order puts F0 (not started) before
   this feature, but both touch `build.rs` (RING3_GATE_CRATES) and
   `xtask/src/main.rs` — the implementer coordinates: **this feature goes
   first** (F0's netinstall work re-bases after); the touches are one line
   each.
6. **F6 — marker gaps closed**: `TABSHELL_KEY_ROUTED`'s hex/dec format is
   pinned in the lane source; the singleton re-open behavior gets one lane
   assertion; `TAB_WEDGED`/`OPEN_FAILED`/`TAB_CAP` are declared
   lane-unreachable in v1 and get no assertions (documented, not silent).
7. **F7 (advisory)** — increment 1's kernel skeleton carries a **self-test
   argv** so the new fault-resume branch is exercised in the commit that
   lands it (`smoke-user` continuously covers the fallback branch:
   `USER_FAULT_OK` is its final marker).
8. **F8 (cosmetic)** — the two citation paths regain their prefixes.

§6 decisions stand as answered by the operator (D-48): IPC forwarding, compiled-in roles, singleton + 2 app tabs.

---

## §8 Second critic (2026-12-05, Mistral Large — the superseded dispatch completed late; its findings fold in)

9. **F3 (kernel hazard, recorded + guarded in v1)** — `ipc::handle` (`ipc.rs:73-76`) drops the PID generation, so a stale IPC handle can alias a recycled slot; in v1 ONLY the shell's protocol discipline prevents it. Recorded as a named follow-up fix-slice (the handle must carry the generation like every other per-PID table); v1 keeps the shell as the sole IPC client pair (singleton protocol).
10. **F2 lane gaps — the implementer adds to the lane**: (a) a **zone-exclusivity pixel probe** (the shell draws only the bar; the app only its area — D-44's zone rule asserted in pixels, not just markers); (b) the **post-marker negative drain** (the packet's own `boot_assert`-style forbidden-drain; note `lane_common.rs:186-191`'s `forbidden` does not cover it by itself); (c) a **post-crash re-open step** (open a new app after the crash — exercises the lazy PCB/surface/IPC reclamation the crash just triggered); (d) `OPEN_FAILED`/`TAB_WEDGED` named host-only (matches §7 F6).
11. **F1 detail** — the fault-resume must mirror `schedule()`'s install block verbatim (`sched.rs:660-689`); `on_user_fault` installing no context only survives today because `idle_resume` halts. (Supersedes/extends §7 F2; the implementer reads the block, does not paraphrase it.)

Both critics' reports live in the scratch dir (`critic-tabshell-packet.md` = Mistral's latest — it overwrote GLM's earlier draft at the same path; GLM's 8 findings are preserved in §7 above).
