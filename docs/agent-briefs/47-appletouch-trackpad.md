# 47 — the appletouch trackpad: interface 1 of `05ac:021b` moves the pointer (D-47 feature packet)

**Status:** ready for dispatch. **Source decisions:** D-49/D-50 (the F1.5b
USB input path, the first real-hardware boot), D-47 (one author, every file,
one review, lanes at the boundary), D-9 (Debian stays; no install paths), the
live evidence captured 2026-12-06.

**Packet provenance.** Authored 2026-12-06 by **DeepSeek V4.1 Flash 1017**
(`opencode-go/deepseek-v4.1-flash`, D-39). The code it describes is authored
by the D-30 author (GLM-5.3-Flash), reviewed by another family (D-13). Not a
decision record: the ledger wins.

**Anchor note.** Every `file:line` was re-read at HEAD `0d4844f` (the
operator's D-51/D-52 entries are uncommitted and not anchored). Sources: the
evidence file, the raw captures `tpcap.bin` (858 B) and `tpcap2.bin` (~2 MB,
the swipe), and Linux `drivers/input/mouse/appletouch.c` from
`torvalds/linux`. **No Docker/QEMU lane was run by this author** — every lane
claim is a plan, not a result. Three dispatch premises did not survive the
sources and are marked **CORRECTED** (§0 d, §0 e, §2-1).

## §0 Scope — one deliverable: interface 1 of the composite produces pointer motion

**The device (live capture, ground truth):** UHCI `00:1d.0` (`8086:27c8`),
full speed; `05ac:021b` "Apple Internal Keyboard/Trackpad (ISO)" is
**directly on the root hub, port 2** — no hub, not EHCI. **If 0** boot
keyboard (`05 01 09 06…`), **If 1** the trackpad (Linux `appletouch`, no
hidraw), **If 2** consumer/eject (`05 0c 09 01…`).

The slice claims **If 1** and turns its reports into pointer motion:

- **(a) Composite selection.** After the port scan classifies the composite
  as a boot keyboard, claim **interface 1** by VID/PID (`05ac:021b`
  hard-pinned is one machine's built-in; Linux's `atp_table` matches
  `021a/021b/021c` the same way). The trackpad pipe talks to the **same
  device address** the keyboard pipe owns, on the **other** arena/QH.
- **(b) Init** (usbmon capture #1): `GET_REPORT 0xa1/0x01 wValue=0x0300
  wIndex=0 wLength=8` → `04 05 00 00 00 00 00 00`, then `SET_REPORT
  0x21/0x09` of the same 8 bytes with byte 0 = `0x04` — Linux
  `atp_geyser_init`; `ATP_GEYSER_MODE_REQUEST_INDEX = 0`, not the interface
  number.
- **(c) Poll.** Interrupt-IN **endpoint 1**, `wMaxPacketSize` 64, ~5 ms
  (~200 Hz, 11,606 completions in the capture); the existing async
  interrupt-TD pump drives it unchanged.
- **(d) Parser — CORRECTED.** Current Linux calls it `atp_complete_geyser_3_4()`;
  `05ac:021b` is **`geyser4_info`**: **20 live X + 10 live Y**, `xfact = yfact
  = 64`, `datalen = 64`, `fuzz = 0` (`appletouch.c:86-93`);
  `ATP_XSENSORS 26`/`ATP_YSENSORS 16` are array maxima. Reports are **not**
  packed 10-bit: one signed byte per sensor at a fixed offset. Port the
  reorder, the difference against the **last base** (only byte 63 bit 2
  `BASE_UPDATE` re-captures it), the ±127 wrap + `<0 → 0` clamp, the hump
  count, the 4-pass `ATP_SCALE = 12` smoothing, the 7/8 EMA and the release
  reset — then **relative deltas** (down ⇒ `dy > 0`; one `Y_SIGN` constant,
  settled by the gate).
- **(e) Keyboard untouched — CORRECTED.** If 0 is **not** "the i8042" (the
  machine has none): it is the USB boot keyboard F1.5 already drives. No
  `SET_*` beyond `configure_interface`'s three transfers, no If-0 report as
  pointer, no control transfer through the keyboard pipe's arena (the
  wedge). If 2 stays unclaimed.

**Out of scope, named:** two-finger scrolling, tap-to-click (single-finger
pointer + click only); `idlecount`/`atp_reinit` (the polled pump tolerates
the always-streaming pad — named deviation); `kernel/src/sky2.rs`; any
install/partition/GRUB/wipe-marker path (D-9); any new syscall; the >60 ABI
block (0..=41 intact); the 27-marker smoke vector.

## §1 What exists (verified at `0d4844f`)

| Concern | Anchor | State |
|---|---|---|
| UHCI transport, polled, bounded | `kernel/src/usb.rs` (module header :1–140) | PROVEN in-kernel: enumeration (`bring_up` :707–960), control transfers (`control_in` :1452, `control_out` :1521), interrupt TD arm/poll (`arm_interrupt_async` :1618, `poll_interrupt_async` :1642), STALLED_FRAME bound via `mmpolicy::stalled_frame_step` (`mmpolicy/src/lib.rs:2406`, `STALLED_FRAME_LIMIT` :2393). |
| Two pipes chained on one controller | `kernel/src/usb.rs:753–791` | Frame list owned by pipe 0; QHs chained `fl → QH0 → QH1`; each pipe its **own** arena. `UHCI_PORTS = 2` (:227); the composite occupies port 2 only. |
| Per-port classification picks ONE interface | `classify` `kernel/src/usb.rs:969–1142` | Keyboard wins (:1039–1057), else boot mouse (:1063–1080). A composite's If 1 (protocol 0) falls to the *unclassified* log (:1084–1111) — today the trackpad is never claimed. |
| The wedge finding | `kernel/src/usb.rs:1192–1199` | "a control transfer to the trackpad interface … **shares the keyboard's TD arena** and can wedge its interrupt pipe — the first hardware run left the keyboard enumerated but silent." The init MUST run through the pointer pipe's own arena (and before any keyboard interrupt TD is armed). |
| `control_out` has **no data stage** | `kernel/src/usb.rs:1521–1546` | SETUP → status IN only (SET_ADDRESS / SET_CONFIGURATION / SET_IDLE / SET_PROTOCOL). **SET_REPORT with 8 data bytes needs a new bounded `control_write`**: SETUP → OUT 8 at DATA1 → status IN at DATA1; `control_out` alone would stall the device. |
| Report buffer is 8 bytes | `kernel/src/usb.rs:1560–1587` | `finish_interrupt` copies `got` into `[u8; 8]` and returns `Option<[u8; 8]>`; `interrupt_spec` (:1548) already sizes the TD by `max_packet_size`. A 64-byte role needs a 64-byte return buffer (ARENA_DATA `0x300` + 64 < `0x400`, :275–277) and role-based length validation (keyboard 8, boot mouse 3–4, trackpad 64). |
| Boot polls + markers / runtime | `kernel/src/usb.rs:1889–1934` (`USB_KBD_OK` :1908, `USB_MOUSE_OK` :1933, soft pointer failure :1924–1927); `poll_pointer` :1967–1986 (`dead` latch :1978–1985); `pump` :1738–1772 (dispatch :1751–1770 → `mouse::inject_event` :1755) | Role-based; `finish_interrupt` validates by role (:1567–1572) — currently 3–4 B for pointers. |
| The injection queue | `kernel/src/mouse.rs:356–361` (`inject_event`), `:368–372` (`next_event`, ungated), `:381–384` (drop counter), cap 16 (:46) | Shared PS/2 ∪ USB FIFO; the geyser pipe feeds the same queue. One report per pass is far below the 16-slot cap (`gfx_event` drains up to 16/pass, :26/:156). |
| The ring-3 pump entry | `kernel/src/userland/gfx_event.rs:150–173` | `usb::poll_pointer()` (:154) runs **before** draining the queue — the ordering the trackpad inherits. One report per ~10 ms pump vs a 5 ms stream is lossy but harmless: the parser emits **absolute** positions, so deltas sum to the net displacement. |
| Tab-shell pointer gate | `kernel/src/main.rs:599–602` | `mouse::init()` + `TABSHELL_MOUSE_UNAVAILABLE` unless `mouse::available() \|\| usb::pointer_available()`. |
| The parser home | `usbwire/src/lib.rs` (`#![forbid(unsafe_code)]` :69; `parse_boot_mouse` :810–822; `find_hid_interfaces` :648–707; composite test :1217–1224) | Zero-dep, `no_std`, host-tested — the geyser parser belongs **here** (D-37: no new crate). `find_hid_interfaces` is a *tolerant* detection walk, not a claim: the claim needs its own strict finder. Pin style: `xtask/src/f15_pins.rs:1–60` (comment/literal-aware projection, negative controls). |

## §2 The build — four increments, tests in the same commits

**Increment 1 — the pure parser (`usbwire/src/geyser.rs`, host-tested).**
Constants: array maxima `XSENSORS 26`, `YSENSORS 16` (:148–149); live `xs 20`,
`ys 10`, `XFACT = YFACT = 64`, `DATALEN 64` (`geyser4_info` :86–93);
`THRESHOLD 5` (:163), `SCALE 12`, `SMOOTHSIZE 34` (:154); `BUTTON = bit0`,
`BASE_UPDATE = bit2` (:185–191). Public shape: `Geyser::new()` +
`report(&[u8; 64]) -> Option<GeyserEvent { dx: i16, dy: i16, left: bool }>`;
a `reorder` helper (`[i8; 42]`) is module-visible for the vector tests. Port
in this order:

1. **Reorder.** X (20 values, `j = 19`, `i += 2`, `j += 3`): for `k` in
   0..10, `xy[2k] = data[20+3k] as i8`, `xy[2k+1] = data[21+3k] as i8`
   (bytes 20..48). Y (10 values, `j = 1`, `i += 2`, `j += 3`): for `k` in
   0..5, `xy[26+2k] = data[2+3k] as i8`, `xy[26+2k+1] = data[3+3k] as i8`
   (bytes 2..15). **The draft's "Y pairs k=0..9" and "both loops share
   bytes 20..27" are false**: five Y pairs end at byte 15; X and Y never
   overlap.
2. **Base update.** `data[63] & 0x04` → `xy_old ← xy_cur`, emit nothing.
   geyser3/4 has **no first-sample `valid` guard** (unlike geyser1/2): a
   fresh state starts zero, and the rebind `BASE_UPDATE` report seeds it.
3. **Difference, wrap, clamp.** For all 42: `d = i16(xy_cur[i]) −
   i16(xy_old[i])` (sign-extend both bytes **before** subtracting); if
   `d > 127` subtract 256, if `d < −127` add 256, if `d < 0` set 0. geyser3/4
   assigns (`xy_acc[i] = …`), it does **not** accumulate frame-to-frame —
   the base is the untouched-pad snapshot.
4. **`calculate_abs` per axis** (offset 0/20, count 20/10, fact 64):
   threshold-5 hump counting copied verbatim (the `i == 0` first-sensor count
   and the "drop > threshold" descent rule included); `smooth[34]` with four
   zero pads each side, four `(prev + 2·cur + next)/4` passes and the two
   edge forms; centroid `pcum · fact / psum` over `smooth[i] >> 12 > 0`.
   **Deviation:** `pcum`/`psum` are `i64` — the C `int` form can overflow at
   maximum pressure and wrap silently; the quotient is identical for real
   inputs, and one test pins a max-pressure vector against an independent
   `i128`.
5. **Gate + EMA.** `fingers = max(x_f, y_f)`. Emit only on `x != 0 && y != 0
   && fingers == fingers_old`; inside, skip output when `x_old == −1` (seed),
   else `x = (x_old·7 + x) >> 3`, same for `y`; then `x_old/y_old = x/y`.
   `!x && !y` → `x_old = y_old = −1`, `fingers_old = 0`, `xy_acc = 0`;
   then if `fingers != fingers_old`, `x_old = y_old = −1`; `fingers_old =
   fingers`. Linux's `x == 0` sentinel is kept, not "fixed".
6. **Delta + button.** `left = data[63] & 0x01`. `dx = x − last_x`,
   `dy = Y_SIGN · (y − last_y)`; `last_x/y` seed on the first emitted
   position (no event). Emit `Some` only when `(dx, dy) != (0, 0)` or
   `left` changed — Linux reports an absolute position every report, but our
   sink is a 16-slot relative queue; emitting at 200 Hz idle would drop.
   `Y_SIGN` is one constant (`−1` or `+1`), settled by the §3 hardware gate.

Tests, same commit. **CORRECTED premise:** the text captures hold only the
**first 32 bytes** of each 64-byte report (`tpcap2.bin` prints 8 words per
line; `tpcap.bin` has the init and NAKs only), so full real vectors do not
exist. Ship **the capture's first 8 completed 32-byte prefixes** as hex
constants and assert the reorder: the 10 Y values from bytes
{2,3,5,6,8,9,11,12,14,15} and `xy[0..12]` from bytes 20..31; zero-extend the
tail (the X loop legitimately reads to byte 48 — assert only prefix-derived
values, never pretend the tail is real). Synthetic 64-byte fixtures carry
the rest: base-update emits `None`; a monotone column progression yields
monotone positions and `Σdx = final − initial`; the wrap edges (`127 → −128`
reads as +1, `−128 → 127` as −1) clamp to 0; button bit 0; 63/65-byte input
refused. The real displacement check is the hardware gate — host-green is
"arithmetic proven", not "trackpad verified".

**Increment 2 — the composite claim (`kernel/src/usb.rs` + `usbwire`).**
New `usbwire::find_geyser_trackpad(cfg, interface_number)` with
`finish_mouse`'s framing rules (declared-endpoint cross-check, HID
descriptor, an interrupt-IN endpoint, `bInterval 1..=255`), matching class
3 / protocol 0 / the requested `bInterfaceNumber`, and requiring
`wMaxPacketSize == 64` (the 64-byte datalen; anything else is refused, not
guessed). `Classified::Keyboard` grows `Option<Trackpad { config_value,
interface_number, endpoint }>` — matched only when
`vid == 0x05ac && pid ∈ 0x021a..=0x021c`; **no** SET_IDLE/SET_PROTOCOL to
If 1. `bring_up`: on a composite, take the **other free pipe slot**, copy
`addr`, `maxpkt0`, `low_speed` from the keyboard pipe (already addressed and
configured), set `endpoint` and `role = Trackpad`, run increment 3's init
**on that pipe**, then `found.pointer = pipe` and print
**`USB_TRACKPAD_OK`** — additive, unreachable in QEMU (no `05ac:021b`). Both
ports occupied ⇒ no free pipe ⇒ skip with one line (keyboard first).

**Increment 3 — the init + the 64-byte runtime.** Add bounded
`control_write(pkt, data)` beside `control_out` (SETUP → one or more OUT
TDs from DATA1, alternating, → status IN DATA1; `data.len() <=
DATA_BUF_LEN`), then on the pointer pipe, **before any interrupt TD exists
on it**: `control_in(setup(0xa1, 0x01, 0x0300, 0, 8))` must return exactly
8; if `buf[0] != 0x04` set it (the capture writes `04 05 00 00 00 00 00 00`
back); `control_write(setup(0x21, 0x09, 0x0300, 0, 8), &buf)`. Any failure:
one serial line, no pointer, keyboard unaffected; `LAST_ERROR` records it.
Runtime: `Role::Trackpad`; `interrupt_spec` already uses `maxpkt = 64`;
`finish_interrupt` returns a 64-byte buffer with role validation; `pump`'s
Trackpad arm calls `Geyser::report` and injects
`MouseEvent { dx, dy, buttons: LEFT if left, overflow: false }`, reporting a
queue refusal on the serial line like the boot-mouse arm. No runtime clamp:
the parser's bounds are the bound.

**Increment 4 — pins (`xtask/src/f15_pins.rs`).** Structural,
projection-guarded, with negative controls: the init's `0x0300`/`0xa1`/`0x21`
sequence is issued only from the pointer pipe; no `SET_IDLE`/`SET_PROTOCOL`
targets interface 1; `find_geyser_trackpad` requires protocol 0 and
`max_packet_size == 64`; `pump`'s Trackpad arm calls `usbwire::geyser` (not
`parse_boot_mouse`); the keyboard branch has no geyser call; ABI 0..=41
untouched; no `install.rs`/`ata.rs`/`ahci.rs` path.

