# Stage B3 — UAL-5: the ring-3 window proof (`USER_WINDOW_OK`)

**Status:** ready to launch once **B2** lands and is cross-reviewed. B3 needs
B2 but **not** B4 — the two are independent.

**Two landed dependencies, both required for the proof to mean anything:**

1. **B2** (`c0d99c0`) — the syscalls 37–39, the `userlib` mirror and the ABI
   document. B2 is **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES) with
   **two F2s open**; one is a documentation sentence (already fixed by the
   operator) and one is a test-coverage gap (the two pure validators move
   into `mmpolicy`, in flight). Neither changes the ABI.
2. **B2b** (`2ad9807`) — the ring-3 compositor install. **Without it every
   call in this proof returns `ENOSYS`**, because the compositor only existed
   in the `wm` lane (which never reaches ring 3). B2b landed and closes that
   gap; the operator's `smoke-user` lane shows the install line between
   `ELF_OK` and `USER_RUN_OK`. **If `gfx_window_create` answers `ENOSYS`
   instead of an id, the compositor is not installed — stop and report it.**

**Source of truth:** `docs/agent-briefs/12-ual5-window.md` — the merged
blueprint. This brief is the **execution packet**. Read §2 (the operator's
settled decisions), §3 (the design), §5 (the fail-closed matrix) and §4's
**B3 row** first; they are binding and **not** to be relitigated.

**Goal:** the first **ring-3 client** of the compositor — a surface, a
window, a present, a destroy, and the negative paths that must fail closed.

**B3 changes no ABI.** The three numbers (37–39) landed in B2; B3 only
*uses* them through the `userlib` mirror.

## 1. Why B3 is separable

B3 is the **evidence** that B2's machinery works end to end from ring 3. It
adds one marker to one lane. It does not touch the kernel's dispatch, the
ABI document, the `std` plan, or the compositor — so it can be reviewed,
reverted and bisected independently of B4 (the `desktoptest` pixel
assertions), which needs B2 but not B3.

## 2. What lands

### 2.1 The proof

`user/net/src/window.rs` (**new**) mirrors the style of
`user/net/src/surface.rs` (UAL-4b's proof): a `prove()` function, the
`expect()` helper from `super`, and ordinary CPL3 calls through
`userlib as sys`.

The blueprint's ten steps, in order:

| # | call | expected |
|---|---|---|
| 1 | `gfx_surface_create(96, 64)` → handle; `gfx_surface_map(handle)` → VA; write a known pattern with ordinary CPL3 stores | the pattern is in the mapped VA |
| 2 | `gfx_window_create(handle, 8, 8, b"win")` → id | the id is `> 0` |
| 3 | `gfx_window_present(id)` → `0`; `time()` before/after → elapsed | `< 100 ms` (a **hang guard**) |
| 4 | `gfx_window_destroy(id)` → `0` | the window is gone |
| 5 | `gfx_window_present(id)` → `EINVAL` | **stale window id** |
| 6 | `gfx_window_create(0, …)` → `EINVAL` | **malformed surface handle** |
| 7 | `gfx_window_create(unmapped_surface, …)` → `EINVAL` | **never mapped** |
| 8 | `gfx_window_create(too_small_surface, …)` → `EINVAL` | **geometry** |
| 9 | `gfx_window_present(999_999)` → `EINVAL` | **unknown id** |
| 10 | print **`USER_WINDOW_OK`** | — |

**Step 3 is the hang guard and it matters.** The present runs with **IF=0**
(the `int 0x80` gate is an interrupt gate) for roughly 3–8 ms on the target
(blueprint §"The cost"), and it does so **under the user's CR3** — the
blit reads only through the supervisor's identity map, so no CR3 switch and
no user-page mapping is ever needed. A `time()` delta of `< 100 ms` bounds
the whole call. The estimate is an estimate; the **measurement** is the
gate.

**Steps 5–9 are the fail-closed proof.** Each one must leave the state
unchanged: no window created, no id allocated, no generation bumped, no
frame freed, and the framebuffer untouched.

### 2.2 The call site

`user/net/src/main.rs` gains one call — `window::prove();` — between the
existing surface proof and the network proof, so the marker lands in the
right place in the chain. The module declaration `mod window;` joins the
existing `mod surface;`.

**The marker order is the contract:** `USER_WINDOW_OK` must appear
**between `USER_SURFACE_OK` and `USER_NET_OK`**. The lane's marker list in
`xtask/src/main.rs` is ordered, and the assertion is on the order.

### 2.3 The lane's marker list

`xtask/src/main.rs` gains `USER_WINDOW_OK` in the `smoke-user` marker list,
**between `USER_SURFACE_OK` and `USER_NET_OK`**. The lane goes from **35**
markers to **36**.

**Do not reorder anything else.** The chain's order is the regression net.

### 2.4 The recorded gap

The **foreign-handle `EPERM`** path **cannot** be exercised from a
single-process lane — there is no second process to own a window. It is
covered by code review plus the shared `find()` logic already cross-reviewed
in `bf6e7a3`.

**This is an explicit, recorded gap, not an oversight.** Say so in the
commit message and in the milestone report. Do **not** fake it, and do not
weaken the `EPERM` check to make a test pass.

## 3. Files you may touch, and no others

- `user/net/src/window.rs` (**new**)
- `user/net/src/main.rs` (the `mod` line and the one call)
- `xtask/src/main.rs` (the marker list only)

**Not** `kernel/**` (B2's), **not** `userlib/**` (the mirror landed in B2),
**not** `user/net/src/surface.rs` (do not disturb the UAL-4b proof), **not**
`user/net/src/legacy.rs`, **not** `user/net/build.rs`, **not**
`docs/syscall-abi.md`, **not** `docs/std-port-plan.md`, **not**
`xtask/src/abi.rs`, **not** `xtask/src/wmtest.rs` / `xtask/src/desktop.rs`
(B1's and B4's), **not** `docs/roadmap.md` or `docs/agent-briefs/**` (the
operator owns those). No new dependency. If something outside this list
must change, **stop and report it**.

## 4. Verification to run and report (with exit codes)

1. `cargo test -p mmpolicy` → 0.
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

## 5. What the operator runs afterwards (the acceptance)

| Lane | Expected |
|---|---|
| `cargo xtask smoke-user` | **36 markers**, with **`USER_WINDOW_OK` between `USER_SURFACE_OK` and `USER_NET_OK`** |
| `cargo xtask desktoptest` | unchanged — 11 boot markers plus the existing rendered-cell assertions |
| `cargo xtask wmtest` | unchanged — the scene, the `WM_OK` chain and the PPM assertions byte-identical |
| the other six lanes | unchanged |

Plus the operator's host-side gates: `cargo xtask check`, `cargo test -p
mmpolicy`, `cargo test -p xtask`, `cargo fmt --all -- --check`,
`git diff --check`.

## 6. After this stage

- The operator commits and pushes.
- A **cross-model review by a model that did not author this change** is
  required before UAL-5 may be described as verified.
- Then **B4** (the `desktoptest` pixel assertions) — independent of B3.
