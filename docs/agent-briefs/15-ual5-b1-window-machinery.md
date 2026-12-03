# Stage B1 — UAL-5: the kernel-side window machinery (no syscall yet)

**Status:** ready to launch once **A1** lands (it owns
`kernel/src/userland/sched.rs` and the final surface-handle API; B1 must not
touch `sched.rs`).

**Source of truth:** `docs/agent-briefs/12-ual5-window.md` — the merged
blueprint. This brief is the **execution packet**: it says what to build, in
what order, and what must be true afterwards. Read §2 (the operator's
settled decisions), §3 (the design), §5 (the fail-closed matrix) and §4's
B1 row of the blueprint first; they are binding and **not** to be
relitigated.

**Goal:** a third compositor client variant (`Client::User(UserSurface)`)
plus the seam that lets the compositor sample a ring-3 surface's pixels by
physical address, the opaque generation-checked window id, the compositor
singleton, and the pure arithmetic extracted into `mmpolicy`.
**No syscall in this slice** — the ABI is untouched.

## 1. Why B1 is separable

B1 is pure kernel work with **no ABI change**: no new syscall number, no
`userlib` mirror, no `docs/syscall-abi.md` edit, no `user/` change. That is
deliberate — B1 can be reviewed, reverted and bisected independently of
B2, which is the only slice that carries the ABI. **Do not** add the
syscalls in B1. **Do not** renumber anything.

## 2. What lands

### 2.1 The client variant

`kernel/src/gfx/compositor.rs:157` currently has `Client { Terminal, Info }`.
Add a third variant carrying the user's surface handle:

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

- The compositor holds **only** an opaque handle plus the owner pid — never
  a frame address. The surface registry remains the **sole** owner and the
  **sole** freer of the frames; the pixels are resolved *through the
  registry at blit time*, so a dead, unmapped or stale surface **fails
  closed** instead of dangling.
- `owner` is mandatory: it is what lets the compositor refuse a foreign
  window with `EPERM` and lets the dead-owner reaper identify a corpse.
- `width`/`height` are the *client rect* dimensions, derived from the
  surface — the surface **is** the window's pixels (no scaling, no
  cropping), so they are pure data, not a second source of truth.
- `Terminal` is ~814 B inline, so the enum is already a `large_enum_variant`;
  `UserSurface` adds **32 B** (< 4 % of the variant) and **zero frames**. An
  inline frame array inside `Client` is impossible (`Window` is `Copy` inside
  `[Option<Window>; 8]`) — the handle is the only correct carrier.
- The registry **stays where it is**: `kernel/src/userland/gfx_surface.rs`.
  Do **not** move it into `kernel/src/gfx/`. The registry is a
  userland-subsystem service; `kernel/src/gfx/` is the kernel-mode
  compositor and does not know about user handles. Moving it would create a
  dependency inversion and duplicate the ownership rules the cross-review of
  `bf6e7a3` validated.

### 2.2 The pixel-source seam (the one place `gfx/` learns "user pixels")

```rust
pub type UserBlit =
    for<'a> fn(handle: i64, owner: u32, dst: &mut Surface<'a>, x: i32, y: i32,
               width: usize, height: usize) -> bool;
```

- The compositor stores **one** `UserBlit` (a function pointer is `Copy`, so
  there is no `static_mut_refs` hazard).
- During `draw_window`, a `Client::User` calls it; `false` means "these
  pixels are not available" → the compositor sets an internal failure flag
  and **does not flush**.
- The resolver itself lives in `kernel/src/userland/gfx_surface.rs` (the
  registry owner) and copies **from the physical frames into the
  destination row** using the existing `sample_to_raw` page-splitting copy.
- This keeps the dependency one-way: `userland → gfx` only.
  `kernel/src/gfx/` **never** calls into `kernel/src/userland/` and **never**
  learns what a surface is.

`kernel/src/gfx/surface.rs` gains one method:
`pub fn row_mut(&mut self, y: usize) -> Option<&mut [u32]>` (the existing
`row(y)` is immutable). All blit clipping goes through the existing checked
rectangle intersection.

