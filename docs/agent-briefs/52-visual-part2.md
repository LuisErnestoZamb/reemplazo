# Packet 52 — visual WM-parity PART 2: complete desktop, pointer, chrome, real editor

**Author:** packet-author subagent (docs-only; no code). **Format:** D-47 feature
packet — one author, tests with the code, 3–5 increments, ONE cross-model review
of the whole diff. **Status:** full packet, ready for the §7 critic and the §6
operator answers before dispatch.

**Anchor note.** Kernel/xtask/mmpolicy anchors were re-read and re-verified at the
clean working tree, HEAD `d3a8ba2` (an earlier draft cited `9123365`; the two
commits between them are docs-only and the code tree is unchanged). Ring-3 anchors
live in the sibling `../userland` repo after the D-56 split; they are written
`userland:user/…` and were read there. **No lane was run** — every lane claim in
§2/§3 is a plan.

## §0 Scope — what part 2 delivers, and the hard stops

Part 1 (packet 50) ratified the visual direction: unified dark-blue palette, the
chrome lands NOW (operator answers to packet 50 §6), fonts/theme/states as its
increments 1–3. **Part 2 is the interaction-and-completeness pass**, motivated by
the operator's live-hardware run on the real MacBook2,1 panel (2026-12-07, photo
reviewed by the orchestrator). The operator's verdict, verbatim: *"Qué desktop tan
feo, no funciona el mouse, y el editor no es ni siquiera una aplicación que se
pueda usar para editar archivos"*. The four defects, each mapped to an increment:

1. **Header clutter (verified; not a same-cell collision):** the tab bar
   (`userland:user/desktop/src/main.rs:59-83`, row 0, including the
   `Tab/cycle Esc/chat` hint at `:81`) and each app's own header (terminal
   `terminal.rs:273-279`, chat `chat.rs:580-593`, both row 1) stack two text
   layers; apps never write row 0, so no cell is overwritten. The photo's garble
   is more plausibly the mirrored console band over the compositor (B2).
2. **Test fixture leaked to production:** the yellow `ring3` window
   (`userland:user/desktop/src/window.rs:8-16,28-46`, 200×150 at (660,420), drawn
   unconditionally by `window::present()` at `main.rs:138`) is the desktoptest
   pixel-assertion fixture (`xtask/src/desktop.rs:650-682,1035-1095`,
   `WINDOW_YELLOW` at `:322`) — visible on the real desktop as a raw rectangle,
   bottom-right.
3. **Mouse does nothing:** desktop mode (`kernel/src/main.rs:620-644`) calls only
   `keyboard::init()` (`:638`) — never `mouse::init()` — while the tabshell branch
   (`:646-662`) already does `mouse::init()` (`:659`) + `usb::pointer_available()`
   (`:660`). A software cursor is drawn but nothing moves it.
4. **The editor is not a file editor:** `userland:user/desktop/src/editor.rs` is a
   fixed-capacity gap buffer for the fixed path `/NOTES.TXT` (`:1,11,14`) — no open
   of arbitrary files, no file list, no save-as.

**Binding operator addendum (2026-12-07, overrides any layout assumption in
packet 50):**

- **(A) "The desktop must be COMPLETE, not half a screen."** Verbatim: *"no
  entiendo porque hay que mostrar un terminal tipo MS-DOS arriba, y abajo tenemos
  una ventana, el desktop debe ser completo, no media pantalla"*. Root cause
  (verified): the desktop app renders only through the VGA text service
  (`userland:user/desktop/src/util.rs:147-204` → syscalls 5–9); that console is an
  8×8 glyph band scaled ×2 = **a 1280×400 band at the TOP of the 1280×800 panel**
  (`kernel/src/fb.rs:13-15`; `console_band_rows()` `:344-360`), mirrored into the
  framebuffer in desktop mode (`main.rs:639-641`). The lower half is compositor
  background plus the stray fixture. **Part-2 layout invariant: the active tab's
  app fills the whole workspace under the taskbar** — content pixels present at the
  BOTTOM rows of the workspace, pinned by desktoptest pixel assertions (§2 I1, §3).
  No MS-DOS-style raw console band at the top; the tab bar must not overlap app text.
