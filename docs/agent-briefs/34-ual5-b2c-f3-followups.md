# Stage B2d — close B2c's three F3 findings (the panel handoff, the scale drift, the refusal spam)

**Status:** ready to launch. **Small, self-contained, and non-overlapping**
with everything in flight.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

**Goal:** close the three **F3** findings left open by B2c's cross-review
(GLM-5.3-Flash, `PASS` — no F1, no F2, three F3). Each is small on its own;
together they are the difference between a partition that *cannot* silently
break and one that can.

**Why they still matter.** B2c's **F2** (the spatial partition) is closed and
the slice is **verified**. These three are **F3** — observations, not
correctness defects — but two of them are exactly the class of latent drift
this repository treats as a real defect, and the third is a CPL3 log-spam
vector.

---

## 0. The context, in one paragraph

B2c (`80c5fde`) split the framebuffer **spatially**: the mirrored text console
owns the top half-open band `0..console_rows * 8 * scale` pixel rows and the
compositor owns every row below it. `vga::clear_screen` now clears only the
band; `compositor::flush_full` starts at the band; `gfx_window_create`
**refuses** a frame that intersects the band with `EINVAL` and the non-marker
line `gfx: window intersects the console band`. The band arithmetic lives in
`mmpolicy` (`text_scale`, `console_band_rows`, `client_frame_avoids_console_band`)
so it is host-testable; `None` ⇒ **false** (fail closed). The `wm` lane
disables the mirror, so its band is `None` and `flush_full` still starts at
row 0 — the nine `wmtest` PPM frames stay **byte-identical**.