## §3 Acceptance gates

**Host/QEMU gates — scoped explicitly (they prove the mechanism, not the
hardware):**
- `cargo test -p usbwire` — real prefixes through the reorder, synthetic
  full-report arithmetic, the wrap/clamp edges, the i64 max-pressure vector,
  the refusals, the finder's negative controls.
- `cargo xtask check` (fmt + clippy, host and kernel target, host tests,
  kernel cross-build), `cargo test -p xtask`, `git diff --check` — exit 0.
- `cargo xtask smoke` 27 markers **byte-identical** (QEMU enumerates neither
  `05ac:021b` nor a geyser interface; the new code is inert there);
  `smoke-install`, `smoke-ssh`, `smoke-user`, `tabshell`, `desktoptest`
  unchanged. QEMU cannot model geyser3/4: transport by the existing lanes,
  parser by host tests. QEMU-green is "mechanism proven", not "hardware
  verified".

**The REAL gate — the hardware loop (depends on packet 46, already pushed).**
Packet 46's automation slice is in `4126f09..0d4844f`: combined tab-shell
boot with sky2 + DHCP + sshd (`:2222`) + the authenticated screenshot
listener (`:2226`). The operator boots the MacBook2,1 from DVD (Option/C),
**swipes once**, and the orchestrator reads a PPM over ssh: the cursor is
displaced from rest in the swipe direction (a second swipe moves it
further). **Keyboard unaffected is part of the gate**: the operator types a
character into the shell after the swipe and it echoes on screen. Until then
nothing here is "verified" (D-13); a wrong `Y_SIGN` shows as an inverted
swipe and flips one constant, not the parser.