- **(B) Keyboard is VERIFIED on real silicon.** The operator typed `help`/`uptime`
  live in the desktop on the MacBook2,1 (consistent with D-49: the real i8042
  keyboard works). Focus-follows-tab-switch and typing-reaches-the-active-app are
  **live requirements**, not pending-HID caveats. The **mouse/trackpad remains the
  pending piece** (I2).

**In scope:** I1 layout fixes, I2 pointer, I3 chrome, I4 real editor (§2).
**Out of scope (hard stops carried from packet 50 + AGENTS.md):** x86-64-v1 only —
never `-C target-cpu=native` or host-feature detection; no new internet
dependencies; this packet touches **no operator docs** and no code (it is a
packet); D-9 — no disk/partition/bootloader writes, no install over Debian;
fail-closed gates are never weakened (the 27-marker `smoke` chain, the `wmtest`
`WM_OK` PSF probe, and every existing desktoptest/tabshell assertion are extended,
never removed or softened); no new syscall number unless §6.2 ratifies one;
clipboard and notifications stay OUT (D-44 item 5 remainder, packet 50 §0(d));
floating windows stay OUT (D-44).

## §1 Verified anchors (file:line, all read at HEAD)

**Boot paths (the mouse gap).** `kernel/src/main.rs:620-644` desktop branch:
`keyboard::init()` `:638`, then `userland::boot_proof()` `:641` (enables the
framebuffer mirror, `:639-640`); no `mouse::init()`. Tabshell `:646-662` does
`keyboard::init()` `:653`, `mouse::init()` `:659`, `usb::pointer_available()`
`:660-662` (soft failure, never blocks boot).

**Console band = the "media pantalla".** `kernel/src/fb.rs:13-15` — console font
8×8 (`font8x8`) scaled ×1/×2; at ×2 on the MacBook panel that is "a 1280×400 band at
the top"; `:270` `scale = (width/640).min(height/400).clamp(1,2)`; `:344-360`
`console_band_rows()` (delegates to `mmpolicy::console_band_rows`,
`mmpolicy/src/lib.rs:373`); `:178` — when the mirror is disabled the compositor
paints the entire screen including the band. Ring-3 text goes through
`util.rs:147-204` `Screen` → syscalls 5–9 (`vga_dims/vga_put_cell/vga_clear/
vga_flush/vga_peek`, `docs/syscall-abi.md:105-109`).

**The desktop app.** `userland:user/desktop/src/main.rs` — `chrome()` `:59-83`
(row 0 tab bar + hint), `render()` `:85-93`, tab switch/save `:95-100`,
main loop `:145-202` polls **`key_read` only** (`:159`) — no gfx-event pump.
`window.rs:28-46` `present()` creates the fixture window unconditionally (called
at `main.rs:138`). `terminal.rs:271-306` renders help line at row 1, prompt at the
bottom row. `chat.rs:578-614` header at row 1. `editor.rs:1,11-14` — gap buffer,
`DOC_CAP = 8192`, `PATH = /NOTES.TXT`; load `:129-182` (`fs_open` O_RDWR, then
O_RDWR|O_CREAT, `>8 KiB` ⇒ read-only), save `:219-259` (`O_WRONLY|O_CREAT|O_TRUNC`
at `:228` + byte-exact readback `:184-217`), Esc saves `:263-265`.

