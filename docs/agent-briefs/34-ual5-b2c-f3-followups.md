# Stage B2d — close B2c's three F3 findings (panel handoff, scale drift, refusal spam)

**Status:** **fourth pass, 2026-12-08 — rewritten per D-29 and the cross-review, with every anchor
re-derived against the live tree.** HEAD is `fc95604` (`feat(userland): add clock syscalls 42 through
44`) — one commit past the `2b392b6` the dispatch named; `fc95604` is code-only and touches none of
this slice's three files (verified: `git show --stat fc95604`). **D-29 is law** and this packet
implements exactly it: the handoff clear is **below the band only**, the glyph scale is a **thin call**
into `mmpolicy`.

**Review history.** Original packet by Kimi K3.1 Pro (against `c3b6225`); first cross-review by
MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 4 F2 / 7 F3** at `3771920`
(`<scratch>/review-brief-34.md`, the report this rewrite folds); rewrite by GLM-5.3-Flash; re-reviews
r2 (Kimi, `0/3/4`) and r3 (MiniMax, `0/1/5`). **All 4 F2 + 7 F3 are folded — see §7's map.** This
final pass: `opencode-go/deepseek-v4.1-flash` (DeepSeek V4.1 Flash 1017, D-39). **No provider failure
occurred in this pass.**

**Routing (D-30/D-31).** Code: **GLM-5.3-Flash**. Review by a non-author (D-13): **Kimi K3.1 Pro**
of record, fallback **MiniMax-M3.1-Flash → Laguna**. The operator's Docker/QEMU lanes are
operator-exclusive.

---

## 0. What this is — and the hard stops

Closure of B2c's three open **F3** findings:

- **F3-1** — the `wm` exit leaves the WM's final frame visible **below** the console band: the
  operator's baseline (`…/lane-b2f2-target/wmtest/09-returned-shell.ppm`) has **512 000 / 512 000**
  non-black pixels in rows 400–799. Visible in the evidence, not inferred.
- **F3-2** — the glyph-scale rule is **duplicated** between `kernel/src/fb.rs` and `mmpolicy`, and the
  drift is invisible to every host gate.
- **F3-3** — the band refusal prints one unbounded serial line per attempt, drivable from CPL3 in a
  loop.

**Hard stops — do not improvise around these:**

1. **No `mmpolicy` change** (`text_scale` is already `pub`); **no new host test** (the formula is
   already pinned). Adding either means you misread §2.2, not that the rule needs moving.
2. **The handoff clear is below the band only**, never the whole panel (D-29). A whole-panel clear
   silently satisfies `wmtest`'s assertion 8 without proving the mirror took the band over (§2.1).
3. **Only three files:** `kernel/src/fb.rs`, `kernel/src/gfx/wm.rs`,
   `kernel/src/userland/gfx_window.rs`. Not `vga.rs`, not `gfx/compositor.rs`, not `mmpolicy/**`, not
   `xtask/**`, not `docs/**`, not the root `Cargo.toml`. Anything else necessary → **stop and report**
   (§4).
4. **No Docker/QEMU lane** is run by the author; the operator owns every lane (§3.3).

## 1. Verified anchors — re-derived at `fc95604`, and what changed

Each row states **re-verified** (I read it at `fc95604`) vs **inherited** (from the review/operator and
not re-derivable here).