## §4 Fail-closed + STOP

1. **A trackpad failure must not touch the keyboard or the shell.** The
   pointer pipe has its own `dead` latch (`poll_pointer` :1978–1985), arena
   and soft boot failure (:1924–1927); the keyboard never routes through
   geyser code (§2 increment 4 pin).
2. **Bounded everywhere.** Every wait keeps `POLL_LIMIT` + tick deadlines +
   `STALLED_FRAME_LIMIT` (the F1.5 `STALLED_POLL_LIMIT` lesson, distinct-frame
   counter included: a burst inside one 1 ms frame adds one step only); the
   init uses the bounded `run_specs`/`wait_td`; no new spin loop; the 200 Hz
   stream costs one bounded poll per event-pump pass.
3. **No installer paths, no new syscall, ABI 0..=41 intact** (D-9, D-47);
   no existing marker changes; `USB_TRACKPAD_OK` is additive and unreachable
   in QEMU; `USB_KBD_OK`/`USB_MOUSE_OK`, `configure_interface`'s If-0 calls
   and `POINTER_AVAILABLE` keep their meaning; every new `unsafe` (the
   64-byte copy, `control_write`'s staging) carries a concrete `// SAFETY:`.
4. **STOP** if: any existing lane's marker set changes; the keyboard pipe
   wedges after the init (the §1 finding — report, do not retry blindly); a
   delta leaves `(sensors−1)·64`; a settled `Y_SIGN` inverts; any diff
   reaches `install.rs`, `ata.rs`, `ahci.rs` or the wipe-marker paths.

## §5 Review plan

**One cross-model review of the whole feature diff** (D-13/D-47; the
operator's hardware session is the boundary gate). The code author is
GLM-5.3-Flash (D-30), so the reviewer is an eligible pool model that is not
GLM: **Kimi K3.1 Pro** (cap: two concurrent — queue if both busy), else
MiniMax-M3.1-Flash. The review attacks: the reorder offsets and Y-pair count
against `appletouch.c`; the difference-vs-base semantics (no invented
accumulation); the i64 deviation and the max-pressure vector; the
`Y_SIGN`/`x == 0` sentinels; the new `control_write`'s toggle sequence; the
wedge risk (own arena, init before any TD); the 64-byte return buffer and
role validation; the pins' negative controls.

## §6 Decisions for the operator (only what blocks)

**None.** Nothing needs ratification. Two non-blocking notes: the captures
hold only 32-byte prefixes (a binary-usbmon re-capture would let the
real-vector test cover X too, but the hardware gate is the real proof), and
the Y-axis sign is an implementation constant settled by that gate.
---

## §8 Critic amendments (2026-12-06, Laguna — verdict NOT-READY; F1/F2/F3 valid, 2 premises refuted)

1. **F1 — the `control_write` spec must be complete before implementation**: name
   the data-stage buffer bound (8 B suffices for SET_REPORT), the DATA0/DATA1
   toggle behavior for a control transfer WITH a data stage (the existing
   `control_out`/`control_in` only handle the no-data form), the NAK/stall
   handling (bounded retries → fail-soft: the init failure degrades the driver
   to disabled, never halts), and the fact that this is the kernel's FIRST
   downstream-write USB primitive — pin it (`xtask`) with a negative control.
2. **F2 — the 64-byte role validation needs named anchors**: the packet states
   `finish_interrupt` returns `[u8; 8]` — the delta must name the exact
   role-based length validation (each pipe declares its expected report length;
   a mismatched length is dropped with a diagnostic, never parsed). The parser
   vectors: 32-byte prefixes from the captures + synthetic full-64 fixtures
   (the author's own correction stands).
3. **F3 — the If-0 isolation must be ENFORCED, not documented**: a lane
   assertion/pin that the composite enumeration claims interface 1 ONLY (If 0
   and If 2 stay unclaimed), plus the keyboard route proof (`TABSHELL_KEY_ROUTED`
   remains green after the trackpad init in the lane).
4. **Parser placement**: the geyser3/4 parser is PURE SAFE code (no unsafe
   needed) — place it where it can be host-tested without dragging kernel
   unsafe context; `usbwire` has `#![forbid(unsafe_code)]`, so the parser is
   fine there ONLY if it stays 100% safe — verify, else a small standalone
   host-test crate.
5. **REFUTED premises** (not amendments): packet 46 (the automation slice) IS
   verified — Laguna ran its own layer-A PASS — and pushed (`4126f09..0d4844f`);
   the real gate's dependency is on VERIFIED code. The `9aec245` commit is the
   author's own 1-line fixup, normal hygiene, not a defect signal.
