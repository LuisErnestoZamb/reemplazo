# Stage B4 — UAL-5: the `desktoptest` pixel assertions

**Status:** ready to launch once **B2** lands and is cross-reviewed. B4 needs
B2 but **not** B3 — the two are independent.

**Source of truth:** `docs/agent-briefs/12-ual5-window.md` — the merged
blueprint. This brief is the **execution packet**. Read §2 (the operator's
settled decisions), §3 (the design), §5 (the fail-closed matrix) and §4's
**B4 row** first; they are binding and **not** to be relitigated.

**Goal:** prove that the ring-3 window's pixels actually reach the screen —
**exactly**, at the **exact** coordinates, with the **exact** border and the
**exact** client-rect origin.

B3 proves the *syscalls* work. **B4 proves the pixels are right.** Without
it, a present that shifted the image by one pixel, or drew the client rect
at the wrong offset, or clipped one row short, would still pass B3.

## 1. Why B4 is separable

B4 is the **pixel-level** evidence, and it lives in the lane that already
asserts pixels. It touches no ABI and no kernel code: the compositor and
the syscalls landed in B1/B2. It can be reviewed and reverted independently
of B3 (the `smoke-user` ring-3 proof), which needs B2 but not B4.

## 2. What lands

### 2.1 The desktop app's final phase

The desktop app (`user/desktop`) gains a **final phase**:

1. create a **200×150** surface;
2. map it;
3. fill it with **yellow `0xFFFF00`**;
4. set the **top-left** pixel to **magenta `0xFF00FF`**;
5. set the **bottom-right** pixel to **green `0x00FF00`**;
6. `gfx_window_create(handle, 660, 420, b"ring3")` → id;
7. `gfx_window_present(id)` → `0`;
8. print a serial marker.

The marker is new — it is **not** part of the boot chain's 11 markers, and
it does not change the existing rendered-cell assertions.

### 2.2 The geometry (exact, so the assertions can be computed)

- The outer frame is `(660, 420, 204, 176)`;
- the **client rect is `(662, 444)` … `(862, 594)`** — exactly 200×150 at a
  known screen position;
- the border is 2 px and the title bar is 22 px, so the client's top edge
  is at `y + 24`, not `y + 22`, and its left edge at `x + 2`.

The placement is deliberately **below the VGA text grid** (at most the top
400 rows in both supported geometries), so the text mirror never overwrites
the window's pixels. That is what makes the PPM assertions meaningful.

### 2.3 The harness

The harness reuses the `wmtest` machinery:

- `wmtest::Ppm` and `wmtest::assert_pixels` become **`pub(crate)`**;
- `xtask/src/desktop.rs` gains an HMP **`screendump`** capture and a
  **`wait_window_pixels`** step — it waits for the window's pixels to
  appear rather than sleeping a fixed time.

**The framebuffer-size check is a gate, not an assumption:** the harness
**fails loudly** if the framebuffer is smaller than **864×596**. A lane
that silently asserted against a smaller screen would be a false pass.

### 2.4 The five assertions

The PPM parser yields `0xRRGGBB`:

| # | coordinate | expected | what it proves |
|---|---|---|---|
| 1 | `(662, 444)` | `0xFF00FF` | the top-left marker — the rect's **origin**, and that the copy is **not shifted** |
| 2 | `(861, 593)` | `0x00FF00` | the bottom-right marker — the **row length/stride** and the copy's **extent** |
| 3 | `(700, 500)` | `0xFFFF00` | an interior fill pixel |
| 4 | `(862, 444)` | `0x9CB2C5` (`BORDER_COLOR`) | **just outside** the client — the client's size is *exactly* the surface's size and the **border is intact** |
| 5 | `(662, 443)` | `!= 0xFFFF00` | inside the **title bar** — the client's top edge is at `y+24` and **not** `y+22` |

Assertion 5 is a **negative** assertion. Do not "simplify" it into a
positive one, and do not replace it with a check for a specific colour:
the title bar's content is not part of this contract.

## 3. Files you may touch, and no others

- `user/desktop/src/**` (the final phase)
- `xtask/src/desktop.rs` (the screendump + the PPM assertions + the
  `wait_window_pixels` step + the framebuffer-size gate)
- `xtask/src/wmtest.rs` (**only** to make `Ppm` and `assert_pixels`
  `pub(crate)` — do **not** change the `wm` lane's behaviour, its scene, or
  its assertions)