| Anchor | Current location / fact | Status vs the reviewed packet |
|---|---|---|
| `mmpolicy::text_scale(w,h)` | `mmpolicy/src/lib.rs:362-370`, `pub` | **re-verified** (was `:347-351` — line drift) |
| `mmpolicy::console_band_rows(w,h,rows)` / `client_frame_avoids_console_band` | `:373-390` / `:392` | **re-verified** (were `:358/:377`) |
| the duplicated scale formula | `kernel/src/fb.rs:270` — `let scale = (width / 640).min(height / 400).clamp(1, 2);`; **the only copy** (`git grep "/ 640" -- kernel/src` → this one line; `clamp(1, 2)` idem) | **re-verified; STALE line** — was `:268` (+2 drift) |
| `fb::clear` (whole panel) | `fb.rs:365-369`; only caller `fb::init` `:289` | **re-verified** (was `:355-359`) |
| `fb::clear_band` (band only) | `fb.rs:373-381`; only caller `vga::clear_screen` (`vga.rs:435`) | **re-verified** (was `:363-370`) |
| `fb::console_band_rows` (mirror-gated) | `fb.rs:352-363`; `if !mirroring() { return None }` `:353`; doc now describes mirror-off as **intentional whole-panel mode** (packet 52 B1) | **re-verified AND reframed** — was called a "hazard"; now a deliberate mode |
| `fb::mirroring` | `fb.rs:179` | **re-verified** |
| `fb::cell` uses `f.scale` | `fb.rs:385`, scale applied `:396` | **re-verified** (was `:386`) |
| `MAX_PIXELS` | `fb.rs:26` = `4 * 1024 * 1024` **pixels** | **re-verified** |
| `wm::boot_proof` | `gfx/wm.rs:241`; `disable_mirror` `:244`; `with_compositor` `:247`; `SceneMismatch` `:251-253`; `ReadbackMismatch` `:255-257`; `run_event_loop` is the closure **tail** `:269`; `.ok_or(BackBufferUnavailable)?` `:271`; `present` at `:182`, `:254`, `:325` | **re-verified** |
| `compositor::present` / `flush_full` | `present` `gfx/compositor.rs:596` (= `render()` + `flush()`); `flush_full` `:1265`; `let first_row = fb::console_band_rows().unwrap_or(0)` `:1271`; **`let start_row = if mirroring() { first_row } else { 0 }`** `:1272` | **re-verified AND reframed** — was `:494-497`/`:867`; the mirror-off `None` is now an explicit `else { 0 }` (whole-panel), not a fail-open |
| back-buffer bounds | `gfx/mod.rs:17` `BACK_BUFFER_HEIGHT = 800`; `:61-62` refuse wider/taller; `compositor.rs:23` `BACK_BUFFER_WIDTH = 1280` | **re-verified** |
| `vga::dims()` | `vga.rs:272` → `Option<(usize, usize)>` (`(cols, rows)`) | **re-verified** (was `:260-268`) |
| `gfx_window` band gate | `userland/gfx_window.rs:201-206` — now `if crate::fb::mirroring() && !client_frame_avoids_console_band(&geometry, crate::fb::console_band_rows())`; print `:198` | **re-verified AND changed** — two-mode (packet 52 B1), was unconditional `:186-189` |
| `wmtest` frame 09 + assertion 8 | `xtask/src/wmtest.rs:739` `capture("09-returned-shell")`; assertion `:742` `pixel(0,0) != DESKTOP_RUN && pixel(72,72) != TITLE_ACTIVE`; `DESKTOP_RUN :30`, `TITLE_ACTIVE :32`; `wait_escape :733` | **re-verified** (assertion was `:741-743`) |
| `smoke-user` marker vector | `xtask/src/lane_user.rs:24` `SMOKE_USER_MARKERS: [&str; 39]` = **39 entries / 37 `_OK`** (two non-`_OK`: `"gfx: ring-3 compositor installed"`, `"USER_EVENT_WAITING"`) | **re-verified; STALE location** — was `main.rs:905-958`, now `lane_user.rs` |
| ring-3 band-refusal proof | **NOT IN THIS TREE** — `user/` was removed by `6e9529e` (*move ring-3 tenants to the sibling userland repo via vendor sync*, D-56); the old `user/net/src/window.rs:121-124` / `BAND_Y = 8` anchors are **gone** | **cannot re-verify here** — inherited only, flagged §2.3 |
| whole-panel mode (`2b392b6`) | `main.rs:645-647` desktop: `fb::disable_mirror(); … boot_proof(false)`; `shell.rs:183` `enable_mirror()`; `:185` `SHELL_OK` | **re-verified** — new since the review |

**Two reframings the reviewer must accept or reject:** (a) mirror-off is *now* an intentional
whole-panel mode (`fb.rs:352` doc, `compositor.rs:1272` explicit `else { 0 }`), so the compositor's
`None → row 0` is no longer a fail-open for the mirror-off case — the only live `None`-with-mirroring
arm is overflow/no-console (§2.1 constraints); (b) the ring-3 refusal evidence is no longer in-tree,
so §2.3's "the deliberate refusal is the first print" is inherited, not re-derived (D-56).

## 2. The design (D-29)

### 2.1 F3-1 — clear **below the band only**, at the WM exit, on every path that could have flushed

**D-29 settles the scope: below the band, never the whole panel.** Three grounds the lane can exhibit:
**(1) mandate** — the helper owns the rows the console does *not*; **(2) write bound** — ≈3.9 MiB
instead of 4 MiB; **(3) no transient black band** — a whole-panel clear erases the band until the next
repaint (`fb.rs` repaint is throttled).