**fs ABI (the editor's file access).** `docs/syscall-abi.md:110-115`: **10 `open`,
11 `close`, 12 `fs_read`, 13 `fs_write`, 14 `stat`, 15 `readdir`** — `readdir`
**exists** (`readdir(fd,out,len)` → bytes written, 0 = empty dir; one 64-byte record
`kind u8, name_len u8, 62 name bytes`, `userlib/src/lib.rs:126-129`, wrappers
`fs_readdir` `:366` / `dirent_name` `:392`). Kernel side: `kernel/src/userland/fs.rs:33-43`
(`NR_OPEN..NR_READDIR`), `sys_readdir` `:270-311`; a directory opened with any mask
≠ O_RDONLY is EPERM (`fs.rs:132-134`). `vfs.rs:235-242` seeds `/DOC` (Dir),
`/HELLO.TXT`, `/NOTES.TXT`, `/DOC/README.TXT`; `vfs::readdir` `:357-362` lists Dir
slots only; root `/` is refused today (`validate_path` EINVAL `:159-164`, no root
Dir slot) so a root listing is a §6.2(a) vfs change, never assumed. Stat record is
16 bytes (`STAT_LEN`, `userlib:126`, ABI `:114`).

**gfx/event ABI (the pointer path).** `docs/syscall-abi.md:133-141` — 33–36 surface
(create/map/read/unmap), 37–39 window (create/present/destroy), **40/41
`gfx_event_read`/`gfx_wait_event`**. The 40/41 record (`docs/syscall-abi.md:255-279`)
is a fixed **16-byte** little-endian record: byte 0 `kind` (1 key, 2 mouse), byte 1
`flags`, **bytes 2–3 reserved zero**, bytes 4–7 `a` (key code, or mouse `dx` i32),
8–11 `b` (`dy` i32, positive down), 12–15 `c` (button bitmask: left 1, right 2,
middle 4) — **relative deltas only, NO absolute position** (the packet-50 §6.4
amendment candidate). Queue cap 64, overflow refuses + counts, one serial diagnostic
per boot; the first ring-3 consumer claims the console token (foreign ⇒ EPERM).

**Kernel pointer plumbing.** `kernel/src/mouse.rs` — `init()` `:228`,
`available()` `:342`, `inject_event()` `:346-356` (**F1.5b**: the USB HID
boot-pointer report push — the MacBook trackpad path, ratified in packet 45 §7:
`usb.rs:2157` (`inject_pointer` → `mouse::inject_event`), `:2393-2417`
(`poll_pointer`), `:2420-2422` (`pointer_available`); the UHCI port-enable poll at
`usb.rs:937-944` is not the HID pointer; AUX/i8042 is the secondary path for
external PS/2 mice; motion + buttons only, click-to-focus deferred behind the >60
ABI block), `next_event()` `:368`. `kernel/src/userland/gfx_event.rs:157-174` — the ring-3 pump
polls `mouse::next_event()`, moves the kernel cursor via
`compositor.pointer_move(dx,dy)` (`:168`) and pushes the record to ring 3 (`:174`);
comment at `:239` records the old whole-scene re-present per mouse record (D-53
fixed that). `kernel/src/gfx/compositor.rs` — `pointer_move` `:732-754` (clamped via
`mmpolicy::clamp_cursor_x/y`, `mmpolicy/src/lib.rs:2585/2578`; the Y clamp **skips
the mirrored console band** — a pointer in the band is never on screen, D-54,
`:738-748`), `handle_mouse` `:790-852` (kernel-side raise/focus/title-drag on its
own windows; press hit-tests `topmost_at` `:771-782`), `handle_event` `:854+`.

**Lane mechanics for pointer injection.** `xtask/src/wmtest.rs:548-562` — HMP
`mouse_move dx dy` / `mouse_button state` already drive the PS/2 (AUX) path;
`xtask/src/lane_tabshell.rs:1149-1203` is the working precedent (hover/trail
scenes). `xtask/src/desktop.rs` — `sendkey` `:398`, VGA-text cell asserts via HMP
`pmemsave 0x{text_address:x} {VGA_TEXT_BYTES}` (`:590-599`), framebuffer pixel
asserts via HMP `screendump` → PPM (`:613-650`; `assert_window_pixels` `:650-682`
holds the five probes, the wait loop is `:684-726`), `WINDOW_YELLOW` `:322`, host
unit tests `:1035-1095`, PASS line `:1024`. QEMU `mouse_move` feeds the **PS/2
AUX** device only; the USB HID trackpad path is hardware-only in lanes (§2 I2).

**Decisions already settled (do not relitigate).** D-44 (`91-decisions-ledger.md:322-361`):
tab-bar desktop, no floating windows; the shell draws the bar/clock/shortcuts, the
app draws everything inside its area; dialogs are modal overlays INSIDE the tab;
quality bar = "match or beat the lightweight WM; a GUI that works but looks like a
demo is not accepted"; pending items 2 (taskbar), 3 (control semantics), 5
(dialogs/themes — clipboard/notifications out). D-49 (`:468-498`): **real i8042
keyboard verified on silicon**; finding #2 was the inert pointer in tabshell mode
(since fixed there at `main.rs:659` — the desktop branch is the remaining gap).
D-58 (`:562-588`): the click hit-testing gap confirmed twice (`:585-586`).
D-47 (`:403`): the slice unit is a complete feature. D-9 (`:18`): Debian stays.

## §2 The build — increments I1–I4, tests in the same commits (D-47)

One author builds every file (GLM-5.3-Flash per D-30), 3–5 commits, tests with the
code, lanes once at the feature boundary (§3), ONE cross-model review of the whole
diff (§5). Ring-3 files live in the sibling `../userland` repo (D-56); kernel/xtask
files here — commits in both repos at the same increments, explicit paths only.

**D-28 file-ownership map (author dispatch).** MAY touch: kernel `main.rs`,
`fb.rs`, `userland/load.rs`, `gfx/wm.rs`, `gfx/compositor.rs`, `mouse.rs`;
`userland:user/desktop/src/*`; `xtask/src/{desktop,wmtest,lane_tabshell}.rs` (+
their pinned constants/fixtures); `docs/syscall-abi.md` only if §6.1 ratifies the
40/41 amendment (same-commit mirror). OFF-LIMITS: `docs/agent-briefs/00-current-state.md`,
`90-verification-matrix.md`, `91-decisions-ledger.md`, `docs/roadmap.md`, other
agents' areas, and any git history operation (no amend/stash/reset/checkout/
`add -A`; explicit paths only). Parallelism: I1 and I2's kernel half share
`main.rs` → sequence them; I2's ring-3 half, I4 and the lanes may run beside I1
only on disjoint files. Commit identity is fixed: `Luis Zambrano
<luisezamb@gmail.com>` signed with `CB1299043CCBC609` (local git defaults), NO
`Co-authored-by` or model/service attribution trailers.

