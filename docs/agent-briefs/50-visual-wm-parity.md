# Packet 50 — visual modernization: WM parity in tabs ("el X Window Manager, pero en pestañas")

**Author:** GLM-5.3-Flash (D-30 packet author). **Format:** D-47 feature packet — one
author, tests with the code, 3–5 increments, ONE cross-model review of the whole diff.
**Status:** draft for the operator's §6 answers (and the Mistral brief critique) before dispatch.

**Anchor note.** Every `file:line` was read at working-tree HEAD `98bc2fe` (2026-12-06).
Mid-session the D-56 split moved `user/*` + `userlib/` to the sibling repository
`../userland` (commit `49fd62e` there); every ring-3 anchor was **re-read at the new
paths after the move — line numbers identical** (a pure move). Ring-3 paths are written
`userland:user/…`, kernel paths `kernel/src/…`; in this checkout the same files are
readable at `vendor/userland/user/…` (the gitignored copy that
`lane_common::userland_root` auto-syncs from the sibling), so the two spellings are one
source. **No lane was run by this author** —
every lane claim in §2/§3 is a plan. A **delta pass** re-read every anchor against the
live tree at `df54007` (2026-12-07): the two drifted anchors are corrected below
(`xtask/src/build.rs` tabshell cap, the HMP `mouse_move` precedent), and the shared
crate's post-D-56 home is pinned in §2. The tree carries another slice's in-flight edits
(`kernel/src/userland/socket.rs`, the D-56 move itself); this packet touches only its own file.

## §0 Scope — the WM parity deliverable, the windows are tabs

The desktop stops looking like a DOS box and reaches D-44's quality bar ("match or beat
the lightweight WM … a GUI that 'works' but looks like a demo is **not accepted**")
**without a GPU driver**. **Framing verified:** every pixel today is written by software
loops over the framebuffer (`kernel/src/gfx/surface.rs`, `userland:user/gpui/src/canvas.rs`);
no GPU/3D path exists anywhere in the tree, and none is needed — the look comes from
**fonts, theme and states** on the existing software path (D-44's damage work already
made it fast enough).

