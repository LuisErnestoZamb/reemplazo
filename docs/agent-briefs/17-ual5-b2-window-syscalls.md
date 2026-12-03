# Stage B2 — UAL-5: the three window syscalls (the only ABI change)

**Status:** ready to launch once **B1** lands and is cross-reviewed.

**Source of truth:** `docs/agent-briefs/12-ual5-window.md` — the merged
blueprint. This brief is the **execution packet**. Read §2 (the operator's
settled decisions), §3 (the design), §5 (the fail-closed matrix) and §4's
**B2 row** first; they are binding and **not** to be relitigated.

**Goal:** the three window syscalls (37–39), the window service that owns
them, the registry's real pixel resolver, the `userlib` mirror, the ABI
document's three representations, and the `std` plan's renumber — **all in
one commit**.

## 0. Preconditions

- **B1 has landed and been cross-reviewed.** B2 builds on the
  `Client::User(UserSurface)` variant, the `UserBlit` seam, the compositor
  singleton, the `add_user_window` / `remove_user_window` / `present`
  operations and the `mmpolicy` window arithmetic.
- **A1's fix has landed.** `gfx_window_create`'s validation uses the
  **final** surface-handle API: `surface_handle_encode` / `surface_handle_decode`
  / `surface_handle_generation_is_usable`, with the generation capped at
  `0x7FFF_FFFF` and a saturated slot permanently retired. Do not re-derive
  the handle rules.
- The live ABI is currently **37 numbers `0..=36`**; after B2 it is
  **40 numbers `0..=39`** and the next free number is **40**.

## 1. Why B2 is separable

**B2 is the only slice in the whole UAL-5 track that changes the ABI.**
Every number must land in **all three representations in one change** — the
kernel's constants, the `userlib` mirror and `docs/syscall-abi.md` §4 — plus
the prose summary (the count and the range) and the document's title. The
ABI drift guard (`xtask/src/abi.rs`) enforces exactly that, and it is in the
pre-commit gate.

B2 also carries the `std` port plan's renumber, because UAL-5's 37–39
collide with the plan's proposed 37–55. The plan's numbers move to
**40–58** in the same commit (blueprint risk R3). B3 and B4 need B2 but do
not change the ABI, so they can be reviewed and reverted independently.

**Do not split B2.** A commit with the kernel constants but not the mirror
(or not the docs) fails the guard, and a commit that renumbers the `std`
plan separately leaves a window in which two documents claim the same
numbers.

## 2. What lands

### 2.1 The three numbers

In **one** kernel file — `kernel/src/userland/gfx_window.rs` (new) — so
there is no cross-module `NR_*` name collision:

```rust
/// `gfx_window_create(surface: i64, x: i32, y: i32, title: *const u8, title_len: u64) -> window_id` (37).
pub const NR_GFX_WINDOW_CREATE: u64 = 37;
/// `gfx_window_present(window: i64) -> 0` (38).
pub const NR_GFX_WINDOW_PRESENT: u64 = 38;
/// `gfx_window_destroy(window: i64) -> 0` (39).
pub const NR_GFX_WINDOW_DESTROY: u64 = 39;
```

**Five arguments for `create`** — the ABI has six argument registers and a
flat signature would need seven (handle, x, y, w, h, title_ptr, title_len).
The **client size is not an argument**: it is the surface's size. So the
signature fits in five, with no struct-by-pointer and no bit-packing, which
keeps the repo's flat `(ptr, len)` ABI style.

**Three numbers, not two.** `create` registers state and presents
**nothing**; `present` is the only operation that pushes pixels; `destroy`
removes the window and re-presents the scene. Without a separate `present`,
a client could never update its window without destroying and recreating it
— losing the id.

### 2.2 The window service

`kernel/src/userland/gfx_window.rs` owns the window table and the three
handlers. It sits in the **userland** layer, not in `kernel/src/gfx/`,
because it needs `sched` (for the live-owner predicate) and the surface
registry (for the pixel source).

**The window id** is opaque `u64` = `(generation << 8) | slot`, with
`generation ≥ 1` and `slot ∈ [0, 8)`. The kernel clients keep ids 1 and 2,
so the user id space (≥ 256) cannot collide. `Window.id` changes from `u8`
to `u64` — a contained change (`Window::new`, `seed_proof_windows`, the
duplicate-id check).

**The generation** is per slot, incremented on removal, and **saturates,
never wraps**: a saturated slot refuses new allocations with `ENOMEM`. This
is the same discipline the UAL-4b review demanded of the surface handle,
and it is what makes "a stale window id → `EINVAL`" true. The arithmetic
lives in `mmpolicy` (B1) and is host-tested there.

**The dead-owner GC.** Before validating, the window service prunes windows
whose `owner` is no longer live (`sched::process_is_live`, the same
predicate the registry uses). This is a *garbage collection of unreachable
state*: a dead owner's window cannot be named by any live process, so the
step can never affect the caller's view. The pruning lives in the
**userland** layer (which may call `sched`), not in the compositor (which
may not).

**`create` does not present.** It registers the window and returns the id.