**Why the whole-panel clear is forbidden (F2-4).** `wmtest`'s assertion 8 (`:742`) proves *the text
mirror took the band over*: it fails in the WM's last pre-exit frame because `pixel(0,0) = 0x21445F =
DESKTOP_RUN`. A whole-panel clear sets `pixel(0,0) = 0x000000`, satisfying the assertion **whether or
not the console ever repainted** — the teeth are gone silently. Below-band clearing leaves `pixel(0,0)`
to the console's repaint, so the assertion keeps proving what it claims.

**New helper in `kernel/src/fb.rs`** (`fill_rect` is private to `fb.rs`):

```rust
/// The WM-exit handoff: clear every row the mirrored console does not own,
/// leaving the band to the console's next repaint. Band from
/// `mmpolicy::console_band_rows` + `vga::dims()` — NOT the mirror-gated helper
/// (mirror off ⇒ `None`, whole-panel mode); any unknown band ⇒ skip + one
/// diagnostic; no framebuffer ⇒ nothing new.
pub fn clear_below_console_band(rgb: u32) {
    let Some(f) = fb() else { return };
    let Some((_, rows)) = crate::vga::dims() else { skip_handoff_clear(); return };
    if rows == 0 {
        // `console_band_rows(w, h, 0)` is `Some(0)`; row 0 = the forbidden clear.
        skip_handoff_clear();
        return;
    }
    let Some(band) = mmpolicy::console_band_rows(f.width, f.height, rows) else {
        skip_handoff_clear(); // overflowing console geometry: unproven, refuse
        return;
    };
    // `band <= f.height` is mmpolicy's own clamp, so this cannot underflow.
    fill_rect(0, band, f.width, f.height - band, rgb);
}

