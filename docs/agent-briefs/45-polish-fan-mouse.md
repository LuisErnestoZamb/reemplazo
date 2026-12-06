# 45 — F1.5 polish: the fan and the mouse (the first hardware-measured findings)

**Status:** ready for dispatch. **Source decisions:** D-49 (the first real-hardware
boot: the fan after minutes; the inert pointer), D-38 (HLT idle policy),
D-44 (the the lightweight WM quality bar), D-40/D-47 (feature-complete slice: one author,
every file, one review, lanes at the boundary).

**Packet provenance.** Authored 2026-12-05 by **DeepSeek V4.1 Flash 1017**
(`opencode-go/deepseek-v4.1-flash`, D-39). The code it describes is authored by
the D-30 author (GLM-5.3-Flash or the recorded chain) and reviewed by a
different family (D-13). This is not a decision record: the ledger wins.

**Anchor note.** Every `file:line` below was re-read at `638fd5f`. Three of the
dispatch brief's assumptions did not survive; they are marked **CORRECTED** in
§1 and §3. **No Docker/QEMU lane was run by this author**, so every lane claim
is a plan, not a result.

## §0 Scope — two measured fixes, nothing else

**(a) Idle must HLT.** On the target the fan spins up after minutes. The
verified cause is **not** "no HLT exists": `sys_yield` already parks a *lone*
poller (`kernel/src/userland/syscall.rs:242-255`). It is that a yield with a
runnable **peer** never parks, and the measured boot (and the `tabshell` lane)
opens the Demo tab — two polling processes ping-pong at full speed for as long
as the tab is open. The fix: the shell's idle wait becomes the parking UAL-6
event wait, and `sys_yield` coalesces repeated same-tick yields into one
`sti → hlt → cli` park so no number of pollers can spin.

