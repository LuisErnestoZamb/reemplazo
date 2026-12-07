# Packet 52 — visual WM-parity PART 2: complete desktop, pointer, chrome, real editor

**Author:** packet-author subagent (docs-only; no code). **Format:** D-47 feature
packet — one author, tests with the code, 3–5 increments, ONE cross-model review
of the whole diff. **Status:** full packet, ready for the §7 critic and the §6
operator answers before dispatch.

**Anchor note.** Kernel/xtask/mmpolicy anchors were read at the clean working tree,
HEAD `9123365` (`fcdeb4d` three commits back, both pushed). Ring-3 anchors live in
the sibling `../userland` repo after the D-56 split; they are written
`userland:user/…` and were read there. **No lane was run by this author** — every
lane claim in §2/§3 is a plan.

## §0 Scope — what part 2 delivers, and the hard stops

Part 1 (packet 50) ratified the visual direction: unified dark-blue palette, the
chrome lands NOW (operator answers to packet 50 §6), fonts/theme/states as its
increments 1–3. **Part 2 is the interaction-and-completeness pass**, motivated by
the operator's live-hardware run on the real MacBook2,1 panel (2026-12-07, photo
reviewed by the orchestrator). The operator's verdict, verbatim: *"Qué desktop tan
feo, no funciona el mouse, y el editor no es ni siquiera una aplicación que se
pueda usar para editar archivos"*. The four defects, each mapped to an increment:

1. **Layout collision (a bug):** the tab bar (`userland:user/desktop/src/main.rs:59-83`,
   row 0, including the `Tab/cycle Esc/chat` hint at `:81`) renders on top of the
   active app's own chrome line (terminal help at `userland:user/desktop/src/terminal.rs:273-279`
   row 1; chat header at `userland:user/desktop/src/chat.rs:580-593` row 1) — two
   text layers at the top of the screen, visible as garbled double text in the photo.
2. **Test fixture leaked to production:** the yellow `ring3` window
   (`userland:user/desktop/src/window.rs:8-16,28-46`, 200×150 at (660,420), drawn
   unconditionally by `window::present()` at `main.rs:138`) is the desktoptest
   pixel-assertion fixture (`xtask/src/desktop.rs:699-712,1039-1095`, `WINDOW_YELLOW`
   at `:1076`) — visible on the real desktop as a raw rectangle, bottom-right.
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
  (`userland:user/desktop/src/util.rs:147-204` → syscalls 5–9), and that console is
  an 8×8 glyph band scaled ×2 = **a 1280×400 band at the TOP of the 1280×800 panel**
  (`kernel/src/fb.rs:13-15`; `console_band_rows()` at `:344-360`), mirrored into the
  framebuffer in desktop mode (`main.rs:639-641`). The lower half of the panel is
  compositor background plus the stray fixture. **Part-2 layout invariant: the
  active tab's app fills the whole workspace under the taskbar** — content pixels
  present at the BOTTOM rows of the workspace, pinned by desktoptest pixel
  assertions (§2 I1, §3). No MS-DOS-style raw console band at the top; the tab bar
  must not overlap app text.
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

**Boot paths (the mouse gap).** `kernel/src/main.rs:620-644` — the desktop branch:
`keyboard::init()` at `:638`, then `userland::boot_proof()` at `:641` (which enables
the framebuffer mirror per the `:639-640` comment). No `mouse::init()`. The
tabshell branch `:646-662`: `keyboard::init()` `:653`, `mouse::init()` `:659`,
`usb::pointer_available()` check `:660-662` (soft failure, never blocks boot).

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
**exists**: `readdir(fd,out,len)` → bytes written, 0 = empty dir; one record is 64
bytes (`kind u8, name_len u8, 62 name bytes` — `userlib/src/lib.rs:126-129`), with
wrappers `fs_readdir` (`userlib:366`) and decoder `dirent_name` (`userlib:392`).
Kernel side: `kernel/src/userland/fs.rs:33-43` (`NR_OPEN..NR_READDIR`),
`sys_readdir` `:270-311`; opening a directory with any access mask ≠ O_RDONLY is
refused EPERM (`fs.rs:132-134`), so `fs_open("/", O_RDONLY)` is the listing open.
`vfs.rs:235-242` seeds `/DOC` (Dir), `/HELLO.TXT`, `/NOTES.TXT`, `/DOC/README.TXT`;
`vfs::readdir` `:357-362` works on Dir slots (EINVAL otherwise); root-path handling
in `validate_path`/`find` (`vfs.rs:147-151,199`, depth-1 prefix rule `:379`) — the
slice must confirm `/` itself resolves to a listable Dir slot before relying on a
root listing (§6.2). Stat record is 16 bytes (`STAT_LEN`, `userlib:126`, ABI `:114`).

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
`usb.rs:942-944` is USB HID, AUX/i8042 is the secondary path for external PS/2
mice; motion + buttons only, click-to-focus deferred behind the >60 ABI block),
`next_event()` `:368`. `kernel/src/userland/gfx_event.rs:157-174` — the ring-3 pump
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
asserts via HMP `screendump` → PPM (`:617-650`, `assert_window_pixels` `:650`),
five ring-3 window pixel assertions `:699-712`, PASS line `:1024`. Note: QEMU
`mouse_move` feeds the **PS/2 AUX** device only — the USB HID trackpad path is
hardware-only in lanes (honest scoping, §2 I2).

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

