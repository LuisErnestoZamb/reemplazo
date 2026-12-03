# Stage A1 — UAL-4b F3 remediation

**Status:** in flight. The first Kimi attempt failed with **HTTP 429**; retry it,
do not replace the author with another model.

**Origin:** the cross-model review of `bf6e7a3` by **GLM-5.3-Flash**.
Verdict: **PASS-WITH-FIXES — no F1, no F2**, two F3 findings.

**Why this stage exists:** the slice's ownership and fail-closed arguments were
independently re-derived and hold. Only the two F3s below are open, and one of
them is a claim the code does not actually make. Fixing them is cheap now and
becomes expensive the moment real process spawning exists.

## The two findings

### F3-1 — the `Exited` invariant is false as written

`kernel/src/userland/gfx_surface.rs` claims:

> Every termination path that can own a surface runs `mm::teardown_pid` before
> publishing `Exited`.

Three of the four `State::Exited` publication sites honour that
(`sched::exit`, `sched::exit_current`, `sched::on_user_fault`).
**`finish_proofs` does not**: it publishes `Exited` for every allocated pid ≠ 0
with no drain, and it runs on every user exit.

Reachability today is **nil** — no lane spawns a real child, and the synthetic
proof processes never issue syscalls — but `sys_spawn` *is* implemented
(`kernel/src/userland/spawn.rs`), so the comment is a trap rather than an
invariant.

**Mandated fix — make the invariant structural, do not just rewrite the
comment:**

