# Stage B2d — close B2c's three F3 findings (panel handoff, scale drift, refusal spam)

**Status:** **third pass, 2026-12-04 — rewritten after the r3 review.** The design is unchanged: it
implements **D-29**. Authors: original packet Kimi K3.1 Pro, rewrite GLM-5.3-Flash, corrections
`opencode/deepseek-v4.1-flash-free` (D-36) and **`opencode-go/deepseek-v4.1-flash` (DeepSeek V4.1 Flash
1017, D-39)**. r3 review: **MiniMax-M3.1-Flash — READY-WITH-FIXES, 0 F1 / 1 F2 / 5 F3**, applied here.
**Every anchor was re-derived at HEAD `63a9b37`** (three docs-only commits after the last code commit
`54e76cf`; the Rust tree is byte-identical to it). Earlier drafts and the full review evidence live in this
file's git history.

**Context — D-40 (ratified 2026-12-04) changes the surroundings, not this slice.** Packet 31's **G2–G5 are
superseded** by the tab-shell gates; Phase 1 is **keyboard-first**; the **ABI block extends beyond 60** (61+,
per-slice, ratified before landing — an amendment to D-15). The desktop's terminal tab and `USER_SHELL_OK`
are removed per-slice; **this packet runs none of those lanes**.

**Routing.** Code **GLM-5.3-Flash** (D-30); review by a non-author (D-13) — **Kimi K3.1 Pro**, fallback
**MiniMax-M3.1-Flash** → Laguna (D-31). **The operator's Docker/QEMU lanes are exclusive to the operator**.

---

## 0. What this is

Closure of B2c's three open **F3** findings:

- **F3-1** — the `wm` exit leaves the WM's final frame visible **below** the console band: the operator's
  baseline (`…/lane-b2f2-target/wmtest/09-returned-shell.ppm`) has **512 000 / 512 000** non-black pixels in
  rows 400–799. Visible in the evidence, not inferred.
- **F3-2** — the glyph-scale rule is **duplicated** between `kernel/src/fb.rs` and `mmpolicy`, and the drift
  is invisible to every host gate.
- **F3-3** — the band refusal prints one unbounded serial line per attempt, drivable from CPL3 in a loop.

**Not in scope:** B2c's partition (`80c5fde`), any `mmpolicy` change, a new syscall, a new test file, a lane
run, `user/**`, `xtask/**`. **Not closed here:** GMA950/sky2 real-hardware validation, the AHCI
write-round-trip proof, a lane demonstration of "the second refusal is silent" (needs `user/net/**`), and
any `wmtest`/`smoke*`/`desktoptest` run.

## 1. Preconditions

| # | Must already be true | Why |
|---|---|---|
| 1 | B2c's partition is landed (`80c5fde`, B2b `2ad9807`): the mirrored console owns `0..console_rows*8*scale`, the compositor every row below; `vga::clear_screen` → `fb::clear_band` (`vga.rs:361`); `flush_full` starts at the band (`compositor.rs:867`); an in-band create is `EINVAL`; the arithmetic lives in `mmpolicy` (`text_scale` `:347`, `console_band_rows` `:358`, `client_frame_avoids_console_band` `:377`). **Do not touch it.** | the partition this slice hands back |
| 2 | The WM proof and its lane exist (`kernel/src/gfx/wm.rs`, `cargo xtask wmtest`), with frame 09 and assertion 8 (`wmtest.rs:741-743`) | what F3-1 is measured against |
| 3 | **D-29** is settled: below-band clear from `mmpolicy::console_band_rows(width, height, vga::dims().rows)` — **not** the mirror-gated `fb::console_band_rows()`; unknown band clears nothing + one diagnostic; the scale becomes a thin call; `mmpolicy` unchanged | this packet implements D-29 |
| 4 | **D-28**'s shared-file protocol; **`git status` at commit time is the only authority** (at `63a9b37`: only the untracked briefs 41/42 are expected beside this packet) | your commit carries only your hunks |
| 5 | **D-12 / D-13**: host-testable policy lives in `mmpolicy`; nothing is "verified" without a review by a model that did not author it | gate discipline |

## 2. The defect inventory

### 2.1 F3-1 — the WM's final frame survives below the band