/// One diagnostic per boot, and never a guess. Independent of the F3-3 latch.
fn skip_handoff_clear() {
    static SKIPPED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !SKIPPED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!("fb: handoff clear skipped (no console band)");
    }
}
```

The no-framebuffer branch is **deliberately silent** (boot already printed `FB_OK (text mode)`) and
does **not** consume the latch.

**Call site in `kernel/src/gfx/wm.rs`** — the clear runs on **every** path that could have flushed, i.e.
after `with_compositor` returns and **before** `.ok_or(...)?` (F3-1): `present()` is `render()` +
`flush_full()`, so `present()` at `wm.rs:182` has written pixels before a `SceneMismatch` (`:251`) or
`ReadbackMismatch` (`:255`) can return, and the event loop flushes at `:325`; the only earlier returns
(`:245`, `:246`) cannot have flushed.

```rust
let result = with_compositor(|compositor| {
    // ... unchanged through `run_event_loop(compositor)` (the tail) ...
});
// The WM has surrendered the panel: every flushing path reaches here.
fb::clear_below_console_band(0x000000);
result.ok_or(WmError::BackBufferUnavailable)?
```

**Constraints.** (a) Do **not** touch `vga::clear_screen`, `fb::clear_band` or `fb::console_band_rows`.
(b) The write is bounded by the back-buffer geometry, **not** `MAX_PIXELS` (that is *pixels*, `fb.rs:26`):
`install_compositor` refuses a panel wider or taller than the buffer (`gfx/mod.rs:61-62`), so the clear
writes at most `1280 * 800 * 4 = 4 096 000 B` (≈ 3.9 MiB) — safe there (framebuffer live `wm.rs:245`,
mirror off, nothing presents after `boot_proof` returns). If it is **not** safe, STOP (§4).
(c) The **unknown-band** (`rows == 0`, no console) and **overflow** cases clear **nothing** + one
diagnostic; neither is benign, so neither is guessed.

### 2.2 F3-2 — the glyph scale becomes a **thin call** into `mmpolicy`

Replace `kernel/src/fb.rs:270` with:

```rust
// The glyph-scale rule lives in `mmpolicy` (host-testable, D-12). The
// kernel calls it; it does not keep a second copy that could drift.
let scale = mmpolicy::text_scale(width, height);
```

**Why, and not a runtime self-check (F2-2).** The packet's first design (compare the two formulas and
`None` on mismatch) was at the **wrong layer**: it *kept* the duplicate (drift still possible, guarded
only by a runtime check in a file no host gate compiles — D-11) and added a **new `None` source** that
`flush_full`'s `unwrap_or(0)` (`compositor.rs:1271`) would turn into a flush from row 0, i.e. *into* the
console's band. The thin call **removes** the second formula, so the drift class is *unrepresentable*;
the tie is structural, stronger than any assertion. The real consequence it removes is a
**band/glyph-footprint mismatch** (`mmpolicy`'s scale sets the band; `Fb.scale` sets `fb::cell`'s
glyphs), not a `None` source.

**No `mmpolicy` change**, **no new host test** (pinned by
`console_text_scale_matches_the_mirror_at_real_and_boundary_geometries`), **no behaviour change**
(`text_scale(1280, 800) = 2`, `text_scale(1024, 768) = 1`).

### 2.3 F3-3 — the band refusal's diagnostic is latched once per boot

In `kernel/src/userland/gfx_window.rs` (the print at `:198`, inside the now two-mode gate `:201`):

```rust
if crate::fb::mirroring()
    && !client_frame_avoids_console_band(&geometry, crate::fb::console_band_rows())
{
    // One diagnostic per boot: a CPL3 loop must not flood the serial line. The
    // latch is an atomic RMW — one caller wins, the losers see `true`; Relaxed
    // suffices (one-way, only caller runs with IF=0 inside `int 0x80`).
    static BAND_REFUSAL_PRINTED: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);
    if !BAND_REFUSAL_PRINTED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!("gfx: window intersects the console band");
    }
    return Err(EINVAL);
}
```

**The count decision (F3-3): print once per boot, no count.** A one-line-per-boot latch cannot carry a
meaningful count (always 1) and no ABI path exposes one; a count needs a new syscall (D-15's block is
fully allocated, 40–60). An `AtomicU32` on a power-of-two cadence is log-bounded but no longer one line
per boot — the spam F3-3 removes. A flood collapses to one line; its *presence* is the signal.

**The lane evidence is inherited, not re-derived (D-56 / F3-2-of-review).** The reviewed packet cited
`user/net/src/window.rs:121-124` (`BAND_Y = 8`) for "the deliberate refusal is the first print"; that
file **is no longer in this tree** (`6e9529e` moved the ring-3 tenants out). If the sibling userland
still performs exactly one band refusal as its first create, the latch's first print is that line,
before `USER_WINDOW_OK` — but that is an inherited claim the author must not assert as measured. "The
second attempt is silent" **cannot be shown in a lane** without editing userland: it rests on the code
and the compiler (`swap` is an atomic RMW). Under whole-panel mode the two-mode gate (`2b392b6`) is not
taken at all, so the latch only ever guards the mirror-ON refusal.

**The two one-time latches are independent (F3-4):** `skip_handoff_clear`'s `SKIPPED` lives in
`fb.rs`, `BAND_REFUSAL_PRINTED` in `gfx_window.rs` — separate statics, so one can never swallow the
other's signal.

## 3. The gates

### 3.1 Host gates (the author runs these; every count names its tree)

**No cargo ran in this pass — the counts below are inherited from the r3 review at `63a9b37` and must
be re-measured on your tree, reporting the number, `git rev-parse --short HEAD`, and dirtiness.** The
live tree may carry another slice's edit (at this pass `docs/syscall-abi.md` was `M`) — if a gate fails
on it, re-run in a scratch copy (`git archive HEAD` + your diff).

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo xtask check` | **0** (fmt + clippy host *and* kernel target + host tests + ring-3 builds + cross-build + ISA scan). Needs Docker. **Not measured here.** |
| 2 | `cargo test -p mmpolicy` | **0** — inherited ≈87 (78 `policy` + 4 `std_caps` + 4 `surface_span` + 1 doctest); re-measure. |
| 3 | `cargo test -p xtask` | **0** — inherited ≈122; re-measure. |
| 4 | `cargo fmt --all -- --check` | **0**; your three files must individually pass `rustfmt --edition 2024 --check`. **Never** a writing `cargo fmt` in the shared tree. |
| 5 | `git diff --check` | **0** (whitespace-clean). |
| 6 | `cargo clippy --workspace --all-targets -- -D warnings` | Exits **101**, **pre-existing** (`user/hello` "unwinding panics…" + kernel host-built targets, D-11). Invariant: **no diagnostic points into your three files.** |
| 7 | `git grep -n "/ 640\|/ 400\|clamp(1, 2)" -- kernel/src` (BRE, **no** `-E`) | **No matches** after the fix; exactly one line before (`fb.rs:270`) — makes the gate non-vacuous. |

### 3.2 Mutation proofs (each red **for the right reason**; author runs M1–M2, reviewer attacks M3–M6)