> **Superseded by §9 (2026-12-03).** The word "structural" is **not** what
> landed: the guard is **textual** — it is neither compiler enforcement nor
> data-flow analysis — and §9.4 records the compiler-enforced follow-up
> (make `Process::state` private to `process.rs`). The mandate below is
> kept as the original statement of intent; §9 is the authority on what the
> guard actually proves. The round-2 cross-review
> (**MiniMax-M3.1-Flash**, PASS-WITH-FIXES) also found that the
> value-keyed rewrite **regressed** on one shape the spelling-keyed guard
> used to catch (a publication in a match arm's expression body), so the
> guard is **not** yet audited.

1. Add one private helper in `kernel/src/userland/sched.rs` that becomes the
   **only** place in the whole `kernel/src/userland/` tree that assigns
   `State::Exited`. It calls `crate::userland::syscall::mm::teardown_pid(pid)`
   **before** publishing. It takes `&mut Scheduler` (the call sites hold a live
   `Process` borrow) and must be safe for any pid — `teardown_pid` already
   returns early for pid 0 and for a never-mapped slot
   (`kernel/src/userland/mm.rs:960-975`).
2. Convert all four sites: `exit`, `exit_current`, `on_user_fault`,
   `finish_proofs`. Keep the exact current ordering everywhere — in
   `on_user_fault` the loader frames are freed before the mmap drain, and in
   the self-exit and fault paths the drain must still happen while the dying
   process's CR3 is the loaded one. `exit(pid)` must keep returning the same
   `bool`.
3. In `finish_proofs`, the `iter_mut` borrow prevents calling a `&mut Scheduler`
   helper inside the loop: collect the pids first (the PCB table is a fixed
   `[Process; MAX_PROCS]`, imported at `sched.rs:39`), then call the helper.
4. Rewrite the `gfx_surface.rs` comment so it states the new truth.

**Machine-checkable test:** a new host module `xtask/src/exit_guard.rs`
(registered with `mod exit_guard;` in `xtask/src/main.rs`, mirroring
`xtask/src/abi.rs`) that walks every `.rs` file under `kernel/src/userland/`
recursively, deterministically, refusing symlinks, and asserts:

- exactly **one** `state = State::Exited` assignment exists in the tree
  (`state != State::Exited` is a comparison and must not match);
- that one site is inside the `publish_exited` helper;
- the helper's body calls `teardown_pid(` **before** the assignment.

Sub-cases required: a second site fails; the site outside the helper fails; the
assignment before the drain fails; no drain at all fails; a source with only
comparisons passes.

### F3-2 — the surface handle's sign/generation wrap

`gfx_surface.rs::encode` packs the generation into bits 32..63 of the handle
(`SURFACE_TAG = 0xC000_0000`, `SURFACE_INDEX_MASK = 0x3FFF_FFFF`), and `retire`
advances it with `wrapping_add(1)`. So:

- after 2³¹ unmap/create cycles on one slot, `sys_create` returns a **negative**
  `i64` handle — indistinguishable from an errno, and contrary to the ring-3
  proof's own `handle > 0` convention (`user/net/src/surface.rs:38,98`);
- after 2³² cycles a stale handle passes the generation check again (ABA onto
  the same pid's recreated surface — data confusion only, no memory unsafety).

Unreachable in any realistic run on the 2.16 GHz Core2, and the ABI doc never
promised positivity.

**Mandated fix — cap the generation, retire an exhausted slot permanently, and
put the pure arithmetic where it can be host-tested.** `mmpolicy` is the
host-testable crate (`#![no_std]`, `#![forbid(unsafe_code)]`, no dependencies)
and already owns the shared-surface policy, so it gains the handle ABI:

- `SURFACE_HANDLE_TAG = 0xC000_0000`, `SURFACE_HANDLE_INDEX_MASK = 0x3FFF_FFFF`,
  `MAX_SURFACE_HANDLE_GENERATION = 0x7FFF_FFFF`;
- `surface_handle_encode(index, generation) -> Option<i64>` (`None` above the
  generation cap or above the index mask);
- `surface_handle_decode(handle) -> Option<(usize, u32)>`;
- `surface_handle_generation_is_usable(generation) -> bool`.

Kernel wiring: `gfx_surface.rs` uses the mmpolicy constants (exactly one
definition of the tag and the mask in the tree); `retire` advances with
`saturating_add` so a slot at the cap becomes permanently retired; `sys_create`
skips permanently retired slots and returns `ENOMEM` when none is usable;
`encode` never runs with an unusable generation; `find` decodes through
mmpolicy while keeping the current errno mapping (malformed/stale/unknown →
`EINVAL`, live foreign handle → `EPERM`).

**Do not change** the fs fd tag (bit 30, `kernel/src/userland/fs.rs:57`) or the
socket tag (bit 31, `kernel/src/userland/net.rs:110`): the three tags are
disjoint and the reviewer verified that a handle cannot be smuggled across
the three spaces.

**Machine-checkable test:** host tests in `mmpolicy/tests/policy.rs` for the
encode/decode round-trip, the positivity of every usable handle, the refusal
above the generation cap, the refusal above the index mask, the decode
refusals (`0`, `-1`, a missing tag bit, a single tag bit), the boundary of
`surface_handle_generation_is_usable`, and the tag disjointness against
`0x4000_0000` and `0x8000_0000`.

**ABI doc:** add a prose note **after** the §4 table in `docs/syscall-abi.md`
(the table parser stops at the first non-`|` line after the rows, so prose
there is safe) recording that a surface handle is a positive `i64`, its bit
layout, and the 2³¹-cycle generation cap with the permanent retirement. Do
**not** touch the §4 rows, the §4 summary sentence, the numbering, or any other
row — the drift guard checks them.

## Files you may touch, and no others

- `kernel/src/userland/sched.rs`
- `kernel/src/userland/gfx_surface.rs`
- `xtask/src/exit_guard.rs` (**new**), `xtask/src/main.rs` (one `mod` line)
- `mmpolicy/src/lib.rs`, `mmpolicy/tests/policy.rs`
- `docs/syscall-abi.md` (the prose note only)

**Not** `user/**`, `userlib/**`, `kernel/src/userland/mm.rs`, `fs.rs`,
`net.rs`, `spawn.rs`, `docs/roadmap.md`, `AGENTS.md`, any `Cargo.toml`.
No new dependency. If something outside this list must change, **stop and
report it**.

## Verification to run and report (with exit codes)

1. `cargo test -p mmpolicy` → 0, new handle tests named.
2. `cargo test -p xtask` → 0, new `exit_guard` tests named.
3. `cargo xtask check` → 0.
4. `cargo clippy --workspace --all-targets -- -D warnings` → **expected to fail**
   in the untouched `user/hello` crate (pre-existing). Prove the same failure
   exists without your change in a scratch clone. Do not fix `user/hello`.
5. `cargo fmt --all -- --check` → 0.
6. `git diff --check` → 0.
7. `git status --porcelain` → only the files listed above.

**Do not run any Docker/QEMU lane** — they are exclusive and the operator owns
them. The operator runs `smoke-user` afterwards.

## After this stage

- The operator commits and pushes.
- A **cross-model review by a model that did not author this change** is
  required before UAL-4b may be described as verified. The author of the
  remediation is Kimi K3.1 Pro, so the reviewer must be GLM-5.3-Flash or
  MiniMax-M3.1-Flash.
- Then stage A2 (the `std` S0 review fixes) and stage B (UAL-5).

---

# 9. The cross-review verdict, and what it changed

**Reviewer:** MiniMax-M3.1-Flash (did not author the slice). **Verdict:
PASS-WITH-FIXES — no F1.** The operator's own `smoke-user` lane passes (exit
0, 41 s, all 35 markers including `USER_SURFACE_OK`, `SCHED_RR_OK`,
`USER_YIELD_OK`, `USER_FAULT_OK`).

**What the reviewer confirmed as correct:** the only `Exited` publication is
`sched::publish_exited`, which drains `mm::teardown_pid(pid)` first; the
handle ABI is exactly as specified and was independently re-verified (the
largest usable encoding is exactly `i64::MAX`; the first retired generation
decodes to `None`; a retired slot is **skipped, never re-encoded**, and an
exhausted registry returns `ENOMEM`); the registry remains the **sole** freer
of the surface frames (process death clears the PTEs and invalidates them but
frees nothing); the drain-then-publish order holds at all four call sites;
every error path refuses loudly (no `unwrap`/`expect`/`?` in the new code).

## 9.1 The two F2 that must be closed

### F2-1 — the guard detects a *spelling*, not the invariant

`xtask/src/exit_guard.rs`'s `publication_sites` keys on the literal text
`<ident> = State::Exited`. The reviewer proved **six silent bypasses** — in
each case the guard stayed **green** while a drain-less publication was
possible:

| bypass | why the current guard misses it |
|---|---|
| `let dead = State::Exited; p.state = dead;` | the LHS is not `state` |
| `const DEAD: State = State::Exited; p.state = DEAD;` | same |
| `core::mem::replace(&mut p.state, State::Exited);` | same |
| `core::ptr::write(&mut p.state, State::Exited);` | same |
| `p.status = State::Exited;` | the field is renamed |
| `use …::State as S; p.state = S::Exited;` | the variant path is aliased |

**Mandated fix:** key the detector on the **value** (`State::Exited`), not on
the assignment spelling. Classify every occurrence of the token `Exited` in
the code-only projection as `VariantDeclaration` (inside the `enum State`
block, not preceded by `::` — exactly one allowed), `Qualified` (preceded by
`State::` — a publication candidate unless it is a read), `Aliased`
(preceded by another `X::` — **reject loudly**) or `Bare` (not preceded by
`::` and outside the enum block — **reject loudly**). The read-only shapes to
exclude from the candidate set: a comparison (`==`, `!=`, `<=`, `>=`, `..=`
immediately before — the tree has two, `sched.rs:445` and `:924`), a match-arm
pattern, a struct-literal field (`state: State::Exited`), and a `matches!`
argument. **Exactly one** candidate must survive, inside `publish_exited`, on a
`.state` field, with `teardown_pid(` before it.

The trade-off is explicit: a benign `let state = State::Exited;` outside the
helper becomes a **loud** false positive. That is the accepted price of a
textual guard; the diagnostic must say what to do.

### F2-2 — the guard's scope rests on an unasserted privacy fact

The guard walks only `kernel/src/userland/`. That is sufficient today only
because no code outside can obtain a `&mut Process` / `&mut State`. The
reviewer proved it with a **clean-compiling** falsifier — a `pub fn` in
`sched.rs` returning `&mut State`, plus a publication in
`kernel/src/main.rs`: the kernel compiles **and** the guard passes. (The
operator's simpler `pub(crate) fn sched_mut()` is caught by rustc's
`private_interfaces` lint, not by the guard — so the operator's finding was
correct in substance but its falsifier was the wrong one.)

**Mandated fix (one line):** walk **`kernel/src`** instead of
`kernel/src/userland/`. The reviewer verified the whole kernel tree holds
exactly one `fn publish_exited` and exactly one publication candidate, so the
guard stays green today and the privacy dependency disappears.

## 9.2 The operator's own two findings, adjudicated

| operator finding | verdict |
|---|---|
| the guard does not assert that `sched_mut()` is still private | **Confirmed but upgraded to F2-2** — the guard does miss it, but that spelling is caught by rustc, not by the guard; the reviewer's clean-compiling accessor is the real hole. |
| `publication_sites` keys on the literal `state = State::Exited`, so a rename silently disables the invariant | **Not reproducible as stated** — a global field *or* variant rename makes the guard fail **loudly** ("found 0 …", exit 101). The real shape of that risk is the indirection holes of F2-1. |

## 9.3 The F3 findings

**Close:** F3-6 (`publish_exited`'s doc comment is wrong — the PCB table is
dense, so an unknown pid *does* have a slot; publish only when the slot is
allocated, keep the drain unconditional); F3-7 (the "no helper found" and
"found 2 helpers" branches have no unit test); F3-4 (the kernel-side
generation-cap wiring — `saturating_add` in `retire`, the
`generation_is_usable` filter in `sys_create` — is only *modelled* in the
tests, never checked); F3-5 (the "disjoint from volume and socket handles"
claim is one-directional and overstated in both the test comment and
`docs/syscall-abi.md`); F3-3 (`(handle as u64) <= i64::MAX as u64` restates
`handle > 0` and adds no coverage); F3-8 (`docs/syscall-abi.md` says the
generation occupies "bits 32–63"; the **usable** range is bits 32–62).
**Note:** F3-2 — `handle_constants_have_the_documented_bit_layout` is an **ABI
pin**, not behavioural coverage (it would pass with
`surface_handle_encode`/`decode` deleted); keep it, but say so.

## 9.4 The durable fix — recorded, not implemented

A textual guard cannot fully close the indirection hole. The
**compiler-enforced** version is to move `Process`/`State` into
`kernel/src/userland/sched.rs`, or to make `Process::state` private to
`process.rs` with the write path living in `sched.rs` — so the **compiler**,
not a scan, enforces "the only publication is the drained one". This is a
**follow-up item**, recorded in the guard's module header; it is not part of
this stage.

## 9.5 The claim must become honest

Until the durable fix lands, the guard proves a **textual** property: *the
variant is mentioned exactly once outside read-only contexts, and that mention
is the drained publication inside `publish_exited`*. It does **not** prove the
invariant is compiler-enforced. The module header, the doc comments and the
roadmap must say exactly that and must point at §9.4.

**Status of the fix:** in flight (Kimi K3.1 Pro). MiniMax-M3.1-Flash
re-reviews it.
