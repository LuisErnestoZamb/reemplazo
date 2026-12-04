# Stage B2d — close B2c's three F3 findings (the panel handoff, the scale drift, the refusal spam)

**Status:** rewritten 2026-12-04 (the author of this rewrite is GLM-5.3-Flash; the
original packet was authored by Kimi K3.1 Pro). This file supersedes the
packet's first revision, whose cross-review (MiniMax-M3.1-Flash,
**PASS-WITH-FIXES — 0 F1 / 4 F2 / 7 F3**, report at
`…/T/opencode/review-brief-34.md`) found it **not implementation-ready**: a false
acceptance premise, a fix at the wrong layer, stale ownership premises and a
commit contract that would have demanded a false claim. Every finding is
applied here; the review's §8 eight-item list is this rewrite's requirements
source, and every anchor was re-derived against the live tree at `7630d72`.

**Author of the slice:** per D-20 — Kimi K3.1 Pro first; GLM-5.3-Flash is the
first code fallback; Laguna XS 2.1 the last. **Reviewer:** a model that did not
author the slice (D-13). **The operator's Docker/QEMU lanes are exclusive to
the operator** — the implementer runs none of them.

---

## 0. What this slice is, and what it is not

**It is** the closure of the three **F3** findings B2c's cross-review left open.
Each is small; together they are the difference between a partition that
*cannot* silently break and one that can:

- **F3-1** — the `wm` mode's panel handoff leaves the WM's final frame visible
  **below** the console band. The reviewer's pixel audit of the operator's own
  lane baseline (`…/T/opencode/lane-b2f2-target/wmtest/09-returned-shell.ppm`,
  1280×800) found **512 000 of 512 000** pixels in rows 400–799 non-black and
  carrying the WM's palette — the defect is visible in the lane's own evidence,
  not inferred.
- **F3-2** — the glyph-scale rule is **duplicated** between `kernel/src/fb.rs`
  and `mmpolicy`, and the reviewer proved the drift is **invisible to every
  host gate** (mutating the kernel's copy left both `cargo xtask check` and
  `cargo test -p mmpolicy` green).
- **F3-3** — the band refusal prints one unbounded serial line per attempt,
  reachable in a tight loop from CPL3 with no rate limit.

**It is not** a reopening of B2c's spatial partition (`80c5fde`), a change to
`mmpolicy`, a new syscall, a new test file, or a lane run. It also does **not**
close: the real-hardware GMA950/sky2 validation; the AHCI write-round-trip
proof; a lane demonstration of the "second refusal is silent" property (that
would require editing `user/net/**`, which is out of scope — the property is
established by the code and the compiler, see §3.3); or any `wmtest` /
`smoke*` / `desktoptest` run (operator-exclusive).

What this rewrite itself closes: the packet's four F2s (the false PPM premise,
the wrong-layer F3-2 fix, the stale ownership premises, the assertion-8
weakening) and its seven F3s, per the review's §8 list. D-29 settled the two
choices the review left open; this packet implements D-29 and does not
relitigate it.

---

## 1. Preconditions — what must already be true when you start