**(a) The scalable AA font stack** — TTF parsing + software antialiased rasterization +
a bounded glyph cache in the renderers. This replaces the 8×8 bitmap text that *is* the
DOS look, and is the single biggest visual win (D-44 item 4: "off the 8×8 bitmap toward a
scalable/high-quality font with full Latin (accents, ñ)"). **Correction to the dispatch:**
our console glyphs are **8×8** (`kernel/src/fb.rs:13`, the `font8x8` crate, scaled ×1/×2);
the 8×16 font is the VGA *hardware* text font the firmware renders (`kernel/src/vga.rs`
writes glyph indices only). Both stay untouched — see (e).

**(b) The theme system** — one palette + spacing discipline shared by kernel chrome and
every ring-3 app; shadows via software alpha-blending (**none exists today**:
`userland:user/gpui/src/color.rs:24` — "the compositor's surface has no blending
channel"); rounded panels; icons.

**(c) The interactive states** — hover/press/focus on tabs and controls. The pointer
events exist since F1.5b (`kernel/src/mouse.rs:346`) and reach ring 3 over syscalls 40/41,
but **the shell never hit-tests them** (`userland:user/tabshell/src/shell.rs:712-724` —
a mouse record only bumps `mouse_seen`; the ledger's D-58 entry confirms the click
hit-testing gap twice).

**(d) The WM-parity chrome** — a real taskbar/dock, app menus, dialogs. The D-44 pending
list: (1) damage ✓ landed, (2) taskbar, (3) control semantics, (4) text = this packet's
(a), (5) dialogs/clipboard/notifications/themes. **Ratified here: items 2, 3, and the
dialogs + themes half of 5. Clipboard and notifications stay OUT.** Zone ownership
(D-44) is unchanged: the shell draws the bar/Home/clock/shortcuts; menus and dialogs are
**modal overlays inside the tab's area**, drawn by the app through the shared toolkit.

**(e) OUT:** the GPU driver (not required — (a)/(b)/(c) deliver the look on the software
path); the ring-3 compositor migration (**D-55** — order is sshd → installer → git → net
→ compositor, so `kernel/src/gfx` moves last; the design is **portable by construction**:
everything new lands in host-tested pure crates, so D-55 moves dependencies, not logic);
floating windows (D-44 forbids them); clipboard/notifications (D-44 item 5 remainder).

## §1 What exists — anchors verified

**Compositor render/glyph path.** `kernel/src/gfx/compositor.rs:969` `render()` (full
scene rebuild; `:978-994` the PSF probe line read back for `WM_OK`), `:1012`
`draw_window` (kernel-drawn title bars via `BitmapFont::Builtin8x8`, `:1023`), `:1111`
`draw_cursor`, `:573` `present`, `:586` `present_cursor` (cursor-only, D-53), `:894`
`flush` → `:924` `flush_dirty` (partial rows), `:858` `mark_full_damage`, `:872`
`mark_dirty` (**dead code** — `#[allow(dead_code)]`; per-window damage is unwired),
`:850` `needs_redraw`. Damage lives in **mmpolicy** (`mmpolicy/src/lib.rs:2147`
`DamageTracker`; `WINDOW_BORDER` `:197`, `WINDOW_TITLE_HEIGHT` `:200` — mmpolicy already
owns the chrome geometry policy). Every `present()` ends in `mark_full_damage`, so each
scene present is a **full-screen flush** (~3 MB at 1024×768).

**Fonts — two renderers, one pinned identity.** Kernel: `kernel/src/gfx/font.rs` (`:11`
`MAX_TEXT_CHARS = 128` — the bounds precedent, `:37` `BitmapFont`, `:47-79` the PSF probe,
`:116` `draw_char`, `:149` `draw_text`) over the `font8x8` crate plus the bounded PSF v2
parser `kernel/src/gfx/psf.rs` (`MAX_GLYPHS = 512`, `:11`; width 1..=32). Console:
`kernel/src/fb.rs:13` and `:378-385`. Ring-3: `userland:user/gpui/src/font.rs:5`
`ASCII_8X8` + `:138` `glyph_row`, drawn by `userland:user/gpui/src/canvas.rs:141`
`draw_text` (also `:69` `fill_rect`, `:85` `stroke_rect`). The two tables are **pinned
identical** by `xtask/src/gpui_font_guard.rs:14` (`ASCII_8X8 == font8x8::legacy::BASIC_LEGACY`).

**Tabshell drawing.** `userland:user/tabshell/src/shell.rs:71` `draw_chip`, `:90`
`draw_bar`, `:115` `draw_home`; palette hard-coded in
`userland:user/tabshell/src/lib.rs:72-79` (`BAR_BG 0x1B2430`, `ACTIVE_TAB_BG 0x2E6DA4`,
`TEXT_FG 0xE6EDF3` …), geometry `:84-149` (`const fn`s). The kernel's own palette
disagrees: `compositor.rs:30-38` (`DESKTOP 0x17324A`, `TITLE_ACTIVE 0x2266AA` …) —
**there is no theme, only two hardcoded sets.**

**The gfx syscalls.** `kernel/src/userland/gfx_surface.rs:31-38` → 33 create / 34 map /
35 read / 36 unmap (`:574` dispatch) — **no draw op of any kind**;
`kernel/src/userland/gfx_window.rs:25-29` → 37 create / 38 present / 39 destroy;
`kernel/src/userland/gfx_event.rs:20-22` → 40/41 with a 16-byte record
(`docs/syscall-abi.md:261-265`: kind, flags, **bytes 2–3 reserved zero**, `a = dx`,
`b = dy`, `c = buttons` — **relative only, no absolute position**; `userlib` rejects
nonzero reserved bytes, `userland:userlib/src/lib.rs:918-928` tests).

**Pointer events + cursor-only present.** `kernel/src/mouse.rs:88` `MouseEvent`, `:346`
F1.5b HID boot-mouse push; `kernel/src/gfx/input.rs:6` queue cap 64, `:9` `Event`;
`compositor.rs:709` `pointer_move` (clamped via `mmpolicy::clamp_cursor_*`, `:720-724`),
`:767` `handle_mouse` (kernel-side raise/focus/title-drag for the compositor's own
scene), `:586` `present_cursor`. Shell pump: `userland:user/tabshell/src/shell.rs:697`
`gfx_wait_event`, `:712` the kind-2 arm that does nothing.

## §2 The build — four increments, tests in the same commits (D-47)

One author, 3–5 commits, tests landing with the code, the whole diff reviewed once (§5).

**Increment 1 — the font stack.** A new pure `no_std` crate (working name `fontkit`): a
**bounded TTF parser** (every table offset/length checked against the slice — the
`gfx/psf.rs` precedent), an **AA rasterizer** (coverage per pixel, fixed size range,
fixed outline caps) and a **fixed-capacity glyph cache** (codepoint + size + coverage;
host-tested capacity/refusal). Host tests: parser refusals (truncated, overflowing,
hostile tables) + **golden glyphs** — checked-in expected coverage grids for `A`, `ñ`, `?`
at two sizes, compared byte-exact. **A D-57 fuzz target lands in the same increment**
(`fontkit/tests/fuzz_ttf.rs`, the seeded xorshift64* + catch_unwind pattern of `01792fa`).
Consumers: `gfx/font.rs` gains a raster variant for **kernel chrome title text only** —
the terminal/client text stays on the 8×8 path in this packet because `wmtest`'s
`assert_terminal_text` (`xtask/src/wmtest.rs:381`) reads its glyph pixels; the title-bar
`assert_pixels` probes check colors, not glyphs — while the PSF `WM_OK` probe and the
`fb.rs` console band stay byte-identical. `Canvas::draw_text` (`canvas.rs:141`) switches
to the same rasterizer — **every ring-3 app improves at once** (desktop, tabshell, gpui
widgets). `gpui_font_guard` stays green: the 8×8 table remains the documented fallback.

**The load-bearing design fact (kernel vs ring-3).** The tabshell does **not** draw text
through a kernel glyph API — there is none: `gfx_surface` only creates/maps/reads/unmaps
memory, and the shell writes pixels itself through `Canvas` into the surface mapped by
syscall 34; the kernel separately draws its own chrome text (`gfx/font.rs`). So the font
is **two renderers over one shared crate**, and **no glyph syscall is needed or added**.

**The crate's home (post-D-56) — both sides stated.** `fontkit` is a **root-workspace
member of this repository**, beside `mmpolicy`: the kernel manifest must resolve it
without depending on the generated, gitignored `vendor/userland/` tree (a path dep there
fails before xtask's sync can run), and the kernel is the lower layer. The sibling
`../userland` repo consumes it through the **same symlink it already uses for
`mmpolicy`** (`../userland/mmpolicy -> ../reemplazo/mmpolicy`, `c4866e9`): it adds
`../userland/fontkit -> ../reemplazo/fontkit`, so the ring-3 side needs **no copy and no
drift**. Consequence for the increments: the crate, its golden/fuzz tests and the kernel
title switch land in **this** repo; the `Canvas::draw_text` switch and every ring-3 app
improvement land in **the new repo's** commits, visible here through the vendored copy.

**Increment 2 — the theme.** The palette + spacing struct (colors, insets, corner radius,
state deltas base/hover/press/focus) as **pure constants + invariants in `mmpolicy`** —
it already owns `WINDOW_BORDER`, `WINDOW_TITLE_HEIGHT` and the damage tracker; it is
host-tested, `forbid(unsafe)`, and consumable from kernel and ring 3 (the `mmpolicy`
symlink, §2's home note). Host tests: hover ≠
base ≠ press ≠ focus per interactive role, active ≠ inactive titles, chip/list rects never
overlap, a contrast floor fg-vs-every-bg. Both hardcoded sets become re-exports.
**Shadow = software alpha blend** (a new pure src-over function over the existing `u32`
RGB words, host-tested against exact expected words); **rounded panels** = a bounded
corner loop in `Canvas`/`Surface`.

**Increment 3 — the interactive states.** (i) The shell can finally see the pointer: the
event record gains an **absolute position** — a new `kind = 3` record (x, y, buttons)
with kinds 1–2 unchanged, or the same bytes repurposed; **no new syscall number** (the
gfx range 33–41 stands), but the record format is documented ABI (`docs/syscall-abi.md:261-265`)
and must be mirrored there + in `userlib::EventRecord` + tests in the **same commit**
(the `syscall-abi.md:420` rule). Operator ratification: §6.4. The fallback (shell-side
delta integration) drifts, because the kernel clamps (`compositor.rs:720-724`) and the
shell cannot observe the clamp. (ii) Hit-testing over chip/list/close-button rects as a
pure model function (host tests: every rect, edges inclusive, off-bar = `None`).
(iii) **Repaint only on state transition**, never per motion record: each present is a
full flush today (§1), so naive per-pixel hover would re-fan the D-53 problem; one hover
change = one bar repaint.

**Increment 4 — the chrome.** The bar grows into the D-44 taskbar: launcher + open-tabs
list + clock (`sys::time`, NR 3 exists) + status + shortcut hints; control semantics:
per-chip close (✕) hit zone, focus switching, the bar's minimize/close affordances
(D-44 item 3) — all inside the shell's zones (D-44 ownership unchanged). The gpui
toolkit gains the shared primitives: menu bar, buttons/checkbox in the increment-3
states, **one real dialog** (editor Open/Save as a **modal overlay inside the tab** —
D-44's hard rule) and icons (compiled-in 1-bit masks scaled by the theme; **no image
format parser in this packet**). One app adopts each primitive so the lanes can assert it.

## §3 The gates

- Per increment: `cargo xtask check` (fmt + clippy host **and** kernel target, host tests,
  cross-build) — Docker up first.
- `cargo xtask tabshell` — extended with the **hover scene**: HMP `mouse_move` onto a chip
  (`xtask/src/lane_tabshell.rs:1161` precedent) → probe the chip pixel at the hover color;
  a press scene via HMP `mouse_button`. Existing markers and probes unchanged — extended,
  never removed.
- `cargo xtask desktoptest` — cell/pixel assertions extended to the new chrome; the five
  ring-3 pixel asserts and every VGA cell assert stay.
- `cargo xtask wmtest` — `WM_OK` readback untouched (the PSF probe line in `render` stays).
- `cargo xtask smoke` — **27/27 neutrality**: console band, serial markers and the
  `KEYBOARD_OK` typing are unaffected (no serial path is touched); any drift is a FAIL,
  not a marker update.
- `cargo test -p fontkit` (golden glyphs + fuzz) and the mmpolicy theme tests.
- **The real gate: the operator's eyeball** at the next hardware session — **the MacBook
  is off right now** (operator, 2026-12-06), so no real-hardware lane can run for this
  packet; QEMU green + that eyeball is the acceptance.

## §4 Fail-closed + STOP

- **Renderer bounds:** every raster loop is bounded by the size range and outline caps
  (points/contours per glyph, rows per scanline, pixels per coverage buffer — fixed
  arrays; **no allocation in the kernel path**); text keeps `MAX_TEXT_CHARS = 128`
  (`font.rs:11`); every fill clips to the surface (`surface.rs:167` `put_pixel` returns
  `bool`). No unbounded raster loop is admissible — the `user-gpui` suite-hang lesson
  (the unbounded ~2³² row loop) is the standing warning.
- **The TTF parser on hostile input (D-57):** the parser lands **with** its fuzz target
  in the same increment (the `01792fa` rule); every refusal is `Err` — never a partial
  glyph, never invented data (the `psf.rs:71-72` fail-closed precedent); offsets and sizes
  are checked against the actual slice before any read.
- **D-9:** this packet writes no disk, no partition, no bootloader; dialogs reach files
  only through the existing fs syscalls with the app's own bounds; no wipe-marker or
  install path is touched.
- **No new syscall.** The gfx numbers **33–41 stand** and no number is added (the live
  ABI's later `spawn_path 61` and sockets `67–72` are untouched); the font needs **zero**
  (§2); the pointer-record amendment is a record-format change mirrored in
  `docs/syscall-abi.md` + `userlib` + tests in one commit (§6.4) — if it is not ratified,
  increment 3 falls back to delta integration and its drift is **reported, not hidden**.
- **No gate is weakened:** `gpui_font_guard`, the `WM_OK` PSF probe, and every existing
  desktoptest/tabshell/smoke assertion keeps its strength; probe colors change **with**
  the theme increment, count and meaning unchanged.
- **STOP and report** (do not improvise) if: the AA path blows the tabshell lane's frame
  budget (hover repaint storm), the fuzz target exposes a parser hole that cannot be
  closed by bounding, or a fix would require a glyph syscall, a GPU driver, or a change to
  the D-44 zone model.

## §5 The review plan

One **cross-model review of the whole feature diff** (D-47/D-13): author GLM-5.3-Flash →
reviewer **Kimi K3.1 Pro `#high`** (the D-43 M2 pool; on provider failure the D-31 chain
GLM → MiniMax → Laguna, with the author-eligibility exception). Because increment 3
amends the documented event record, the **two-layer parallel review** applies (Kimi +
one of MiniMax/GLM, neither from the author family). The reviewer attacks: parser bounds
and fail-closed refusals, glyph-cache capacity overflow, the record mirror
(docs = userlib = kernel), repaint-on-transition (no per-record full flush), gate
preservation, and test quality. Findings are fixed surgically, each pinning a test;
the lanes run once at the feature boundary (§3).

## §6 Decisions for the operator (only what blocks)

1. **Font delivery.** (a) **compiled-in TTF subset** in the shared crate — recommended:
   `smoke` runs **with no disk**, so kernel chrome can never fetch a font, and a Latin
   subset is tens of KB against the 4 MiB module cap (`kernel/src/userland/module.rs:16`,
   enforced on the tabshell ELF at `xtask/src/build.rs:432-443`); (b) a pre-rasterized AA
   atlas — no parser, no fuzz surface, but fixed sizes and no scaling; (c) a fetched font
   file — rejected for chrome (no disk in `smoke`), possible later as an app-side opt-in.
2. **Theme identity.** Two disagreeing palettes exist (§1). Unify + refine the current
   dark-blue direction as the official theme, or name a direction (light, a specific
   reference)? Default if unanswered: unify + refine dark-blue.
3. **Scope split.** Land the chrome (taskbar, control semantics, dialogs) in **this**
   packet — recommended: D-55 moves the compositor last, so waiting leaves D-44 items
   2/3/5 open indefinitely — or split it into a follow-up packet after fonts + states?
4. **The pointer record amendment** (§2 increment 3) — ratify the absolute-position
   record (docs + userlib + tests, no new syscall number), or accept shell-side delta
   integration with its drift risk?