- **M1 — gate 7 catches a reintroduced formula (F3-2):** restore the old expression at `fb.rs:270`;
  gate 7 returns exactly one match (red → green → red).
- **M2 — the single formula stays host-pinned (F3-2):** change `mmpolicy::text_scale`'s
  `framebuffer_width / 640` to `/ 700`; `cargo test -p mmpolicy` goes **red** (inherited: three tests).
  **`/620` is NOT a mutation** (1280/620 = 2, measured green) — never report a green value as a red proof.
- **M3 — the whole-panel clear (F3-1). NOT LANE-OBSERVABLE.** Swap in `fb::clear(0x000000)`: expect
  frame 09 byte-identical to the fixed build, because the shell's post-`enable_mirror` repaint restores
  the band from the same buffer. The reviewer's proof is **code-reading**: the delivered call must be
  `fill_rect(0, band, f.width, f.height - band, rgb)` and nothing wider. D-29 stands on mandate, write
  bound and the transient black band, not a lane signature.
- **M4 — the mirror-gated band source degenerates (F3-1):** compute the band from
  `fb::console_band_rows()`: mirror off ⇒ `None` ⇒ nothing cleared ⇒ frame 09 keeps the WM palette
  below the band.
- **M5 — the latch de-latched (F3-3):** `swap(true, Relaxed)` → `load(Relaxed)`: compiles and prints
  per attempt; **no lane can show it** (one refusal per proof) — the reviewer verifies by reading.
- **M6 — the `rows == 0` guard is load-bearing (F3-1):** delete it; `console_band_rows(w,h,0)` is
  `Some(0)` ⇒ `fill_rect(0, 0, w, h, rgb)` = the forbidden whole-panel clear.

### 3.3 The operator's lanes (you do NOT run these)

`cargo xtask wmtest`, `smoke`, `smoke-user`, `smoke-install`, `desktoptest`, `stdhello-test`,
`smoke-git`, `smoke-production`, `smoke-ssh` are operator-exclusive; the report states **expected**
outcomes as static arguments.

- **`wmtest` — the lane F3-1 affects.** Frames **01–08** byte-identical to the operator's baseline;
  frame **09** (captured **after** `boot_proof` returns — `wmtest.rs:739`) **changes**: rows ≥ 400
  become black. `assertion 8` still passes: `pixel(0,0) = 0xAAAAAA`, `pixel(72,72) = 0x000000`.
  **The predicted frame-09 SHA-256 (`b2e2d8d7…` in the review) is inherited and likely STALE** —
  `6ae8b34` (D-53, +178 lines in `compositor.rs`) and `23edbc8` (wmtest title-bar sampling) landed
  after it. State "no committed PPM baseline exists; frames 01–08 must match the operator's current
  run; frame 09 must differ **only** in rows ≥ 400, all black" and let the operator re-derive the SHA.
- **`smoke-user`.** **39 entries / 37 `_OK`** (`lane_user.rs:24`; non-`_OK`:
  `gfx: ring-3 compositor installed`, `USER_EVENT_WAITING`). The band-refusal line appears **exactly
  once** before `USER_WINDOW_OK` **iff** the sibling userland still performs it with the mirror on —
  inherited, not verifiable here (D-56).
- **`smoke`.** **27** markers, unchanged; zero `gfx: ring-3 compositor` lines (the plain lane never
  creates a window, and `text_scale` is unchanged for every supported geometry).

## 4. The fail-closed matrix and STOP list

| Violation | What must happen |
|---|---|
| The handoff clear is **whole-panel** (D-29 violated) | Forbidden. Only `fill_rect(0, band, f.width, f.height - band, rgb)`. The teeth loss is the **static** assertion-8 property (§2.1), not a lane difference (M3). |
| The band comes from the **mirror-gated** `fb::console_band_rows()` | Forbidden: mirror off ⇒ `None` (whole-panel) ⇒ nothing cleared ⇒ stale WM pixels survive (M4). |
| `rows == 0` reaches `mmpolicy::console_band_rows` | It returns `Some(0)` ⇒ clearing from row 0 = the forbidden whole-panel clear. The guard is **load-bearing** (M6). |
| A second scale formula appears in `kernel/src` | Gate 7 goes red; with the thin call there is nothing to mutate (M1/M2). |
| The band refusal prints more than once per boot | The latch is an atomic RMW; the losers see `true`. The `EINVAL` is unchanged and visible on **every** attempt (M5). |
| Unknown band (`rows == 0`, overflow) **or** no framebuffer | Clears **nothing**, prints **one** diagnostic — or **nothing new** when there is no framebuffer and the latch is **not** consumed. |
| The clear is skipped on `SceneMismatch` / `ReadbackMismatch` | Forbidden. The clear sits **after** `with_compositor` returns (§2.1). |

