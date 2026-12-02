# Stage B — UAL-5: a ring-3 window over the native compositor

**Status:** blueprint **landed** (MiniMax-M3.1-Flash, read-only design work)
and **merged into this brief**. The operator's decisions on the blueprint's
six open questions are recorded in §2. **Not started** — no code yet.

**Goal:** a ring-3 process owns a **window** that the kernel compositor draws.
The compositor keeps its existing clients and gains one more variant; it is
extended, never replaced.

## 1. Why this stage is next

UAL-4b gave ring 3 a shared pixel **surface** (a kernel-owned frame buffer a
process can write into). It is the substrate: the kernel already owns the
frames, already samples them by physical address, and already has independent
surface budgets. UAL-5 is the step that makes a surface *appear on screen*.

## 2. The operator's decisions (settled — do not relitigate)

1. **The compositor's client type becomes a variant.**
   `kernel/src/gfx/compositor.rs:157` currently has `Client { Terminal, Info }`.
   UAL-5 adds a third variant carrying the user's surface handle. The shape
   must make the ownership explicit: the compositor holds a **kernel-owned**
   handle (a surface registry handle, not a user pointer), and the frames stay
   owned by the surface registry. The compositor never frees them.
2. **The registry stays where it is.** `kernel/src/userland/gfx_surface.rs`
   owns the registry; do **not** move it into `kernel/src/gfx/`. The registry
   is a userland-subsystem service; `kernel/src/gfx/` is the kernel-mode
   compositor and does not know about user handles. Moving it would create a
   dependency inversion and duplicate the ownership rules the cross-review of
   `bf6e7a3` just validated.
3. **The blit path runs under the compositor's CR3.** The compositor samples
   the user's frames by **physical address through the 4 GiB identity map** —
   the same mechanism `gfx_surface_read` already uses. It must not map the
   user's pages into the compositor's address space, and it must not run in
   the user's context.
4. **New syscall numbers start at 37** and must land in **all three**
   representations in the same change — the kernel dispatch, the `userlib`
   mirror, and the §4 table in `docs/syscall-abi.md` — or the ABI drift guard
   (`xtask/src/abi.rs`) fails the build. Do not renumber anything that exists.
5. **The redraw cost is bounded and measured.** A full 1280×800 redraw copies
   4 MiB. On a 2.16 GHz Core2 that is not free, and a redraw loop that
   redraws the whole screen every iteration is exactly the 100 %-CPU busy-loop
   the USB idle fix removed. The design must pace: redraw **only on change**,
   and the ring-3 side must not busy-poll.
6. **The `USER_WINDOW_OK` marker goes into `smoke-user`**, between
   `USER_SURFACE_OK` and `USER_NET_OK`, and `desktoptest` gains **pixel
   assertions** — not just a marker, but actual rendered-cell checks, the way
   the desktop lane already checks its tab state.

### The blueprint's six open questions — answered

| # | Question | Decision |
|---|---|---|
| 1 | Who owns 37–39, UAL-5 or the `std` plan? | **UAL-5 owns 37/38/39.** `docs/std-port-plan.md` §4.2 is renumbered **40–58 in the same change** (the `cf96d4f` precedent). The plan's block is *proposed, not live*; UAL-5's numbers become live first. |
| 2 | `desktoptest`: full flush or a rect-limited flush? | **Full flush** for UAL-5. It is the compositor's proven path and keeps the "the back buffer *is* the screen" invariant. The rect flush is recorded as the deferred optimisation — and it is also the mitigation for the present's IF=0 window. A rect flush needs a new `Framebuffer::write_row_range` and a second flush path, so it changes B1 and B4; it is not worth it now. |
| 3 | The file list | **Confirmed**, including the blueprint's four additions: `kernel/src/userland/gfx_window.rs` (new), `kernel/src/userland/gfx_surface.rs`, `mmpolicy/src/lib.rs`, `user/net/src/window.rs` (new), plus `xtask/src/wmtest.rs` (two `pub(crate)` visibility changes to share the PPM parser). |
| 4 | The in-flight `sched.rs` slice | **A1 must land first.** UAL-5 does not modify `kernel/src/userland/sched.rs`. |
| 5 | The surface handle ABI order | **A1's F3 remediation first**, then UAL-5's B2 — so `gfx_window_create`'s validation uses the final handle API. |
| 6 | Where the ring-3 proof lives | **`user/net/src/window.rs`**, the crate `smoke-user` already stages. `user/net` is a standalone workspace root with its own `Cargo.lock` and link args; adding a module there is acceptable and avoids a second standalone crate. |