| # | Precondition | Commit / source | What it supplies |
|---|---|---|---|
| 1 | The **spatial partition** is landed and verified | `80c5fde` (B2c, closing B2b's F2-1; B2b itself `2ad9807`) | The band split: the mirrored text console owns the top half-open band `0..console_rows * 8 * scale` pixel rows; the compositor owns every row below. `vga::clear_screen` clears only the band (`vga.rs:361` → `fb::clear_band`); `compositor::flush_full` starts at the band (`compositor.rs:867`); `gfx_window_create` refuses an in-band frame with `EINVAL`. The band arithmetic lives in `mmpolicy` (`text_scale` `:347`, `console_band_rows` `:358`, `client_frame_avoids_console_band` `:377`). **Do not touch any of this.** |
| 2 | The **WM proof and its lane** are landed | the `wm` mode (`kernel/src/gfx/wm.rs`), `cargo xtask wmtest` (`xtask/src/wmtest.rs`) | The nine-PPM evidence chain and assertion 8 (`wmtest.rs:741-743`) that the F3-1 fix is measured against. The operator's post-B2c baseline (§2.1) is the reference. |
| 3 | **D-29** is settled (91-decisions-ledger.md) | operator, 2026-12-04 | The clear is **below the band only**, computed from `mmpolicy::console_band_rows` with rows from `vga::dims()` — **not** the mirror-gated `fb::console_band_rows()`; the unknown-band case clears **nothing** and prints **one** diagnostic; the glyph scale becomes a **thin call** into `mmpolicy` (no `mmpolicy` change, no new host test). This packet implements D-29. |
| 4 | **D-28**'s shared-file protocol | 91-decisions-ledger.md | Your commit carries **only** your hunks. Other slices are in flight on `xtask/src/main.rs`, `xtask/src/build.rs`, `xtask/Cargo.toml`, the root `Cargo.toml`/`Cargo.lock`, `user/gpui/**`, `user/net/**`, `userlib/src/lib.rs`, `kernel/src/userland/{console,gfx_event,gfx_surface}.rs` and `docs/syscall-abi.md` — none of them is yours (§4). |
| 5 | **D-12 / D-13** | 91-decisions-ledger.md | Host-testable kernel-side policy lives in `mmpolicy`; the slice is not "verified" until a model that did not author it reviews it. |

---

## 2. The defect inventory — every finding, its evidence, its exact location

All locations were re-derived against the live tree at `7630d72` and are
**current**. Where the review's own evidence needed a correction, the
correction is recorded in §11 (anchor notes).

### 2.1 F3-1 — the WM's final frame survives below the band

**Quoted (review §1):** *"rows 400–799 (below the band) — 512 000 of 512 000
pixels non-black, and they carry the WM's palette."*

**Location (re-derived):**

- `kernel/src/fb.rs:355-359` — `pub fn clear(rgb: u32)` clears the whole panel;
  its **only** caller is `fb::init` (`fb.rs:282`). `fb::clear_band`
  (`fb.rs:363-370`) clears only the band; its only caller is
  `vga::clear_screen` (`vga.rs:361`).
- `kernel/src/gfx/wm.rs:241-272` — `boot_proof`: `fb::disable_mirror()` at
  `:244`; the proof closure inside `with_compositor` (`:247`) ends with
  `run_event_loop(compositor)` as its **tail expression** (`:269`), then
  `.ok_or(WmError::BackBufferUnavailable)?` (`:271`). **No exit path clears the
  panel.**
- `kernel/src/gfx/compositor.rs:494-497` — `present()` is `render()` +
  `flush_full()`, i.e. **a hardware write**; `prove_user_window` calls it at
  `wm.rs:182`. `flush_full()` is also called at `wm.rs:254` and from the event
  loop (`wm.rs:325`).
- `kernel/src/main.rs:479-511` — after `boot_proof` returns (`:479`), **both**
  the `Ok` and the `Err` path go to `shell::run_bare` → `run_inner`
  (`kernel/src/shell.rs:181-192`), whose first act is `fb::enable_mirror()`
  (`:183`) — which repaints **only the band** (`vga.rs:399` →
  `fb::maybe_repaint` → `repaint_all`). Nothing ever clears below the band.

**Review evidence (the pixel audit, re-verified from the operator's baseline
`…/T/opencode/lane-b2f2-target/wmtest/09-returned-shell.ppm`, 1280×800 P6):**

| Region | Content |
|---|---|
| rows 0–399 (the band, `25·8·2 = 400`) | **only** `0x000000` (437 276 px) and `0xAAAAAA` (74 724 px) — the console's own background + glyphs. **Zero** WM colours: the console fully repainted the band. |
| rows 400–799 | **512 000 of 512 000 non-black**; 508 624 in the five named WM colours — `0x17324A` desktop (398 740), `0xE7E2D5` content (86 040), `0x21445F` run bar (12 420), `0x465565` inactive title (8 800), `0x9CB2C5` border (2 624) — the remaining 3 376 in the WM's shadow/highlight tones (`0x252A30`, `0xF4F7FA`, `0xFFFFFF`). |

`pixel(0,0) = 0xAAAAAA` and `pixel(72,72) = 0x000000` in that frame. The WM's
final frame survives below the band indefinitely — 100 % of the lower half.

### 2.2 F3-2 — the glyph-scale rule is duplicated, and the drift is invisible

**Quoted (review §2):** *"a kernel-side scale change breaks the band with **no
failing test anywhere** — exactly as the packet says."*

**Location (re-derived):**

- `kernel/src/fb.rs:268` —
  `let scale = (width / 640).min(height / 400).clamp(1, 2);` — this is
  `Fb.scale`, the value `fb::cell` uses for the glyph footprint (`fb.rs:386`).
- `mmpolicy/src/lib.rs:347-351` — `pub fn text_scale(w, h)`: the **same**
  expression, called by `mmpolicy::console_band_rows` (`:358-367`), which
  `fb::console_band_rows` (`fb.rs:342-352`) invokes at `:351` — i.e. the kernel
  **recomputes** the scale instead of using the live one that drives `cell`.
- A whole-kernel grep (`/ 640`, `/ 400`, `clamp(1, 2)`) finds **exactly one**
  kernel copy (`fb.rs:268`); `kernel/src/gfx/font.rs` has none. There is no
  third copy to chase.

**Review evidence (the drift is invisible):** in a scratch copy the reviewer
mutated `fb.rs:268` (`height / 400` → `height / 360`) — a plausible
"taller panel" change — and **both** `cargo xtask check` and
`cargo test -p mmpolicy` stayed green. The kernel is never host-tested (D-11),
so nothing ties the kernel's live `f.scale` to `mmpolicy`'s recomputation.

**The hazard's second half (the review's F2-2, and why the first packet's fix
was wrong):** a runtime "self-check" that returns `None` on mismatch would add
a **new `None` source**, and `kernel/src/gfx/compositor.rs:867` is
`let first_row = crate::fb::console_band_rows().unwrap_or(0);` — a `None` band
makes **`flush_full` start at row 0**, i.e. the compositor would write **into
the console's band**. Detecting drift at runtime does not remove it, and the
detection's failure mode is a partition violation. D-29 therefore rejects that
design outright.

### 2.3 F3-3 — the band refusal prints unbounded serial output

**Quoted (review §3):** *"The refusal is reachable in a tight loop from ring 3
… with no rate limit and no per-boot bound → unbounded serial output."*

**Location (re-derived):** `kernel/src/userland/gfx_window.rs:186-189` —

```rust
if !client_frame_avoids_console_band(&geometry, crate::fb::console_band_rows()) {
    serial_println!("gfx: window intersects the console band");
    return Err(EINVAL);
}
```

