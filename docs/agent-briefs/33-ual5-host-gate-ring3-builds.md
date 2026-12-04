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

The reason: each ring-3 crate's own `build.rs` adds its link arguments
(including `-T user.ld`), and the code model is deliberately scoped to the
**xtask cargo invocation** via `RUSTFLAGS` — the **same** `.env("RUSTFLAGS",
"-C target-cpu=x86-64 -C relocation-model=static -C code-model=large")`
call is repeated in **six** places in `xtask/src/build.rs`. **Do not trust
line numbers in a brief**: grep for `code-model=large` in
`xtask/src/build.rs` to find all six (they were at `:164`, `:221`, `:263`,
`:320`, `:387` and `:914` when this packet was written; the count is what
matters). The user ELFs are linked at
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
  `-C target-cpu=x86-64 -C relocation-model=static -C code-model=large`
  **plus the root config's other effective rustflags** — see the
  `RUSTFLAGS` merge rule below;
- take the **target directory** as an explicit parameter, so the helper can
  serve both the **root member** and the **standalone** crates:
  - `user/hello` is a **root workspace member** ⇒ its target dir stays the
    **root** `target/` (it must **not** be given a crate-local dir);
  - the seven standalone crates each get their **own**
    `user/<crate>/target` — the comment at `xtask/src/build.rs:891-894`
    records why reading the root `target/` staged a **stale** ELF once
    ("QEMU passed, hardware showed nothing");
- build `--release --target x86_64-unknown-none`;
- print a clear, crate-named failure line;
- **return the produced ELF's `PathBuf`** — `Option<PathBuf>` — so that no
  caller ever recomputes the artifact path as a literal.

> **F1-1 (review round 1) — `build_user_net` and `stage_net_module` must
> move together, or the ISO silently ships without `boot/hello.elf`.**
> `build_user_net` currently builds into the **root** `target/`
> (`xtask/src/build.rs:223`) and reads its ELF back from a hard-coded
> literal (`:237`); `stage_net_module` (`:437`) reads the ELF from **its own**
> hard-coded literal (`:438`) and returns `()`, so on any read/validation
> failure it only `eprintln!`s and **returns** — `iso_inner_ex` then
> continues, the ISO root is wiped and rebuilt, and the image ships
> **without `boot/hello.elf`** while GRUB's config still says
> `module2 /boot/hello.elf hello`. The boot then fails with **no** obvious
> cause. **Both** functions are therefore in scope for this slice:
> `stage_net_module` must take the ELF path as a parameter (from the
> builder's return value) and must **fail loudly** — propagate a failure to
> its caller instead of returning `()`.

> **F1-2 (review round 1) — `build_user` (the `user/hello` site) cannot take
> the crate-local rule as written.** It sets **no** `CARGO_TARGET_DIR` (it
> is a root member) and reads the ELF from the root `target/` at
> `xtask/src/build.rs:179`, a path that is **also** hard-coded in
> `HELLO_SOURCES` (`:578`). `check()` never calls `build_user` and §3.2
> excludes `user/hello`, so a break here would be **invisible to every gate
> and every lane**. `build.rs:179` and `HELLO_SOURCES` (`:578`) are
> therefore in scope: they must consume the helper's **returned** path.

**The `RUSTFLAGS` merge rule (F3-4 of review round 1, promoted).** The
environment variable `RUSTFLAGS` **replaces** the config's
`[target.x86_64-unknown-none] rustflags` — cargo does **not** merge them.
The root `.cargo/config.toml` declares, besides the two `-C` flags the helper
already passes, `--cfg curve25519_dalek_backend="serial"`. The six existing
ring-3 invocations therefore **silently drop** that cfg today. It is
**inert** (the ring-3 crates have **zero** dependencies) but it is a
**latent SIGILL on the T7400**: `curve25519-dalek`'s "simd" backend is
**AVX2** and is **not** `#[target_feature]`-gated, so the day a ring-3 crate
gains that dependency it would select AVX2 code and die on the target's
SSSE3 ceiling.

So the helper's `RUSTFLAGS` must be the **root config's effective rustflags
plus `-C code-model=large`**. `xtask` has **no** TOML parser and must not
grow one, so:

- spell the flags out in the helper as a **named constant**;
- add a **host test** that scans `.cargo/config.toml` for every `--cfg
  <name>=<value>` it declares and asserts the helper's constant contains the
  **same** `--cfg`, plus the same `-C target-cpu=x86-64` and
  `-C relocation-model=static`. The scan may be a simple text scan — it does
  **not** need to be a TOML parser — but it must **fail closed**: an
  unreadable or unparsable config makes the test **fail**, never skip.
- If the config gains a flag, the test goes **red**.

**Do not change what any lane builds, stages or asserts.** The helper is a
**refactor plus one new caller**; the six existing call sites must produce
**byte-identical** ELFs. Prove that — see §3.5 for the byte protocol, which
is **not** optional and has **one** subtlety that has already broken a
similar attempt.

### 3.5 The byte protocol (F2-1 of review round 1 — two traps)

The "before vs after" comparison is the proof that the refactor changed
nothing. It has **two** traps, and both have already bitten:

1. **`user/shell` has no "before".** Nothing in `xtask/src/` mentions it —
   it is in the tree, has a README, and `docs/userland.md:42` records that
   it "stays in the tree but is not booted in the same ISO" (there is one
   module slot, `hello`). **Nothing compiles it at all.** So for
   `user/shell` the "before" is **not** an existing code path: it is the
   **explicit** pre-refactor invocation, written out by hand (the same
   `.args([...])` + `.env("RUSTFLAGS", …)` + `.env("CARGO_TARGET_DIR", …)`
   form the six existing sites use). Build `user/shell` that way, build it
   with the new helper, and compare the two artifacts.

2. **The artifacts are path-dependent — all seven, not just the
   `std`-linked one.** A crate's embedded disambiguator depends on its
   **absolute path**, so the same crate built under two different roots
   differs (measured: 26–7,319 bytes of difference across two roots). The
   `std`-linked artifact is the famous case, but **every** ring-3 crate is
   affected. **Therefore the before and after must be produced in the SAME
   absolute path** — the same checkout, the same `CARGO_TARGET_DIR`, the
   same manifest path. Compare hashes **only** within one path; a
   cross-path comparison is meaningless and must not be reported as a
   difference (or as a match).

   The protocol: for each of the seven crates, in **one** checkout, build
   the "before" artifact → hash it → move it aside → build the "after"
   artifact with the helper → hash it → compare. Report the SHA-256 table
   with the path used.

   A crate that turns out **not** to be byte-reproducible in the same path
   (a timestamp, a build-id) must be reported as such, with the differing
   bytes identified — **not** asserted reproducible and **not** silently
   waived.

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

**Two rules that the gate's own `-D warnings` enforces (F2-2 of review round
1 — both measured, both gate exit 1):**

