# Stage U4c — a surface can be released before it is mapped (D-27)

**Status:** ready to launch. This is a **prerequisite** for **G1** (the
GPUI-shaped API, packet `31-ual10-gpui-shaped-api.md`): G1's author stopped
with a genuine STOP because the packet's §11 cleanup contract is not
implementable against the live ABI.

**Binding decision:** **D-27** in `docs/agent-briefs/91-decisions-ledger.md`.

---

## 1. The gap, in the repository's own words

`gfx_surface_create` (**33**) allocates the physical frames and **publishes**
the registry slot:

```rust
// kernel/src/userland/gfx_surface.rs:296-316
let entry = &mut state.entries[index];
for slot in entry.frames.iter_mut().take(pages) { … }   // frames allocated
entry.used = true;
entry.owner = pid;
…
entry.mapped = false;
entry.mapped_base = 0;
handle
```

`gfx_surface_unmap` (**36**) refuses a slot that is not mapped:

```rust
// kernel/src/userland/gfx_surface.rs:548-550
if !entry.mapped {
    return EINVAL;
}
```

So a surface that was created and **never** mapped is a **live, owned**
surface — it holds a registry slot, its frames, the per-process page budget
and the global page budget — and **nothing can release it**. The only thing
that ever frees it is its owner's death (`prune_dead` → `retire`,
`:192-198`).

The repository already knows this. **B3's ring-3 proof works around it**:

```rust
// user/net/src/window.rs:126-140
// (7) The real surface remains live, so this is the second and final live
// surface slot. Refuse it while never mapped; only then map it as cleanup,
// which makes the existing unmap operation able to release the slot.
let unmapped = sys::gfx_surface_create(WIDTH as u64, HEIGHT as u64);
…
let cleanup_va = sys::gfx_surface_map(unmapped);          // map it JUST so unmap works
expect(sys::gfx_surface_unmap(unmapped) == 0, b"never-mapped surface cleanup unmap");
```

**The GPUI packet cannot use that workaround.** Packet `31-…` §11 requires
that when `gfx_surface_map` **refuses**, `Window::open` returns
`Err(Refused(errno))` with the surface **"unmapped and destroyed"**. The
refusal *is* the map failure — so the surface can never be mapped afterwards,
and B3's workaround is **unavailable in exactly the case that needs it**.
G1's author stopped rather than inventing a workaround. That was correct.

---

## 2. The change (D-27)

**`gfx_surface_unmap` (36) releases the surface whether or not it was
mapped.** In `sys_unmap`, the `!entry.mapped` branch **retires the slot**
instead of refusing.

The shape, in `kernel/src/userland/gfx_surface.rs`:

```rust
let entry = &mut state.entries[index];
if !entry.mapped {
    // A surface that was created but never mapped holds a registry slot,
    // its frames and the page budgets, and no other operation can release
    // it. Retire it here so the owner has exactly one release path.
    retire(entry);
    return 0;
}
```

`retire` (`:172-185`) already does the right thing: it marks the slot
unused, **advances the generation** (so every old handle fails closed), clears
the owner and the geometry, and calls `release_frames` — which frees the
frames **exactly once**.