**(b) The mouse must move.** `tabshell` initialises the keyboard only
(`kernel/src/main.rs:586`); the AUX init lives in the `wm` branch
(`kernel/src/main.rs:495`). The fix initialises AUX in the tab-shell branch,
applies motion to the installed compositor, and delivers keys/buttons through
the existing UAL-6 records. **The target's built-in trackpad is USB HID**
(`docs/wm.md:161-163`; `kernel/src/usb.rs:942-944` says "detection only — no
pointer driver"), so AUX init is necessary but may be insufficient on the
MacBook; the hardware re-boot in §3 is the arbiter and §6-3 names the follow-up.

**Out of scope:** damage tracking (every `render()` still marks full damage —
`44-tabshell-fase1.md:96`), geometry queries, tab-bar visuals, click-to-focus,
and any new syscall number (the live ABI stays `0..=41`).

## §1 What exists (verified at `638fd5f`)

| Concern | Anchor | State |
|---|---|---|
| 100 Hz PIT, IRQ0 only | `kernel/src/pit.rs:15-16`; `kernel/src/idt.rs:397-400` | the tick is accounted **before** `on_tick`, so a park is woken every tick |
| `int 0x80` gate | `kernel/src/idt.rs:23-27` | interrupt gate (`0xEE`), IF=0 on entry; `idle_syscall` restores it |
| park primitives | `kernel/src/power.rs:42-56` (`hlt` iff IF=1), `:68-75` (`sti;hlt;cli`) | already correct; the ring-3 path is IF=0, so only `idle_syscall` is usable |
| lone-poller park | `kernel/src/userland/syscall.rs:242-255` | **exists**; fires only when `next == frame` |
| scheduler idle arm | `kernel/src/userland/sched.rs:691-698` | returns the same frame; it holds `IrqGuard` (IF=0) — **must not** HLT there |
| scheduler IRQ guard | `kernel/src/userland/sched.rs:196-224` | `pushfq;pop;cli`, restores IF only if it was set |
| PID0 exemption | `kernel/src/userland/sched.rs:995` | `pid == 0` returns the frame untouched |
| PID0 exit path | `kernel/src/userland/load.rs:436-446` | **CORRECTED:** `idle_resume` is a 5 s wait then reboot, **not** the spin |
| tab-shell loop | `user/tabshell/src/shell.rs:678-690` | `key_read()` + `yield_now()` — never parks on input |
| app loop | `user/tabshell/src/app.rs:154-196` | `ipc_recv()` + `yield_now()` |
| tab-shell branch | `kernel/src/main.rs:579-592` | `keyboard::init()` only; **no `mouse::init()`** |
| `wm` branch | `kernel/src/main.rs:488-496` | `keyboard::init(); mouse::init();` at `:495` |
| AUX bring-up | `kernel/src/mouse.rs:216-228` | soft failure ("keyboard path unchanged"); decoder tests `:346-407` |
| AUX behaviour doc | `docs/wm.md:146-163` | `0xA8`, config RMW, `0xF6`, `0xF4`, IRQ12 masked |
| event service pump | `kernel/src/userland/gfx_event.rs:150-162` | polls mouse then keyboard, queues 16-byte records |
| parking event wait | `kernel/src/userland/gfx_event.rs:243-264` | `gfx_wait_event` (41) loops on `idle_syscall` |
| ABI 40/41 | `docs/syscall-abi.md:123-124`; `userlib/src/lib.rs:555-608` | record decode + both calls exist |
| **shell reads 40/41?** | **no** — `user/tabshell/src/lib.rs` and `src/*.rs` contain no `gfx_event` call | **CORRECTED:** it reads keys via `NR_KEY_READ` (`kernel/src/userland/console.rs:258-279`), not the event service |
| compositor cursor | `kernel/src/gfx/compositor.rs:515-517`, `:553-613` | cursor state + `handle_mouse`; `handle_event` `:615-620` |
| cursor consumer | `kernel/src/gfx/wm.rs:308` | only the kernel `wm` loop calls it; ring-3 never does |
| ring-3 present | `kernel/src/userland/gfx_window.rs:225-239` | `compositor.present()` — the flush that would move the drawn cursor |
| the lane opens two tabs | `xtask/src/lane_tabshell.rs:380-450` | Demo + crash tab both live → the two-poller case is already in the lane |
| mouse injection precedent | `xtask/src/wmtest.rs:543-570` | HMP `mouse_move` / `mouse_button` exists |
| idle-measurement script | referenced at `90-verification-matrix.md:72-75`, `roadmap.md:459-464` | **CORRECTED:** `target/measure-idle-cpu.sh` **does not exist** at `638fd5f` (`ls` fails); §3 replaces it |

## §2 The build — four increments, tests in the same commits

**Increment 1 — the kernel backstop.** Put the decision in `mmpolicy`
(`#![forbid(unsafe_code)]`, host-tested per D-12):

```rust
pub fn should_park_yield(last_tick: u64, now_tick: u64) -> bool {
    now_tick != 0 && last_tick == now_tick
}
```

Tests (`mmpolicy/tests/policy.rs`): `(0,0)` false (PIT not armed — never park on
a frozen clock); `(5,5)` true; `(4,5)` false; `(5,4)` false (a backwards tick
must never park). In `sys_yield`, record the per-PCB `last_yield_tick` and call
`idle_syscall()` when the policy says park, **after** `schedule()` has returned
(no borrow, no `IrqGuard` live). Do **not** move the HLT into `schedule()`.

**Increment 2 — the shell parks.** `user/tabshell/src/shell.rs`'s loop becomes
one `gfx_wait_event(&mut record, 10)` per iteration (tick-quantised, so the
100 Hz ceiling is unchanged), decoding with `userlib::EventRecord`: a key uses
`record.a` (the same `encode_key` vocabulary `key_read` returns) and goes to
`on_key`; a mouse record presents once. Keep a `key_read()` poll after the wait
so serial input still reaches the tab shell. Host tests: `EventRecord`
accept/refuse vectors (already in `userlib`), plus a crate-model test that a
key record and a mouse record route to the right handler.

**Increment 3 — AUX + pointer.** Add `mouse::init()` to the tab-shell branch
**before** `userland::boot_proof()` (soft failure: one serial line
`mouse: unavailable (…); keyboard path unchanged`, never a halt). Add
`Compositor::pointer_move(dx, dy)` (cursor clamp + `dirty`, no focus/raise/drag)
and call it from `gfx_event::pump` for each `Event::Mouse` when
`gfx::with_compositor` is installed; button bits still travel in the record.
Emit `TABSHELL_MOUSE_OK <n>` once (first motion) and
`TABSHELL_MOUSE_UNAVAILABLE` once (no AUX). Tests: the existing decoder suite
stays green; `xtask/src/f15_pins.rs` (increment 4) pins the call sites.

**Increment 4 — lane + pins.** In `xtask/src/lane_tabshell.rs`, after the Home
scene: send `hmp.command("mouse_move 40 20")` directly — the HMP form is proved
at `xtask/src/wmtest.rs:543-570` but its `Harness::move_by` helper is private to
that module, so either expose it or send the two `Hmp` commands — then assert
`TABSHELL_MOUSE_OK` and that the 12×18 rectangle at the expected new cursor
position (screen centre + delta, `compositor.rs:313-314`) differs from the
pre-move dump while nothing outside the old∪new cursor rectangles does. Add an idle sample:
after `TABSHELL_SHELL_ALIVE`, sample the QEMU process CPU for 10 s
(`docker exec <container> ps -o %cpu= -p 1`, median) and print
`TABSHELL_IDLE_CPU_PM <permille>`; assert `≤ 100` (one tenth of a core) — a
conservative bound; pre-fix is expected near 1000 with two tabs open. Add
`xtask/src/f15_pins.rs` source projections (the `ual6_pins` pattern): the
tab-shell branch calls `mouse::init()` before `boot_proof()`; the shell loop
contains `gfx_wait_event` and no idle `yield_now`; `sys_yield` contains
`idle_syscall`; the vector-32 arm calls `pit::tick()` before `pit::on_tick`.
Register the module with one line in `xtask/src/main.rs` (D-28: sequence it).

## §3 Acceptance gates

**The real gate (operator, D-49 re-measurement).** Re-boot the same four staged
artifacts on the MacBook2,1 and report: (1) with the Demo tab open and no
input, the fan **quiets** after the idle window; (2) the pointer **moves**.
This is the only gate that can accept the feature; QEMU proves the mechanism.

**QEMU/host gates:**
- `cargo xtask tabshell` — green, plus the mouse scene and idle sample above.
- `cargo xtask smoke` 27 markers, `smoke-user` 36, `desktoptest`, `wmtest`
  (nine PPM frames byte-identical — the kernel `wm` path is untouched).
- HLT must not break PIT scheduling: IRQ0 is unmasked and the tick is
  accounted before `on_tick` (`idt.rs:397-400`), so every park ends at the next
  tick; the lane's existing timer-bounded steps are the runtime proof.
- Host: `cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask`,
  `cargo fmt --all -- --check`, `git diff --check` — all exit 0.
- **Idle number:** the script the matrix and roadmap cite is absent, so the
  gate is the lane's printed permille (record the pre-fix run on `638fd5f`
  first) **and** the native re-boot. A post-fix QEMU sample that does not drop
  by ≥ 50 % is a STOP (the damage tracker is the named next suspect).
  **Measured (operator, 2026-12-05, `tabshell` lane): `TABSHELL_IDLE_CPU_PM 73` — the QEMU-container figure (`docker stats` on the VM), an upper bound on the guest (no QEMU-baseline subtraction) and not a D-44 number; the native MacBook re-boot is deferred to the operator and stays the acceptance measurement.**