It is the only `serial_println!` in the ring-3 syscall path that a CPL3
process can drive **per attempt**. Every other refused create in the ring-3
proof fails **earlier** (zero handle `user/net/src/window.rs:112-114`,
never-mapped surface `:131-133`, sub-minimum geometry `:148-150`) or is below
the band; the **deliberate band refusal** (`:122-124`, step 4b, `BAND_Y = 8`
at `:31`) is the **first** band refusal the lane performs — confirmed by the
operator's log (`…/lane-logs-matrix/smoke-user.log:217-218`: the line appears
**exactly once**, immediately before `USER_WINDOW_OK`, with nothing between).

---

## 3. The design — one coherent proposal per defect (D-29)

### 3.1 F3-1 — clear **below the band only**, at the WM exit, on every path that could have flushed

**The clear's scope is settled by D-29: below the band, never the whole panel.**
A whole-panel clear would make `wmtest`'s assertion 8
(`xtask/src/wmtest.rs:741-743` — `pixel(0,0) != Some(DESKTOP_RUN)` **and**
`pixel(72,72) != Some(TITLE_ACTIVE)`, with `DESKTOP_RUN = 0x21445F` at
`:30` and `TITLE_ACTIVE = 0x2266AA` at `:32`) **vacuous**: after a whole-panel
clear `pixel(0,0)` is `0x000000`, so the check passes whether or not the
console ever repainted. The assertion is the lane's only proof that *the text
mirror took the band over*; the below-band clear keeps its teeth, because the
band keeps the WM's pixels until the console repaints them (which it does on
the first print after `enable_mirror`: `vga.rs:399` → `fb::maybe_repaint` →
`repaint_all`).

**The band's source is settled by D-29: not the mirror-gated helper.**
`fb::console_band_rows()` (`fb.rs:342-352`) returns `None` when the mirror is
off — and at the WM exit the mirror **is** off (`wm.rs:244`). The helper
below therefore computes the band from
**`mmpolicy::console_band_rows(width, height, rows)`** with `rows` from
**`vga::dims()`** (`kernel/src/vga.rs:260-268`, `pub`, returning
`(cols, rows)` — rows is the second element, exactly as `fb.rs:347` already
destructures it).

**New helper in `kernel/src/fb.rs`** (fill_rect is private to `fb.rs`, so the
arithmetic cannot live in `wm.rs`):

