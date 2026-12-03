# Stage B3 — UAL-5: the ring-3 window proof (`USER_WINDOW_OK`)

**Status:** **landed** — `8cf4ae5` (author Kimi K3.1 Pro; the operator moved
the window below the console band and added the band-refusal step). The
operator's lanes: `smoke-user` **PASS** with **36** markers and
`gfx: window intersects the console band` immediately before
`USER_WINDOW_OK`; `wmtest` **PASS** with all nine PPM frames
byte-identical; `desktoptest` **PASS**; the plain `smoke` **PASS** with 27
markers and no ring-3 compositor line; 0 leftover containers.

**The cross-model review (MiniMax-M3.1-Flash) landed: NOT VERIFIED — one F1,
no F2, six F3.** The F1 is **step 3's `< 100 ms` hang guard**, which is
**structurally incapable of failing** (the `time()` syscall is
PIT-tick-derived and the user process runs with IF=0, so no IRQ0 can be
delivered inside a present and the delta is always 0). The operator
**independently re-derived** the whole chain (`pit::tick()` is called only
from the IRQ0 handler at `kernel/src/idt.rs:398`; `int 0x80` uses the
interrupt gate `USER_INTERRUPT_GATE = 0xEE` at `kernel/src/idt.rs:27`; the
user frame is built with `rflags = 0x2` at
`kernel/src/userland/sched.rs:319-324`; `sys_time` is `clock::now_ms()` at
`kernel/src/userland/syscall.rs:246-248`) and **confirms the reviewer's
finding**. The fix — delete the inert delta check, state the truth in the
comment, and let the **lane timeout** be the hang guard — is a separate
surgical slice; **B3 is not verified until it lands and is re-reviewed**.
See §2.1.1 for the full verdict and the six F3s.