## 3. The design, in one paragraph

A third variant to the compositor's client enum — `Client::User(UserSurface)`
beside `Client::Terminal` and `Client::Info` — so a ring-3 process that
already owns a kernel-owned, write-through pixel **surface** (UAL-4b) asks the
kernel to put that surface on screen as a **window**. The compositor
**samples the surface's frames by physical address through the 4 GiB
supervisor identity map** — exactly the mechanism `gfx_surface_read` already
uses — and blits them into the compositor's back buffer at the window's
client rect, then flushes the frame to the framebuffer. The compositor holds
**only an opaque surface handle plus the owner pid — never a frame address** —
so the surface registry remains the sole owner and the only freer of the
frames; the pixels are resolved *through the registry at blit time*, which
makes a dead, unmapped or stale surface **fail closed with `EINVAL`** instead
of dangling.

The present is **synchronous and on demand**: the syscall itself performs the
render + flush, so there is **no redraw loop, no timer, no scheduler change,
no input routing** (UAL-6/7/8 stay untouched) and no busy-poll on the ring-3
side.

### The shape

```rust
pub enum Client {
    Terminal(Terminal),
    Info,
    /// A ring-3 window. `handle` is an opaque **surface-registry** handle,
    /// never a user pointer; the frames stay owned by the registry.
    User(UserSurface),
}

pub struct UserSurface {
    pub handle: i64,   // the opaque surface handle (generation-checked)
    pub owner: u32,    // the pid that owns the surface
    pub width: u64,    // the surface's pixel width  == the client rect's width
    pub height: u64,   // the surface's pixel height == the client rect's height
}
```

`Terminal` is ~814 B inline, so the enum is already a `large_enum_variant`;
`UserSurface` adds **32 B** (< 4 % of the variant) and **zero frames**. An
inline frame array inside `Client` is impossible (`Window` is `Copy` inside
`[Option<Window>; 8]`) — the handle is the only correct carrier. `owner` is
mandatory: it is what lets the compositor refuse a foreign window with
`EPERM` and lets the dead-owner reaper identify a corpse. `width`/`height` are
the *client rect* dimensions, derived from the surface: the surface **is** the
window's pixels (no scaling, no cropping), so they are pure data, not a
second source of truth.

### The pixel-source seam (the one place `gfx/` learns "user pixels")

```rust
pub type UserBlit =
    for<'a> fn(handle: i64, owner: u32, dst: &mut Surface<'a>, x: i32, y: i32,
               width: usize, height: usize) -> bool;
```

The compositor stores **one** `UserBlit` (a function pointer is `Copy`, so no
`static_mut_refs` hazard). During `draw_window`, a `Client::User` calls it;
`false` means "these pixels are not available" → the compositor sets an
internal failure flag and **does not flush**. The resolver itself lives in
`kernel/src/userland/gfx_surface.rs` (the registry owner) and copies **from
the physical frames into the destination row** using the existing
`sample_to_raw` page-splitting copy. This keeps the dependency one-way:
`userland → gfx` only. `kernel/src/gfx/` never calls into `kernel/src/userland/`
and never learns what a surface is.

`kernel/src/gfx/surface.rs` gains one method: `pub fn row_mut(&mut self, y:
usize) -> Option<&mut [u32]>` (the existing `row(y)` is immutable). All blit
clipping goes through the existing checked rectangle intersection.

### The syscall ABI