- `kernel/src/fb.rs:355-359` — `clear(rgb)` clears the **whole** panel (only caller `fb::init`, `:282`);
  `clear_band` (`:363-370`) only the band (only caller `vga::clear_screen`, `vga.rs:361`).
- `kernel/src/gfx/wm.rs:241-272` — `boot_proof`: `fb::disable_mirror()` at `:244`; the closure inside
  `with_compositor` (`:247`) ends with `run_event_loop(compositor)` as its **tail expression** (`:269`), then
  `.ok_or(WmError::BackBufferUnavailable)?` (`:271`). **No exit path clears the panel.** `present()` is
  `render()` + `flush_full()` (`compositor.rs:494-497`), called at `wm.rs:182`, `:254`, `:325`.
- `main.rs:472-516` — after `boot_proof` (`:480`) returns, **both** paths reach `shell::run_bare` →
  `run_inner` (`shell.rs:181-192`), whose first act is `fb::enable_mirror()` (`:183`), repainting the band
  (`vga.rs:399` → `fb::maybe_repaint` → `repaint_all`); nothing clears below it.

The operator's baseline, 1280×800 P6, re-measured for this pass:

| Region | Content |
|---|---|
| rows 0–399 (the band, `25·8·2`) | **only** `0x000000` (437 276 px) and `0xAAAAAA` (74 724 px) — the console's background + glyphs, **zero** WM colours |
| rows 400–799 | **512 000 / 512 000 non-black**; 508 624 in five named WM colours (`0x17324A` desktop 398 740, `0xE7E2D5` content 86 040, `0x21445F` run bar 12 420, `0x465565` inactive title 8 800, `0x9CB2C5` border 2 624); 3 376 in the shadow tones (`0x252A30`, `0xF4F7FA`, `0xFFFFFF`) |

`pixel(0,0) = 0xAAAAAA`, `pixel(72,72) = 0x000000`: **the WM's frame survives below the band.**

### 2.2 F3-2 — the scale rule is duplicated, and the drift is invisible

- `kernel/src/fb.rs:268` — `let scale = (width / 640).min(height / 400).clamp(1, 2);` — `Fb.scale`, the value
  `fb::cell` uses for the glyph footprint (`fb.rs:386`).
- `mmpolicy/src/lib.rs:347-351` — `text_scale(w, h)`: the **same** expression, called by
  `mmpolicy::console_band_rows` (`:358-367`), which `fb::console_band_rows` (`fb.rs:342-352`) invokes at
  `:351`. **The kernel recomputes the scale instead of using the live one that drives `cell`.** A
  whole-kernel grep (`/ 640`, `/ 400`, `clamp(1, 2)`) finds **exactly one** copy (`fb.rs:268`).

**The drift is invisible:** mutating `fb.rs:268` (`height / 400` → `height / 360`) left **both**
`cargo xtask check` and `cargo test -p mmpolicy` green — the kernel is never host-tested (D-11). A runtime
self-check would be worse: it adds a **new `None` source**, and `compositor.rs:867` is
`crate::fb::console_band_rows().unwrap_or(0)` — a `None` band starts `flush_full` at row 0, so the compositor
writes **into** the console's band. D-29 rejects that design.

**An overflowing console geometry is a hazard, not a benign absence.** `fb::console_band_rows()` returns
`None` on **five** causes; four are benign. The fifth — `mmpolicy`'s checked multiplies
(`mmpolicy/src/lib.rs:364-365`) — is **latent, not live**: its only production caller (`fb.rs:351`) feeds
`rows` from `vga::dims()`, whose rows come from the bootloader tag as a `u32` or the hardcoded 80×25, so
`rows * 8 * scale` fits a 64-bit `usize` by ≈2³²; only the host test drives it (`policy.rs:1280-1298`). **The
`None` arm that *does* fire today is mirror-off**: `fb::console_band_rows()` returns `None` at `fb.rs:343-345`
while the WM holds the mirror off (`wm.rs:244`), and `unwrap_or(0)` then flushes from row 0 — which is *why*
the band holds WM pixels at the exit. That fail-open is a **pre-existing hazard in the compositor's commit
point** and **this slice does not fix it** (the helper only refuses to *clear*, §3.1); the invariant this
packet owns is narrowed to: its helper must never *add* a `None` source. **Separate slice:** proposed brief
`docs/agent-briefs/44-compositor-flush-fail-open.md` (make `flush_full` distinguish "no band ⇒ flush the whole
frame" from "unknown band ⇒ refuse", `CompositorError`); its brief must state the overflow is **latent** and
the live arm **mirror-off**.

### 2.3 F3-3 — the band refusal prints unbounded serial output

`kernel/src/userland/gfx_window.rs:186-189`:

```rust
if !client_frame_avoids_console_band(&geometry, crate::fb::console_band_rows()) {
    serial_println!("gfx: window intersects the console band");
    return Err(EINVAL);
}
```

It is the only `serial_println!` in the ring-3 syscall path a CPL3 process can drive **per attempt**. Every
other refused create in the ring-3 proof fails **earlier** in `sys_create`'s validation order — zero handle
`user/net/src/window.rs:111-114`, never-mapped `:131-134`, sub-minimum `:148-151` — or is below the band; the
**deliberate band refusal** (`:121-124`, `BAND_Y = 8` at `:31`) is the **first** the lane performs, confirmed
by the operator's log (`…/lane-logs-matrix/smoke-user.log:217-218`: the line appears **exactly once**,
immediately before `USER_WINDOW_OK`).