**The three F3s are in the reviewer's report**, at
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-b2c.md`
lines 233–302. Read those three sections before you edit. The prescriptions
below are the reviewer's; the implementation is yours.

---

## 1. F3-1 — the `wm` mode's panel handoff leaves stale pixels below the band

**Where:** `kernel/src/gfx/wm.rs` — the exit of `boot_proof` (`:241`), after
the `run_event_loop` match, on **both** the `Ok` and the `Err` path.

**The mechanism.** `fb::clear`'s sole caller is `fb::init`. In the `wm` mode
the sequence is: the WM proof paints the whole panel → the proof returns →
`shell::run_bare` → `enable_mirror()` repaints **only the band** → the
`tui`/`edit` builtins call `clear_screen` → `clear_band`, which now
deliberately stops at row 400. Before B2c, the same `clear_screen` called
`fb::clear(0x000000)` and cleaned the lower half too. After B2c, **the WM's
final frame persists below the band indefinitely.** No lane asserts pixels
after the WM exits, so it is invisible to the test suite — and it is exactly
what the old incidental whole-panel clear used to paper over.

**The fix.** In `wm::boot_proof`, on both the `Ok` and `Err` paths after the
event loop returns and before returning to `kernel_main`, call
`crate::fb::clear(0x000000)`. At that moment the mirror is still **off** and
the compositor has surrendered the panel, so a whole-panel clear is exactly
the handoff the design wants; `enable_mirror`'s band repaint then shows a
clean console over a black panel, restoring the pre-B2c end state.

**Constraints.**

- **Do not** touch `vga::clear_screen` or `fb::clear_band`. The partition is
  verified; narrowing the clear was the point.
- The clear must happen on **both** paths. A reviewer will check the `Err`
  arm specifically — the reviewer's own prescription says "both".
- The `wm` lane's **nine** PPM frames must stay **byte-identical**. They are
  captured **before** the exit, so a clear at the exit cannot move them —
  **prove** that (the frames are the lane's evidence; see §4).
- The clear is a hardware write. Confirm `fb::clear` is safe to call at that
  point (the framebuffer is initialised, the mirror is off, the compositor has
  surrendered the panel). If you find a reason it is **not** safe there,
  **stop and report** rather than guessing.

## 2. F3-2 — the glyph-scale rule is duplicated between `fb` and `mmpolicy`

**Where:** `kernel/src/fb.rs:268` —
`let scale = (width / 640).min(height / 400).clamp(1, 2);` (the `Fb.scale`
that drives `fb::cell`'s footprint) vs `mmpolicy/src/lib.rs`'s `text_scale`,
which `fb::console_band_rows` (`:342`) **recomputes** from `(width, height)`.

**The hazard.** Today the two formulas are character-identical and the
`mmpolicy` tests pin the formula. But **nothing ties the kernel's live
`f.scale` to `mmpolicy`'s recomputation.** If the mirror's scale rule ever
changes (say a scale-3 mode for a taller panel), `fb.rs` changes,
`mmpolicy` silently keeps the old rule, the band no longer matches `cell`'s
footprint — and then either console glyphs bleed over a window or a
band-sized strip is denied to windows — **with no failing test anywhere**,
because the kernel is never host-tested. This is the *same* class of bug the
B2c review found in B2's dead kernel unit tests.

**The fix.** Make the kernel glue **self-checking**: inside
`fb::console_band_rows`, compare `mmpolicy::text_scale(f.width, f.height)`
with the `f.scale` that actually drives `cell`, and **fail closed** on
mismatch — return `None`, which the policy already treats as "no band
available" ⇒ **every** client frame is refused. Add a **one-time** boot
diagnostic (one line, once — see §3's pattern) so the refusal is loud and not
silent.

**Constraints.**

- The arithmetic stays in `mmpolicy` (host-testable). **Do not** move the
  formula into the kernel and **do not** duplicate it a third time.
- The check must **not** change the `wm` lane's behaviour: that lane has the
  mirror **off**, so its band is `None` for a different reason. If your check
  runs before the mirror-off early return, say so and make sure the `wm`
  lane's `flush_full` still starts at row 0 — the nine PPM frames depend on
  it.
- **Do not** edit `mmpolicy/src/lib.rs` — D1 owns that file right now and is
  editing it. The check belongs in `kernel/src/fb.rs` and must **call** the
  existing `mmpolicy::text_scale`. If you find that `mmpolicy::text_scale` is
  not public, **stop and report** (a one-line `pub` change in `mmpolicy` is
  D1's to make, not yours).
- A **host test** must pin the equivalence the kernel now relies on. If the
  equivalence is a pure function of `(width, height)`, it belongs in
  `mmpolicy`'s tests — but `mmpolicy/tests/` is **D1's** too. So: the host
  test you may add lives in **`mmpolicy/tests/` ONLY IF D1 has landed**;
  otherwise **stop and report** and let the operator schedule it. Do **not**
  create a second test file in `mmpolicy/tests/` while D1 is working there —
  you would collide with `mmpolicy/tests/std_caps.rs`.

## 3. F3-3 — the band refusal prints one unbounded serial line per attempt

**Where:** `kernel/src/userland/gfx_window.rs:187` —
`serial_println!("gfx: window intersects the console band");`

**The hazard.** Every other `EINVAL` refusal in `sys_create` is **silent**.
This one prints. A ring-3 process looping `gfx_window_create` with an in-band
frame produces **unbounded** serial output — and mirrored band pixels — per
attempt. That is a log-spam vector reachable from CPL3 with no rate limit.

**The fix.** Gate the diagnostic behind a `static PRINTED: AtomicBool`
compare-exchange so it fires **once per boot**. The `smoke-user` lane needs
the line **exactly once**, immediately before `USER_WINDOW_OK` — the first
print satisfies that, and the second attempt (the lane's deliberate band
refusal) is then silent.

**Constraints.**

- The **first** print must still happen, and the lane's assertion on the
  line's **position** must not move.
- The atomic must be a **compare-exchange** (`swap`/`compare_exchange`), not
  a plain `load`/`store` — a plain load/store races and can print twice.
- `AtomicBool` needs no `Ordering` stronger than `Relaxed` here (the
  diagnostic is a one-way latch, not a synchronisation point), but say which
  ordering you used and why.

---

## 4. The acceptance gate

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo xtask check` | **0** |
| 2 | `cargo test -p mmpolicy` | **0** (report the count) |
| 3 | `cargo test -p xtask` | **0** (report the count) |
| 4 | `cargo fmt --all -- --check` | **0** |
| 5 | `git diff --check` | **0** |
| 6 | `cargo clippy --workspace --all-targets -- -D warnings` | **101, pre-existing** (`user/hello`) — do not fix it |
| 7 | the **nine** `wmtest` PPM frames | **byte-identical** to the committed baseline (SHA-256) |
| 8 | the `smoke-user` chain | **36** markers, unchanged; `gfx: window intersects the console band` appears **exactly once**, immediately before `USER_WINDOW_OK` |
| 9 | the plain `smoke` chain | **27** markers, unchanged; **zero** `gfx: ring-3 compositor` lines |
| 10 | the F3-2 **drift** mutation | in a **scratch copy**, change the kernel's scale formula so it no longer matches `mmpolicy`, and show the band becomes `None` (⇒ every frame refused) **loudly**, not silently |