**A dependency this packet did not anticipate: B2c** (`80c5fde`) — the
spatial partition between the console band and the compositor. B2c changed
step 2's placement and added step 6b; the table below reflects the landed
shape.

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
| 2 | `gfx_window_create(handle, 660, 420, b"win")` → id | the id is `> 0` |
| 3 | `gfx_window_present(id)` → `0` | the present **returns** (the **lane's** timeout is the hang guard — see below) |
| 4 | `gfx_window_destroy(id)` → `0` | the window is gone |
| 5 | `gfx_window_present(id)` → `EINVAL` | **stale window id** |
| 6 | `gfx_window_create(0, …)` → `EINVAL` | **malformed surface handle** |
| 6b | `gfx_window_create(handle, 8, 8, b"win")` → `EINVAL` | **inside the console band** |
| 7 | `gfx_window_create(unmapped_surface, …)` → `EINVAL` | **never mapped** |
| 8 | `gfx_window_create(too_small_surface, …)` → `EINVAL` | **geometry** |
| 9 | `gfx_window_present(999_999)` → `EINVAL` | **unknown id** |
| 10 | print **`USER_WINDOW_OK`** | — |

**Step 2's placement is not free — the window lives *below* the console band.**
B2b's cross-review found that on the ring-3 path the mirrored text console and
the compositor were two unarbitrated writers of the same panel. B2c
(`80c5fde`) settled that with a **spatial partition**: the console owns the
top band (`0..console_rows * 8 * scale` pixel rows — 400 rows at 1280×800,
200 at 1024×768), the compositor owns every row below it, and
`gfx_window_create` **refuses** a frame that intersects the band with
`EINVAL` and the non-marker line `gfx: window intersects the console band`.
A 96×64 client has a 100×90 outer frame, so `(660, 420)` puts it entirely
below the 400-row band at 1280×800.

**Step 6b** is the band refusal asserted from the ring-3 side. It uses the
**same live, mapped surface** as step 2 so that the only rule it can trip is
the band rule.

**Step 3's hang guard was WRONG — corrected by the cross-review (2026-12-03).**
The original text here said that a `time()` delta of `< 100 ms` bounds the
present. **That check is structurally incapable of failing**, and the
cross-review by MiniMax-M3.1-Flash proved it against the source:

- `time()` (syscall **3**) is `crate::clock::now_ms()` — that is
  `pit::ticks() * 1000 / pit::HZ` (`kernel/src/clock.rs:23-25`).
- `pit::ticks()` is incremented **only** by the IRQ0 handler
  (`kernel/src/pit.rs:39-41`, called from `kernel/src/idt.rs:398`).
- The user process runs with **RFLAGS.IF = 0** (the frame is built with
  `rflags = 0x2`, `kernel/src/userland/sched.rs:319-324`), and `int 0x80`
  enters through an **interrupt gate** (`USER_INTERRUPT_GATE = 0xEE`,
  `kernel/src/idt.rs:27`), which clears IF on entry.
- The present is a **synchronous syscall** with no `yield_now()` in it, so
  **no IRQ0 is delivered between the two readings**. The repository already
  states this truth itself for the network path
  (`kernel/src/userland/net.rs:427-431`: *"A PIT-based deadline never expires
  with IF masked … an unreachable peer would hang ring 0 forever"* — which is
  exactly why that loop carries a separate **iteration budget**).

Therefore `after - before` is **always 0**, for a 3 ms present and for a
10 s one alike. The original assertion therefore passed vacuously: it
created false confidence that a hang was bounded, while bounding nothing.

**What the hang guard actually is.** The **lane's** timeout is the real
guard: `smoke-user` fails the boot if the marker chain does not complete
within its budget. A **ring-3-visible free-running counter** does not exist
today — `clock_monotonic` is syscall **42** under decision D-15 and is
**not live** (the live ABI is `0..=39`). So the correct fix is to **delete
the inert delta check**, say the truth in the comment, and rely on the lane
timeout. A *real* latency gate needs a kernel-side free-running counter and
is a **separate slice** (it belongs with UAL-7's clocks, not here).

**Do not** try to make the old check work by "fixing" the clock — that would
change the live ABI's semantics for every consumer. **Do not** weaken the
lane timeout.

### 2.1.1 The rest of the cross-review's verdict (recorded for the fix slice)

The review found **no F2** and one **F1** (the vacuous guard above). It
independently confirmed: the peak live-surface count is exactly **2** at
every instant and never transiently **3**; the release ordering
(`map` → `unmap` → `retire`) is correct; **step 6b is not vacuous** (the
100×90 outer frame at `(8, 8)` *fits* the 1280×800 framebuffer, so it is the
**band** rule — and not `client_frame_fits` — that refuses it); the
minimum-geometry step fires the 76×34 rule with `title_fits(3, 32)` an exact
tie; the overflow clause's `after >= before && …` short-circuit makes the
subtraction safe and is the right backwards-clock guard; the physical-frame
read path, the array-to-array compare, the alignment/length (24 576 bytes =
exactly the 6 mapped pages), the slice's lifetime before the unmap, and the
absence of a `nomem` reorder are all sound; `expect` aborts with
`FATAL: unet: <label>` + `exit(1)`; the marker insertion is pure (35 → 36,
order intact); and the foreign-handle `EPERM` gap is honestly unreachable
from a single-process lane.

Six **F3** observations (optional hardening, from the same review): the band
step cannot say **which** rule refused; the title tie in step 8; `999_999`
exercises the *malformed-id* branch, so an **unknown slot** (`263`) would be
the better probe; the stale-id step reaches `EINVAL` via the empty-slot
branch rather than the generation guard; the "bytes unchanged" claim covers
16 of 24 576 bytes (the `0x55`/`0xAA` filler is never read back); and the
`SAFETY` comment omits the aliasing clause.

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

### 4.1 The ring-3 crates are **standalone workspaces** — `cargo xtask check` does not compile them

This is a **gate hole** found by the roadmap critical-path audit (2026-12-03).
The root `Cargo.toml:3` lists the workspace members and **neither `user/net`
nor `user/desktop` is among them**; each has its own `[workspace]` table.
`cargo xtask check` builds only the root packages (`xtask/src/build.rs:3-124`),
and `cargo fmt --all -- --check` likewise. **So the ring-3 code you are about
to write is compiled by nobody until the operator runs the Docker/QEMU lane** —
a compile error in it would surface only in the lane, as a failed boot.

**Add these two host-side gates** (measured: the audit timed the `user/net`
build at **23 s**, exit 0). **The command below is the CORRECTED one — the
audit's original form does not link** (see the note under it):

```sh
cd user/net && \
  RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large" \
  CARGO_TARGET_DIR=/tmp/reemplazo-b3-target \
  cargo build --release --target x86_64-unknown-none
cargo fmt --manifest-path user/net/Cargo.toml --all -- --check
```

> **The `RUSTFLAGS` are load-bearing.** `user/net/build.rs` adds only
> `-T user.ld` to the link; the code model is deliberately scoped to the
> **xtask cargo invocation** (`xtask/src/build.rs:219-222` sets exactly the
> flags above). Without them the link fails with
> `relocation R_X86_64_32S out of range: … is not in [-2147483648, 2147483647]`
> — dozens of them, from `user_net::legacy` and `main`. The operator
> reproduced this on 2026-12-03: the bare command fails at the link step,
> the flagged one exits 0. **Do not** "fix" this by changing `user.ld`,
> `build.rs`, or by setting the code model globally — the flag is
> deliberately scoped to the one invocation.

Put the **target directory outside the repository** (e.g.
`CARGO_TARGET_DIR=/tmp/reemplazo-b3-target`) so the build does not pollute the
tree. Run them **before** the lane, not instead of it.

`cargo clippy --manifest-path user/net/Cargo.toml --all-targets` is **not** a
usable gate: the audit measured it failing on a pre-existing lint
(`user/net/src/legacy.rs:221`, `manual_is_multiple_of`) and on `E0463 can't
find crate for test` for the `no_std` bin. Do not try to make it green and do
not report it as a failure of your slice.

### 4.2 The QEMU framebuffer geometry is **not pinned**

`xtask/src/qemu.rs:50-110` passes **no `-vga` and no `gfxmode`**. The
project's `wm` lane already handles both **1024×768** and **1280×800**
(`xtask/src/wmtest.rs:646-647`). Under B2c's band rule the console band is
200 rows at 1024×768 and 400 at 1280×800, so a window placed **below** the
band is geometry-dependent: a fixed `(660, 420)` does not fit at all on a
640×480 screen (its 204×176 frame needs 864 columns). **B3's placement must
be below the band at the *lane's* geometry**, and the lane's geometry is the
operator's to pin — see the B4 packet's §4.2. Do **not** change the QEMU
arguments yourself; `xtask/src/qemu.rs` is outside your file list.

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