**Nothing else in the kernel changes.** The mapped path is untouched: the
PTEs are cleared and the VMA dropped by `mm::unmap_surface` **first**, and
only then is the slot retired, so the registry stays the **sole** freer
(UAL-4b's rule).

### 2.1 The contracts this preserves (each one is checked)

| Contract | Why it still holds |
|---|---|
| A **stale** handle (already retired) still returns **`EINVAL`** | `find` (`:137-150`) fails on `!entry.used` **before** the new branch is reached. B3's duplicate-unmap proof (`user/net/src/surface.rs:79-82`) is unchanged. |
| A **mapped** surface is unaffected | The mapped branch is untouched; the frames are freed once, by `retire`, after `mm::unmap_surface` has cleared the PTEs. |
| The handle is invalidated by the release | `retire` advances the generation, so any later use of the old handle is `EINVAL`. |
| **No new errno** | 36's ABI row keeps `EINVAL` and `EPERM`. Only the *condition* narrows: from "the slot is not mapped" to "the handle is not a live, owned surface". |
| A **foreign** handle still returns **`EPERM`** | `find` checks the owner before the new branch. |
| The registry is the **sole** freer of the frames | `retire` → `release_frames` is the only path; the new branch adds no second freer. |

---

## 3. The files

| File | What changes |
|---|---|
| `kernel/src/userland/gfx_surface.rs` | the `!entry.mapped` branch in `sys_unmap` (`:548-550`) retires and returns 0; the doc comment on the module header (`:36`) and the function gain the new contract |
| `docs/syscall-abi.md` | the row for **36** (`:119`) states the never-mapped case; the §7 prose (`:211-212`) gains it; the "live code" row keeps its errno set |
| `userlib/src/lib.rs` | the `gfx_surface_unmap` wrapper's doc comment (`:514-519`) states that it releases the surface and that a stale handle still yields `EINVAL` — **the signature and the errno values do not change** |
| `user/net/src/surface.rs` | the **runtime proof** (see §4) |
| `xtask/src/abi.rs` **or** a new `xtask/src/surface_release_pins.rs` | the **source-projection pin** (see §4) — the kernel is **never** built or tested for the host (**D-11**), so a kernel-side pin must be a projection |

---

## 4. The two pins (both mandatory; each must be non-vacuous)

### 4.1 The runtime pin — in the existing `smoke-user` lane

Extend `user/net/src/surface.rs`'s proof with a **never-mapped** surface:

1. `gfx_surface_create` → a live handle;
2. it is **never** mapped;
3. `gfx_surface_unmap(handle)` → **0** (the new contract);
4. `gfx_surface_unmap(handle)` again → **`EINVAL`** (the stale handle — the
   existing contract, unchanged);
5. `gfx_surface_map(handle)` → **`EINVAL`** (the handle is gone).

**Place it where the live-surface budget allows it.** The proof's per-process
budget is **two** live surfaces: `handle` is retired at
`user/net/src/surface.rs:64`, and `second`/`third` are created at `:96-97`.
Insert the new steps **after** the duplicate-unmap check (`:79-82`) and
**before** the anonymous-`mmap` check (`:85-92`), where the live count is
**zero**. Do **not** disturb the existing ordering or the budget assertions
(`:112-115`).

**This proof is the operator's lane** (`cargo xtask smoke-user`). The agent
does **not** run it — the operator does, and the mutation below with it.

### 4.2 The source-projection pin — in `xtask`

The kernel is never built or tested for the host (**D-11**), so the kernel's
own branch is pinned by a **source projection** — the established repo
pattern (`xtask/src/abi.rs` already does this). The projection must assert
that `sys_unmap`'s **not-mapped** branch **retires** the slot rather than
returning `EINVAL` — i.e. that the branch calls `retire` and that the
`EINVAL` return has moved to the **stale-handle** path (`find`'s failure),
not to the not-mapped path.

**The projection must be line-agnostic within the function** (read the
function body, not fixed line numbers) — the repo already learned that
lesson: a projection that joins lines with `" "` lets a needle match across
two lines (D1b's **F3-2**).

---

## 5. The mutation proofs

Each must be run in a **scratch copy** under
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/`, never
in the live tree. Report each exit code.

| # | Mutation | Must go red |
|---|---|---|
| 1 | the kernel's not-mapped branch returns `EINVAL` again (the pre-D-27 shape) | the **source-projection** pin (agent-run) **and** the lane's runtime proof (operator-run) |
| 2 | the kernel's not-mapped branch retires but returns **`-1`** (or any non-zero) instead of `0` | the source-projection pin, if it pins the return value — pin the `0` too |
| 3 | the kernel's not-mapped branch retires **without** advancing the generation | a pin that the stale handle still returns `EINVAL` — if the projection cannot see this, say so and **ask**; do not fake it |
| 4 | `retire` is changed to free the frames **twice** | the **runtime** proof (operator-run) and the existing "the frames are freed exactly once" contract |

---

## 6. The acceptance gate

- `cargo xtask check` — **0**
- `cargo test -p mmpolicy` — **0**
- `cargo test -p xtask` — **0** (report the bin + integration counts)
- `cargo test -p userlib` — **0**
- `cargo fmt --all -- --check` — **0**
- `git diff --check` — **0**
- `cargo clippy -p xtask --all-targets -- -D warnings` — **0**
- `cargo clippy -p kernel --release --target x86_64-unknown-none -- -D warnings` — **0**
- `cargo clippy --workspace --all-targets -- -D warnings` — expected **101**
  (pre-existing: the untouched `user/hello` crate and the kernel's host-target
  `Vec`/unwinding/duplicate-`panic_impl` failures). Reproduce it on the
  parent and say so; **do not fix it**.
- the **ISA scan** on the kernel — `ISA_SCAN_OK`, and every **new** instruction
  is x86-64-v1 baseline (no SSE4.1/SSE4.2/POPCNT/AVX). The kernel's baseline
  was **366,850** instructions at `5110078`.
- the **runtime** proof — **operator-only**: `cargo xtask smoke-user`, the
  full chain, **zero** `FATAL:`/`PANIC:` lines, **no leftover container**.

---

## 7. STOP conditions

Stop and report — do **not** improvise — if:

1. the change would make a **stale** handle return anything other than
   `EINVAL`;
2. the change would alter **36's** errno set, its signature, or its number;
3. the change would move the frame-freeing out of the registry (the registry
   must stay the **sole** freer);
4. the mapped path's ordering (clear the PTEs, **then** free the frames)
   cannot be preserved;
5. the per-process live-surface budget in `user/net/src/surface.rs` makes
   the runtime proof impossible **without** changing an existing assertion —
   say so, and propose the smallest placement change; **do not** weaken an
   existing assertion;
6. the source-projection pin cannot distinguish the two `EINVAL` paths
   without becoming brittle — report what you tried.

---

## 8. Why this is its own commit

It changes the **behaviour of a live syscall** (36). It therefore gets its
own commit and its own place in the review's attack list, separate from the
large new crate that depends on it (G1). The two are authored by the same
agent, in that order, but they are **two commits** and **two review
subjects**.