## 3. The design (D-29)

### 3.1 F3-1 — clear **below the band only**, at the WM exit, on every path that could have flushed

**D-29 settles the scope: below the band, never the whole panel** — on three grounds the lane can exhibit:
**(1) mandate** — the helper owns the rows the console does *not* own; **(2) write bound** — ≈3.9 MiB
instead of 4 MiB; **(3) no transient black band** — a whole-panel clear erases the console's band content
until the next repaint, a real regression if a repaint is throttled (`fb.rs:426-437`).

**The assertion-8 weakening is *static*, not a lane signature.** A whole-panel clear sets `pixel(0,0) =
0x000000`, which satisfies `wmtest`'s assertion 8 (`wmtest.rs:741-743`: `pixel(0,0) != Some(DESKTOP_RUN)`
**and** `pixel(72,72) != Some(TITLE_ACTIVE)`, `DESKTOP_RUN = 0x21445F` at `:30`, `TITLE_ACTIVE = 0x2266AA`
at `:32`) **whether or not the console ever repainted** — it would stop proving the mirror took the band
over.

**The lane cannot show it.** `serial_print!` mirrors to VGA **before** the UART write (`serial.rs:133`);
`shell.rs:183` calls `fb::enable_mirror()` (`fb.rs:164`), setting `NEED_REPAINT` (`:167`), and the shell's
**first** post-`enable_mirror` print (`SHELL_OK`, `shell.rs:185`) drives `maybe_repaint` (`fb.rs:426`) →
`repaint_all` (`fb.rs:459`) over **every** console cell: the 80×25 console at scale 2 is exactly the 1280×400
band, and `LAST_REPAINT_MS` is 0, so the throttle cannot skip it. `wmtest` captures frame 09 only **after**
`wait_exact_line("WM_SHELL_OK")` (`wmtest.rs:736`, capture `:739`). Measured: between frames 08 and 09 **511
974 of 512 000 band pixels change while zero pixels in rows ≥ 400 change** — so a whole-panel `fb::clear`
blacks the band at the exit and the **same** repaint restores it from the **same** buffer ⇒ **frame 09 is
byte-identical to the fixed frame `b2e2d8d7…`**; M3 is **not lane-observable** (§6.2).

**The band's source: not the mirror-gated helper** (it is `None` while the mirror is off, and at the WM exit
the mirror **is** off, `wm.rs:244`). The helper calls **`mmpolicy::console_band_rows(width, height, rows)`**
with `rows` from **`vga::dims()`** (`vga.rs:260-268`). **Trap:** `dims()`'s doc comment (`vga.rs:255`) says
"`None` when it is off", but the **code is not mirror-gated** (`:260-268`) — depend on the **code**, and do not
"fix" the comment into a mirror gate.

**New helper in `kernel/src/fb.rs`** (`fill_rect` is private to `fb.rs`):