One author builds every file of the feature (GLM-5.3-Flash per D-30), 3–5 commits,
tests landing with the code, lanes once at the feature boundary (§3), then ONE
cross-model review of the whole diff (§5). Ring-3 files live in the sibling
`../userland` repo (D-56); kernel/xtask files in this repo — the author commits in
both repos at the same increment boundaries, explicit paths only.

**I1 — the layout fixes (bug fixes riding the feature slice).**
(i) **Kill the collision:** one owner for the top rows. The shell (desktop main)
owns row 0 = taskbar/tab bar ONLY; each app starts its content at row 1 (or below
the bar in pixel space) and never draws its own "chrome" line over the bar. The
per-app help lines (terminal `:273-279`, chat `:580-593`) move into the app's
content area or become status-bar text, so no two layers ever write the same
cells. Pinned by desktoptest cell asserts: the bar row contains exactly the bar
text; the row below contains app text, no overlap (pmemsave snapshot, `desktop.rs:590-599`).
(ii) **The workspace fills the screen (binding addendum A).** The active tab's app
renders into a **full-workspace framebuffer area under the bar** — the gfx surface
path already exists (33–36) and the kernel compositor already paints the whole
panel when the console mirror is off (`fb.rs:178`); the increment either
(a) maps one full-screen (minus bar) surface as the app canvas and draws text into
it through the shared canvas (packet 50's font/theme increments make this the good
look), or (b) extends the console mirror to fill the panel — (a) is the D-44-
compliant direction, (b) is the fallback if (a) blows the lane budget. **Invariant,
pinned by desktoptest pixel assertions:** after a tab renders, `screendump` PPM
shows content pixels (non-background, non-bar color) at the **bottom rows of the
workspace** (e.g. y ≥ 3/4·H), not just a top band; the old top-band-only layout
must FAIL that assertion. (iii) **Fixture gate:** `window::present()`
(`userland:user/desktop/src/window.rs`) moves behind a test-only flag (a
compile-time feature or a runtime marker the desktoptest ISO passes) so the
production desktop NEVER shows the yellow `ring3` window; the desktoptest lane
keeps its five pixel assertions by enabling the fixture explicitly
(`xtask/src/desktop.rs:699-712,1039-1095` keep their strength — the lane enables,
production doesn't). Assertion added: production-mode screendump contains NO pixel
of `WINDOW_YELLOW` (`desktop.rs:1076`) anywhere.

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
(`gfx_event.rs:239` comment; packet 50 §2 increment 3(iii)).
(iii) **Dragging real windows** needs the pointer's absolute position: the record
carries only deltas (`docs/syscall-abi.md:261-266`) and the kernel clamps
(`compositor.rs:743-748`, band-skipping). Whether part 2 ratifies the
packet-50 §6.4 absolute-position amendment (kind 3 or repurposed bytes, no new
syscall number, mirrored in `docs/syscall-abi.md` + `userlib::EventRecord` + tests
in one commit) is **§6.1** — if not ratified, I2 ships hover/click and the drag
falls back to delta integration with the clamp drift **reported, not hidden**.
(iv) Kernel side already does raise/focus/title-drag for its own windows
(`compositor.rs:790-852`); the D-58 click-gap fix is the ring-3 consumer half.
(v) Lane honesty: QEMU HMP `mouse_move`/`mouse_button` (`wmtest.rs:548-562`,
`lane_tabshell.rs:1149-1203` precedent) exercise the **AUX** path; the USB HID
trackpad path (F1.5b) is validated on real hardware only — stated in the commit.

**I3 — the chrome (the D-44 taskbar).** Coordinate with packet 50's Increment 4
(text referenced, not duplicated): the bar grows into the D-44 taskbar — launcher,
open-tabs list, clock (`sys::time`, NR 3), status, shortcut hints — inside the
shell's zone (D-44 ownership unchanged); per-chip close hit-zones; one real modal
dialog (the editor's Open/Save overlay INSIDE the tab area — D-44 hard rule) from
the shared gpui toolkit primitives; ratified unified dark-blue palette (packet 50
§6 answer) applied to bar, tabs, dialogs. Interactive states from I2 make the
chrome feel alive. This increment lands in `userland:user/desktop` (+ tabshell
parity if the D-40 shell shares the bar code — sequence per D-28, never two
agents on one file).

**I4 — the real editor.** `userland:user/desktop/src/editor.rs` grows from the
fixed `/NOTES.TXT` gap buffer into a file editor over the existing fs ABI — **no
new syscall needed for the core**: open/save arbitrary paths via 10/11/12/13/14
(`docs/syscall-abi.md:110-114`); **directory listing already exists as 15
`readdir`** (64-byte records, `userlib::fs_readdir`/`dirent_name`) — the §6.2
decision is only about *which directory the Open dialog lists* (root `/` if it
resolves to a Dir slot per `vfs.rs:199/379`, else `/DOC`, else a bounded quick-open
list — see §6.2). Features: Open dialog (modal, in-tab, from the I3 dialog
primitive) listing names from readdir; open any listed file into the gap buffer
(keep `DOC_CAP` and the >cap ⇒ read-only rule, `editor.rs:35-43,144-150`); Save
(the existing Esc path `:263-265` + `:219-259` write + readback); Save-As (path
input in the
dialog, O_CREAT|O_TRUNC); `/NOTES.TXT` stays the default document. All buffers
bounded (`DOC_CAP`, name caps 62 B per record, dialog list cap) — no_std, no alloc,
fail-closed refusals. desktoptest extension: open `/DOC/README.TXT` via the
dialog (driven by sendkey/HMP keys), edit, save, and a fresh open reads back
byte-exact (the existing save-shorten-save `O_TRUNC` regression at
`desktop.rs:1024` keeps its strength).

**Lane extensions ride with the increments:** desktoptest gains the §3 assertions;
`wmtest`/`tabshell`/`smoke` stay neutral (§3).

## §3 The gates (lanes)

- Per increment: `cargo xtask check` (fmt + clippy host **and** kernel target, host
  tests, cross-build) — Docker up first. Ring-3 side: the userland repo's own
  host tests + the ring-3 build gate.
- `cargo xtask desktoptest` — **extended, never weakened**: (1) the five ring-3
  window pixel assertions stay (fixture enabled explicitly by the lane);
  (2) NEW production-mode assert: no `WINDOW_YELLOW` pixel anywhere in the
  screendump (fixture-gone); (3) NEW workspace asserts: content pixels present at
  the bottom rows of the workspace (screendump PPM, `desktop.rs:617-650`), tab-bar
  cell row contains only bar text (pmemsave cells, `:590-599`) — the anti-collision
  and full-screen invariants; (4) NEW pointer scenes via HMP `mouse_move`/
  `mouse_button` (`wmtest.rs:548-562` precedent): hover changes exactly the chip
  pixels, click switches tab (cell assert), no whole-scene repaint storm (frame
  budget); (5) NEW editor flow: open `/DOC/README.TXT` through the dialog, edit,
  save, fresh-open byte-exact readback + the existing save-shorten-save
  regression; (6) keyboard focus: after a tab switch via sendkey, typed chars land
  in the active app's buffer (cell asserts) — the addendum-B live requirement.
- `cargo xtask wmtest` — `WM_OK` PSF probe and all PPM frames byte-identical unless
  the theme increment (part 1) already moved them; part 2 touches no compositor
  scene, so **neutrality**: any drift is a FAIL.
- `cargo xtask tabshell` — existing cell-asserts unchanged; extended only if I3
  shares bar code with the D-40 shell (D-28 sequencing).
- `cargo xtask smoke` — **27/27 neutrality**: the console band, serial markers and
  `KEYBOARD_OK` typing are untouched by part 2 (no serial path, no boot-path
  change beyond the desktop branch's `mouse::init()`, which is a soft failure).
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
  `DOC_CAP` (over-cap opens read-only, never a silent truncate — `editor.rs:144-150`
  rule preserved), dialog list capped, all fs errors reported in the status line,
  never a panic. D-9: the editor reaches files only through fs syscalls 10–15; no
  disk/partition/bootloader path, no wipe marker, no install code touched.
- **No new internet dependencies; x86-64-v1 only** (no `target-cpu=native`).
- **STOP and report** (do not improvise) if: the full-workspace render blows the
  desktoptest frame budget (repaint storm), the pointer-record amendment is
  needed for dragging but not ratified (§6.1) and delta-drift proves unacceptable,
  `/` does not resolve to a listable directory and the operator declines a §6.2
  alternative, or any fix would require weakening a fail-closed gate, a GPU driver,
  floating windows, or the D-44 zone model.

## §5 The review plan

One **cross-model review of the whole feature diff** (D-47/D-13): author
GLM-5.3-Flash → reviewer **Kimi K3.1 Pro `#high`** (D-43 M2 pool; on provider
failure the D-31 chain GLM → MiniMax → Laguna with the author-eligibility
exception; Kimi cap = 2 concurrent). Because I2 may amend the documented
gfx event record (40/41), the **two-layer parallel review** applies if §6.1 is
ratified (Kimi + one of MiniMax/GLM, neither from the author family) — packet 50
§5 precedent. The reviewer attacks: the no-overlap/full-screen invariants and
their assertions, hit-test rect correctness (edges inclusive), repaint scope on
pointer records, the record mirror if amended (docs = userlib = kernel = tests in
one commit), editor bounds and fail-closed refusals (read-only over-cap, EPERM on
dir writes, EFAULT paths), fixture gating (production can never enable it), gate
preservation, and test quality. Findings fixed surgically, each pinned by a
machine-checkable test; lanes run once at the feature boundary (§3).

## §6 Decisions for the operator (only what blocks)

1. **The pointer-record amendment (§2 I2(iii)).** Ratify the absolute-position
   record for gfx events 40/41 (new kind 3 or repurposed bytes — **no new syscall
   number**, mirrored in `docs/syscall-abi.md` + `userlib` + tests in one commit),
   or accept hover/click only with drag via shell-side delta integration and its
   clamp-drift risk reported? Packet 50 §6.4 carries the same question — one
   answer covers both.
2. **The editor's file listing (§2 I4).** `readdir` **15 already exists**
   (verified, §1), so no new syscall is needed for listing. The choice is which
   directory the Open dialog lists: (a) root `/` if it resolves to a listable Dir
   slot (verify against `vfs.rs:199/379` in the slice; add a root Dir slot if the
   seed lacks it — small vfs change, no new ABI row), (b) `/DOC` only (seeded Dir),
   or (c) a bounded quick-open of fixed paths (no listing) if you prefer zero vfs
   change. Default if unanswered: (a) with `/DOC` fallback.
3. **Aesthetic direction beyond the ratified palette.** The operator called the
   current desktop "feo". Packet 50 §6's unified dark-blue palette stands; pick
   the layout language for I3's chrome: **(A)** dense classic window-manager look —
   thin taskbar, maximal content density, monospace-leaning text, sharp corners;
   **(B)** modern dark-IDE look — slim sidebar/launcher, rounded panels, accent
   color on the active tab, comfortable line spacing (refines the ratified
   dark-blue); **(C)** minimal terminal-chrome — near-fullscreen content with one
   thin bar, high contrast, no panels. Default if unanswered: (B) on the ratified
   dark-blue palette.

## §7 Critic amendments (placeholder — the Mistral brief-critic lane fills this)

- The pre-implementation critique (Mistral `#high`, report-only) lands here before
  dispatch: are the §3 acceptance gates testable as written (bottom-rows pixel
  asserts, no-overlap cell asserts, fixture-gone assert), are the §4 risks named,
  is the §0 scope protected? Amendments recorded as bullets; none yet.