| # | Name | Args (SysV order) | Success | Failure |
|---|---|---|---|---|
| 37 | `gfx_window_create` | `surface: i64, x: i32, y: i32, title: *const u8, title_len: u64` | opaque window id | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM`, `-38` `ENOSYS` |
| 38 | `gfx_window_present` | `window: i64` | `0` | `-1` `EINVAL`, `-13` `EPERM`, `-38` `ENOSYS` |
| 39 | `gfx_window_destroy` | `window: i64` | `0` | `-1` `EINVAL`, `-13` `EPERM`, `-38` `ENOSYS` |

- **Five args for create:** the ABI has six argument registers and a flat
  signature needs seven (handle, x, y, w, h, title_ptr, title_len). The
  **client size is not an argument** — it is the surface's size — so the
  signature fits in five with no struct-by-pointer and no bit-packing, which
  keeps the repo's flat `(ptr, len)` ABI style.
- **Window id:** opaque `u64` = `(generation << 8) | slot`, `generation ≥ 1`,
  `slot ∈ [0,8)`. The kernel clients keep ids 1 and 2, so the user id space
  (≥ 256) cannot collide. `Window.id` changes from `u8` to `u64` — a
  contained change (`Window::new`, `seed_proof_windows`, the duplicate-id
  check).
- **Generation:** per slot, incremented on removal; **saturating, never
  wrapping** — a saturated slot refuses new allocations with `ENOMEM`. This
  is the same discipline the UAL-4b review demanded of the surface handle,
  and it makes "a stale window id → `EINVAL`" true.
- **Three numbers, not two:** `create` registers state and presents
  **nothing**; `present` is the only operation that pushes pixels; `destroy`
  removes the window and re-presents the scene. Without a separate `present`,
  a client could never update its window without destroying and recreating it
  (losing the id). The brief's "window create / destroy / maybe present" is
  therefore resolved as **create / present / destroy**.
- **Same-change requirement:** the kernel constants (in
  `kernel/src/userland/gfx_window.rs` — exactly **one** kernel file, so no
  cross-module `NR_*` name collision), the `userlib` mirror, the §4 rows
  **and** the prose summary (the count and the range) all land in one change.
  The guard checks the declaration spelling, the name equality, the
  docs-name = `userlib` name lowercased, and the prose count/min/max.

### The compositor singleton

The compositor becomes a kernel-owned singleton so that a **syscall can
present under the user's CR3** — there is no kernel-mode event loop that can
run while ring 3 runs:

```rust
static mut COMPOSITOR: Option<Compositor> = None;
pub fn install_compositor() -> Result<(), CompositorError>;
pub fn compositor_mut() -> Option<&'static mut Compositor>;  // via addr_of_mut!
```

- The back buffer is **one-shot**: the `wm` lane takes it through
  `gfx::wm::boot_proof`, the ring-3 lanes take it through `install_compositor()`.
  The modes are mutually exclusive, so there is no conflict; a second
  `install` returns `None` and the caller refuses loudly.
- `gfx::wm::boot_proof` is **refactored onto the singleton** without changing
  a byte of its behaviour. The `wmtest` summary line and its PPM assertions
  must stay identical.
- **Where the ring-3 lanes install it:** `kernel/src/userland/load.rs::boot_proof`
  is the single choke point where a ring-3 process is about to run. Installing
  there covers the `smoke-user`, `desktop` and `demo` lanes at once, and does
  **not** touch the `wm`, `shell` or `production` modes.
- **Aliasing discipline:** the compositor is touched only from (a) the `wm`
  event loop, where **no user process exists** so no syscall can run
  concurrently, and (b) the syscall path, where the `int 0x80` interrupt gate
  runs with **IF=0**. State this in the code comments at the accessor.

### The registry API the window service needs

`kernel/src/userland/gfx_surface.rs` gains two `pub(in crate::userland)`
items (no change to the existing `find`/`retire`/`prune_dead` semantics):

```rust
/// Resolve a live, owned surface and run `f` under the registry's IF=0 guard.
pub(in crate::userland) fn with_surface<R>(
    handle: i64, pid: u32, f: impl FnOnce(&Surface) -> R) -> Result<R, i64>;

/// The resolver installed into the compositor; copies the surface's pixels
/// into `dst` by physical address. False = "not available" (fail closed).
pub(in crate::userland) fn blit_user_surface(
    handle: i64, owner: u32, dst: &mut Surface<'_>,
    x: i32, y: i32, width: usize, height: usize) -> bool;
```

`with_surface` runs `prune_dead` **first**, so a window syscall is also a
prune point — otherwise the registry's lazy prune would only ever run on
*surface* syscalls.

### `mmpolicy` — the host-testable part

`mmpolicy` is `#![no_std] #![forbid(unsafe_code)]` and host-tested; the
kernel is never host-tested. Therefore the **pure** UAL-5 rules go into
`mmpolicy`, with real unit tests in `cargo test -p mmpolicy` — the only place
UAL-5's arithmetic can be regression-tested without a QEMU lane:

- `window_id_encode(slot, generation) -> u64` / `window_id_decode(id) ->
  Option<(slot, generation)>`;
- the generation **saturation** rule (saturate → refuse, never wrap);
- `client_frame(x, y, client_w, client_h)` → the outer frame is
  `client_w + 4` wide and `client_h + 26` tall (`BORDER = 2`,
  `TITLE_HEIGHT = 22`), so the client rect is exactly `(x+2, y+24)`;
- `title_fits(title_len, client_w) -> bool`;
- the window-budget constant (the compositor's `MAX_WINDOWS = 8`).

### The geometry rules (exact, so the PPM assertions can be computed)

- `surface_w ≥ 76` and `surface_h ≥ 34` (the compositor's 80×60 minimum).
- `x ≥ 0`, `y ≥ 0`, `x + surface_w + 4 ≤ fb_width`,
  `y + surface_h + 26 ≤ fb_height`.
- `title_len ≤ min(TITLE_CAP = 24, (surface_w - 7) / 8)` — the title bar is
  `surface_w` wide, the text starts at `inner.x + 7` with 8-px glyphs, and
  `draw_text` clips only against the *surface*, not against the title rect.
  Without this rule a long title bleeds past the title bar.
- A title byte must be printable ASCII (`0x20..=0x7E`).

### The CR3 facts that make this design possible

- The kernel is linked at **2 MiB**, i.e. inside the low 4 GiB, so every
  kernel address (code, BSS, the 4 MiB back buffer, the kernel stacks) is
  **identity-mapped**.
- Every user CR3 contains `PML4[0] = the kernel identity map with U/S
  cleared` → supervisor-only but **present in every CR3**. Hence *physical
  address == usable pointer* in ring 0, under **any** CR3. This is precisely
  why `gfx_surface_read` can copy from frames under the caller's CR3.
- The `int 0x80` gate is an **interrupt gate**, so a syscall runs with
  **IF=0**.
- The scheduler loads the user's CR3 on every switch and **does not change it
  on syscall entry** → **during the whole present path the CR3 is the user's**.

The flow therefore: the blit reads **only** through the identity map; no CR3
switch, no user-page mapping; the destination is the back buffer's virtual
== physical address; the framebuffer's physical base is < 4 GiB. It never
loads the user's CR3 to read pixels, never maps the user's pages into a
kernel table, never runs at CPL3, and never touches the surface's *user* VA.

### The cost (estimates; the operator measures)

At the lane geometry (1024×768 framebuffer, 1280×800 back buffer):

| Stage | Traffic |
|---|---|
| `surface.clear(DESKTOP)` | 3.0 MiB written |
| desktop stripes | 0.375 MiB |
| the user blit (200×150 client) | 120 KiB read + 120 KiB written |
| `flush_full()` | 3.0 MiB written to the framebuffer |
| **total** | **≈ 6.6 MiB** |

Order of magnitude on the target (Core2 Duo T7400, 2.16 GHz, 3 MiB L3,
DDR2-667): the back buffer is L3-resident (≈ 0.4–0.8 ms); the framebuffer
flush writes 3 MiB to uncached memory (≈ 1–3 ms in QEMU, ≈ 2–5 ms on the
real panel); the blit is cold-cache reads of 120 KiB (< 0.2 ms).
**Total ≈ 1.5–4 ms in QEMU, ≈ 3–8 ms on the real MacBook2,1.** This is an
estimate, not a measurement.

The `time()` syscall has a 10 ms resolution, so the ring-3 proof can bound the
present's duration to ≲ 100 ms (a hang guard) but not time it precisely.

The whole present runs with **IF=0**: a 3–8 ms IF=0 section at 100 Hz can
delay one PIT tick and the network/keyboard IRQs behind it. The PIT counter
is hardware-driven, so the tick is **late, not lost** — but `clock::now_ms()`
therefore lags by up to the present's duration. Acceptable for UAL-5 (one
present per change); it is the pressure that will force UAL-7's frame pacing
and a dirty-rect flush later.

## 4. The sub-stages

Each is one PR-sized slice with its own review. **Do not merge them.**

| Sub-stage | What lands | Gate |
|---|---|---|
| **B1** | `Client::User(UserSurface)`; `Surface::row_mut`; the `UserBlit` seam; `add_user_window` / `remove_user_window` / `present`; the opaque generation-checked id; the singleton (`install_compositor`); `gfx::wm::boot_proof` refactored onto the singleton; the `mmpolicy` extraction (id codec, geometry, title rule). **No syscall yet.** | `cargo xtask check` green; `cargo test -p mmpolicy` green; the `wmtest` scene and the `desktoptest` chain **unchanged**. *Evidence:* the `wm` lane's proof gains a **kernel-side test client** — a kernel-owned static pattern installed through a **test resolver** — that is added, rendered, **read back through the existing `verify_full_frame` machinery** and then **removed before the two seeded clients are added**, so the final scene (and therefore every `wmtest` PPM assertion) is bit-identical to today's. |
| **B2** | The three syscalls (37–39): `kernel/src/userland/gfx_window.rs` (new), the dispatch chain, `gfx_surface.rs`'s `with_surface` / `blit_user_surface`, the `userlib` mirror, `docs/syscall-abi.md` (title, prose, §4 rows), and `docs/std-port-plan.md` renumbered **37–55 → 40–58**. | The ABI drift guard passes (`cargo test -p xtask`); the docs' count/range match the table; a stale handle and a foreign handle fail closed; `cargo xtask check` green. |
| **B3** | The ring-3 proof: `user/net/src/window.rs` (new) + one call in `user/net/src/main.rs`, and the marker in `xtask/src/main.rs`. | `smoke-user` green at **36 markers** with `USER_WINDOW_OK` between `USER_SURFACE_OK` and `USER_NET_OK`. |
| **B4** | `desktoptest` pixel assertions: the desktop app's window phase, `xtask/src/desktop.rs` (the screendump + PPM assertions), `xtask/src/wmtest.rs` (make `Ppm`/`assert_pixels` `pub(crate)`). | `desktoptest` green with the rendered-cell assertions **and** the new pixel assertions; `wmtest` still green. |

**Order rationale:** B1 is pure kernel work with no ABI change (so it can be
reviewed and reverted independently); B2 is the only ABI change and must carry
all three representations plus the `std` plan's renumber in the same commit;
B3 needs B2 but not B4; B4 needs B2 and is independent of B3.

## 5. The fail-closed matrix

**Global rule:** *every refusal leaves the state unchanged*. Concretely: no
window is created, no id is allocated, no generation is bumped, no surface is
retired, no frame is freed, and **the framebuffer is not modified** on any
refusal (the pre-flight guarantees the compositor is not even entered).

| Call | Condition | errno | State after |
|---|---|---|---|
| all | `pid == 0` | `EPERM` | unchanged |
| all | the compositor is not installed | `ENOSYS` | unchanged |
| create | handle malformed / stale | `EINVAL` | unchanged |
| create | handle live, **owned by another process** | `EPERM` | unchanged |
| create | the surface was **never mapped** / its frames are gone | `EINVAL` | unchanged |
| create | the geometry is out of range (size, x, y, framebuffer fit) | `EINVAL` | unchanged |
| create | the title is too long / not printable ASCII / does not fit the bar | `EINVAL` | unchanged |
| create | `title_ptr` is not a readable user range | `EFAULT` | unchanged |
| create | no free compositor slot | `ENOMEM` | unchanged |
| present / destroy | the id is malformed, unknown, or belongs to a kernel client | `EINVAL` | unchanged |
| present / destroy | the window belongs to **another process** | `EPERM` | unchanged |
| present | the window's surface is stale / unmapped / dead | `EINVAL` | **unchanged** — the window stays; `destroy` still works (it succeeds) |
| destroy | a valid id owned by the caller | `0` | the window is removed, the generation is bumped, the scene is re-presented |

**No new errno is introduced.**

**The GC step (dead owners).** Before validating, the window service prunes
windows whose `owner` is no longer live (`sched::process_is_live`, the same
predicate the registry uses). This is a *garbage collection of unreachable
state*: a dead owner's window cannot be named by any live process, so the step
can never affect the caller's view. The pruning lives in the **userland**
layer (which may call `sched`), not in the compositor (which may not).

## 6. The acceptance test

### Host-side gates

`cargo xtask check`, `cargo test -p mmpolicy` (the id codec, the generation
saturation, the geometry derivation, the title-fit rule), `cargo test -p xtask`
(the ABI guard + the desktop harness), `cargo fmt --all -- --check`,
`git diff --check`.

### Operator lanes (exclusive)

| Lane | Expected |
|---|---|
| `cargo xtask smoke-user` | **36 markers**, with **`USER_WINDOW_OK` between `USER_SURFACE_OK` and `USER_NET_OK`** |
| `cargo xtask desktoptest` | the existing 11 boot markers + the existing rendered-cell assertions **unchanged**, **plus** the new PPM pixel assertions |
| `cargo xtask wmtest` | **unchanged** — the scene, the `WM_OK` chain and the PPM assertions byte-identical |
| the other six lanes | unchanged |

### The `smoke-user` ring-3 proof (B3)

Mirroring the UAL-4b proof's style (`user/net/src/surface.rs`):

1. `gfx_surface_create(96, 64)` → handle; `gfx_surface_map(handle)` → VA;
   write a known pattern with ordinary CPL3 stores.
2. `gfx_window_create(handle, 8, 8, b"win")` → id `> 0`.
3. `gfx_window_present(id)` → `0`; `time()` before/after → elapsed `< 100 ms`
   (a hang guard).
4. `gfx_window_destroy(id)` → `0`.
5. `gfx_window_present(id)` → `EINVAL` (**stale window id**).
6. `gfx_window_create(0, …)` → `EINVAL` (**malformed surface handle**).
7. `gfx_window_create(unmapped_surface, …)` → `EINVAL` (**never mapped**).
8. `gfx_window_create(too_small_surface, …)` → `EINVAL` (**geometry**).
9. `gfx_window_present(999_999)` → `EINVAL` (**unknown id**).
10. Print **`USER_WINDOW_OK`**.

The **foreign-handle `EPERM`** path cannot be exercised from a single-process
lane — it is covered by code review plus the shared `find()` logic already
cross-reviewed in `bf6e7a3`. This is an explicit, recorded gap, not an
oversight.

### The `desktoptest` pixel assertions (B4)

The desktop app gains a **final phase**: create a **200×150** surface, map
it, fill it with **yellow `0xFFFF00`**, set the **top-left** pixel to
**magenta `0xFF00FF`** and the **bottom-right** pixel to **green
`0x00FF00`**, then `gfx_window_create(handle, 660, 420, b"ring3")` +
`gfx_window_present(id)`, then print a serial marker.

- **Geometry:** the outer frame is `(660, 420, 204, 176)`; the **client rect
  is `(662, 444)` … `(862, 594)`** — exactly 200×150 at a known screen
  position. The placement is deliberately **below the VGA text grid** (at most
  the top 400 rows in both supported geometries), so the text mirror never
  overwrites the window's pixels.
- **The harness** reuses the `wmtest` machinery: `wmtest::Ppm` and
  `wmtest::assert_pixels` become `pub(crate)`, plus an HMP `screendump`
  capture and a new `wait_window_pixels` step.
- **The assertions** (the PPM parser yields `0xRRGGBB`):
  1. `(662, 444)` == `0xFF00FF` — the top-left marker (proves the rect's
     origin and that the copy is not shifted);
  2. `(861, 593)` == `0x00FF00` — the bottom-right marker (proves the row
     length/stride and the copy's extent);
  3. `(700, 500)` == `0xFFFF00` — an interior fill pixel;
  4. `(862, 444)` == `0x9CB2C5` (`BORDER_COLOR`) — **just outside** the
     client, proving the client's size is *exactly* the surface's size and the
     border is intact;
  5. `(662, 443)` != `0xFFFF00` — inside the title bar, proving the client's
     top edge is at `y+24` and not `y+22`.
- The harness **fails loudly** if the framebuffer is smaller than 864×596 —
  the lane's geometry assumption, checked rather than assumed.

## 7. The risks, with their falsifiers

| # | Risk | How it would show up | Falsifier |
|---|---|---|---|
| R1 | The blit reads stale frames | the window shows the zero-fill, not the pattern | the ring-3 proof writes a known pattern and the compositor's output **must contain it**: the `wm` lane's readback (B1) and the desktop PPM assertions (B4) check exact pixel values |
| R2 | The compositor becomes a **second consumer** of the registry, so its lazy prune stops running | frame-accounting drift; a window outliving its surface | the window service calls `with_surface`, which **prunes first**, on every window syscall; the dead-owner GC reaps the window too |
| R3 | The new numbers collide with the `std` plan's proposals | the ABI drift guard fails | the plan's §4.2 is renumbered to **40–58 in the same change**; `cargo test -p xtask` must pass |
| R4 | The compositor's CR3 and the user's CR3 fight over the same page tables | a crash or a corrupted frame under concurrent access | the blit reads **only** through the identity map; no CR3 switch, no user-page mapping — and the present runs **under the user's CR3**, which is itself the proof |
| R5 | The ring-3 side busy-polls | 100 % CPU in the guest | the proof calls `present` **once** and then blocks in the existing key/yield loop; the idle measurement must stay near the recorded **19.88 %** |
| R6 | The present's **IF=0** window (≈ 3–8 ms) delays the 100 Hz PIT tick and the network IRQs | the clock lags; the network proof's timing shifts | the proof measures `time()` across the present and requires `< 100 ms`; the marker order and deadlines must not shift. If a real regression appears, the fix is UAL-7's pacing + a dirty-rect flush — **not** a change to the present's semantics |
| R7 | The back buffer is **one-shot** → a mode that installs it twice loses one | "BackBufferUnavailable" in a lane | `install_compositor()` returns `None` on the second call and the caller refuses **loudly**; the `wm` and ring-3 modes are mutually exclusive by construction |
| R8 | The compositor's **full flush** overwrites the VGA text mirror in the desktop lane | the desktop's text disappears from the *screen* (the **TEXT_RAM** assertions are unaffected — they read `TEXT_RAM` via `pmemsave`) | the window is placed at `(660, 420)`, **below** the VGA text grid, so the PPM assertions target pixels the text never touches |
| R9 | The surface is freed while the window is alive → a use-after-free | garbage pixels, or a crash | the compositor holds **only a handle**; the pixels are resolved through the registry at blit time; a stale handle → the present fails with `EINVAL` and **nothing is drawn**. *Falsifier:* the code review must show that no frame address is ever stored in `Client`/`Window` |
| R10 | A window id is reused → a stale id aliases a new window | the wrong window is presented/destroyed | the id carries a **per-slot generation** that **saturates instead of wrapping**; a stale id → `EINVAL`; the codec is unit-tested in `mmpolicy` |
| R11 | `Client::User` grows the compositor's memory | the `Window`/`Compositor` structs grow | the growth is **+32 B** on an 814-B variant (< 4 %); a `const` size assertion records the bound |
| R12 | The desktop's present happens **before** the UI is drawn, so the text must be redrawn over the compositor's background | a mixed screen | the app's existing `Screen::clear()` + draw redraws the whole 80×25 grid after the present, so the final screen is *text over the compositor's background*, with the window intact in the free area |
| R13 | The title bleeds outside the title bar | stray glyphs on the desktop | the syscall enforces `title_len ≤ (client_w - 7) / 8`; a `mmpolicy` unit test covers the rule |

## 8. Files likely to change

`kernel/src/gfx/{compositor,surface,wm,mod}.rs`,
`kernel/src/userland/gfx_window.rs` (**new**),
`kernel/src/userland/gfx_surface.rs`, `kernel/src/userland/{mod,syscall}.rs`,
`userlib/src/lib.rs`, `mmpolicy/src/lib.rs`, `mmpolicy/tests/policy.rs`,
`docs/syscall-abi.md`, `docs/std-port-plan.md`,
`user/net/src/window.rs` (**new**), `user/net/src/main.rs`,
`user/desktop/src/*`, `xtask/src/main.rs` (the marker list),
`xtask/src/desktop.rs` (the pixel assertions),
`xtask/src/wmtest.rs` (two `pub(crate)` changes), `docs/roadmap.md` (the UAL-5
row).

**Do not touch** `kernel/src/userland/sched.rs` (owned by stage A1), and do
not renumber any live syscall.

## 9. Verification

`cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask`, then the
operator runs `smoke-user` and `desktoptest` (exclusive lanes). A cross-model
review by a model that did not author the slice is required before UAL-5 may
be described as verified.