## §4 Fail-closed rules and STOP

1. **Never `hlt` with IF=0.** Only `power::idle()` (IF=1) and
   `power::idle_syscall()` (`sti;hlt;cli`) may park. A park inside
   `schedule()`'s `IrqGuard` would log off the machine.
2. **Never park on a stale clock.** `should_park_yield` returns false for
   tick 0 and for a backwards tick; the PIT is the only wakeup source.
3. **No borrow across the park.** The park is after `schedule()` returns, with
   no `IrqGuard` and no `sched_mut()` borrow live (the `syscall.rs:248-252`
   contract, reused).
4. **The AUX failure is soft.** No AUX → one diagnostic, keyboard-only boot,
   no `FATAL`, no halt (`mouse.rs:216-228` already does this; keep it).
5. **One input consumer.** If a key appears twice in the Demo echo (the event
   service and `key_read` both drained it), STOP: only the console owner may
   consume; record which source won.
6. **Never weaken a gate:** marker names/orders, the 5 s reboot watchdog, the
   `reemplazo-target-v1` refusal, the 27/36-marker vectors stay byte-identical.
7. **STOP** if a lane step times out by a tick-sized margin (the park masked a
   wakeup) or if the pinned mouse pixel assertion is flaky. Report; do not
   widen a timeout or relax the assertion.
