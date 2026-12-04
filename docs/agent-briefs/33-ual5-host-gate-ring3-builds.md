# Stage H2 — close the host-gate hole: compile every ring-3 crate in `cargo xtask check`

**Status:** ready to launch. **Independent of every slice in flight** — it
touches `xtask/src/build.rs` and **one new** file in `xtask/src/`, and no
other agent owns those today.

**File-scope collision warning.** B4 (the pixel proof, in flight) owns
`xtask/src/desktop.rs` and `xtask/src/wmtest.rs`. **This slice must not touch
either file**, and must not add a module to `xtask/src/main.rs`'s module list
if that would require editing a line B4 also edits. If a new host test needs
to be registered in `xtask/src/main.rs`, check `git diff` first: if B4 has an
uncommitted change in that file, put the test **inside an existing module**
(`xtask/src/build.rs` has none of B4's changes) instead.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

**Goal:** make `cargo xtask check` **compile** every standalone ring-3 crate,
so a ring-3 compile error is caught on the host instead of surfacing for the
first time as a **failed boot** inside the operator's QEMU lane.

## 1. Why this exists — the hole is real and it is wide

The root `Cargo.toml:3` lists the workspace members and **only one** ring-3
crate is among them (`user/hello`). Every other ring-3 crate is a
**standalone workspace** with its own `[workspace]` table, its own
`Cargo.lock`, its own `build.rs`, its own `user.ld` and its own `start.S`:

| crate | standalone? | built by `xtask` today? | compiled by `cargo xtask check`? |
|---|---|---|---|
| `user/hello` | **no** — a root member | yes (`build_user`) | yes (cross-clippy) |
| `user/shell` | yes | **no** | **no** |
| `user/edit` | yes | yes (the demo builder) | **no** |
| `user/logger` | yes | yes (the demo builder, `REEMPLAZO_DEMO_MODULE=logger`) | **no** |
| `user/net` | yes | yes (`build_user_net`) | **no** |
| `user/git` | yes | yes (`build_user_git`) | **no** |
| `user/desktop` | yes | yes (`build_user_desktop`) | **no** |
| `user/stdhello` | yes | yes (`build_user_stdhello`) | **no** |
| `user/stdpal` | yes | no | **no** — and it must stay out (see §3) |

`cargo xtask check` (`xtask/src/build.rs:3-124`) runs `cargo fmt --all
--check`, a clippy pass over the root packages, a cross-clippy of `kernel`
and `user/hello`, a `cargo test` over the root packages, and `build_kernel`.
**It never compiles `user/shell`, `user/edit`, `user/logger`, `user/net`,
`user/git`, `user/desktop` or `user/stdhello`.**

So a **compile error in any of those seven crates** is invisible to the host
gate. It surfaces only when the operator runs the Docker/QEMU lane — as a
kernel that does not boot, minutes later, on the operator's exclusive lane.
That is a real cost: the lane is serialised, and a ring-3 compile error
costs a lane cycle instead of a two-second host build.

`user/shell` is the worst case: it is in the tree, has a README, and
`docs/userland.md:42` records that it "stays in the tree but is not booted in
the same ISO" (there is one module slot, `hello`). **Nothing compiles it at
all.**

## 2. What the operator measured — and the trap in this slice

The natural host-side command **does not link**:

```sh
cargo build --manifest-path user/net/Cargo.toml --release --target x86_64-unknown-none
```

The operator ran it on 2026-12-03: it fails at the link step with dozens of

```text
rust-lld: error: ... relocation R_X86_64_32S out of range:
549755835120 is not in [-2147483648, 2147483647]; references section '.rodata...'
```

The reason: each ring-3 crate's `build.rs` adds only `-T user.ld` to the
link, and the code model is deliberately scoped to the **xtask cargo
invocation** via `RUSTFLAGS` (`xtask/src/build.rs:162-165`, `:219-222`,
`:264-267`, `:319-322`, `:385-388`, `:912-915` — the same six-line block is
repeated in **six** places). The user ELFs are linked at
`USER_BASE = 0x8000_0000_0000` (512 GiB), outside the small code model's
signed-32-bit absolute-relocation range, so `code-model=large` is required.
The comment at `xtask/src/build.rs:148-152` records why it must **not** be
set globally: setting it in the root `.cargo/config.toml` changed the
kernel's codegen (2.4 → 3.6 MiB) and broke boot.

**The working form:**

```sh
RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large" \
  cargo build --manifest-path user/net/Cargo.toml --release --target x86_64-unknown-none
```

**The slice's first job is to remove that trap for the next person**: the
`RUSTFLAGS` must live in **one** place in `xtask/src/build.rs`, not in six.

## 3. What lands

### 3.1 One shared builder

Extract a single helper that runs the ring-3 cargo invocation, and use it
from **every** ring-3 build site — `build_user`, `build_user_net`,
`build_user_desktop`, `build_user_git`, `build_user_stdhello` and the demo
builder (`user/edit` / `user/logger`). The helper must:

- set `RUSTFLAGS` to exactly
  `-C target-cpu=x86-64 -C relocation-model=static -C code-model=large`;
- set `CARGO_TARGET_DIR` to the crate's **own** target directory
  (`user/<crate>/target`) — the comment at `xtask/src/build.rs:891-894`
  records why reading the root `target/` staged a **stale** ELF once
  ("QEMU passed, hardware showed nothing");
- build `--release --target x86_64-unknown-none`;
- print a clear, crate-named failure line.

**Do not change what any lane builds, stages or asserts.** The helper is a
**refactor plus one new caller**; the six existing call sites must produce
**byte-identical** ELFs. Prove that: build each crate before and after and
compare the SHA-256 of the produced ELF (the `std`-linked artifact is known
**not** to be bit-reproducible across build roots, but these ring-3 ELFs are
ordinary cargo builds — if one of them turns out not to be reproducible,
say so and do **not** assert reproducibility you do not have).

### 3.2 `check()` compiles the ring-3 crates

`check()` must now build the ring-3 crates for `x86_64-unknown-none`.
**Which ones:**

- **In:** `user/shell`, `user/edit`, `user/logger`, `user/net`, `user/git`,
  `user/desktop`, `user/stdhello`.
- **Out:** `user/hello` — it is a root workspace member and is already
  cross-clippy'd; building it again would be a second, redundant build.
- **Out:** `user/stdpal` — it is the `std` port's fixture workspace. It needs
  the **patched sysroot**, the **pinned nightly** (`nightly-2026-11-20`),
  `__CARGO_TESTS_ONLY_SRC_ROOT` and its own
  `user/stdpal/.cargo/config.toml`; it has its own toolchain contract and
  its own build script (`prepare-sysroot.sh`). Including it would make
  `check()` require a nightly the host toolchain does not provide. **Leave
  it out, and say so in the commit message** so the omission is deliberate
  and visible.

### 3.3 The list must be pinned by a test

A list that lives only in the code is a list that can silently shrink. Add a
**host test** in `xtask` that pins the **exact set** of ring-3 crates the
host gate covers, and pins the **exclusions** (`user/hello` — a root member;
`user/stdpal` — its own toolchain). The test must be **non-vacuous**: in a
scratch copy, remove a crate from the list and confirm the test turns **red**
for the intended reason; quote the failing output.

### 3.4 The gate must actually fail

The acceptance is not "the check still passes". It is: **inject a
deliberate compile error into a ring-3 crate and show `cargo xtask check`
goes red**, then revert it. Do that in a **scratch copy**, not in the live
tree, and quote the failure.

## 4. The acceptance gate

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo xtask check` on the clean tree | **0** |
| 2 | `cargo xtask check` with a deliberate error injected into `user/net` (and, separately, into `user/shell` and `user/desktop`) in a **scratch copy** | **non-zero**, with a message naming the crate |
| 3 | the new xtask host test, with one crate removed from the list in a **scratch copy** | **red (101)**, quoting the failing assertion |
| 4 | `cargo test -p xtask` | **0** |
| 5 | `cargo test -p mmpolicy` | **0** |
| 6 | `cargo clippy --workspace --all-targets -- -D warnings` | **101, pre-existing** (`user/hello`) — do not fix it |
| 7 | `cargo fmt --all -- --check` | **0** |
| 8 | `git diff --check` | **0** |
| 9 | the ELF SHA-256 comparison for all seven crates, before vs after the refactor | **identical** (or an explicit note for any crate that is not reproducible) |
| 10 | the **wall-clock** cost of `cargo xtask check` before and after | measured and reported — `check` is run before every commit, so a large regression is a real cost |

**Do NOT run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — the operator owns those exclusively. The
operator will run the full matrix after you land.

## 5. The fail-closed matrix

- A ring-3 crate that **fails to build** ⇒ `check` returns **false** and
  prints the crate's name and cargo's error. It must **not** be skipped, and
  it must **not** print a success line for the crate it could not build.
- A ring-3 crate whose ELF **does not appear** where the helper expects it
  ⇒ the same failure. A cargo "success" with a missing artifact is a
  **false pass** and must be treated as a failure.
- A **missing** ring-3 crate directory ⇒ the same failure, not a silent
  skip. If a crate is deliberately removed from the tree later, the pinned
  list must fail until the list is updated deliberately.
- The helper must **not** write into the root `target/` directory for a
  standalone crate (the stale-ELF bug at `xtask/src/build.rs:891-894`).

## 6. Risks and falsifiers

- **`check()` becomes slow.** It is run before every commit. *Falsifier:*
  measure the wall clock before and after. If the increase is large, say so
  and propose the mitigation (e.g. building the crates in parallel, or
  moving the ring-3 builds into a separate `xtask` subcommand that the
  pre-commit path calls) — but **do not** silently make the gate optional.
- **A ring-3 crate needs a crate-local `[workspace]` quirk** that the
  helper's shared invocation breaks (for example `user/git`'s comment at
  `user/git/Cargo.toml:7` and `user/edit`'s at `user/edit/Cargo.toml:7`
  both note they are "standalone workspace roots, exactly like `user/edit`
  and `user/shell`"). *Falsifier:* build each crate with the helper and
  compare the ELF hash with the pre-refactor build.
- **The `RUSTFLAGS` get set globally by accident** while refactoring.
  *Falsifier:* `git diff` must show no change to any `.cargo/config.toml`,
  and the **kernel's** ELF size must be unchanged (the comment at
  `xtask/src/build.rs:148-152` records the 2.4 → 3.6 MiB codegen blow-up
  this caused).
- **The `check()` chain's short-circuit hides a later failure.** `check()`
  is a `&&` chain, so the first failure stops the rest. *Falsifier:* the
  injected-error test must show that the **ring-3** failure is the one
  reported, and the message must name the crate.

## 7. The reviewer's attack list

1. Is the pinned list **complete**? Name every ring-3 crate in the tree and
   show where each one is covered (or deliberately excluded, with the
   reason).
2. Is the helper's `RUSTFLAGS` **identical** to the six existing
   call sites' — byte for byte? A typo in one flag silently changes the
   code model.
3. Does the helper set `CARGO_TARGET_DIR` to the **crate's own** directory
   for **every** crate? A single crate pointing at the root `target/` is
   the stale-ELF bug.
4. Is the ELF-hash comparison **real** — did the author actually build
   before and after, or did they assert it?
5. Is the injected-error test **non-vacuous**, and does it prove the gate
   fails for the **right reason**?
6. Did the change touch **anything** outside `xtask/**`? It must not.
7. Did the change alter any **lane's** behaviour, staging or assertions?
   The nine `wmtest` PPM frames and every marker chain must be untouched.
8. Is `user/stdpal`'s exclusion **visible** in the code and in the commit
   message, so a later reader does not think it was forgotten?

## 8. Files you may touch, and no others

- `xtask/src/build.rs`
- **one new** file in `xtask/src/` for the host test, registered from an
  existing module if `xtask/src/main.rs` is busy (see the collision warning
  at the top — B4 owns `xtask/src/desktop.rs` and `xtask/src/wmtest.rs`, and
  **those two are off limits**).

**Not** `kernel/**`, **not** `user/**` (the ring-3 crates are **built**, not
edited — except for the injected-error test, which happens in a **scratch
copy** and is never committed), **not** `userlib/**`, **not** `mmpolicy/**`,
**not** `docs/**` (the operator owns the docs). If something outside this
list must change, **stop and report it**.

## 9. The commit

One conventional commit, e.g.
`build(xtask): compile every ring-3 crate in the host check (H2)`. The body
must record: the seven crates now covered and the two exclusions with their
reasons, the shared-helper refactor and the **six** call sites it replaced,
the **ELF SHA-256 before/after** table, the injected-error evidence (the
exact non-zero exit and the message), the non-vacuity mutation's failing
output, the wall-clock cost before and after, every gate's exit code, and
the cross-model review status (**pending** — the slice is not verified until
a model that did not author it reviews it). Git identity
`Luis Zambrano <luisezamb@gmail.com>`, GPG key `CB1299043CCBC609`
(`commit.gpgsign=true` is configured — verify with
`git log -1 --show-signature`). **Do not push.**

## 10. Report

Return concisely: the commit SHA; the final coverage table (every ring-3
crate → covered / excluded + reason); the shared helper's signature and
where the `RUSTFLAGS` now live; the ELF SHA-256 before/after table; the
injected-error evidence; the non-vacuity mutation's failing output; the
wall-clock cost before and after; every gate's exit code; whether you
changed anything outside `xtask/**` (you should not have); and anything you
could not verify.