**STOP and report** (do not improvise):

1. `mmpolicy::text_scale` is not `pub`, its signature changed, or `mmpolicy/**` seems to need an edit.
2. The clear cannot be placed after `with_compositor` returns without changing that contract.
3. `vga::dims()` is not `pub`, or its tuple order is no longer `(cols, rows)`.
4. The handoff clear is **unsafe** at the WM exit (framebuffer not live, mirror not off, something presenting).
5. A gate fails **inside your three files** and you cannot fix it in one pass — report it verbatim.
6. `git status` shows one of your three files modified by another slice — sequence behind it (D-28).
7. Anything outside §0's three files seems necessary — a lane change, a `wmtest` change, a new test, docs.

## 5. Cross-model review (D-13 / D-30)

- **Author:** GLM-5.3-Flash. **Reviewer of record:** Kimi K3.1 Pro (fallback MiniMax → Laguna); a model
  never reviews its own work.
- The reviewer verifies **by reading** what a lane cannot show: **M3** (whole-panel vs below-band — the
  delivered `fill_rect` bound) and **M5** (the latch is an RMW). The packet states this honestly rather
  than claiming a lane signature it does not have.
- The slice is **not "verified"** until that review closes; the commit body records the **author** and
  the **pending reviewer** (D-13), and that **no Docker/QEMU lane was run by the author**.

## 6. Operator decisions

- **D-29 (settled — law):** (a) the handoff clear is **below the band only**; (b) the glyph scale is a
  **thin call** into `mmpolicy` (no duplicated math, no new host test). This packet is the pure
  implementation of D-29; there is no open choice left in it.
- **The lanes stay operator-exclusive** (exclusive per lane; reap containers/VMs on every exit path).

## 7. Amendments — how each review finding is folded

| Finding | Where folded |
|---|---|
| **F2-1** the F3-1 acceptance premise + gate were **false** (frame 09 changes; no committed baseline) | §1 wmtest row; §3.3 `wmtest` (01–08 identical, 09 differs only in rows ≥ 400; predicted SHA flagged stale); §5 |
| **F2-2** F3-2's fix was **at the wrong layer** (kept the dup, added a `None` that breaks the band) | §2.2 — the thin call; `flush_full`'s `unwrap_or(0)` consequence stated and made unreachable |
| **F2-3** the ownership premises were **stale** (`mmpolicy` free; D1 landed) | §0 hard stop 1 and §2.2 — no `mmpolicy` change, no new test; no false "stop" for a landed dependency |
| **F2-4** the whole-panel clear **weakened** `wmtest`'s assertion 8 | §2.1 (assertion-8 teeth are static) and §4 row 1 |
| **F3-1** clear placement ambiguity | §2.1 — after `with_compositor`, before `.ok_or`; covers `SceneMismatch`/`ReadbackMismatch` |
| **F3-2** "second attempt is silent" mis-described / out-of-scope lane proof | §2.3 — one refusal only; property rests on code+compiler; the in-tree anchor is gone (D-56) |
| **F3-3** the latch carries no count | §2.3 — the count decision is stated (once per boot, no count) |
| **F3-4** the two one-time latches must be independent | §2.3 — separate statics in `fb.rs` / `gfx_window.rs` |
| **F3-5** §8 omitted the author + "no lane was run" | §5 — both are required by the commit contract |
| **F3-6** the marker counts were stale | §1 and §3.3 — **39 entries / 37 `_OK`**, now at `lane_user.rs:24` |
| **F3-7** the live tree's cargo was broken | §3.1 — start in a scratch copy if the workspace is dirty |

**New facts since the review, folded:** `2b392b6` made mirror-off an intentional whole-panel mode
(`fb.rs:352` doc; `compositor.rs:1272` explicit `else { 0 }`; the two-mode gate `gfx_window.rs:201`);
`6e9529e` (D-56) removed `user/`, so the ring-3 refusal evidence is **inherited, not in-tree**; `fc95604`
added clock syscalls 42–44 (irrelevant to this slice, ABI 40–60 unchanged here). **The commit contract
(§8 of the reviewed packet) carries over unchanged:** one conventional commit, explicit paths only,
never `--amend`, no push; identity `Luis Zambrano <luisezamb@gmail.com>`, key `CB1299043CCBC609`.