**I1 — the layout fixes (bug fixes riding the feature slice).**
(i) **One owner for the top rows (no header clutter):** the shell (desktop main)
owns row 0 = taskbar/tab bar ONLY; each app starts its content at row 1 (or below
the bar in pixel space) and never draws its own "chrome" line over the bar. The
per-app help lines (terminal `:273-279`, chat `:580-593`) move into the app's
content area or become status-bar text, so no two layers ever write the same
cells. Pinned by desktoptest cell asserts: the bar row contains exactly the bar
text; the row below contains app text, no overlap (pmemsave snapshot, `desktop.rs:590-599`).
(ii) **The workspace fills the screen (binding addendum A).** The active tab's app
renders into a **full-workspace framebuffer area under the bar** — the gfx surface
path already exists (33–36) and the kernel compositor already paints the whole
panel when the console mirror is off (`fb.rs:177-181`). **Mirror-off (B2):** the
desktop boot must DISABLE the text mirror. Today `load::boot_proof` enables it
unconditionally (`kernel/src/userland/load.rs:334-336` — and `boot_proof` never
returns on success, so a call after it in `main.rs` is unreachable) while only
`wm::boot_proof` disables it (`kernel/src/gfx/wm.rs:244`). Named site: `load.rs:336`
gates the `enable_mirror()` on the boot mode and the desktop branch
(`kernel/src/main.rs:620-644`) calls `fb::disable_mirror()` before the `:641`
handoff (`kernel/src/fb.rs:173-175`, precedent `wm.rs:244`), so at ring-3 entry
`console_band_rows()` is `None`
(`fb.rs:350-353`), the compositor owns the full panel, and the cursor clamp is no
longer band-limited (`mmpolicy/src/lib.rs:2578`). The VGA text readback stays
live (`fb.rs:170-172`).
**Fork resolved: (a) the full-screen surface.** (b) is unreachable: the console
band is `rows × 8 × scale` (25×8×2 = 400 px of the 800-row panel at 80×25 cells,
`mmpolicy/src/lib.rs:373-382`, `fb.rs:13-15`); filling 800 would need scale 4
(2560 px wide) or a console geometry the smoke's VGA readback depends on. The app
canvas is one surface under the bar, drawn through the shared canvas. **Assertion
migration (`xtask/src/desktop.rs:763-863`):** the app keeps writing the VGA cell
stream as its text model, so every existing text assert stays byte-for-byte
(initial-chat, editor, editor-typed, chat-after-save, editor-readback-note, the
O_TRUNC regression at `:812-836`, terminal, terminal-echo, final-chat); the
surface presenter is additive and the new pixel asserts cover the visible side.
If the presenter cannot preserve the cell stream, those asserts migrate to pixel
asserts and that is a **STOP** (§4). **Invariant,
pinned by desktoptest pixel assertions:** after a tab renders, `screendump` PPM
shows content pixels (non-background, non-bar color) at the **bottom rows of the
workspace** (e.g. y ≥ 3/4·H), not just a top band; the old top-band-only layout
must FAIL that assertion. (iii) **Fixture gate:** `window::present()`
(`userland:user/desktop/src/window.rs:28-46`, called at `main.rs:138`) moves behind
a test-only compile-time feature so the production desktop NEVER shows the yellow
`ring3` window. **One run cannot assert both:** the five pixel probes require the
yellow window (`xtask/src/desktop.rs:650-682`) while the production assert forbids
any yellow pixel. Mechanism: **two desktoptest runs** on the two builds, in this
order: (1) the **production run** (feature off) carries the whole interactive
flow, the workspace asserts and "no `WINDOW_YELLOW` (`desktop.rs:322`) pixel
anywhere"; (2) the **fixture run** (feature on) is a short boot that waits for
`DESKTOP_WINDOW_OK` and runs the five pixel probes (`:650-682`; host unit tests
`:1035-1095` keep their strength).