**Not** `kernel/**` (B1/B2's), **not** `userlib/**`, **not** `user/net/**`
(B3's), **not** `user/net/src/surface.rs`, **not** `docs/syscall-abi.md`,
**not** `docs/std-port-plan.md`, **not** `xtask/src/abi.rs`, **not**
`docs/roadmap.md` or `docs/agent-briefs/**` (the operator owns those). No
new dependency. If something outside this list must change, **stop and
report it**.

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

**Add these two host-side gates** (they are measured: the audit timed the
`user/net` build at **23 s**, exit 0). **The command below is the CORRECTED
one — the audit's original form does not link** (see the note under it):

```sh
cd user/desktop && \
  RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large" \
  CARGO_TARGET_DIR=/tmp/reemplazo-b4-target \
  cargo build --release --target x86_64-unknown-none
cargo fmt --manifest-path user/desktop/Cargo.toml --all -- --check
```

> **The `RUSTFLAGS` are load-bearing.** The ring-3 crates' `build.rs` adds
> only `-T user.ld` to the link; the code model is deliberately scoped to
> the **xtask cargo invocation** (`xtask/src/build.rs:219-222` sets exactly
> the flags above for `user/net`). Without them the link fails with
> `relocation R_X86_64_32S out of range`. The operator reproduced this on
> 2026-12-03: the bare command fails at the link step, the flagged one
> exits 0. **Do not** "fix" this by changing `user.ld`, `build.rs`, or by
> setting the code model globally.

Put the **target directory outside the repository** (e.g.
`CARGO_TARGET_DIR=/tmp/reemplazo-b4-target`) so the build does not pollute the
tree. Run them **before** the lane, not instead of it.

`cargo clippy --manifest-path user/desktop/Cargo.toml --all-targets` is **not**
a usable gate: the audit measured it failing on pre-existing lints and on
`E0463 can't find crate for test` for the `no_std` bin. Do not try to make it
green and do not report it as a failure of your slice.

### 4.2 The QEMU framebuffer geometry is **not pinned** — this slice depends on it

`xtask/src/qemu.rs:50-110` passes **no `-vga` and no `gfxmode`**, and the
project's ISO GRUB config carries no `gfxmode` either. The project's own `wm`
lane already knows the width varies (its harness handles both **1024×768**
and **1280×800** — `xtask/src/wmtest.rs:646-647`). The band rule from B2c
(`80c5fde`) makes this load-bearing: the console band is
`console_rows × 8 × scale` rows, with `scale = min(width/640, height/400)`
clamped to 1..2 → **200** rows at 1024×768 and **400** at 1280×800, and
`gfx_window_create` **refuses** any frame that intersects the band.

At a 640×480 default the window's 204×176 outer frame at `(660, 420)` does
**not fit** at all (864 > 640), so `gfx_window_create` would answer `EINVAL`
and the lane would fail for a **geometry** reason that reads like a logic bug.

**The packet's framebuffer-size gate (≥ 864×596) is the mechanism that makes
this safe** — keep it, and keep it **loud**: a lane that silently asserted
against a smaller screen would be a false pass. If you find that the size
gate is not actually reachable from the harness, **stop and report** rather
than weakening it.

**The operator's follow-up** (a separate slice, not this one) will pin the
geometry for the `smoke-user` and `desktoptest` ISOs so the window placement
is not a latent geometry dependency. Do **not** change the QEMU arguments
yourself — `xtask/src/qemu.rs` is outside your file list.

**The operator's measurement (2026-12-03) — the risk is real but currently
not firing.** The nine committed `wmtest` baseline PPMs are **1280×800**
(`P6 1280 800 255`), so the lanes run at 1280×800 today, where the console
band is **400** rows and a 204×176 frame at `(660, 420)` fits with room to
spare. The geometry is nevertheless **unpinned**: it is a property of the
SeaBIOS/GRUB/QEMU version combination, not of the repository.

**Why the operator did *not* simply pin `gfxmode` in the GRUB config.**
`iso/boot/grub/grub.cfg` is the **real-hardware boot path**: the 2007
MacBook2,1's GMA950 BIOS must offer the mode, and forcing
`gfxmode 1280x800x32` in the shared ISO config would risk the actual target
for a lane-only concern. Pinning the mode **per lane** (or deriving the
placement from the observed framebuffer) is the correct shape, and it
belongs to the separate slice above. **Do not** edit `iso/boot/grub/grub.cfg`
either.

**What this slice must therefore do.** The harness must **derive** the
expected pixel coordinates from the **observed** framebuffer geometry (the
PPM header gives the dimensions) and **fail loudly** when the geometry is
too small for the window — the packet's ≥ 864×596 gate. A harness that
hard-codes the coordinates and silently asserts against a smaller screen
would be a false pass.

**Do not run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — reserved for the operator.

## 5. What the operator runs afterwards (the acceptance)

| Lane | Expected |
|---|---|
| `cargo xtask desktoptest` | green: the existing 11 boot markers, the existing rendered-cell assertions **unchanged**, **plus** the five new pixel assertions |
| `cargo xtask wmtest` | **unchanged** — the scene, the `WM_OK` chain and the PPM assertions byte-identical |
| `cargo xtask smoke-user` | unchanged (B3 raises it to 36) |
| the other six lanes | unchanged |

Plus the operator's host-side gates: `cargo xtask check`, `cargo test -p
mmpolicy`, `cargo test -p xtask`, `cargo fmt --all -- --check`,
`git diff --check`.

**The operator diffs the `wmtest` PPM output against today's scene.** Any
difference is a regression in B1's refactor, not an intended change.

## 6. After this stage

- The operator commits and pushes.
- A **cross-model review by a model that did not author this change** is
  required before UAL-5 may be described as verified.
- With B1 + B2 + B3 + B4 all landed and reviewed, **UAL-5 is done** and the
  roadmap's UAL-5 row can move to *implemented*.