**`present` does.** It resolves the window's surface through the registry,
asks the compositor to draw the scene, and flushes. The whole present runs
with **IF=0** (the `int 0x80` gate is an interrupt gate) and under the
**user's CR3** — the blit reads only through the supervisor's identity map,
so no CR3 switch and no user-page mapping is ever needed (blueprint §"The
CR3 facts" and risk R4).

**`destroy`** removes the window, bumps the slot's generation and
re-presents the scene.

### 2.3 The dispatch chain

`kernel/src/userland/syscall.rs` gains one `or_else` arm, mirroring the
existing `gfx_surface` one:

```rust
.or_else(|| {
    crate::userland::gfx_window::dispatch_gfx_window(
        n,
        [frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9],
    )
})
```

The chain's final `unwrap_or(ENOSYS)` must still catch every unknown
number. `dispatch_gfx_window` returns `None` for a number that is not
mine, exactly like `dispatch_gfx_surface`.

### 2.4 The registry's real pixel resolver

`kernel/src/userland/gfx_surface.rs` gains the two items the blueprint's
B2 row names (and **B1 deliberately does not**):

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

- `with_surface` runs `prune_dead` **first**, so a window syscall is also a
  prune point — otherwise the registry's lazy prune would only ever run on
  *surface* syscalls (blueprint risk R2).
- `blit_user_surface` copies **from the physical frames into the
  destination row** using the existing `sample_to_raw` page-splitting copy,
  and **never** trusts the surface's user VA. The registry's ownership
  rules decide; do not add a second, weaker ownership check.
- **Do not** change `find` / `retire` / `prune_dead` semantics.

### 2.5 The `userlib` mirror

`userlib/src/lib.rs` gains the three constants (the same numbers, the same
names) and the three wrappers, following the existing `gfx_surface_*`
style:

```rust
pub const NR_GFX_WINDOW_CREATE: u64 = 37;
pub const NR_GFX_WINDOW_PRESENT: u64 = 38;
pub const NR_GFX_WINDOW_DESTROY: u64 = 39;
```

The guard checks the docs' name against the `userlib` name lowercased, so
the names must be exactly `gfx_window_create`, `gfx_window_present` and
`gfx_window_destroy` on both sides.

### 2.6 `docs/syscall-abi.md` — all three representations

The document carries **three** statements of the live range and they must
move together:

1. **The title** (line 1): `# Userland syscall ABI (live, numbers 0–36)` →
   **`numbers 0–39`**. The guard checks the title's **minimum and maximum**.
2. **The prose summary** (line 10): "the whole live surface is the 37
   numbers `0..=36`" → **40 numbers `0..=39`**. The guard checks the
   count, the minimum and the maximum.
3. **The §4 table**: three new rows, 37–39, in the format of the existing
   rows — `#`, name, args in SysV order, success, failure. The failure
   column lists the errnos the handler can actually return:

| # | Name | Args (SysV order) | Success | Failure |
|---|---|---|---|---|
| 37 | `gfx_window_create` | `surface: i64, x: i32, y: i32, title: *const u8, title_len: u64` | opaque window id | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM`, `-38` `ENOSYS` |
| 38 | `gfx_window_present` | `window: i64` | `0` | `-1` `EINVAL`, `-13` `EPERM`, `-38` `ENOSYS` |
| 39 | `gfx_window_destroy` | `window: i64` | `0` | `-1` `EINVAL`, `-13` `EPERM`, `-38` `ENOSYS` |

Also update §4's opening sentence ("Every number from `0` to `36`" → `39`),
§8's history table (the `0..=36` cell) and §10's table (the `0..=36` row →
`0..=39`, and the "a new number must be added here and mirrored in
`userlib` in the same change" rule stays).

**No new errno is introduced.** The existing seven are enough.

### 2.7 `docs/std-port-plan.md` — the renumber

The plan's §4.2 table currently proposes **37–55**. UAL-5 takes 37–39, so
the plan's numbers move to **40–58** — **every** proposed number shifts by
**+3**, in the table **and** in every prose reference to a proposed number
(`clock_sleep` (39) → (42), `futex_wait` (51) / `futex_wake` (52) → (54) /
(55), and so on).

The plan's **§1 "Live ABI boundary"** paragraph must move too: the live
surface becomes the **40 numbers `0..=39`**, numbers 37–39 are UAL-5's
window calls, and **the next free number is 40**.

The §4.2 heading ("Proposed numbers (37 and above)") becomes **"(40 and
above)"**, and the table's header cell `# (proposed)` stays.

**Every number in the plan that refers to a *live* syscall is NOT renumbered**
— the live numbers 0–36 keep their values. Only the *proposed* ones move.

## 3. The fail-closed matrix — binding

**Global rule:** *every refusal leaves the state unchanged*. Concretely: no
window is created, no id is allocated, no generation is bumped, no surface
is retired, no frame is freed, and **the framebuffer is not modified** on
any refusal (the pre-flight guarantees the compositor is not even entered).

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

### The geometry rules (exact, so the PPM assertions can be computed)

- `surface_w ≥ 76` and `surface_h ≥ 34` (the compositor's 80×60 minimum).
- `x ≥ 0`, `y ≥ 0`, `x + surface_w + 4 ≤ fb_width`,
  `y + surface_h + 26 ≤ fb_height`.
- `title_len ≤ min(TITLE_CAP = 24, (surface_w - 7) / 8)` — the title bar is
  `surface_w` wide, the text starts at `inner.x + 7` with 8-px glyphs, and
  `draw_text` clips only against the *surface*, not against the title rect.
  Without this rule a long title bleeds past the title bar.
- A title byte must be printable ASCII (`0x20..=0x7E`).

### The window id and its failure modes

- A malformed id (below 256, or a slot ≥ 8, or generation 0) → `EINVAL`.
- An id that decodes but names a slot that is empty → `EINVAL`.
- An id that decodes to a live slot but whose **generation** is stale (the
  slot was reused) → `EINVAL`.
- An id that names a **kernel** client's window (ids 1 and 2) → `EINVAL`:
  the kernel clients are not addressable by ring 3.

## 4. Files you may touch, and no others

- `kernel/src/userland/gfx_window.rs` (**new**)
- `kernel/src/userland/syscall.rs` (the dispatch arm only)
- `kernel/src/userland/gfx_surface.rs` (only `with_surface` /
  `blit_user_surface` — **do not** change `find`/`retire`/`prune_dead`
  semantics)
- `kernel/src/userland/mod.rs` (if the new module needs a `mod` line)
- `userlib/src/lib.rs` (the three constants and the three wrappers)
- `docs/syscall-abi.md` (title, prose, §4 rows, §4's opening sentence, §8,
  §10)
- `docs/std-port-plan.md` (the §1 boundary paragraph and the §4.2
  renumber 37–55 → 40–58, including every prose reference to a proposed
  number)

**Not** `kernel/src/gfx/**` (B1 owns the compositor; B2 only *calls* it),
**not** `kernel/src/userland/sched.rs` (A1 owns it), **not**
`kernel/src/userland/load.rs`, **not** `user/**` (B3 owns the ring-3
proof), **not** `xtask/src/abi.rs` (the guard is the operator's), **not**
`xtask/src/wmtest.rs` / `xtask/src/desktop.rs` (B1 and B4 own them), **not**
`docs/roadmap.md` or `docs/agent-briefs/**` (the operator owns those). No
new dependency. If something outside this list must change, **stop and
report it**.

## 5. Verification to run and report (with exit codes)

1. `cargo test -p mmpolicy` → 0.
2. `cargo test -p xtask` → 0. **This is the ABI gate** — the guard must
   pass with the three new numbers in all three representations.
3. `cargo xtask check` → 0.
4. `cargo clippy --workspace --all-targets -- -D warnings` → **expected to
   fail** in the untouched `user/hello` crate (pre-existing: the host-test
   `no_std` unwinding / duplicate `panic_impl`). Prove the same failure
   exists without your change in a scratch clone. **Do not fix
   `user/hello`.**
5. `cargo fmt --all -- --check` → 0.
6. `git diff --check` → 0.
7. `git status --porcelain` → show it; confirm you changed only your files.

**Do not run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — reserved for the operator.

### The ABI evidence — prove it in a scratch copy

Under
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/`
(never in the repo tree), on a copy of your own branch:

- Add **38** to the kernel only → the guard must **panic** (the drift
  class).
- Add **38** to the kernel and `userlib` but not the docs → the guard must
  **panic**.
- Add **38** to all three but leave the prose count at "37 numbers" → the
  guard must **panic**.
- Add **38** to all three and the prose but leave the **title** at
  `numbers 0–36` → the guard must **panic**.
- The clean tree → the guard **passes**.

Report each outcome with its exit code. The guard must fail **loudly**
(panic, exit 101), never with a warning and never with a skip.

**Note (from the A3 cross-review):** the guard's known latent fail-open
shapes are recorded in `docs/agent-briefs/13-abi-guard-cross-review.md`
(a declaration whose name and colon are split across lines, and a homoglyph
`NR_` name). Your three numbers are canonical one-liners, so they are not
affected — but do not "prove" the guard's completeness with those two
shapes, and do not try to close them here.

## 6. What the operator runs afterwards (the acceptance)

| Lane | Expected |
|---|---|
| `cargo xtask smoke-user` | **unchanged** — 35 markers (B3 raises it to 36) |
| `cargo xtask wmtest` | **unchanged** — the scene, the `WM_OK` chain and the PPM assertions byte-identical |
| `cargo xtask desktoptest` | unchanged — 11 boot markers plus the existing rendered-cell assertions |
| the other six lanes | unchanged |

Plus the operator's own gates: `cargo xtask check`, `cargo test -p mmpolicy`,
`cargo test -p xtask`, `cargo fmt --all -- --check`, `git diff --check`.

## 7. After this stage

- The operator commits and pushes.
- A **cross-model review by a model that did not author this change** is
  required before UAL-5 may be described as verified.
- Then **B3** (the ring-3 proof: `user/net/src/window.rs` + the
  `USER_WINDOW_OK` marker) and **B4** (the `desktoptest` pixel assertions),
  which are independent of each other.