### 2.3 The compositor singleton

The compositor becomes a kernel-owned singleton so that a **syscall can
present under the user's CR3** — there is no kernel-mode event loop that can
run while ring 3 runs:

```rust
static mut COMPOSITOR: Option<Compositor> = None;
pub fn install_compositor() -> Result<(), CompositorError>;
pub fn with_compositor<R>(f: impl FnOnce(&mut Compositor) -> R) -> Option<R>;
```

- The back buffer is **one-shot**: the `wm` lane takes it through
  `gfx::wm::boot_proof`, the ring-3 lanes will take it through
  `install_compositor()`. The modes are mutually exclusive, so there is no
  conflict; a second `install` returns `None` and the caller refuses
  loudly.
- `gfx::wm::boot_proof` is **refactored onto the singleton** without
  changing a byte of its behaviour. The `wmtest` summary line and its PPM
  assertions must stay **identical**.
- **Aliasing is enforced by the API, not by a comment:** the compositor is
  touched only through `with_compositor`, whose `&mut Compositor` cannot escape
  its closure. The `wm` event loop (where **no user process exists**) and B2's
  syscall path (whose `int 0x80` interrupt gate runs with **IF=0**) remain
  mutually exclusive. A dynamic borrow guard also rejects re-entrant nested
  acquisition before it can create a second mutable reference. No safe API
  returns `&'static mut Compositor`.
- **Missing and refusing stay distinct:** `with_compositor` returns `None` only
  when no compositor is installed. A closure may itself return `Result<R, E>`,
  producing `Some(Err(E))`; callers must not flatten that into the `None` case.
  The WM maps `None` to `WmError::BackBufferUnavailable`; B2 maps it to
  `ENOSYS`, while preserving the closure's own error unchanged.

### 2.4 The window service's use of the registry — **this lands in B2, not B1**

`kernel/src/userland/gfx_surface.rs` will gain two
`pub(in crate::userland)` items (no change to the existing `find`/`retire`/
`prune_dead` semantics):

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