**Do NOT run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — the operator owns those exclusively. The operator
will run the full matrix after you land. Gates 7–9 above are therefore
**measurements you make from the code and the committed baseline**, stated as
such in your report, and the operator's lanes confirm them.

**Note on the live tree.** Other agents are editing `mmpolicy/**`,
`kernel/src/userland/mm.rs`, `user/stdhello/**`, `user/desktop/**`,
`xtask/src/desktop.rs` and `xtask/src/wmtest.rs` right now. **Never run a
writing `cargo fmt` in the live tree** — use `rustfmt --edition 2024 <file>`
on your own files only. If a workspace-wide gate fails because of another
agent's in-flight file, say so plainly and re-run it in a scratch copy.

## 5. The fail-closed matrix

- The F3-2 mismatch ⇒ `console_band_rows` returns `None` ⇒ **every** client
  frame is refused with `EINVAL`. It must **not** fall back to the stale
  value, and it must **not** panic.
- The F3-2 diagnostic ⇒ **one** line, once. A second mismatch must not print
  again.
- The F3-3 diagnostic ⇒ **one** line per boot, from CPL3, under the
  compare-exchange.
- The F3-1 clear ⇒ on **both** the `Ok` and `Err` paths of `wm::boot_proof`.
  A missing `Err`-arm clear is an **F2**.

## 6. Files you may touch, and no others

- `kernel/src/gfx/wm.rs`
- `kernel/src/fb.rs`
- `kernel/src/userland/gfx_window.rs`
- `mmpolicy/tests/` — **only** if D1 has landed and you have confirmed with
  the operator that the file is free. Otherwise **stop and report** for F3-2's
  host test.

**Not** `mmpolicy/src/lib.rs` (D1's), **not** `kernel/src/userland/mm.rs`
(D1's), **not** `kernel/src/gfx/compositor.rs`, **not** `kernel/src/vga.rs`,
**not** `user/**`, **not** `xtask/**`, **not** `docs/**`. If something outside
this list must change, **stop and report it** rather than editing it.

## 7. The reviewer's attack list

1. Is the F3-1 clear on **both** paths? Is it before the compositor's panel
   is surrendered, or after? Is it safe at that point?
2. Does the F3-2 check actually run on the mirror-**on** path, and does it
   leave the mirror-**off** (`wm`) path untouched?
3. Is the F3-2 mismatch **fail-closed** — `None`, not the stale value, not a
   panic?
4. Is the F3-3 latch a **compare-exchange**, and can it print twice under
   any interleaving? The `int 0x80` path runs with IF=0, so there is no
   preemption inside the handler — does that change the answer?
5. Did any of the three change a **lane's** marker expectations, or move the
   nine PPM frames?
6. Did the change touch anything outside the four authorised files?

## 8. The commit

One conventional commit, e.g.
`fix(gfx): close B2c's panel-handoff, scale-drift and refusal-spam F3s`.
The body must record: each F3 and what it now does; the **fail-closed**
argument for F3-2; the **once-per-boot** argument for F3-3; the evidence that
the nine PPM frames and both marker chains are unchanged; the drift-mutation
proof; every gate's exit code; and the cross-model review status (**pending**
— the slice is not verified until a model that did not author it reviews it).
Git identity `Luis Zambrano <luiszamb@gmail.com>`, GPG key `CB1299043CCBC609`
(`commit.gpgsign=true` is configured — verify with `git log -1
--show-signature`). **Do not push.**

## 9. Report

Return concisely: the commit SHA; what each of the three F3s now does; the
fail-closed and once-per-boot arguments; the nine-PPM and marker-chain
evidence; the drift-mutation's exact output; every gate's exit code; whether
you changed anything outside the authorised files (you should not have); and
anything you could not verify.