```rust
/// The WM-exit handoff: clear every row the mirrored console does not own,
/// leaving the band to the console's next repaint. Band from
/// `mmpolicy::console_band_rows` + `vga::dims()` — NOT the mirror-gated helper;
/// any unknown band ⇒ skip + one diagnostic; no framebuffer ⇒ nothing new.
pub fn clear_below_console_band(rgb: u32) {
    let Some(f) = fb() else { return };
    let Some((_, rows)) = crate::vga::dims() else {
        skip_handoff_clear();
        return;
    };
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

/// One diagnostic per boot, and never a guess.
fn skip_handoff_clear() {
    static SKIPPED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !SKIPPED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!("fb: handoff clear skipped (no console band)");
    }
}
```

**The no-framebuffer branch is deliberately silent** (r2's F3-1): nothing cleared, **no new line** (reported
once at boot by `fb::status_marker`'s `FB_OK (text mode)`, `fb.rs:403-409`, text branch `:407`), **no
diagnostic state pinned** — the handoff latch is **not** consumed. The WM lane cannot reach it (`wm.rs:245`).
**Both snippets are `rustfmt --edition 2024 --check`-clean.**

**The call site in `kernel/src/gfx/wm.rs`** — the clear runs on **every** path that could have flushed:
`present()` is `render()` + `flush_full()` (`compositor.rs:494-497`), so `present()` at `wm.rs:182` has
written pixels before a `SceneMismatch` (`:251-253`) or `ReadbackMismatch` (`:255-257`) can return, and the
event loop flushes at `:325`; the only earlier returns (`:245`, `:246`) cannot have flushed.

```rust
let result = with_compositor(|compositor| {
    // ... unchanged through `run_event_loop(compositor)` ...
});
// The WM has surrendered the panel: every flushing path reaches here.
fb::clear_below_console_band(0x000000);
result.ok_or(WmError::BackBufferUnavailable)?
```

**Constraints.** (a) **Do not** touch `vga::clear_screen`, `fb::clear_band` or `fb::console_band_rows`. (b)
The write is bounded by the back-buffer geometry, **not** `MAX_PIXELS` (`fb.rs:26` is `4 * 1024 * 1024`
**pixels**): `install_compositor` refuses a panel wider or taller than the back buffer (`gfx/mod.rs:59-65`,
arms `:61-62`), with `BACK_BUFFER_WIDTH = 1280` (`compositor.rs:22`) and `BACK_BUFFER_HEIGHT = 800`
(`gfx/mod.rs:17`), so the clear writes at most **`1280 * 800 * 4 = 4 096 000 B` (≈ 3.9 MiB)** — safe there:
the framebuffer is live (`wm.rs:245`), the mirror is off, and nothing presents after `boot_proof` returns
(`main.rs:491-497`, `load.rs:292-295`). If it is **not** safe, STOP (§7). (c) The **unknown-band** case
(`rows == 0`, no console, **overflow — unproven, not benign**) clears **nothing** and prints the one
diagnostic.

### 3.2 F3-2 — the glyph scale becomes a **thin call** into `mmpolicy`

Replace `kernel/src/fb.rs:268` with:

```rust
// The glyph-scale rule lives in `mmpolicy` (host-testable, D-12). The
// kernel calls it; it does not keep a second copy that could drift.
let scale = mmpolicy::text_scale(width, height);
```

**Why, and not a runtime comparison (D-29):** one formula, in the crate D-12 names — no second formula to
mutate, so the drift class is closed, not merely detected. The consequence it removes is a
**band/glyph-footprint mismatch**: `mmpolicy`'s scale sets the band (`mmpolicy/src/lib.rs:363`), the kernel's
`Fb.scale` (`fb.rs:268`) sets the glyph cells (`fb.rs:386`) — two copies let glyphs fit cells that no longer
match the reserved band. (The earlier "removes a `None` for a scale reason" claim was **vacuous** —
`fb::console_band_rows()` never consulted the kernel's scale — and is deleted; the adjacent claim stands: the
*rejected* self-check **would** have added a `None` source.)

**No `mmpolicy` change** (`text_scale` is `pub`, same signature); **no new host test** (pinned by
`console_text_scale_matches_the_mirror_at_real_and_boundary_geometries`, `policy.rs:1252`); **no behaviour
change** (`text_scale(1280, 800) = 2`).

### 3.3 F3-3 — the band refusal's diagnostic is latched once per boot

In `kernel/src/userland/gfx_window.rs`, at the band check (`:186-189`), keep the refusal and latch the print:

```rust
if !client_frame_avoids_console_band(&geometry, crate::fb::console_band_rows()) {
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

**The count decision (the review left it open): print once per boot, no count.** (1) A one-line-per-boot
latch cannot carry a meaningful count (always 1) and **no ABI path exposes one**; a count needs a new syscall
— **D-40** now allows numbers beyond 60, but this slice assigns none (each is its own ratified D-15
amendment). (2) An `AtomicU32` on a power-of-two cadence is log-bounded but no longer one line per boot (up to
32) — the spam F3-3 removes. (3) A flood collapses to one line; its *presence* is the signal.

**The lane evidence is preserved.** The ring-3 proof performs **one** band refusal
(`user/net/src/window.rs:121-124`) and it is the first, so the latch's first print is that line, before
`USER_WINDOW_OK`. "The second attempt is silent" **cannot be shown in a lane** without editing `user/net/**`;
it rests on the code and compiler (`swap` is an atomic RMW). **The two one-time latches are independent** —
separate statics; the first draft's F3-2 mismatch diagnostic no longer exists.

## 4. Files you may touch, and no others

| File | Why |
|---|---|
| `kernel/src/fb.rs` | F3-2's thin call (`:268`); F3-1's `clear_below_console_band` + its latch |
| `kernel/src/gfx/wm.rs` | F3-1's exit clear, after `with_compositor` returns (`:270-271`) |
| `kernel/src/userland/gfx_window.rs` | F3-3's once-per-boot latch (`:186-189`) |

**Not** `kernel/src/vga.rs` (its `dims()`, `clear_screen`, `mirror` are load-bearing **read-only anchors** —
`fb.rs` already calls `crate::vga::dims()`), **not** `mmpolicy/**`, **not** `gfx/compositor.rs`, **not**
`userland/{console,gfx_event,gfx_surface,mm}.rs`, **not** `user/**`, **not** `xtask/**`, **not** `docs/**`,
**not** the root `Cargo.toml`/`Cargo.lock`. If anything outside the three files must change, **stop and
report**.

**Collisions (at `63a9b37`).** The former in-flight set is **committed** — D1b-F1 (`54e76cf`), UAL-6
(`2e32c44`, `dc2a7b8`, `07cc21e`, `8d9ba23`, `674a3ec`) — and **this slice's three files collide with none of
them.** Verify at commit time (D-28): another slice's modification in one of them ⇒ STOP (§7).

## 5. The fail-closed matrix

| Violation | What must happen |
|---|---|
| The handoff clear is **whole-panel** (D-29 violated) | Forbidden. Only `fill_rect(0, band, f.width, f.height - band, rgb)`. The teeth loss is the **static** assertion-8 property (§3.1), not a lane difference (M3). |
| The band comes from the **mirror-gated** `fb::console_band_rows()` | Forbidden: mirror off at the exit (`wm.rs:244`) ⇒ `None` ⇒ nothing cleared + one diagnostic ⇒ the stale WM pixels survive (M4). |
| `rows == 0` reaches `mmpolicy::console_band_rows` | It returns `Some(0)` ⇒ clearing from row 0 = the forbidden whole-panel clear. The guard is **load-bearing** (M6). |
| A second scale formula appears in `kernel/src` | Gate 7's grep goes red: the kernel calls `mmpolicy::text_scale` and keeps no copy (M1); a drift is **unrepresentable** and the one formula stays host-pinned (M2). |
| The band refusal prints more than once per boot | The latch is an atomic RMW; the losers see `true`. The refusal (`EINVAL`) is **unchanged** and visible on **every** attempt (M5). |
| The unknown-band case (no console, `rows == 0`, **overflow**) **or no framebuffer at all** | Clears **nothing**, prints **one** diagnostic (`fb: handoff clear skipped (no console band)`) — or **nothing new** when there is no framebuffer at all (boot already printed `FB_OK (text mode)`), and the latch is **not** consumed there. Overflow is **unproven, not benign** (§2.2). |
| The clear is skipped on an early path (`SceneMismatch` / `ReadbackMismatch`) | Forbidden. The clear sits **after** `with_compositor` returns, so every path that could have flushed reaches it (§3.1). |

## 6. The gates

### 6.1 Host gates (you run these; every count names its tree)

Counts below were **measured at HEAD `63a9b37`** (Rust tree == `54e76cf`); re-measure on **your** tree and
report the number **and** `git rev-parse --short HEAD` plus dirtiness.

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo xtask check` | **0** (fmt + clippy host *and* kernel target + host tests + ring-3 builds + cross-build + ISA scan). **Not measured here** — it needs Docker; you measure it and record the tree. |
| 2 | `cargo test -p mmpolicy` | **0** — **87** at `63a9b37`: 78 `policy` + 4 `std_caps` + 4 `surface_span` + 1 doctest; `console_text_scale_matches_the_mirror_at_real_and_boundary_geometries` (`policy.rs:1252`) among them. |
| 3 | `cargo test -p xtask` | **0** — **122** at `63a9b37`: 114 bin + 8 `elf_hostile`. (The first draft's 98/101 is stale.) |
| 4 | `cargo fmt --all -- --check` | **0** — **green at `63a9b37`**. Your three files must individually pass `rustfmt --edition 2024 --check`; **never run a writing `cargo fmt` in the shared tree**. |
| 5 | `git diff --check` | **0** (whitespace-clean). |
| 6 | `cargo clippy --workspace --all-targets -- -D warnings` | Exits **101**, **pre-existing**: `user/hello` ("unwinding panics are not supported without std") and the kernel's host-built targets (D-11 — `vec!` at `kernel/src/userland/elf.rs:309` under `#[cfg(test)]` `:279`, plus the duplicate `panic_impl`). **Invariant: no diagnostic may point into your three files.** |
| 7 | `git grep -n "/ 640\|/ 400\|clamp(1, 2)" -- kernel/src` (BRE, **no `-E`**: with it each `\|` is a literal pipe and the gate is vacuously green) | **No matches** after the fix; before it, exactly one line (`fb.rs:268`) — that makes the gate non-vacuous. |

If a gate fails on another slice's file, re-run it in a **scratch copy** (`git archive HEAD` + your diff).

### 6.2 Mutation proofs (each must go red **for the right reason**)

Run M1 and M2 yourself in a scratch copy. M3–M6 are the **reviewer's** attacks.

- **M1 — the structural gate catches a reintroduced formula (F3-2).** Restore the old expression at
  `fb.rs:268`: gate 7's grep must return exactly one match again (red → green → red).
- **M2 — the single formula stays host-pinned (F3-2).** Change `mmpolicy::text_scale`'s `framebuffer_width /
  640` to `/ 700`: `cargo test -p mmpolicy` must go **red**. **Measured at `63a9b37`:** three tests fail —
  `…_text_scale_matches_the_mirror…` (`policy.rs:1253`, `left: 1, right: 2`),
  `…console_band_matches_real_geometries…` (`:1270`, `left: Some(200), right: Some(400)`) and
  `…refuses_each_multiplication_overflow…`. **`/620` is NOT a mutation — measured green** (87/87):
  `1280/620 = 2`. Never report a green value as a red proof.
- **M3 — the whole-panel clear (F3-1). NOT LANE-OBSERVABLE.** Replace `fb::clear_below_console_band(0x000000)`
  with `fb::clear(0x000000)`: **expect frame 09 to be byte-identical to the fixed build (`b2e2d8d7…`)`,
  because the shell's post-`enable_mirror` repaint restores the band from the same buffer (§3.1). The
  reviewer's proof is **code-reading**: the delivered call must be `fill_rect(0, band, f.width, f.height -
  band, rgb)` and nothing wider. The *static* argument stands, and **D-29 stands on the mandate, the write
  bound and the transient black band**, not on a lane signature.
- **M4 — the mirror-gated band source degenerates (F3-1).** Compute the band from `fb::console_band_rows()`:
  mirror off ⇒ `None` ⇒ nothing cleared + one diagnostic ⇒ frame 09 keeps the WM palette below the band.
- **M5 — the latch de-latched (F3-3).** Replace `swap(true, Relaxed)` with `load(Relaxed)`: it compiles and
  prints per attempt. **No lane can show it** (one refusal per proof), so the property rests on the code and
  the compiler; the reviewer verifies by reading and says so honestly.
- **M6 — the `rows == 0` guard is load-bearing (F3-1).** Delete it: `console_band_rows(w, h, 0)` is `Some(0)`
  ⇒ `fill_rect(0, 0, w, h, rgb)` = the forbidden whole-panel clear. No boot produces a zero-row console —
  which is why the helper must never guess.

### 6.3 The operator's lanes (you do NOT run these)

`cargo xtask wmtest`, `smoke`, `smoke-user`, `smoke-install`, `desktoptest`, `stdhello-test`, `smoke-git`,
`smoke-production`, `smoke-ssh` are the operator's, exclusively; your report states their **expected**
outcomes as static arguments.

- **`wmtest` — the lane F3-1 affects.** Frames **01–08** byte-identical to the table below. Frame **09**
  (captured **after** `boot_proof` returns — `wmtest.rs:739`, after `wait_escape` and `WM_SHELL_OK`) **changes**:
  rows ≥ 400 become black. Expected SHA-256
  **`b2e2d8d7ae8202f10656be842a97431c9e33f77f20cd0c4b87bf247f9e729b28`** (re-derived for this pass from the
  baseline with rows ≥ 400 zeroed). Any deviation must lie **only** in rows ≥ 400, all black; a difference
  inside rows 0–399 means the console's repaint was skipped or the clear ran after it — **not** an M3 signature
  (M3 is lane-invisible, §6.2). Assertion 8 still passes: `pixel(0,0) = 0xAAAAAA`, `pixel(72,72) = 0x000000`.
- **`smoke-user`.** **39 entries / 37 `_OK`** (`xtask/src/main.rs:905-958`; non-`_OK`: `gfx: ring-3 compositor
  installed` and `USER_EVENT_WAITING`; `USER_SHELL_OK` is still listed at `63a9b37` — D-40 removes it later).
  `gfx: window intersects the console band` appears **exactly once**, before `USER_WINDOW_OK`.
- **`smoke`.** **27** markers, unchanged; **zero** `gfx: ring-3 compositor` lines (the plain lane never creates
  a window, and the scale is unchanged for every supported geometry).

**The baseline SHA-256 table** (operator's post-B2c run, `…/lane-b2f2-target/wmtest/`, byte-identical across
six lane runs; **no committed PPM baseline exists** — say so in the commit):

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

## 7. STOP-and-report — do not improvise around these

1. `mmpolicy::text_scale` is not `pub`, its signature changed, or `mmpolicy/**` needs any edit.
2. The clear cannot be placed after `with_compositor` returns without changing that contract.
3. `vga::dims()` is not `pub`, or its tuple order is no longer `(cols, rows)`.
4. The handoff clear is **unsafe** at the WM exit (framebuffer not live, mirror not off, something presenting).
5. A gate fails **inside your three files** and you cannot fix it in one pass — report it verbatim.
6. `git status` shows one of your three files modified by another slice — sequence behind it (D-28).
7. Anything outside §4's table seems necessary — a lane change, a `wmtest` change, a new test file, docs.

## 8. The commit contract

One conventional commit, e.g. `fix(gfx): close B2c's panel-handoff, scale-drift and refusal-spam F3s (B2d)`.
**Explicit paths only** — the three files of §4, nothing else (D-28). **Never `git commit --amend`** on the
shared branch; do not push. Identity `Luis Zambrano <luisezamb@gmail.com>`, GPG key `CB1299043CCBC609`
(`commit.gpgsign=true`; verify with `git log -1 --show-signature`).

The body must record: each F3 and what it now does; the **below-band-only** argument (mandate, write bound,
transient black band — and that the assertion-8 weakening is *static*, **not** a lane signature) with the band
source (`mmpolicy::console_band_rows` + `vga::dims()`, the `rows == 0` guard, the `dims()` doc/code mismatch);
the **thin-call** argument (structural tie; the real consequence is a band/glyph mismatch, not a `None`
source); the **once-per-boot** and count decisions, and that "second attempt is silent" rests on code and
compiler, not a lane; **the author** and **the reviewer (pending — a non-author cross-model review is required
before "verified", D-13; Kimi K3.1 Pro of record, D-30)**; **"no Docker/QEMU lane was run by the author"**; the
PPM expectation honestly (no committed baseline; 01–08 byte-identical; 09 = `b2e2d8d7…`, **and M3 produces no
lane difference**); M1/M2 with exact outputs and gate 7's before/after; every gate's **exit code, count and
tree**; the frame-09 and marker expectations as static arguments; and anything you could not verify.