**B1 does NOT land these.** The merged blueprint's **B2 row is
authoritative** and lists them there ("the three syscalls (37–39): …
`gfx_surface.rs`'s `with_surface` / `blit_user_surface`"), because they are
the *window service's* dependency on the registry — and the window service is
B2's. B1 has no window service and no ring-3 surface, so it has nothing to
resolve.

**B1 proves the blit path with a test resolver instead.** The `UserBlit`
seam is a plain function pointer, so B1 installs a **kernel-owned** resolver
(the static pattern of §3) directly into the compositor. The seam, the
clipping and the "resolver returned false ⇒ do not flush" rule are all
exercised; the registry lookup is not — and the registry lookup is
**B2's** to prove, together with the real resolver.

This also keeps B1 clear of `kernel/src/userland/gfx_surface.rs`, which
**A1's fix** touches (F3-4's textual assertion about `retire`'s
`saturating_add` and `sys_create`'s `generation_is_usable` filter). One less
overlap between concurrent slices.

`with_surface` runs `prune_dead` **first** — in B2, so a window syscall is
also a prune point; otherwise the registry's lazy prune would only ever run
on *surface* syscalls (blueprint risk R2).

### 2.5 `mmpolicy` — the host-testable part

`mmpolicy` is `#![no_std] #![forbid(unsafe_code)]` and host-tested; the
kernel is never host-tested. Therefore the **pure** UAL-5 rules go into
`mmpolicy`, with real unit tests in `cargo test -p mmpolicy` — the only
place UAL-5's arithmetic can be regression-tested without a QEMU lane:

- `window_id_encode(slot, generation) -> u64` /
  `window_id_decode(id) -> Option<(slot, generation)>`;
- the generation **saturation** rule (saturate → refuse, never wrap);
- `client_frame(x, y, client_w, client_h)` → the outer frame is
  `client_w + 4` wide and `client_h + 26` tall (`BORDER = 2`,
  `TITLE_HEIGHT = 22`), so the client rect is exactly `(x+2, y+24)`;
- `title_fits(title_len, client_w) -> bool`;
- the window-budget constant (the compositor's `MAX_WINDOWS = 8`).

**Window id:** opaque `u64` = `(generation << 8) | slot`, `generation ≥ 1`,
`slot ∈ [0,8)`. The kernel clients keep ids 1 and 2, so the user id space
(≥ 256) cannot collide. `Window.id` changes from `u8` to `u64` — a contained
change (`Window::new`, `seed_proof_windows`, the duplicate-id check).

**Generation:** per slot, incremented on removal; **saturating, never
wrapping** — a saturated slot refuses new allocations with `ENOMEM`. This is
the same discipline the UAL-4b review demanded of the surface handle, and it
makes "a stale window id → `EINVAL`" true.

### 2.6 The geometry rules (exact, so the PPM assertions can be computed)

- `surface_w ≥ 76` and `surface_h ≥ 34` (the compositor's 80×60 minimum).
- `x ≥ 0`, `y ≥ 0`, `x + surface_w + 4 ≤ fb_width`,
  `y + surface_h + 26 ≤ fb_height`.
- `title_len ≤ min(TITLE_CAP = 24, (surface_w - 7) / 8)` — the title bar is
  `surface_w` wide, the text starts at `inner.x + 7` with 8-px glyphs, and
  `draw_text` clips only against the *surface*, not against the title rect.
  Without this rule a long title bleeds past the title bar.
- A title byte must be printable ASCII (`0x20..=0x7E`).

### 2.7 The CR3 facts that make this design possible

- The kernel is linked at **2 MiB**, i.e. inside the low 4 GiB, so every
  kernel address (code, BSS, the 4 MiB back buffer, the kernel stacks) is
  **identity-mapped**.
- Every user CR3 contains `PML4[0] = the kernel identity map with U/S
  cleared` → supervisor-only but **present in every CR3**. Hence *physical
  address == usable pointer* in ring 0, under **any** CR3. This is precisely
  why `gfx_surface_read` can copy from frames under the caller's CR3.
- The `int 0x80` gate is an **interrupt gate**, so a syscall runs with
  **IF=0**.
- The scheduler loads the user's CR3 on every switch and **does not change
  it on syscall entry** → **during the whole present path the CR3 is the
  user's**.

The flow therefore: the blit reads **only** through the identity map; no CR3
switch, no user-page mapping; the destination is the back buffer's virtual
== physical address; the framebuffer's physical base is < 4 GiB. It never
loads the user's CR3 to read pixels, never maps the user's pages into a
kernel table, never runs at CPL3, and never touches the surface's *user* VA.

### 2.8 The redraw cost — bounded and measured

A full 1280×800 redraw copies 4 MiB. On a 2.16 GHz Core2 that is not free,
and a redraw loop that redraws the whole screen every iteration is exactly
the 100 %-CPU busy-loop the USB idle fix removed. The design must pace:
redraw **only on change**, and the ring-3 side must not busy-poll. In B1
there is no ring-3 side yet, but **the compositor must not acquire a
redraw loop** in this slice — `present` is synchronous and on demand.

## 3. The `wmtest` evidence — how B1 proves itself without a syscall

This is the crux of B1's acceptance: **B1 has no ring-3 client**, so it
needs a **kernel-side test client** to prove the new machinery actually
blits.

- The `wm` lane's proof gains a **kernel-owned static pattern** installed
  through a **test resolver** (a `UserBlit` that paints a known pattern
  instead of reading a surface).
- The pattern is **added, rendered, read back through the existing
  `verify_full_frame` machinery**, and then **removed before the two seeded
  clients are added**, so the final scene — and therefore **every existing
  `wmtest` PPM assertion** — is **bit-identical to today's**.
- That is the whole trick: the new machinery is exercised and *proved*, and
  the existing assertions stay untouched.

The `wmtest` summary line and its PPM assertions must be **identical** to
today's, byte for byte. The operator diffs them.

## 4. The fail-closed matrix

**Global rule:** *every refusal leaves the state unchanged*. Concretely: no
window is created, no id is allocated, no generation is bumped, no surface
is retired, no frame is freed, and **the framebuffer is not modified** on any
refusal.

In B1 there is no syscall, so the errno column lands in B2. What B1 must
guarantee is the *mechanism* those errnos will use:

| Situation | B1's behaviour |
|---|---|
| the resolver cannot produce the pixels | `blit_user_surface` returns `false` → the compositor sets its failure flag and **does not flush**. The framebuffer is untouched. |
| a foreign owner | the registry's `find` semantics (already cross-reviewed in `bf6e7a3`) decide; B1 must not add a second, weaker ownership check. |
| a dead owner | the window's `owner` is checked against `sched::process_is_live` by the **userland** layer (which may call `sched`), not by the compositor (which may not). |
| a malformed or stale id | `window_id_decode` returns `None` → the id is invalid. The kernel clients keep ids 1 and 2; the user id space starts at 256 and cannot collide. |
| an exhausted generation | **saturate, never wrap** → refuse. |

**No new errno is introduced.**

## 5. Files you may touch, and no others

- `kernel/src/gfx/compositor.rs`
- `kernel/src/gfx/surface.rs`
- `kernel/src/gfx/wm.rs` (the singleton refactor of `boot_proof`, and the
  kernel-owned **test resolver** of §3)
- `kernel/src/gfx/mod.rs` (if the singleton accessor needs a home)
- `mmpolicy/src/lib.rs`, `mmpolicy/tests/policy.rs`
- `xtask/src/wmtest.rs` (the test client and the PPM read-back)

**Not** `kernel/src/userland/gfx_surface.rs` (the registry's `with_surface` /
`blit_user_surface` are **B2's** — §2.4), **not**
`kernel/src/userland/sched.rs` (A1 owns it), **not**
`kernel/src/userland/load.rs` (the install point is B2/B3), **not**
`user/**`, **not** `userlib/**`, **not** `docs/syscall-abi.md` (no ABI
change in B1), **not** `docs/std-port-plan.md` (the renumber is B2), **not**
`xtask/src/abi.rs`, **not** `docs/roadmap.md` or `docs/agent-briefs/**` (the
operator owns those). No new dependency. If something outside this list
must change, **stop and report it**.

## 6. Verification to run and report (with exit codes)

1. `cargo test -p mmpolicy` → 0, new tests named (id codec round-trip, the
   generation saturation, the geometry derivation, the title-fit rule).
2. `cargo test -p xtask` → 0.
3. `cargo xtask check` → 0.
4. `cargo clippy --workspace --all-targets -- -D warnings` → **expected to
   fail** in the untouched `user/hello` crate (pre-existing: the host-test
   `no_std` unwinding / duplicate `panic_impl`). Prove the same failure
   exists without your change in a scratch clone. **Do not fix `user/hello`.**
5. `cargo fmt --all -- --check` → 0.
6. `git diff --check` → 0.
7. `git status --porcelain` → show it; confirm you changed only your files.

**Do not run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — reserved for the operator.

## 7. What the operator runs afterwards (the acceptance)

| Lane | Expected |
|---|---|
| `cargo xtask wmtest` | **unchanged** — the scene, the `WM_OK` chain and the PPM assertions **byte-identical** to today's. The operator diffs the PPM output. |
| `cargo xtask desktoptest` | unchanged — 11 boot markers plus the existing rendered-cell assertions |
| `cargo xtask smoke-user` | unchanged — 35 markers (B3 raises it to 36) |
| the other six lanes | unchanged |

## 8. After this stage

- The operator commits and pushes.
- A **cross-model review by a model that did not author this change** is
  required before UAL-5 may be described as verified.
- Then **B2** (the only ABI change: syscalls 37–39, the `userlib` mirror,
  the `docs/syscall-abi.md` rows and title, and the `docs/std-port-plan.md`
  renumber 37–55 → 40–58, all in **one** commit).