**I2 — the mouse/pointer.**
(i) `kernel/src/main.rs` desktop branch `:638`: add `mouse::init()` + the
`usb::pointer_available()` soft-failure check, mirroring the tabshell branch
`:659-662` (keyboard-only boot stays the fallback — never a halt).
(ii) The desktop app pumps **gfx events 40/41** (not just `key_read`):
`gfx_wait_event` with a small timeout in the main loop (`main.rs:159` area);
kind-1 records feed the existing key handling (keyboard focus follows the tab
switch — binding addendum B); kind-2 records (relative dx/dy + buttons) drive
**hit-testing in the shell**: tab chips, launcher, close buttons, and later window
chrome — the pure-model hit-test with host tests has packet-50 increment-3
precedent (every rect, edges inclusive). Hover/press/focus states repaint **only
the affected bar region** — never the whole scene per record
(`gfx_event.rs:239` comment; packet 50 §2 increment 3(iii)); the observable is a
PPM diff confined to the chip rect (no present counter exists today:
`compositor.rs:355` damage tracker, `gfx_event.rs:231-235` cursor flush).
(iii) **Dragging real windows** needs the pointer's absolute position: the record
carries only deltas (`docs/syscall-abi.md:261-266`) and the kernel clamps
(`compositor.rs:743-748`, band-skipping). Whether part 2 ratifies the
packet-50 §6.4 absolute-position amendment (kind 3 or repurposed bytes, no new
syscall number, mirrored in `docs/syscall-abi.md` + `userlib::EventRecord` + tests
in one commit) is **§6.1** — if not ratified, I2 ships hover/click and the drag
falls back to delta integration with the clamp drift **reported, not hidden**.
(iv) Kernel side already does raise/focus/title-drag for its own windows
(`compositor.rs:790-852`); the D-58 click-gap fix is the ring-3 consumer half.
(v) Lane honesty: HMP input drives the **AUX** path only; the USB HID trackpad
(F1.5b) is real-hardware-only (stated in the commit).