8. **Do not touch** the uncommitted D-49 ledger entry, and never the D-35
   secrets (the ledger is the operator's file).

## §5 Review plan

**One cross-model review of the whole feature diff** (D-13/D-47): author is
DeepSeek V4.1 Flash 1017, so the reviewer is the D-43 pool's eligible first-line
model (Kimi K3.1 Pro, else MiniMax-M3.1-Flash, else GLM-as-reviewer — never
DeepSeek). Because the diff touches `unsafe` (`sys_yield`'s asm call site) and
the boot branch, it gets the **two-layer parallel review** (memory/unsafe/ABI
+ semantics/tests). The **operator's hardware re-boot is the acceptance
measurement** (§3); a slice without it is "QEMU-green", not "verified".

## §6 Decisions for the operator (only what blocks)

1. **HLT scope.** The brief scopes HLT to PID0, but the measured boot has the
   Demo tab open, so PID0 is not the spinning context — the shell and the app
   are. **Recommended:** widen D-38 to the ring-3 poll loops (increments 1–2).
   Without it the fan does not go away; with it, the cost is ≤ one tick (10 ms)
   of added handoff latency per process per tick.
2. **Mouse semantics.** **Recommended:** motion + button bits in F1.5, with
   click-to-focus deferred; focus activation needs the >60 ABI block that
   D-40 §6 requires the operator to ratify first. Confirm motion-only is
   acceptable for the visual sign-off.
3. **If AUX is absent on the target** (the built-in trackpad is USB HID), do we
   schedule the USB HID pointer increment (F1.5b) now, or leave the pointer
   inert until UAL-9? **Recommended:** schedule F1.5b — otherwise D-49's
   second finding stays open after this packet lands.

---

## §7 Operator decisions (2026-12-05, D-38 confirm-first — ANSWERED)

1. **HLT scope: WIDENED to ring-3** — the parking policy applies to the
   ring-3 poll loops (the shell and app loops), not PID0 alone: the measured
   defect (two pollers ping-pong with the Demo tab open) only closes if the
   yields with runnable peers coalesce. The D-38 semantics extend verbatim:
   park only when no task is runnable OR the loop has no work; never with
   IF=0; every wakeup path audited.
2. **Mouse: the USB HID pointer driver (F1.5b)** — the built-in trackpad is
   USB HID (`usb.rs:942-944`), so the AUX/i8042 init alone cannot move it.
   The increment ships the USB HID boot-protocol pointer driver (the
   interrupt-endpoint poll over the existing `usb.rs` detection), feeding
   `Compositor::pointer_move`/buttons into the event service. Motion +
   buttons only (click-to-focus stays deferred — it needs the >60 ABI
   block). The AUX/i8042 init still lands (external PS/2 mice benefit) but
   is NOT the primary path.
3. **Scope note**: the packet's §2 four increments stand, with increment 2's
   mouse part re-pointed to the USB HID driver and increment 3's AUX init
   kept as the secondary path.