```rust
/// The WM-exit handoff: clear every row the mirrored text console does not
/// own, leaving the band's pixels to the console's next repaint.
///
/// The band is computed from `mmpolicy::console_band_rows` with the row count
/// from `vga::dims()` — NOT from [`console_band_rows`], which is mirror-gated
/// and returns `None` while the WM proof holds the mirror off. With no
/// console, zero rows or an unknown band the clear is skipped: the
/// conservative handoff never guesses which rows are safe, and says so once.
pub fn clear_below_console_band(rgb: u32) {
    let Some(f) = fb() else { return }; // no framebuffer: no pixels to clear
    let Some((_, rows)) = crate::vga::dims() else { skip_handoff_clear(); return };
    if rows == 0 {
        // `mmpolicy::console_band_rows(w, h, 0)` would return `Some(0)`, and
        // clearing from row 0 would be the forbidden whole-panel clear.
        skip_handoff_clear();
        return;
    }
    let Some(band) = mmpolicy::console_band_rows(f.width, f.height, rows) else {
        skip_handoff_clear(); // overflowing console geometry: unproven, refuse
        return;
    };
    // `band <= f.height` is mmpolicy's own clamp (`pixel_rows.min(
    // framebuffer_height)`), so the subtraction cannot underflow.
    fill_rect(0, band, f.width, f.height - band, rgb);
}
```

with a **one-time** diagnostic (its own latch, independent of F3-3's — see
§3.3 and the review's F3-4):

```rust
/// One diagnostic per boot: the handoff cleared nothing because no console
/// band could be computed. Never a guess, never silent-under-a-loop.
fn skip_handoff_clear() {
    static SKIPPED: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);
    if !SKIPPED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!("fb: handoff clear skipped (no console band)");
    }
}
```

**The call site in `kernel/src/gfx/wm.rs`** — the clear must run on **every
path that could have flushed the panel** (the review's F3-1). That is *not*
only the event loop's two outcomes: `present()` (`compositor.rs:494-497`) is
`render()` + `flush_full()`, so `prove_user_window`'s `present()` at `wm.rs:182`
has already written pixels before a `SceneMismatch` (`wm.rs:251-253`) or a
`ReadbackMismatch` (`wm.rs:255-257`) can return, and the event loop flushes at
`wm.rs:325`. The only earlier returns (`fb::framebuffer()` at `:245`,
`install_compositor()?` at `:246`) cannot have flushed — `install_compositor`
(`kernel/src/gfx/mod.rs:55`) writes no pixels on any of its failure paths.
Bind the closure's result, clear, then propagate:

```rust
let result = with_compositor(|compositor| {
    // ... unchanged through `run_event_loop(compositor)` ...
});
// The WM has surrendered the panel. Every path that could have flushed it —
// present()/flush_full() inside the proof, the readback-mismatch refusal and
// the event loop — reaches this point; the mirror is still off (wm.rs:244)
// and nothing presents afterwards. D-29: clear only the rows the console does
// not own; the band keeps the WM's pixels until the console's first print
// repaints it, which is what keeps the wmtest assertion honest.
fb::clear_below_console_band(0x000000);
result.ok_or(WmError::BackBufferUnavailable)?
```

**Constraints.**

- **Do not** touch `vga::clear_screen`, `fb::clear_band` or
  `fb::console_band_rows`. The partition is verified; narrowing the clear was
  the point.
- The clear is a bounded ≤ 4 MiB MMIO write (≤ `MAX_PIXELS`, `fb.rs:26`). It is
  safe at that point: the framebuffer is live (`wm.rs:245` already required
  it), the mirror is off, and nothing presents after `boot_proof` returns
  (`kernel/src/main.rs` re-uses the installed compositor without a write; the
  shell never presents). If you find a reason it is **not** safe there, STOP
  (§8).
- The **unknown-band** case (`rows == 0`, no console, overflowing geometry)
  clears **nothing** and prints the one diagnostic — the conservative handoff,
  never a guess (D-29).

### 3.2 F3-2 — the glyph scale becomes a **thin call** into `mmpolicy`

Replace `kernel/src/fb.rs:268` with:

```rust
// The glyph-scale rule lives in `mmpolicy` (host-testable, D-12). The
// kernel calls it; it does not keep a second copy that could drift.
let scale = mmpolicy::text_scale(width, height);
```

**Why this and not the first packet's runtime comparison (D-29, review F2-2):**
one formula, in the crate D-12 names; the tie is **structural**, which is
stronger than any runtime check — there is **no second formula to mutate**, so
the drift class is closed, not merely detected. It also removes the
`None`-means-`flush_full`-from-row-0 hazard: with the thin call,
`fb::console_band_rows()` can no longer return `None` for a scale reason, so
`compositor.rs:867`'s `unwrap_or(0)` can no longer be tricked into flushing
into the console's band by a scale drift. Its remaining `None` sources are
exactly the benign ones: no framebuffer, mirror off, no console, `rows == 0`,
or an overflow in `mmpolicy`'s checked arithmetic.

**What this does NOT require:**

- **No `mmpolicy` change.** `text_scale` is already `pub`
  (`mmpolicy/src/lib.rs:347-351`) with an unchanged signature.
- **No new host test.** The formula stays pinned by the existing
  `mmpolicy/tests/policy.rs:1252` test
  `console_text_scale_matches_the_mirror_at_real_and_boundary_geometries`.
- **No behavioural change.** The expression is character-identical to the one
  it replaces; `text_scale(1280, 800) = 2` and `text_scale(1024, 768) = 1`, so
  every supported geometry computes the same scale it always did.

The drift is then guarded **structurally** by gate 7 (§6): after this change no
scale-formula fragment may remain in `kernel/src`.

### 3.3 F3-3 — the band refusal's diagnostic is latched once per boot

In `kernel/src/userland/gfx_window.rs`, inside `sys_create` at the band check
(`:186-189`), keep the refusal exactly as it is and latch the print:

```rust
if !client_frame_avoids_console_band(&geometry, crate::fb::console_band_rows()) {
    // One diagnostic per boot: a CPL3 process that loops this refusal must
    // not flood the serial line. The latch is an atomic RMW, so exactly one
    // caller wins the race; the losers see `true` and stay silent. Relaxed is
    // sufficient — a one-way latch, not a synchronisation point — and the
    // only caller runs with IF=0 inside the `int 0x80` path. The refusal
    // itself (EINVAL) is unchanged and stays fail-closed.
    static BAND_REFUSAL_PRINTED: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);
    if !BAND_REFUSAL_PRINTED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!("gfx: window intersects the console band");
    }
    return Err(EINVAL);
}
```

**The count decision (the review left it open; this packet decides it).**
Choose **(i): print once per boot, with no count.** Reasons, recorded so the
choice is auditable:

1. A strict one-line-per-boot latch cannot carry a meaningful count (at the
   first refusal the count is always 1), and no ABI path exposes a count — a
   new syscall would be needed, and D-15's block 40–60 is fully allocated.
2. The alternative (an `AtomicU32` counter printed on a power-of-two cadence)
   is log-bounded but **no longer one line per boot** — up to 32 lines for a
   32-bit counter — which reintroduces exactly the spam F3-3 exists to remove,
   and adds a second static to reason about.
3. The debugging need is served: a flood collapses to a single line, and the
   line's *presence* is the signal. If the operator ever needs the count, that
   is a new decision, not an improvisation here.

**The lane evidence is preserved without a lane change.** The ring-3 proof
performs **one** band refusal (`user/net/src/window.rs:122-124`); the
deliberate refusal **is the first**, so the latch's first print is that line
and its position (immediately before `USER_WINDOW_OK`) is preserved. The
"second attempt is silent" property **cannot be demonstrated in a lane**
without editing `user/net/**` (out of scope); it is established by the code and
the compiler — `swap` is an atomic RMW, so exactly one caller wins — and by the
repo's own precedent (`kernel/src/gfx/mod.rs:114-116`,
`BACK_BUFFER_TAKEN.compare_exchange(false, true, AcqRel, Acquire)`).

**The two one-time latches are independent.** The handoff-skip latch lives in
`kernel/src/fb.rs` (§3.1); the band-refusal latch lives in
`kernel/src/userland/gfx_window.rs` (here). They are **separate statics**;
neither may gate the other — an earlier F3-3 print must never suppress the
handoff diagnostic, or vice versa (the review's F3-4). The F3-2 mismatch
diagnostic of the first packet **no longer exists** — the thin call has no
comparison to report.

---

## 4. Files you may touch, and no others

| File | Why |
|---|---|
| `kernel/src/fb.rs` | F3-2's thin call (`:268`); F3-1's `clear_below_console_band` + its one-time latch. |
| `kernel/src/gfx/wm.rs` | F3-1's exit clear, after `with_compositor` returns (`:270-271`). |
| `kernel/src/userland/gfx_window.rs` | F3-3's once-per-boot latch (`:186-189`). |

**Not** `kernel/src/vga.rs` (its `dims()`, `clear_screen` and `mirror` paths
are load-bearing and are **read-only anchors** here — `fb.rs` already calls
`crate::vga::dims()`), **not** `mmpolicy/**` (D-29: `mmpolicy` is unchanged by
this slice; `text_scale` is already `pub`), **not** `kernel/src/gfx/compositor.rs`,
**not** `kernel/src/userland/{console,gfx_event,gfx_surface,mm}.rs`, **not**
`user/**`, **not** `xtask/**`, **not** `docs/**`, **not** the root
`Cargo.toml`/`Cargo.lock`. If anything outside the three files must change,
**stop and report** rather than editing it.

**Collisions with the slices in flight (checked against the live tree at
`7630d72`):** the D-27/GPUI slice touches `xtask/src/main.rs`,
`xtask/Cargo.toml`, `xtask/src/build.rs`, `xtask/src/gpui_font_guard.rs`,
`user/gpui/**`, the root `Cargo.toml` and `Cargo.lock`; the UAL-6 review-fix
slice touches `xtask/src/main.rs`, `xtask/src/ual6_pins.rs`,
`kernel/src/userland/{console,gfx_event,gfx_surface}.rs`, `user/net/**`,
`userlib/src/lib.rs` and `docs/syscall-abi.md`; the H2 review-fix slice
(packet `42-…`, queued) will touch `xtask/src/build.rs`,
`xtask/src/desktop.rs` and `user/hello/build.rs`. **This slice's three kernel
files — and the read-only `kernel/src/vga.rs` — collide with none of them.**
Verify at commit time (`git status`): if one of your three files shows
someone else's modification, STOP (§8, D-28's protocol).

---

## 5. The fail-closed matrix

| Violation | Observable | What must happen |
|---|---|---|
| The handoff clear is **whole-panel** (D-29 scope violated) | `wmtest` assertion 8 (`wmtest.rs:741-743`) becomes satisfiable by the clear itself: `pixel(0,0) = 0x000000` passes it **before** the console repaints | Forbidden. The clear covers **only** `fill_rect(0, band, width, height - band, rgb)`. The mutation proof M3 (§6) shows the teeth lost. |
| The band is computed from the **mirror-gated** `fb::console_band_rows()` | At the WM exit the mirror is off (`wm.rs:244`) ⇒ band `None` ⇒ **nothing cleared** + the one diagnostic ⇒ the stale WM pixels survive | Forbidden. The band comes from `mmpolicy::console_band_rows` + `vga::dims()`. Mutation proof M4 (§6). |
| `rows == 0` reaches `mmpolicy::console_band_rows` | It returns `Some(0)` ⇒ clearing from row 0 = the forbidden whole-panel clear | The `rows == 0` guard (§3.1) is **load-bearing**. Mutation proof M6 (§6). |
| A second scale formula appears in `kernel/src` | Gate 7's grep goes red | Forbidden. The kernel calls `mmpolicy::text_scale`; it keeps no copy. Mutation proof M1 (§6). |
| A scale drift existed anyway (the old hazard) | With the thin call it is **unrepresentable** — and the `None` ⇒ `flush_full`-from-row-0 path (`compositor.rs:867`) can no longer be produced by a scale reason | Closed structurally; the formula stays host-pinned by `mmpolicy`'s existing test (mutation proof M2). |
| The band refusal prints more than once per boot | The once-per-boot property is violated | The latch is an atomic RMW (`swap`); the losers see `true`. The refusal (`EINVAL`) itself is **unchanged** — it stays fail-closed and visible to the caller on **every** attempt. Mutation proof M5 (§6), with its honest limits. |
| The unknown-band case | Clears **nothing**, prints **one** diagnostic (`fb: handoff clear skipped (no console band)`), returns to `kernel_main` normally | Never a guess: no band ⇒ no clear. The diagnostic fires at most once per boot (its own latch). |
| The handoff clear is skipped on an early path (`SceneMismatch` / `ReadbackMismatch`) | The stale WM pixels survive below the band (frame 09 keeps the WM palette) | The clear sits **after** `with_compositor` returns — every path that could have flushed the panel reaches it (§3.1). |

---

## 6. The gates

### 6.1 Host gates (you run these; expected values re-derived at `7630d72`)

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo xtask check` | **0** (fmt + clippy for the host crates **and** the kernel target + host tests + ring-3 builds + kernel cross-build). Green in the live tree at rewrite time, in-flight slices included. |
| 2 | `cargo test -p mmpolicy` | **0** — **87** tests: 78 `policy` + 4 `std_caps` + 4 `surface_span` + 1 doctest; `console_text_scale_matches_the_mirror_at_real_and_boundary_geometries` must be among them. |
| 3 | `cargo test -p xtask` | **0** — **98** at HEAD (90 bin + 8 `elf_hostile`). The **live tree may show 101** while the UAL-6 slice's `ual6_pins` module (+3 tests) is in flight — report the number you measured and **which tree** it came from. |
| 4 | `cargo fmt --all -- --check` | **0** on a clean tree. **In the live tree it may be red** from another slice's in-flight hunks (observed: diffs only in `xtask/src/main.rs` at `:2554`, `:2568`, `:3051`, `:3078` — the UAL-6 slice's). That is **not your finding**. Your three files must individually pass `rustfmt --edition 2024 --check` — **never run a writing `cargo fmt` in the live tree**. |
| 5 | `git diff --check` | **0** (your changes; whitespace-clean). |
| 6 | `cargo clippy --workspace --all-targets -- -D warnings` | Exits **101**, **pre-existing**, two kinds: `user/hello` ("unwinding panics are not supported without std") and the kernel's host-built targets (D-11 — `vec!` in `kernel/src/userland/elf.rs:309` under the `#[cfg(test)]` module at `:279`, plus the duplicate `panic_impl` lang item; pre-existing since `cd55cc1`, 2026-11-22). **The invariant: no clippy diagnostic may point into your three files.** |
| 7 | The structural grep (F3-2) | `git grep -n "/ 640\|/ 400\|clamp(1, 2)" -- kernel/src` (BRE alternation — **no `-E`**: with `-E` each `\|` is a literal pipe and the pattern never matches, which would make this gate vacuously green). Must return **no matches** after the fix. (Before the fix it matches exactly one line, `fb.rs:268` — verified, exit 0. That is what makes the gate non-vacuous.) |

If a workspace-wide gate fails because of another slice's in-flight file, say
so plainly and re-run it in a **scratch copy** (`git archive HEAD` → scratch →
apply your diff → run there). The live tree is shared; your measurements must
be attributable.

### 6.2 Mutation proofs (each must turn its gate red **for the right reason**)

Run M1 and M2 yourself, in a scratch copy. M3–M6 are the **reviewer's**
attacks on the operator's lanes and the source; you state the expectations,
the reviewer demonstrates them.

- **M1 — the structural gate catches a reintroduced formula (F3-2).** In a
  scratch copy, restore the old expression at `fb.rs:268`. Gate 7's grep must
  return exactly one match again. (Non-vacuous: the grep is red before the
  fix, green after, red again under the mutation.)
- **M2 — the single formula is still host-pinned (F3-2).** In a scratch copy,
  change `mmpolicy::text_scale`'s `/ 640` to `/ 620`. `cargo test -p mmpolicy`
  must go red at
  `console_text_scale_matches_the_mirror_at_real_and_boundary_geometries` —
  proving the one remaining copy is machine-checked, and that the kernel (which
  now calls it) follows whatever `mmpolicy` says.
- **M3 — the whole-panel clear loses the assertion's teeth (F3-1, D-29's
  scope).** Replace `fb::clear_below_console_band(0x000000)` with
  `fb::clear(0x000000)` in a scratch copy. The reviewer shows, from
  `wmtest.rs:741-743`, that `pixel(0,0) = 0x000000` satisfies assertion 8
  **immediately** — before the console repaints the band — and predicts frame
  09's band going black (its SHA differing from `b2e2d8d7…` **inside rows
  0–399**). The operator's lane confirms. This is why D-29 forbids it.
- **M4 — the mirror-gated band source degenerates (F3-1, D-29's band
  source).** Compute the band from `fb::console_band_rows()` instead of
  `vga::dims()`. At the WM exit the mirror is off ⇒ band `None` ⇒ **nothing
  cleared** + the one diagnostic ⇒ the stale WM pixels survive ⇒ frame 09
  keeps the WM palette below the band (SHA ≠ `b2e2d8d7…`, rows ≥ 400
  non-black). Statically argued by the reviewer; the operator's lane confirms.
- **M5 — the latch de-latched (F3-3).** Replace `swap(true, Relaxed)` with
  `load(Relaxed)`. It compiles and prints per attempt. **No current lane can
  show it** — the ring-3 proof performs exactly one band refusal — so the
  once-per-boot property is established by the code and the compiler (an
  atomic RMW; the only caller runs with IF=0). The reviewer verifies by
  reading, and says so honestly rather than claiming a lane proof.
- **M6 — the `rows == 0` guard is load-bearing (F3-1).** Delete the guard.
  A zero-row console would make `mmpolicy::console_band_rows(w, h, 0)` return
  `Some(0)` ⇒ `fill_rect(0, 0, w, h, rgb)` = the forbidden whole-panel clear ⇒
  the same teeth loss as M3. (No current boot produces a zero-row console —
  `vga::dims()` maps a validated console — which is exactly why the guard must
  exist anyway: D-29 names `rows == 0` as the unknown-band case, and the
  helper must never guess.)

### 6.3 The operator's lanes (you do NOT run these)

`cargo xtask wmtest`, `smoke`, `smoke-user`, `smoke-install`, `desktoptest`,
`stdhello-test`, `smoke-git`, `smoke-production`, `smoke-ssh` are the
operator's, exclusively. Your report states their **expected** outcomes as
static arguments; the operator's runs confirm them.

- **`cargo xtask wmtest` — the lane F3-1 affects.** Frames **01–08**
  byte-identical to the baseline SHA table below (they are captured during the
  event loop, before the exit). Frame **09** (`09-returned-shell.ppm`,
  captured **after** `boot_proof` returns — `wmtest.rs:739`, after
  `wait_escape` and the shell's `WM_SHELL_OK`) **changes**: rows ≥ 400 become
  black. Expected SHA-256 **`b2e2d8d7ae8202f10656be842a97431c9e33f77f20cd0c4b87bf247f9e729b28`**
  (re-derived independently for this rewrite from the operator's baseline with
  rows ≥ 400 zeroed — it matches the review's prediction exactly). If your
  frame 09 differs, the difference must lie **only in rows ≥ 400 and those
  rows must be all black**; **any difference inside rows 0–399 means the clear
  touched the band** — D-29's scope is violated (the M3 signature). Assertion
  8 still passes: the predicted frame gives `pixel(0,0) = 0xAAAAAA`,
  `pixel(72,72) = 0x000000`.
- **`cargo xtask smoke-user`.** **39 entries / 37 `_OK` markers**
  (`xtask/src/main.rs:901-958`, re-derived); `gfx: window intersects the
  console band` appears **exactly once**, immediately before `USER_WINDOW_OK`.
- **`cargo xtask smoke`.** **27** markers, unchanged; **zero**
  `gfx: ring-3 compositor` lines (the plain lane's neutrality — the plain lane
  never reaches a window create, and the scale value is unchanged for every
  supported geometry).

**The baseline SHA-256 table** (the operator's post-B2c run,
`…/T/opencode/lane-b2f2-target/wmtest/`; byte-identical across six lane runs —
`lane-a1`, `lane-b1`, `lane-b1f2`, `lane-b2`, `lane-b2b`, `lane-b2f2`).
**There is no committed PPM baseline in the repository** — the operator's
evidence is the baseline; say so in the commit, never claim a committed one.

```
da41b776fe8d7895304d0d5478f0eff09aa4eb596fb7db5edc565a1a62eda784  01-initial.ppm
128449ac0aa51744e1017427a4d4a27fe3888d925ec9e1a90ea98a7162c8160e  02-cursor-moved.ppm
d28cf59873de3b9f2d59614c2be941ba3dc28144a1113b68c1106957c89715fe  03-focus-raised.ppm
9a9c4b6c86b60fb7b6eb7978194d3b55825c70a259aabc7ecbc03f9e3a8975f2  04-title-dragged.ppm
d1728f22393d921ed0b1b378a3160f6ba76bf4c95780d2f594a67813b3c4a503  05-clamped-top-left.ppm
4d773b56d1a51c5e6265da9dbb0d9a9a14f3786fc0dfe009f078acf670ad77cb  06-clamped-bottom-right.ppm
6c946ff1f29a7ebfc7466d502490f8ce9462ecce23d4bb8f9e78ad5d02521099  07-terminal-focused.ppm
980858138a12fba6d86be6493b7674f7a6900ef45762c2cb95b1c7af7f0eb9d0  08-terminal-typed.ppm
96c6d0fcbbf5bee38951b57bbec8d606f5cad52a47723617e6b4b77ef7decec4  09-returned-shell.ppm
```

---

## 7. The reviewer's attack list

1. **The clear's scope (D-29).** Mutate it to a whole-panel `fb::clear` (M3)
   and show the teeth lost: `pixel(0,0) = 0x000000` satisfies
   `wmtest.rs:741-743` before the console repaints. Confirm the delivered code
   clears `fill_rect(0, band, width, height - band, rgb)` only.
2. **The band's source (D-29).** Mutate the helper to use the mirror-gated
   `fb::console_band_rows()` (M4) and show the clear degenerating to the
   unknown-band case at the WM exit (mirror off, `wm.rs:244`) — nothing
   cleared, one diagnostic, the stale pixels surviving.
3. **The `rows == 0` case (M6).** Delete the guard; show that
   `mmpolicy::console_band_rows(w, h, 0)` is `Some(0)` and that the guard is
   what stands between a zero-row console and the forbidden whole-panel clear.
   Confirm the unknown-band path clears nothing, prints exactly one diagnostic
   (once per boot, its own latch), and returns normally.
4. **A second formula reintroduced in `fb.rs` (M1).** Show gate 7's grep going
   red, and that it is red for the right reason (the restored expression, not
   an unrelated match).
5. **The `None` ⇒ `flush_full`-from-row-0 consequence.** Confirm no new `None`
   source was added: `fb::console_band_rows()`'s `None` set is exactly the
   benign one (no framebuffer / mirror off / no console / `rows == 0` /
   mmpolicy overflow), and `compositor.rs:867`'s `unwrap_or(0)` is untouched.
6. **The two one-time latches are independent.** The handoff-skip latch
   (`kernel/src/fb.rs`) and the band-refusal latch
   (`kernel/src/userland/gfx_window.rs`) are separate statics; neither gates
   the other; each fires at most once per boot. Confirm no shared static and
   no reuse of the compositor's `BACK_BUFFER_TAKEN`.
7. **A fourth PPM expectation (frame 09).** Confirm frames 01–08 are captured
   strictly before the event loop ends (so the clear cannot move them), that
   frame 09 is captured **after** the exit (`wmtest.rs:739`), and that the
   delivered frame-09 expectation is the predicted SHA `b2e2d8d7…` — with the
   band-difference diagnostic for any deviation.
8. **The F3-3 latch under its real conditions.** `swap` is an atomic RMW — can
   it print twice under any interleaving? (The `int 0x80` path runs with IF=0,
   single ring-3 process; there is no preemption inside the handler. The latch
   must still be correct *as if* there were.) Confirm the `EINVAL` refusal is
   unchanged and still fires on every attempt.
9. **Scope.** Did anything outside the three authorised files change? Did any
   lane's marker expectations move (39/37 smoke-user, 27 smoke)? Did the
   commit carry another slice's hunks (D-28)?

---

## 8. STOP-and-report — do not improvise around these

1. `mmpolicy::text_scale` is not `pub`, or its signature changed, or
   `mmpolicy/**` needs any edit at all. (It is `pub` today, verified.)
2. The clear cannot be placed after `with_compositor` returns without changing
   that function's contract (e.g. its signature or `Option` semantics changed).
3. `vga::dims()` is not `pub`, or its tuple order is no longer `(cols, rows)`.
4. You find the handoff clear is **unsafe** at the WM exit (the framebuffer
   not live, the mirror not off, or something presenting afterwards).
5. A gate fails for a reason **inside your three files** that you cannot
   identify and fix in one pass — report the failure verbatim instead of
   restructuring around it.
6. `git status` shows one of your three files modified by another slice at
   commit time — sequence behind it (D-28); never sweep another slice's hunks.
7. Anything outside §4's table seems necessary — including a lane change, a
   `wmtest` change, a new test file, or a docs edit.

---

## 9. The commit contract

One conventional commit, e.g.
`fix(gfx): close B2c's panel-handoff, scale-drift and refusal-spam F3s (B2d)`.
**Explicit paths only** — `git add` / `git commit --` the three files of §4;
the commit must carry **only** this slice's hunks (D-28). **Never
`git commit --amend` on the shared branch** — add a new commit instead. Do not
push. Git identity `Luis Zambrano <luiszamb@gmail.com>`, GPG key
`CB1299043CCBC609` (`commit.gpgsign=true` is configured — verify with
`git log -1 --show-signature`).

The body must record:

- each F3 and what it now does;
- the **below-the-band-only** argument for F3-1 (why not whole-panel: it would
  make `wmtest`'s assertion 8 vacuous — D-29) and the band source
  (`mmpolicy::console_band_rows` + `vga::dims()`, not the mirror-gated helper;
  the `rows == 0` guard);
- the **thin-call** argument for F3-2 (why not a runtime check: the duplicate
  would survive and the new `None` could break the band partition via
  `compositor.rs:867`; with the thin call the drift is closed structurally and
  `mmpolicy` is unchanged);
- the **once-per-boot** argument for F3-3, the **count decision** (print once,
  no count — with the rejection of the power-of-two cadence recorded), and
  that the "second attempt is silent" property is established by the code and
  the compiler, not by a lane;
- **the author**, and **the reviewer: pending — a cross-model review by a
  model that did not author the slice is required before "verified"** (D-13);
- the explicit statement **"no Docker/QEMU lane was run by the author"** (the
  operator owns them);
- the PPM expectation in its honest form: **no committed baseline exists — the
  operator's lane evidence is the baseline**; frames 01–08 byte-identical to
  the SHA table; frame 09's predicted SHA `b2e2d8d7…` with the
  band-difference diagnostic;
- the mutation proofs you ran (M1, M2) with their exact outputs, and the
  grep's before/after;
- every gate's **exit code and count**, stating which tree (live or scratch)
  each was measured on;
- the marker counts (39 entries / 37 `_OK` smoke-user; 27 smoke) as
  expectations for the operator's lanes.

---

## 10. Report

Return concisely:

1. the commit SHA and the exact paths committed;
2. what each of the three F3s now does (one paragraph each);
3. the below-band / thin-call / once-per-boot arguments, including the count
   decision and the `rows == 0` guard;
4. every gate's exit code and count, and **which tree** each came from (live
   or scratch), including the fmt/clippy caveats of §6.1 if they applied;
5. the mutation proofs you ran (M1, M2) with their outputs, and gate 7's
   before/after grep;
6. the frame-09 and marker-chain expectations you are handing the operator,
   stated as static arguments (you ran no lane);
7. whether anything outside §4's three files changed (it must not have);
8. anything you could not verify, and every anchor that moved under you
   between your read and your commit.

---

## 11. Anchor notes — corrections found while re-deriving the review

Every anchor in §2–§7 was re-derived against the live tree at `7630d72` and
resolves exactly as cited, with three exceptions, all in the *review's own
evidence* rather than in the code:

1. **The review's frame-09 baseline SHA has a one-character transcription
   error.** The review's table prints `96c6d0fc`**`bc`**`f5…`; the file's true
   SHA-256, verified twice (Python `hashlib` and `shasum -a 256`), is
   `96c6d0fc`**`bb`**`f5bee38951b57bbec8d606f5cad52a47723617e6b4b77ef7decec4`.
   The table in §6.3 carries the corrected value. The review's **predicted**
   post-fix SHA (`b2e2d8d7…`) was re-derived from the same file and matches
   exactly.
2. **The review's pixel-audit phrasing over-summarises one number.** "512 000
   of 512 000 non-black pixels carrying the WM's palette" is right about
   *non-black*; the five *named* WM colours account for 508 624 of them, the
   remaining 3 376 being the WM's shadow/highlight tones. §2.1 states both.
3. **The review's workspace-clippy summary is incomplete.** It reports the
   pre-existing `user/hello` failure "only"; the kernel's host-built targets
   also fail (pre-existing since `cd55cc1`, 2026-11-22 — the D-11 shape:
   `vec!` in `kernel/src/userland/elf.rs:309` under `#[cfg(test)]` at `:279`).
   Gate 6 states the full expectation and the invariant that matters (no
   diagnostic points into this slice's files).

One scoping note: the rewrite brief's collision paragraph named
`kernel/src/vga.rs` in this slice's file scope; the design (D-29 and the
review's prototype, which this packet follows) does **not** modify it — it is
a read-only anchor and sits on §4's not-touch list with the reason.