- **The exclusions constant must be used at runtime.** A `const` that is
  referenced **only** from `#[cfg(test)]` code is `dead_code` in a normal
  build, and the gate runs `-D warnings`. The exclusions must be consulted
  by the **real** build path (e.g. the builder skips or refuses an excluded
  crate with the recorded reason), or the constant must be `#[cfg(test)]`.
  Either way, `cargo xtask check` and `cargo clippy -p xtask --all-targets
  -- -D warnings` must both be **0**.
- **The test module must be the LAST item in the file.** A `#[cfg(test)] mod`
  in the middle of a file trips `clippy::items_after_test_module` — again a
  gate exit 1. Put the test module at the **end** of `xtask/src/build.rs`
  (or in the new file, if that file holds only the test).

### 3.3b Formatting is **not** covered by the root `cargo fmt` (F3-1 of review round 1)

`cargo fmt --all -- --check` only covers the **root workspace** — it does
**not** touch the seven standalone crates. The reviewer proved it: a
deliberately malformed `user/shell` still leaves `cargo fmt --all -- --check`
at exit **0**. So the slice's gate would close the **compile** hole and
leave the **format** hole open.

`check()` must therefore also run `cargo fmt --check` **per standalone
crate**. **First measure** whether all seven pass today; if any does not,
report it and fix only the formatting (or record a deliberate exclusion
with its reason — the exclusion list is then pinned by §3.3's test). The
per-crate `cargo fmt --check` must run in the crate's own directory so it
picks up that crate's `rustfmt.toml`, if it has one.

### 3.4 The gate must actually fail

The acceptance is not "the check still passes". It is: **inject a
deliberate compile error into a ring-3 crate and show `cargo xtask check`
goes red**, then revert it. Do that in a **scratch copy**, not in the live
tree, and quote the failure.

**And the gate must fail for the right reason.** `check()` is a `&&` chain,
so the first failure stops the rest. The injected-error proof must show
that the **ring-3** failure is the one reported, and that the message
**names the crate** — not that some earlier stage failed first.

## 4. The acceptance gate

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo xtask check` on the clean tree | **0** |
| 2 | `cargo xtask check` with a deliberate error injected into `user/net` (and, separately, into `user/shell` and `user/desktop`) in a **scratch copy** | **non-zero**, with a message naming the crate |
| 3 | the new xtask host test, with one crate removed from the list in a **scratch copy** | **red (101)**, quoting the failing assertion |
| 4 | `cargo test -p xtask` | **0** |
| 5 | `cargo test -p mmpolicy` | **0** |
| 6 | `cargo clippy --workspace --all-targets -- -D warnings` | **101, pre-existing** (`user/hello`) — do not fix it |
| 6b | `cargo clippy -p xtask --all-targets -- -D warnings` | **0** — the new code must not trip the gate's own `-D warnings` (F2-2) |
| 7 | `cargo fmt --all -- --check` | **0** |
| 7b | `cargo fmt --check` **per standalone crate** | **0** for all seven (or a pinned, justified exclusion) — see §3.3b |
| 8 | `git diff --check` | **0** |
| 9 | the ELF SHA-256 comparison for all seven crates, before vs after the refactor, **in one absolute path** (§3.5) | **identical** (or an explicit note identifying the differing bytes for any crate that is not reproducible **in the same path**) |
| 10 | the **wall-clock** cost of `cargo xtask check` before and after | measured and reported — `check` is run before every commit, so a large regression is a real cost |
| 11 | the `RUSTFLAGS` merge test (§3.1): the helper's flags vs the root `.cargo/config.toml` | **green**, and **red** in a scratch copy when a `--cfg` is added to the config |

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
- **A staged module that cannot be staged must stop the ISO build.**
  `stage_net_module` currently returns `()` and only prints on failure, so
  the ISO is still produced — **without** `boot/hello.elf`, while GRUB's
  config still names it. After this slice, a staging failure must
  **propagate** to the ISO builder and make it fail. This is the F1-1 fix,
  restated as a fail-closed rule.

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
   code model. **And** does it carry the root config's other flags (§3.1)?
3. Does the helper set `CARGO_TARGET_DIR` to the **crate's own** directory
   for **every standalone** crate, and to the **root** for `user/hello`?
   A single standalone crate pointing at the root `target/` is the
   stale-ELF bug.
4. Is the ELF-hash comparison **real** — did the author actually build
   before and after, in **one** path (§3.5), or did they assert it?
5. Is the injected-error test **non-vacuous**, and does it prove the gate
   fails for the **right reason**?
6. Did the change touch **anything** outside `xtask/**`? It must not.
7. Did the change alter any **lane's** behaviour, staging or assertions?
   The nine `wmtest` PPM frames and every marker chain must be untouched.
8. Is `user/stdpal`'s exclusion **visible** in the code and in the commit
   message, so a later reader does not think it was forgotten?
9. **Does any caller still recompute an artifact path as a literal?**
   Grep for the old paths (`target/x86_64-unknown-none/release/...`) and
   show that every one is gone. A literal that survived is the F1-1 bug in
   a different costume.
10. **Does a staging failure still produce an ISO?** Prove the negative:
    make the staged ELF unreadable in a scratch copy and show the ISO
    build **fails**, rather than shipping an image without
    `boot/hello.elf`.
11. **Do the new tests survive the gate's own `-D warnings`?** Run
    `cargo clippy -p xtask --all-targets -- -D warnings` and show **0**.
12. **Does the new gate really cover the seven crates?** Inject an error
    into each of the seven (not just `user/net`) in a scratch copy and
    show each one turns the gate red with its own name in the message.

## 8. Files you may touch, and no others

- `xtask/src/build.rs` — including `build_user` (`:146`), `build_user_net`
  (`:~205`), `stage_net_module` (`:437`) and `HELLO_SOURCES` (`:578`),
  which the F1-1/F1-2 fixes put in scope.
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
the **ELF SHA-256 before/after** table (with the **absolute path** used, per
§3.5), the injected-error evidence (the exact non-zero exit and the message,
for **each** of the seven crates), the non-vacuity mutation's failing
output, the `RUSTFLAGS` merge test's evidence, the per-crate `cargo fmt
--check` result, the wall-clock cost before and after, every gate's exit
code, and the cross-model review status (**pending** — the slice is not
verified until a model that did not author it reviews it). Git identity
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

## 11. Review round 1 — what it found and what changed

**Reviewer:** MiniMax-M3.1-Flash. **Verdict:** PASS-WITH-FIXES — **2 F1**,
**2 F2**, **4 F3**. The mechanism was **proven to work** by a reviewer-side
prototype: an injected compile error into `net`/`shell`/`desktop` turned the
gate red with `xtask check: ring-3 crate <name>: … exit status: 101`, and a
list mutation turned the pinned test red with the assertion quoted. The
cost was measured: **+2–5 s** warm, **+7–22 s** cold, **+8.5 MB**, no
`Cargo.lock` drift.

The two F1s were **both** about the refactor silently changing what a lane
stages — the kind of break **no host gate can catch**, because the packet
forbids the author from running the QEMU lane:

| # | Sev | Finding | Fixed in |
|---|---|---|---|
| **F1-1** | F1 | `build_user_net` builds into the **root** `target/` and `stage_net_module` reads the ELF back from its own hard-coded literal. Move the build to the crate-local target dir and the staging must follow it — and `stage_net_module` returns `()` and only prints on failure, so the ISO is still produced **without** `boot/hello.elf` while GRUB still names it. | §3.1's F1-1 note, §5's new fail-closed rule, §8's file scope, attack list #9 and #10 |
| **F1-2** | F1 | `build_user` (the `user/hello` site) sets **no** `CARGO_TARGET_DIR` (it is a root member) and reads the ELF from a path **also** hard-coded in `HELLO_SOURCES`. `check()` never calls it and §3.2 excludes `user/hello`, so a break there is **invisible to every gate and lane**. | §3.1's F1-2 note; the helper now takes the target dir as a parameter; §8's file scope |
| **F2-1** | F2 | The byte protocol was unspecified and **impossible for `user/shell`** (nothing in `xtask/src/` mentions it, so there is no "before"), and **all seven** ELFs are path-dependent (26–7,319 B of difference across two roots), not just the `std`-linked one — so the comparison must happen in **one absolute path**. | **§3.5** (new) |
| **F2-2** | F2 | The new code trips the gate's own `-D warnings`: a test-only exclusions const is `dead_code`; a mid-file `#[cfg(test)] mod` trips `clippy::items_after_test_module` (both measured, gate exit 1). | §3.3's two rules; gate 6b |
| **F3-1** | F3 | `cargo fmt --all --check` does **not** cover the seven crates (proved: exit 0 with a malformed `user/shell`). | **§3.3b** (new) + gate 7b |
| **F3-2** | F3 | Two `RUSTFLAGS` line citations were wrong and the block is **4** lines, not 6. | §2 now cites the **grep**, not the line numbers |
| **F3-3** | F3 | *"`build.rs` adds only `-T user.ld`"* is imprecise — each crate's `build.rs` adds more. | §2 reworded |
| **F3-4** | F3 | The env `RUSTFLAGS` **replaces** the root config's rustflags, including `--cfg curve25519_dalek_backend="serial"`. Inert today (the ring-3 crates have zero deps) but a **latent SIGILL** on the T7400 the day one gains `curve25519-dalek` — its "simd" backend is AVX2 and is **not** `#[target_feature]`-gated. | **Promoted to a requirement** in §3.1, with a host test (gate 11) |

**The reviewer's other measurements, kept as the author's baseline:**

- **Byte-identical in one path:** 6/6 — `user-edit 1ceb049a…`,
  `user-logger 09759f7b…`, `user-git 68d7788b…`,
  `user-desktop e5186600…`, `user-stdhello 8393ce6f…`,
  `user-net cdc08259…` (artifact moved, bytes unchanged); `user-shell` N/A
  (no "before" existed — §3.5 now defines it).
- **Seven crates flagged build:** shell/edit/logger/net/git/desktop(4
  warnings)/stdhello = exit **0 ×7**; bare `user/net` = **101** (20 ×
  `R_X86_64_32S out of range`). ISA: all seven `ISA_SCAN_OK` (x86-64-v1, via
  the repo's own `scan_isa.py` and `xcrun llvm-objdump`).
- **Gates at the time:** `cargo test -p mmpolicy` **0**; `cargo test -p xtask`
  **0**; `cargo xtask check` **0** (58 s); `cargo fmt --all -- --check` **0**;
  `git diff --check` **0**; `cargo clippy --workspace --all-targets -- -D
  warnings` **101** (pre-existing, on a clean clone — do not fix).

**What the review could not verify:** no Docker/QEMU lane was run (the
operator's), so F1-1 is a **static** conclusion and not an observed boot
failure; the prototype was the **reviewer's**, not the author's; and the
live-tree numbers drift as other agents land commits.