**I3 — the chrome (consumer of packet 50's Increment 4, no duplicated scope).**
Packet 50 Increment 4 owns the bar/dialog/palette code
(`docs/agent-briefs/50-visual-wm-parity.md:168-175`: launcher, open-tabs list,
clock, per-chip close, one modal dialog, gpui primitives). 52 adds only the
**pointer-driven interaction states** on that chrome (hover/press/focus from I2's
records) and **uses** the dialog primitive for I4's Open/Save. Sequencing (D-28):
50 Increment 4 lands first and owns those files; if it has not landed, I3 is
deferred, never reimplemented.

**I4 — the real editor.** `userland:user/desktop/src/editor.rs` grows from the
fixed `/NOTES.TXT` gap buffer into a file editor over the existing fs ABI — **no
new syscall needed for the core**: open/save arbitrary paths via 10/11/12/13/14
(`docs/syscall-abi.md:110-114`); **directory listing already exists as 15
`readdir`** (64-byte records, `userlib::fs_readdir`/`dirent_name`) — the §6.2
decision is only about *which directory the Open dialog lists*: root `/` is
**refused today** (`validate_path` returns EINVAL for `/`, `vfs.rs:159-164`, and no
root Dir slot is seeded, `vfs.rs:235-242`), so the dialog defaults to the seeded
`/DOC`; listing `/` needs the §6.2(a) vfs change (root case + root Dir slot +
tests) and is never assumed (see §6.2). Features: Open dialog (modal, in-tab, from the I3 dialog
primitive) listing names from readdir; open any listed file into the gap buffer
(keep `DOC_CAP` and the >cap ⇒ read-only rule, `editor.rs:35-43,144-150`); Save
(the existing Esc path `:263-265` + `:219-259` write + readback); Save-As (path
input in the
dialog, O_CREAT|O_TRUNC); `/NOTES.TXT` stays the default document. All buffers
bounded (`DOC_CAP`, name caps 62 B per record, dialog list cap) — no_std, no alloc,
fail-closed refusals. desktoptest extension: open `/DOC/README.TXT` via the
dialog (driven by sendkey/HMP keys), edit, save, and a fresh open reads back
byte-exact (the existing save-shorten-save `O_TRUNC` regression at
`desktop.rs:812-836` keeps its strength).

## §3 The gates (lanes)

- Per increment: `cargo xtask check` (fmt + clippy host **and** kernel target, host
  tests, cross-build) — Docker up first. Ring-3 side: the userland repo's own
  host tests + the ring-3 build gate.
- `cargo xtask desktoptest` — **extended, never weakened**, in **two runs**:
  **(1) production run** (fixture off): no `WINDOW_YELLOW` (`desktop.rs:322`) pixel
  anywhere; workspace content pixels in the bottom rows (PPM, `:613-650`) on
  **tab 2 (terminal) after `echo`** (last two text rows, y ≥ H − 2·16) and the
  inverse input row (last text row) on **tab 0 (chat)**; tab-bar **row 0** only bar
  text and row 1 only app text (pmemsave cells, `:590-599`); pointer scenes via HMP
  `mouse_move`/`mouse_button` (`wmtest.rs:548-562` precedent): one hover changes
  only the chip rect in the PPM diff, a click switches tab (cell assert), motion
  leaves no trail (`lane_tabshell.rs:1180-1209` pattern) — repaint scope, not a
  frame count; editor flow on **tab 1**: dialog open (sendkey/HMP),
  `/DOC/README.TXT` listed and opened (cell asserts), edit, save; observable = the
  `guardado y releido` marker (`observer.saved`, `:797-799`) + fresh-open
  byte-exact readback + cell content, O_TRUNC regression (`:812-836`) intact;
  keyboard focus after a sendkey tab switch (typed chars in the active app, cells)
  — addendum B.
  **(2) fixture run** (fixture on, short boot): `DESKTOP_WINDOW_OK` then the five
  ring-3 window pixel assertions (`:650-682`).
- `cargo xtask wmtest` — `WM_OK` PSF probe and all PPM frames byte-identical unless
  part 1's theme moved them; part 2 touches no compositor scene: any drift is a FAIL.
- `cargo xtask tabshell` — existing cell-asserts unchanged; extended only if I3
  shares bar code with the D-40 shell (D-28).
- `cargo xtask smoke` — **27/27 neutrality**: the console band, serial markers and
  `KEYBOARD_OK` typing are untouched (no serial path; the only boot-path changes
  sit inside the desktop branch: `mouse::init()` as a soft failure + the
  desktop-only mirror-off; the shell/smoke paths keep the band).
- **The real gate: the operator's eyeball on the MacBook2,1** at the next hardware
  session — the photo review that produced this packet. QEMU green + that eyeball
  is the acceptance (same as packet 50 §3).

## §4 Fail-closed + STOP

- **No gate is weakened:** the 27-marker `smoke` chain, the `wmtest` `WM_OK` probe
  and PPM baselines, and every existing desktoptest/tabshell assertion keep their
  strength; new assertions are additive. A marker's meaning never softens to pass.
- **Pointer/boot fail-closed:** `mouse::init()` + `usb::pointer_available()` are
  soft failures in the desktop branch exactly as in tabshell (`main.rs:660-662`) —
  no pointer must never block or halt the keyboard-only boot. Event-queue overflow
  refuses and counts (`docs/syscall-abi.md:275-279`); reserved bytes 2–3 stay zero
  and `userlib` rejects nonzero (`syscall-abi.md:261-266`).
- **I1 invariants are machine-checked, not eyeballed:** the bottom-rows content
  assert and the no-overlap cell assert fail the lane if regressed; the fixture
  assert fails if any yellow pixel appears in production mode.
- **Editor bounds:** every path ≤ `vfs::MAX_PATH`, names ≤ 62 B/record, doc ≤
  `DOC_CAP` (over-cap opens read-only, never a silent truncate), dialog list
  capped, fs errors in the status line, never a panic; fs syscalls 10–15 only, no
  disk/partition/bootloader path, no wipe marker, no install code (D-9).
- **No new internet dependencies; x86-64-v1 only** (no `target-cpu=native`).
- **STOP and report** (do not improvise) if: the surface presenter cannot preserve
  the VGA cell stream so the `desktop.rs:763-863` text asserts would weaken
  (pixel-only migration needs operator approval), the repaint-scope diff escapes
  the expected rect (a repaint storm), the pointer-record amendment is needed for
  dragging but not ratified (§6.1) and delta-drift proves unacceptable, `/` cannot
  be listed and the operator declines a §6.2 alternative, or any fix would require
  weakening a fail-closed gate, a GPU driver, floating windows, or the D-44 zone
  model.

## §5 The review plan

One **cross-model review of the whole feature diff** (D-47/D-13): author
GLM-5.3-Flash → reviewer **Kimi K3.1 Pro `#high`** (D-43 M2 pool; provider failure
takes the D-31 chain GLM → MiniMax → Laguna with the author-eligibility exception;
Kimi cap 2). If §6.1 ratifies the 40/41 amendment, the **two-layer parallel
review** applies (Kimi + one of MiniMax/GLM, never the author family; packet 50 §5
precedent). The reviewer attacks the no-overlap/full-screen invariants and their
assertions, hit-test rects (edges inclusive), repaint scope, the record mirror
(docs = userlib = kernel = tests), editor bounds/fail-closed refusals, fixture
gating, gate preservation and test quality; each fix is pinned by a
machine-checkable test, lanes once at the boundary (§3).

## §6 Decisions for the operator (only what blocks)

**RATIFIED: font-source = fontkit → userland (D-56 pattern)** — landed in userland `5947a6c`.

1. **The pointer-record amendment (§2 I2(iii)).** Ratify the absolute-position
   record for gfx events 40/41 (new kind 3 or repurposed bytes — **no new syscall
   number**, mirrored in `docs/syscall-abi.md` + `userlib` + tests in one commit),
   or accept hover/click only with drag via shell-side delta integration and its
   clamp-drift risk reported? Packet 50 §6.4 carries the same question — one
   answer covers both.
2. **The editor's file listing (§2 I4).** `readdir` **15 already exists**
   (verified, §1), so no new syscall is needed for listing. The choice is which
   directory the Open dialog lists: (a) root `/` — requires a vfs change:
   `validate_path` rejects `/` with EINVAL today (`vfs.rs:159-164`) and no root
   Dir slot is seeded (`vfs.rs:235-242`), so the slice adds the root case + a
   root Dir slot + tests (no new ABI row), (b) `/DOC` only (seeded Dir), or
   (c) a bounded quick-open of fixed paths (no listing) if you prefer zero vfs
   change. Default if unanswered: (b) `/DOC`.
3. **Aesthetic direction beyond the ratified palette.** The operator called the
   current desktop "feo". Packet 50 §6's unified dark-blue palette stands; pick
   the layout language for I3's chrome: **(A)** dense classic window-manager look —
   thin taskbar, maximal content density, monospace-leaning text, sharp corners;
   **(B)** modern dark-IDE look — slim sidebar/launcher, rounded panels, accent
   color on the active tab, comfortable line spacing (refines the ratified
   dark-blue); **(C)** minimal terminal-chrome — near-fullscreen content with one
   thin bar, high contrast, no panels. Default if unanswered: (B) on the ratified
   dark-blue palette.

## §7 Critic pass (folded)

The brief critic `nvidia/mistralai/mistral-large-4-1t-a52b` (Mistral `#high`) went
silent twice (stand-down sent); the D-20 successor (SubQ Savant 1.4 Free) completed
the pass, and its findings are folded above: **B1** fork → surface, **B2**
mirror-off site, **S1–S7** root listing, I3 handoff, two desktoptest runs, repaint
observable, anchors, D-28 map, tab/rows; **N1–N3** wording, HEAD, identity. §6's
operator decisions still block dispatch.
