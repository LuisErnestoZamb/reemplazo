# Stage H2-fix — close H2's and H2b's cross-review findings in the ring-3 host gate

**Status:** ready to implement, **after** the live-tree re-derivation pass in
§2. **One commit.** Do not push.

**Implementer (code author):** GLM-5.3-Flash (`nvidia/z-ai/glm-5.3-flash`) —
D-30. **Reviewer of record:** Kimi K3.1 Pro
(`nvidia/moonshotai/kimi-k3.1-pro`). A model never reviews its own work.

**Packet author — two passes, both recorded.** The **first** pass was written on
**`opencode/deepseek-v4.1-flash-free`** (D-36), after the intended author, the
documentation model **`nvidia/minimaxai/minimax-m3.1-flash`**, **died three
times on this packet with HTTP 429 "Too Many Requests"**. That free route then
**died a second time with "Free usage limit reached"** — the operator recorded
the quota exhaustion as **D-39**, which admits the paid twin
`opencode-go/deepseek-v4.1-flash` for "when necessary". **No paid route was
used**: the **finishing pass** — the correction of this packet's stale anchors,
stale measurements and stale provenance — was authored by
**`nvidia/minimaxai/minimax-m3.1-flash`** (MiniMax-M3.1-Flash), the packet's
original intended author and D-30's documentation owner, back on the route the
packet was first assigned to. **This is a recorded deviation from D-20**, which
sends code-bearing briefs to Kimi first. The deviation is **not** a discard: the
packet is a document, no code rides on it, and it is **cured** by making §2's
**anchor re-derivation against the live tree** a **mandatory, recorded** pass by
the **implementer** **before** any code is written. That pass **is** this
packet's cross-model review: the packet author named every anchor and every
prescribed fix, GLM re-derives them against the live tree before touching
anything, and Kimi reviews the resulting slice. The finishing pass re-derived
the anchors itself (§2) and corrected the **two rows that had drifted** (§2.1).

**Requirements source (read both in full if they are reachable — the packet
restates every finding, so it does not depend on them):**

- `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-h2.md`
  — H2 (`db76389`), Kimi-authored, **PASS-WITH-FIXES, 0 F1 / 1 F2 / 5 F3**
  (MiniMax-M3.1-Flash, 2026-12-04).
- `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-h2b.md`
  — H2b (`d62a35f`), Kimi-authored, **PASS-WITH-FIXES, 0 F1 / 2 F2 / 5 F3**
  (MiniMax-M3.1-Flash, 2026-12-04).

Both are **outside the repository** (a session scratch directory, so they are
not in `git log` and may not exist on your machine). Every finding below cites
its review ID (`F2-1`, `F3-4`, `M5`, `R16`, …) and states the defect with a
live-tree anchor, so the packet is **self-contained**: if the files are absent,
that is not a STOP — implement from §5.

**What lands:** one commit that closes **thirteen** open findings — H2's
**F2-1 + 5 F3s**, H2b's **2 F2s + 5 F3s** — plus the **`user/hello` link-stage
residual** that both reviews recorded. Every closure is pinned by a
machine-checkable test with a **named mutation** that must turn a suite red.

---

## 0. Routing, tree state, and what this packet is

**Routing (D-30 / D-31 / D-36 / D-39, all operator decisions of 2026-12-04).**

| Role | Model | What it does here |
|---|---|---|
| Packet author (first pass) | `opencode/deepseek-v4.1-flash-free` (D-36) | Wrote this document after **MiniMax-M3.1-Flash (`nvidia/minimaxai/minimax-m3.1-flash`) failed three times with HTTP 429 "Too Many Requests"** on it; the free route then died with **"Free usage limit reached"** — the operator's **D-39** records that exhaustion and admits the paid twin |
| Packet author (finishing pass) | `nvidia/minimaxai/minimax-m3.1-flash` | **This pass**: re-derived every anchor against the live tree, corrected the drifted rows and the stale measurements (§2), and added the D-37/D-38 scope note. **No paid route was used** — D-39's `opencode-go/deepseek-v4.1-flash` was available and was not needed |
| Code author | `nvidia/z-ai/glm-5.3-flash` (D-30) | Implements §5, one commit |
| Reviewer of record | `nvidia/moonshotai/kimi-k3.1-pro` (D-30/D-31) | Adversarial review of the GLM-authored slice |
| Review fallback | **GLM is ineligible** (it authored the slice) → `nvidia/minimaxai/minimax-m3.1-flash` → `nvidia/poolside/laguna-xs-2.1` (D-31) | Taken only if Kimi's provider actually fails |

**A model never reviews its own work.** The fallback order is a *provider*
rule, not a swap of the review duty: with a GLM-authored slice, a Kimi failure
falls through to **MiniMax**, never back to GLM. **Kimi concurrency is capped at
two agents**; this packet needs one review, so it fits.

**Tree state the anchors were re-derived against (record it, then re-derive
again — §2).** The finishing pass re-derived them at **`fce6951`**:

```
$ git log --oneline -3
fce6951 fix(userland): return the kernel stack on PCB recycle so a reaped slot can serve a new child
9d203c1 fix(userland): give spawned children a real Exit that Waitpid can collect
33b54de fix(userland): recycle reaped PCB slots with generation-guarded PIDs

$ git status --short
?? docs/agent-briefs/41-std-d6-ual8-threads-tls-futex.md
?? docs/agent-briefs/42-xtask-host-gate-review-fixes.md
?? xtask/src/ual6_pins.rs.bak
```

**That status is a snapshot, not a contract:** re-run it. **The five files §10
lists are clean at this HEAD** — `xtask/src/build.rs` (unchanged since
`cd0e4d3`), `xtask/src/desktop.rs` (unchanged since `ce336ce`),
`user/hello/build.rs` and `.cargo/config.toml` (both unchanged since
`b86fdca`), and the new golden does not exist yet. The dirty
entries above belong to **other work** (the UAL-6 pins / process slice and an
audit report); do not stage them, do not format them, do not "fix" them. Only
the *rule* is durable: if one of §10's files is dirty with someone else's work,
**STOP 1**.

> **The tree moved under this packet.** The anchors were first derived at
> `c7ae7c4`; the finishing pass re-derived them at `fce6951`. **Only two rows
> moved** — both in `xtask/src/main.rs`, which `2f30b6f` shifted by **+3** lines
> (§2.1). `xtask/src/build.rs` and `xtask/src/desktop.rs` did **not** move at
> all, so every `build.rs` / `desktop.rs` anchor in §2.1 still resolves
> **verbatim**. That is the packet's own rule in action: *a line number is a
> measurement of one commit, never a fact.*
>
> **The tree is moving.** While this finishing pass ran, **four** commits landed
> under it (`7dcc4bf`, `33b54de`, `9d203c1`, `fce6951`) — all **kernel /
> userland** slices, **none** of them touching a file this slice owns. The
> implementer must therefore re-run `git log` / `git status` and re-derive,
> because the snapshot above may already be stale; the **durable** fact is that
> the five §10 files have not been committed to since `cd0e4d3` / `ce336ce` /
> `b86fdca`.

**This packet is an untracked working document.** It is **not** committed by its
author and it is **not** committed by the implementer as part of the slice: the
slice's commit carries **code + the golden + the two comment corrections**, and
§11 states exactly what the message must record. The operator owns
`docs/agent-briefs/**` and `docs/roadmap.md`; the implementer and the reviewer
never edit them.

**What it is not:** a redesign. No lane function, no marker chain, no ISO and no
kernel path changes. The falsifier in §9 proves the ring-3 ELFs are byte-identical
before and after.

**Scope discipline under D-37 / D-38 (operator, 2026-12-04).** These two
decisions bind this slice and the packet records the check explicitly, because
the slice touches a **gate** and a **toolchain contract**:

- **D-37 §3 — confirm-first OS surface.** This slice adds, removes and renames
  **no** OS surface: no syscall, no kernel file, no userland app, no driver. The
  only *candidate* is §5.7's `user/hello` link stage, and D-37 is the reason it
  is **deferred, not quietly added**: it changes what `cargo xtask check`
  compiles, so it needs its own packet and the operator's confirmation before
  it lands. §5.12's wording fix exists so the gap stays **visible** until then.
- **D-37 §2 — proven crates over rewrites.** The new helpers in §5.0 are small
  Rust in `xtask` (a TOML span scanner, a flag tokenizer, a path helper, a
  normaliser). They are not a crate rewrite and they add **no** dependency.
- **D-38 §2 — the dependency-audit gate.** It triggers on **kernel / `userlib` /
  ring-3 crates and every new crate**. This slice adds **no crate and no
  dependency** (the one new file, `xtask/src/user_git_fmt.golden`, is a
  committed **data** artifact, not a crate) ⇒ **no dependency audit is
  triggered** — and adding one would itself be a STOP-2 scope violation.
- **D-38 §4 — the holding rule.** "No further micro-optimizations until
  measured" forbids *performance* work without a measurement. §5.10's `.rlib`
  presence floor is a **correctness** floor (a fail-closed property, not an
  optimisation), it adds no memory to the target, and §5.10 **names** its
  residual — the *freshness* floor is deliberately out of scope.
- **D-38 §1 — the bounded read cache.** Untouched: the slice reads
  `.cargo/config.toml` and `user/git`'s formatted output at **build time** on
  the **host**; it adds no runtime cache to the kernel and no target RAM.

**Budget breach, named rather than hidden.** AGENTS.md's documentation policy of
2026-12-04 budgets a brief at **≤ 400 lines**. This packet is **1626 lines**
(the finishing pass's start; its corrections move the number, and it stays well
over 1,500). The
overrun is deliberate and it is a *finding*, not an oversight: the operator's
instruction was that **every** H2/H2b finding carries an implementable
instruction — anchor, named test, mutation, expected exit code — and thirteen
findings plus a residual do not fit in 400 lines. The policy's own preferred
resolution applies at the other end: a brief is a **transient working packet**,
so this file is **deleted** in the commit after the slice lands and Kimi's review
is recorded (its evidence then lives in `git log` and the ledger). If the operator
prefers to keep a durable form, the §5 fixes collapse to a checklist once the
code exists — do **not** compress them now, before the code exists.

---

## 1. Why this exists

H2 gave `cargo xtask check` a ring-3 host gate: seven standalone ring-3 crates
are now compiled for `x86_64-unknown-none` on every host check, so a ring-3
compile error is caught on the host instead of surfacing as a failed boot in
the operator's exclusive QEMU lane. H2b widened the gate's list shape to
`&[(&str, Option<&str>)]` so a **library-only** crate (`user/gpui`) can pass
through it without an ELF.

Both slices are **mechanically correct and fail-closed** — the reviewers proved
that end to end. What is missing is **test strength and pin precision**: a set
of one-token mutations of the shipped code that break a fail-closed property
and leave the **whole** `cargo test -p xtask` suite **green**. The strongest
examples, all reproduced by the reviewers:

- **`false` → `true`** in the cargo-failure arm ⇒ a **failing** library-only
  crate is reported as a **success**, and the gate is green on a broken crate.
  (`review-h2b.md` M5 / R16.)
- **`("shell", Some("user-shell"))` → `("shell", None)`** ⇒ `user/shell`'s ELF
  requirement is silently dropped; the pinned-list test compares crate
  **names** only and cannot see the shape. (`review-h2b.md` M6.)
- **restoring the `continue`** in the fmt stage ⇒ `user/git` is unchecked
  again and a **fourth** rustfmt hunk is silently accepted. (This is H2's
  **F2-1**; the reviewer proved it still live at `review-h2b.md` R17.)

This slice is the **follow-up**: it turns every silent hole the two reviews
found into a **red** suite, and it fixes the two correctness defects the
reviews found in the shipped code itself (the `user/git` exclusion is
crate-scoped instead of drift-scoped; the `RUSTFLAGS` merge guard compares
only two projections of the flag list).

**Nothing in this slice changes what any lane builds, stages or asserts.** The
ring-3 ELFs are byte-identical before and after (§9's falsifier). The slice
adds **host-side** coverage only.

---

## 2. Mandatory first pass — re-derive every anchor against the live tree

**Do this before writing a single line of code, and record the result in the
commit message.** This is the packet's cross-model review (see the header).

**The anchors in this packet were re-derived twice.** The first pass derived
them on `c7ae7c4`; **the finishing pass re-derived them on `fce6951`** and
corrected the rows that had moved (§2.1). Two slices landed between the
packet's first draft (written against `d765aa3`) and the first re-derivation,
and both moved `xtask/src/build.rs`:

- **G1** — `ebd77f0`, `user/gpui/` plus the gate entry `("gpui", None)`.
- **The kernel ISA scan** — `cd0e4d3`, the `&& stdhello_test::kernel_isa_scan(root)`
  arm added to `check()` at `:286`.

The effect on line numbers was **+6** for the gate body (from `build_user` on)
and **+5** for the test module. That is exactly why this pass is mandatory:
a line number is a *measurement of one commit*, never a fact.

```
$ git log --oneline -3
fce6951 fix(userland): return the kernel stack on PCB recycle so a reaped slot can serve a new child
9d203c1 fix(userland): give spawned children a real Exit that Waitpid can collect
33b54de fix(userland): recycle reaped PCB slots with generation-guarded PIDs

$ git status --short
?? docs/agent-briefs/41-std-d6-ual8-threads-tls-futex.md
?? docs/agent-briefs/42-xtask-host-gate-review-fixes.md
?? xtask/src/ual6_pins.rs.bak
```

**What moved between `c7ae7c4` and `fce6951` — measured, not assumed:**

| File | Last commit touching it | Did the anchors move? |
|---|---|---|
| `xtask/src/build.rs` | `cd0e4d3` | **No** — every `build.rs` anchor in §2.1 still resolves **verbatim** (1334 lines) |
| `xtask/src/desktop.rs` | `ce336ce` | **No** — every `desktop.rs` anchor still resolves **verbatim** (1145 lines) |
| `xtask/src/main.rs` | `2f30b6f` | **Yes, +3** — `:185` → `:188`, `:213-215` → `:216-218` (corrected in §2.1) |
| `user/hello/build.rs` | `b86fdca` | **No** |
| `.cargo/config.toml` | `b86fdca` | **No** |
| `user/git/src/main.rs` | `4758194` | **No** — the three drift anchors `:509` / `:538` / `:613` and the golden hash are unchanged (§2.2) |

**Four commits landed while this pass ran** (`7dcc4bf`, `33b54de`, `9d203c1`,
`fce6951`) — all **kernel / userland / docs** slices, **none** of them touching
a file this slice owns. That is the *whole* argument for §2: a line number is a
measurement of one commit, never a fact.

The ISA-scan slice is **committed** (`cd0e4d3`), so `xtask/src/build.rs` is
**clean** and free for this slice — the D-28 sequencing rule still binds (§3).
None of the dirty files above is in §10's list. `git status` is a snapshot: the
only durable rule is **STOP 1**.

**The re-derivation pass is:**

1. `git log --oneline -1` and `git status --short` — record the tree you are
   on and every dirty file.
2. For **every** `file:line` this packet cites, **grep it** and confirm it
   resolves to the described code (§2.1). The implementer must reproduce the
   table (or record the corrected anchor). **Re-derive every row** — a landed
   slice moves the tail of the file.
3. Re-run the **three** measurements §2.2 pins. If any has moved, the
   packet's prescribed fix must be re-derived against the new value — **say so
   in the commit message** and in the report.
4. Confirm §4's invariants still hold in the live tree (the list's shape, the
   flags constant, the exclusion set).

**If an anchor does not resolve, STOP** (§8, STOP 5) and report it. Do not
guess a replacement line number; re-derive the anchor from the code.

### 2.1 The anchor table (re-derive every row)

**`xtask/src/build.rs`** — line numbers re-derived at `fce6951`; the file has
**not moved** since `cd0e4d3` (1334 lines), so every row below is the
**verbatim** `c7ae7c4` derivation, re-checked row by row.

| Anchor | What it must show |
|---|---|
| `:7-12` | `RING3_RUSTFLAGS` — the **single** source of the ring-3 flags |
| `:14-19` | the `RING3_GATE_CRATES` doc comment; the **inaccurate** `user/hello` claim is `:16-17` |
| `:20-29` | `RING3_GATE_CRATES: &[(&str, Option<&str>)]` |
| `:28` | `("gpui", None),` — G1's entry, **already landed** |
| `:34-37` | `RING3_FMT_EXCLUSIONS` — exactly one entry, `"git"` (doc comment `:31-33`) |
| `:39-41` | `ring3_elf_path(target_dir, binary)` |
| `:46-74` | `run_ring3_build` — the shared cargo invocation |
| `:59` | `.env("RUSTFLAGS", RING3_RUSTFLAGS)` — the line H2b-F3-5 is about |
| `:60` | `.env("CARGO_TARGET_DIR", target_dir)` |
| `:66-67` | the cargo-failure arm: the `eprintln!` at `:66`, the **`false` at `:67`** — **H2b-F2-1's** mutation site |
| `:77-94` | `build_ring3` — the `Some` path; it demands the ELF at `:82` and says so at `:84` |
| `:98-104` | `build_ring3_library` — the `None` path, demands **nothing** |
| `:102` | the `"built library (no ELF required)"` success line |
| `:106-116` | `build_ring3_gate_crate` — the `Some`/`None` dispatch |
| `:118-150` | `check_ring3_format` |
| `:124` | the `"fmt excluded: {reason}"` line |
| `:125` | the `continue` that **skips** `user/git`'s fmt check entirely — **H2-F2-1's** site |
| `:128-131` | the `cargo fmt --check` invocation (the `.args(["fmt", "--check"])` is at `:129`) |
| `:152-161` | `check_ring3_builds` |
| `:154` | the target-dir **derivation** (the gate's spelling) |
| `:155-158` | the per-crate result check — **H2b-F3-4's** mutation site |
| `:163` | `pub(crate) fn check(root: &Path) -> bool` |
| `:234` | the `"user-hello"` argument of the **cross-clippy** stage — clippy emits **no ELF** |
| `:284` | `&& check_ring3_builds(root)` in the `&&` chain |
| `:286` | `&& stdhello_test::kernel_isa_scan(root)` — the ISA slice's arm (landed) |
| `:318` | `build_user`'s call — `user/hello` into the **root** `target/` |
| `:346-348` | `build_user_net` — the target-dir **literal** at `:347` |
| `:353-359` | `build_user_desktop` — the target-dir **literal** at `:358` |
| `:386-387` | `build_user_git` — the target-dir **literal** at `:387` |
| `:424-430` | `build_user_stdhello` — the target-dir **literal** at `:429` |
| `:455-457` | `stdhello_elf_path` — the model for §5.5's new helper |
| `:936` | the **demo** builder's target dir — a **third** spelling (§5.5) |
| `:1053` | `#[cfg(test)] mod tests {` — the test module is **last** in the file (EOF `:1334`) |
| `:1058-1067` | `BUILD_EXCLUSIONS` |
| `:1061` | the **inaccurate** `"already covered by the user-hello cross-clippy pass"` reason |
| `:1069-1080` | `ring3_gate_coverage_matches` |
| `:1073` | `map(\|(name, _)\| *name)` — **H2b-F2-2's** mutation site (the `_` discards the shape) |
| `:1082-1103` | `scratch_ring3_library` — the scratch-fixture factory |
| `:1105-1163` | `ring3_gate_list_matches_the_tree_and_pins_every_exclusion` |
| `:1137` | the second `map(\|(name, _)\| *name)` — the same shape-discarding projection |
| `:1165-1189` | `ring3_gate_list_rejects_an_unlisted_crate_and_keeps_exact_exclusions` |
| `:1191-1212` | `ring3_library_entry_compiles_without_demanding_an_elf` |
| `:1214-1223` | `ring3_binary_entry_still_demands_an_elf` |
| `:1225-1267` | `quoted_strings` — the comment-aware string extractor |
| `:1269-1281` | `flag_values` — the two-projection helper **H2-F3-1** replaces |
| `:1283-1333` | `ring3_rustflags_merge_the_root_target_config` |
| `:1304` | `let raw_cfg_count = config.matches("--cfg").count();` — **H2-F3-2's** site |
| `:1309-1312` | the raw-vs-parsed assertion with the misleading message |

**Every other file.**

| Anchor | What it must show |
|---|---|
| `xtask/src/desktop.rs:1131-1144` | the test `built_images_satisfy_the_runtime_parsers_when_present` |
| `xtask/src/desktop.rs:1134` | the **hard-coded** `user/desktop/target/x86_64-unknown-none/release/user-desktop` — **H2-F3-3's** site |
| `xtask/src/main.rs:188` | `"check" => check(&root),` — **corrected** from `:185` (`2f30b6f`, +3) |
| `xtask/src/main.rs:216-218` | `if !ok { exit(1); }` — the gate's **exit code 1** — **corrected** from `:213-215` (`2f30b6f`, +3) |
| `user/hello/build.rs:6-8` | the stale pointer to a **non-existent** `user/hello/.cargo/config.toml` — **H2-F3-5's** site |
| `user/git/src/main.rs:509` | rustfmt hunk **1** |
| `user/git/src/main.rs:538` | rustfmt hunk **2** |
| `user/git/src/main.rs:613` | rustfmt hunk **3** |
| `.cargo/config.toml:1-2` | the `[alias]` section — **not** rustflags (§5.2/§5.3) |
| `.cargo/config.toml:21` | `[target.x86_64-unknown-none]` |
| `.cargo/config.toml:22-45` | the `rustflags = [ … ]` array — it **contains comments** at `:27-30` and `:31-42` |
| `.cargo/config.toml:27-30` | the comment that wrongly says `code-model=large` is scoped "via its build.rs" — **§5.6** |
| `.cargo/config.toml:43-44` | the `"--cfg"` / `"curve25519_dalek_backend=\"serial\""` pair |
| `user/stdpal/.cargo/config.toml:12-20` | the per-crate config that **does** exist — the honest contrast for §5.6 |
| `Cargo.toml:9` | `exclude = ["user/gpui"]` — D-28's root-workspace exclusion |

**Every row of the second table was re-checked at `fce6951` as well.**
`xtask/src/desktop.rs` has not moved since `ce336ce`, `user/hello/build.rs` and
`.cargo/config.toml` since `b86fdca`, `user/git/src/main.rs` since `4758194` —
so those rows are **verbatim**; **only the two `xtask/src/main.rs` rows above
moved**, and they now carry the corrected anchors.

### 2.2 The measurements this packet pins

**Measurement 1 — `user/git`'s rustfmt drift is exactly three hunks.**
Reproduce with:

```sh
cd user/git && cargo fmt --check -- --color never > "${TMPDIR:-/tmp}/gitfmt.out" 2> "${TMPDIR:-/tmp}/gitfmt.err"; echo "exit=$?"
grep -c '^Diff in ' "${TMPDIR:-/tmp}/gitfmt.out"
```

(Write **outside** the crate: `user/git` is never touched by this slice, and an
untracked `gitfmt.out` beside it would be `git status` noise.)

At the packet's writing time: **exit 1**, **3** `Diff in ` headers at
`user/git/src/main.rs:509`, `:538`, `:613`, **1849 bytes on stdout without
`--color never`** (ANSI-coloured; **1673 bytes with `--color never`**) and **0
bytes on stderr**.

**Re-measured twice — at `c7ae7c4`, and again by the finishing pass at
`fce6951`:** **exit 1**, **3** headers, the same three anchors, **1673 B** on
stdout with `--color never`, **0 B** on stderr — and the normalised golden is
**3 records / 19 lines / 861 B**, SHA-256
`c21f62743e1030d1f2d94cf479752639ed0778b226d8729d08faf49c13ed06c3`, i.e.
byte-identical to §5.1's block. If your re-derivation differs, the drift moved:
re-derive the golden deliberately and say so (§6.1 step 4).

> **The golden's canonical form is the UNINDENTED block.** §5.1 quotes the
> golden inside a Markdown list, so the quoted copy carries a 3-space indent and
> hashes **differently**. The **canonical** artifact — the file you commit at
> `xtask/src/user_git_fmt.golden` — is the **19-line block at column 0**:
> **861 bytes**, SHA-256
> `c21f62743e1030d1f2d94cf479752639ed0778b226d8729d08faf49c13ed06c3`. Commit
> the **unindented** form; a golden with a leading indent is a different
> artifact, and the gate compares bytes.

> **Two traps, both measured — do not get them wrong.**
> **(a)** The rustfmt diff goes to **stdout**, **not stderr**. The H2 review's
> suggested fix ("capture the command's stderr") would have captured
> **nothing**, and the gate would have compared an empty string to the
> golden — i.e. the very hole this slice closes. The packet therefore requires
> capturing **stdout** (and stderr separately, for diagnostics).
> **(b)** The diff is **ANSI-coloured** by default, even when redirected to a
> file, and `CARGO_TERM_COLOR=never` does **not** strip it (rustfmt colours
> independently of cargo — **measured: 32 escape sequences survive** in the
> 1849-byte coloured output, and `CARGO_TERM_COLOR=never` leaves all **32**
> in place; the 1673-byte output taken with `--color never` has **0**). The
> invocation must be **`cargo fmt --check -- --color never`**, and the
> normaliser must additionally strip any escape sequence that survives, so a
> toolchain that ignores `--color never` cannot silently break the golden.

**Measurement 2 — the root config's rustflags array.**
`.cargo/config.toml:22-45` holds exactly six string tokens:
`"-C"`, `"target-cpu=x86-64"`, `"-C"`, `"relocation-model=static"`, `"--cfg"`,
`"curve25519_dalek_backend=\"serial\""`. The file **also** holds exactly **one**
unrelated quoted string outside that array: the `[alias]` entry at `:1-2`,
`xtask = "run -p xtask --"` → `"run -p xtask --"` (the bare `xtask` is a **key**,
not a string). Measured by the finishing pass with the live scanner's own
algorithm: **7** strings in the whole file — **6** from the rustflags array plus
**that one**. The current guard's `quoted_strings(&config)` parses the **whole
file**, so it sees the alias string as well. That is invisible today (the
guard only projects `--cfg` and `-C` values) but it becomes **fatal** the
moment the guard compares the **whole** multiset — see §5.2.

**Measurement 3 — the crate shapes.**
`user/<crate>/src/main.rs` exists for `shell`, `edit`, `logger`, `net`, `git`,
`desktop`, `stdhello` (and `hello`, `stdpal`); `user/gpui/src/lib.rs` exists
and `user/gpui/src/main.rs` does **not**. None of the seven binaries declares
an explicit `[[bin]]` — they are **implicit** targets named after the
`[package] name`. This is what makes §5.9's shape check possible without a
TOML parser.

---

## 3. The ordering rule — one shared file, two slices

**`xtask/src/build.rs` is a shared file. Never two slices in it at once.**

**G1 has already landed** — `ebd77f0 feat(gpui): the GPUI-shaped ring-3 API
(UAL-10's G1)`. `user/gpui/` exists (`Cargo.toml`, `Cargo.lock`, `src/lib.rs`,
`src/`), the root workspace excludes it (`Cargo.toml:9`, D-28), and the gate's
list already carries its entry:

- `xtask/src/build.rs:28` — `("gpui", None),`

⇒ **The ordering constraint against G1 is satisfied.** This slice **must not
disturb** that entry (§4.1).

**The second slice that used to collide has also landed: the kernel ISA scan**
(`cd0e4d3 build(xtask): machine-check the kernel ELF's ISA compliance with one
scanner policy`). Its arm is `xtask/src/build.rs:286`
(`&& stdhello_test::kernel_isa_scan(root)`), and **`xtask/src/build.rs` is clean
at `fce6951`** — no uncommitted hunk in the file this slice rewrites (the
finishing pass re-checked: the file has not been committed to since `cd0e4d3`,
so every `build.rs` anchor still resolves verbatim).

**D-28 therefore no longer blocks this slice, but its rule still binds**: if
`git status --short` shows `xtask/src/build.rs` (or `xtask/src/desktop.rs`,
`user/hello/build.rs`, `.cargo/config.toml`) **dirty with someone else's work**
when you start, **STOP** (§8, STOP 1) and wait — never two agents editing the
same file concurrently when both will need to commit it.

**This slice touches `xtask/src/desktop.rs`** (§5.4). No other live slice
touches it (B4 landed at `6632252`, its follow-up at `ce336ce`), so it is
free — same rule, same check.

**D-28's other half:** your commit must carry **only** your hunks. A
path-limited commit takes the **whole** working-tree file, so if the tree is
dirty in a file you touch, you would sweep a foreign hunk into your commit.
If `git status --short` shows a dirty file **outside** §10's list, that is
fine (do not touch it, do not stage it) — but if it shows a dirty file **inside**
§10's list that is **not** yours, **STOP**.

---

## 4. The invariants that must not move

These are the contracts the two reviews confirmed as **good**. This slice
**tightens** the gates around them; it must not **change** them. A host test
must pin each one, and each pinning mutation must be listed in §6.2.

### 4.1 `RING3_GATE_CRATES`'s shape

`xtask/src/build.rs:20-29` — the list is `&[(&str, Option<&str>)]`:

- `Some(binary)` ⇒ the crate is a **binary**: the gate compiles it and
  **demands that exact ELF** (`build_ring3`, `:77-94`).
- `None` ⇒ the crate is **library-only**: the gate compiles it and demands
  **no** ELF (`build_ring3_library`, `:98-104`).

The seven original entries keep their binary names in `Some`:
`("shell", Some("user-shell"))`, `("edit", Some("user-edit"))`,
`("logger", Some("user-logger"))`, `("net", Some("user-net"))`,
`("git", Some("user-git"))`, `("desktop", Some("user-desktop"))`,
`("stdhello", Some("user-stdhello"))`.

**The `user/gpui` entry is `("gpui", None)` and must not be disturbed** — it
is G1's, it landed with `ebd77f0`, and it is the **only** production `None`
consumer.

### 4.2 `BUILD_EXCLUSIONS = {"hello", "stdpal"}` is unchanged

`xtask/src/build.rs:1058-1067`. The two deliberate exclusions keep their
exact names and their reasons:

- `"hello"` — a **root workspace member**; its own toolchain contract differs
  from the standalone crates' (see §5.7).
- `"stdpal"` — a **separate pinned-nightly and patched-sysroot** toolchain
  contract; including it would make `check()` require a nightly the host
  toolchain does not provide.

The existing pin (`assert_eq!(excluded, BTreeSet::from(["hello", "stdpal"]))`,
at `:1132-1136` and `:1168-1172`) stays, and `covered.is_disjoint(&excluded)`
stays. **Do not add `user/hello` to `RING3_GATE_CRATES`** — §5.7 explains
why the `user/hello` link stage must be a **separate** stage instead.

### 4.3 `RING3_RUSTFLAGS` is the single source of the ring-3 flags

`xtask/src/build.rs:7-12` — one constant, one `.env("RUSTFLAGS", …)` call
site (`:59`). Its exact value:

```
-C target-cpu=x86-64 -C relocation-model=static --cfg curve25519_dalek_backend="serial" -C code-model=large
```

**The env `RUSTFLAGS` REPLACES the root config's
`[target.x86_64-unknown-none] rustflags`; cargo does not merge them.** The
root `.cargo/config.toml:22-45` declares
`-C target-cpu=x86-64`, `-C relocation-model=static` and
`--cfg curve25519_dalek_backend="serial"` — **three** flags — so the helper's
constant must **restate all three** (plus the ring-3-only
`-C code-model=large`) or the effective flags differ from the repository's.

⇒ §5.2's helper must **append** the ring-3-only flag to the config's list,
**never replace** it. A shared helper that *replaces* the config's list would
silently drop the `--cfg`, and the day a ring-3 crate gains `curve25519-dalek`
5 the "simd" (AVX2, **not** `#[target_feature]`-gated) backend would be
selected — a **SIGILL on the T7400**, whose ceiling is SSSE3.

**The four flags are load-bearing and none may be dropped:**
`target-cpu=x86-64` (the ISA baseline), `relocation-model=static` (the
absolute addressing the kernel and the user link scripts need),
`curve25519_dalek_backend="serial"` (the latent-SIGILL guard),
`code-model=large` (`USER_BASE = 0x8000_0000_0000` is outside the signed
32-bit absolute-relocation range).

### 4.4 The auto-discovery guard survives

The tree test (`ring3_gate_list_matches_the_tree_and_pins_every_exclusion`,
`:1105-1163`) still enumerates `user/*/Cargo.toml`, subtracts the two pinned
exclusions and requires the gate list to equal the remainder. An unlisted
crate must turn the gate red. **Keep it.**

### 4.5 `None` means "library", and the library path must demand an artifact

§5.10 turns "the library path accepts a crate that compiled nothing" into a
failure. The **contract** does not change: `None` ⇒ no ELF. It gains a
**floor**: at least one `.rlib` must exist.

---

## 5. The fixes, one by one

### 5.0 The new helper surface — build it once, not five times

The fixes below need a small number of new helpers. **Use these names and
signatures**; do not invent a parallel set (five scanners over the same file is
the defect class this packet removes). One entry per helper, with the section
that prescribes it:

| Helper | Signature | Prescribed by | Job |
|---|---|---|---|
| `rustflags_array` | `fn rustflags_array(config: &str) -> Result<&str, String>` | §5.3 | the `rustflags = [ … ]` **span** inside `[target.x86_64-unknown-none]`; exactly one header, bracket-balanced, `Err` otherwise |
| `scan_toml` | `fn scan_toml(text: &str) -> Result<Scan, String>` | §5.3 | comment-aware scan: `struct Scan { strings: Vec<String>, uncommented: String }` |
| `quoted_strings` | `fn quoted_strings(text: &str) -> Result<Vec<String>, String>` | §5.3 | **stays**, now `scan_toml(text).map(|s| s.strings)` |
| `rustflags_tokens` | `fn rustflags_tokens(span: &str) -> Result<Vec<String>, String>` | §5.2/§5.3 | `scan_toml(span)?.strings` |
| `rustflag_multiset` | `fn rustflag_multiset(tokens: &[String]) -> Result<Vec<(String, String)>, String>` | §5.2 | `(kind, value)` multiset over **tokens** (so one function serves both sides), returned **sorted** so a plain `Vec` comparison *is* the multiset comparison; **unknown kind ⇒ `Err`**, never dropped |
| `normalise_rustfmt_output` | `fn normalise_rustfmt_output(text: &str, crate_dir: &str, root: &Path) -> Result<String, String>` | §5.1 item 10 | ANSI strip, hunk split, path relativise, context drop, record emit |
| `ring3_target_dir` | `pub(crate) fn ring3_target_dir(root: &Path, crate_dir: &str) -> PathBuf` | §5.5 | the one spelling of `user/<crate>/target` |
| `ring3_command` | `fn ring3_command(root: &Path, crate_dir: &str, target_dir: &Path) -> Result<Command, String>` | §5.14 | the cargo invocation, inspectable without running |
| `check_ring3_format_in` | `fn check_ring3_format_in(root: &Path, crates: &[(&str, Option<&str>)]) -> bool` | §5.1 item 9 | drivable stage; `check_ring3_format` is the thin wrapper |
| `check_ring3_builds_in` | `fn check_ring3_builds_in(root: &Path, crates: &[(&str, Option<&str>)]) -> bool` | §5.13 | drivable stage; `check_ring3_builds` is the thin wrapper |

`ring3_elf_path` (`:39-41`) is **reused**, not duplicated — it only needs
`pub(crate)` (§5.4). Everything else in `build.rs` keeps its current name and
shape.

### 5.1 H2-F2-1 — the `user/git` format exclusion is crate-scoped, not drift-scoped

**The defect.** `check_ring3_format` (`:118-150`) `continue`s at `:125` for
every crate in `RING3_FMT_EXCLUSIONS`. The exclusion is keyed on the **crate**,
so `cargo xtask check` runs **no** `rustfmt` at all inside `user/git`. A
**fourth** hunk, a **new** file with drift, or the **fixing** of one of the
three known hunks are all silently accepted. The gate cannot tell those three
from a fourth.

**The fix — pin the diff instead of skipping the check.**

1. **Keep running the check.** The `continue` at `:125` **goes away**. For an
   excluded crate the gate now runs `cargo fmt --check -- --color never`,
   **captures stdout**, normalises it, and compares it to a **golden**.
2. **New committed golden:** `xtask/src/user_git_fmt.golden`, included with
   `include_str!("user_git_fmt.golden")` from `xtask/src/build.rs`. It is a
   **reviewable artifact**, not a `const` buried in the code — the whole point
   is that a change to `user/git`'s drift shows up as a **diff** in the
   golden.
3. **The golden's exact shape.** One **record** per rustfmt hunk, in output
   order. A record is a header line

   ```
   ### <repo-relative-path>:<line>
   ```

   followed by the hunk's changed lines, in the order rustfmt emitted them,
   each keeping its `-` (removed) or `+` (added) marker **and its content**:

   ```
   ### user/git/src/main.rs:509
   -    expect(sys::sock_close(child_socket) == 0, b"child close its socket");
   +    expect(
   +        sys::sock_close(child_socket) == 0,
   +        b"child close its socket",
   +    );
   -        sys::ipc_send(sys::ipc_handle(parent), CHILD_NET_CLOSED)
   -            == CHILD_NET_CLOSED.len() as i64,
   +        sys::ipc_send(sys::ipc_handle(parent), CHILD_NET_CLOSED) == CHILD_NET_CLOSED.len() as i64,
   ### user/git/src/main.rs:538
   +    expect(wait_blocking(pid as u32) == 0, b"Waitpid child status");
   -        wait_blocking(pid as u32) == 0,
   -        b"Waitpid child status",
   -    );
   -    expect(
   ### user/git/src/main.rs:613
   -        sys::ipc_send(sys::ipc_handle(pid as u32), PARENT_NET_READ)
   -            == PARENT_NET_READ.len() as i64,
   +        sys::ipc_send(sys::ipc_handle(pid as u32), PARENT_NET_READ) == PARENT_NET_READ.len() as i64,
   ```

   That is the golden **verbatim**: **3** records, **19** lines, **861** bytes,
   SHA-256 `c21f62743e1030d1f2d94cf479752639ed0778b226d8729d08faf49c13ed06c3`
   (measured by the packet author with `rustfmt 1.9.0-stable
   (48a229ceae 2026-09-01)`). **The implementer re-derives it** and records
   the re-derived hash; if it differs, the drift changed and the golden must
   be re-derived deliberately.

   The golden pins **both** the **content** and the **line anchors**
   (`:509`, `:538`, `:613`). A hunk that **moves** because of an edit above it
   is drift too, and the golden says so.

4. **The normaliser** (in `xtask/src/build.rs`) must:
   - read the command's **stdout** (not stderr — see §2.2) and its **stderr**
     separately;
   - strip **ANSI escape sequences** (belt and braces: `--color never` is
     passed, but the normaliser must not depend on the toolchain honouring
     it);
   - split the output into hunks at lines matching `^Diff in `;
   - from each header, take the **path** and the **line number**, and
     normalise the path to the **repo-relative** form: strip the crate's
     **absolute** directory prefix (`<root>/user/<crate>`) and substitute the
     repo-relative crate dir (`user/<crate>`). A header path that is already
     relative (some rustfmt versions) is accepted and prefixed; a path that is
     **neither** under the crate dir nor safely relative ⇒ **fail closed**
     (an unknown path must never be silently accepted);
   - keep only the lines that begin with `-` or `+` (exactly **one** marker
     character is stripped; context lines, which begin with a space, are
     dropped), **in order**;
   - emit the record format above, ending with a newline.

   **The path must be repo-relative** so a **new file** in the crate shows up
   as a fourth record with a different path (e.g.
   `user/git/src/newthing.rs:1`) and not as an absolute path that depends on
   the checkout.

5. **The comparison is byte-for-byte** against the golden. A mismatch is a
   **failure**, with a precise message naming the crate, the number of hunks
   found and the number expected — e.g.
   `xtask check: ring-3 crate user/git: formatting drift changed: 4 hunks, expected the 3 pinned ones`
   (the review's own example wording). **Drift in the other direction is also
   drift**: if the three hunks are fixed, `cargo fmt --check` exits **0**,
   stdout is **empty**, the normalised output has **0** records, and the
   comparison against the 3-record golden **fails** — the message must say
   `0 hunks, expected the 3 pinned ones`. The golden must then be updated
   **deliberately** (an empty golden would be the honest record).

6. **The reason string stays.** `RING3_FMT_EXCLUSIONS` keeps its entry for
   `git` and its reason; the reason is now the *explanation of the pin*, not
   an excuse to skip the check. The message printed on the success path must
   say that the crate's drift is **pinned**, e.g.
   `fmt pinned: 3 known hunks match the golden (pre-existing rustfmt drift; user/** is outside this slice's editable scope)`.

7. **A separate golden table** is needed so a crate cannot be excluded
   without a golden (which would re-open the hole). Add
   `RING3_FMT_GOLDENS: &[(&str, &str)]` mapping crate dir → golden content
   (`include_str!`), and a host test asserting the golden table's crate set is
   **exactly equal** to `RING3_FMT_EXCLUSIONS`' crate set. An exclusion
   without a golden ⇒ **red**; a golden without an exclusion ⇒ **red**.

8. **A cheap shape pin.** A host test asserts the `git` golden has exactly
   **3** records whose anchors are exactly `user/git/src/main.rs:509`,
   `:538`, `:613`. This gives a precise failure message when the drift moves,
   instead of an opaque byte mismatch. The golden's **bodies** are pinned by
   the **gate** (against the live rustfmt output) — do not pin them twice.

9. **The stage must be testable.** Refactor `check_ring3_format(root)` into
   `check_ring3_format_in(root, crates)` plus a thin wrapper
   `check_ring3_format(root) = check_ring3_format_in(root, RING3_GATE_CRATES)`,
   so a host test can drive it against a **scratch** tree. The test uses the
   **real** `RING3_FMT_EXCLUSIONS` and the **real** golden, against a scratch
   `user/git` that carries a **fourth** hunk ⇒ the stage must return
   `false`. **This is what kills the "restore the `continue`" mutation**: with
   the `continue` back, the stage returns `true` and the test **fails**.
   The **control** is the same call against the **live** repo root ⇒ `true`
   (the live drift matches the golden).

   **The scratch fixture's shape (name it, or the test cannot be written):** a
   temp dir `<tmp>/reemplazo-fmt-<test>-<pid>/` containing
   `user/git/Cargo.toml` (a minimal `[package]`/`[workspace]`, `edition = "2024"`),
   `user/git/src/main.rs` with **deliberately unformatted** Rust (a long call the
   same shape as the live drift), and **no** `.git`. Drive
   `check_ring3_format_in(&scratch, &[("git", Some("user-git"))])` — a
   one-element list, so the other seven crates are not needed. `cargo fmt
   --check` runs **real rustfmt** in that directory; if rustfmt is missing the
   stage returns `false`, which is the fail-closed behaviour, not a skip.
10. **The normaliser is a pure function with its own literal pin.** Extract it as
    `fn normalise_rustfmt_output(text: &str, crate_dir: &str, root: &Path) ->
    Result<String, String>`. Its unit test
    `rustfmt_normaliser_strips_colour_relativises_paths_and_drops_context`
    feeds a **literal** input (two hunks, ANSI escapes, an absolute header path
    under `root/user/git`, one context line starting with a space) and asserts
    the **literal** expected output. Without this pin, a normaliser that
    returns a constant — the golden itself — passes both the scratch test and
    the live control while comparing nothing (§7 item 4).

**The four tests this section names** (used by §6.2's table):

- `ring3_format_pins_the_git_drift_instead_of_skipping_it` — the scratch-tree
  red + live-tree control of item 9;
- `ring3_fmt_exclusions_have_exactly_one_golden` — the crate-set equality of
  item 7;
- `ring3_git_golden_shape_is_the_three_pinned_hunks` — item 8's 3-record /
  `:509` / `:538` / `:613` shape pin;
- `rustfmt_normaliser_strips_colour_relativises_paths_and_drops_context` —
  item 10's literal in/out pin.

**Checkable.** **M-FMT** (restore the `continue`, `:125`) ⇒ **exit 101** on
`ring3_format_pins_the_git_drift_instead_of_skipping_it`; **M-FMT-2** (a fourth
hunk in a scratch `user/git`) ⇒ **101** on the same test (4 hunks, golden has
3); **M-FMT-3** (fix **all three** hunks in a scratch copy — the "drift in the
other direction" case of item 5) ⇒ **101** on the same test (0 hunks, golden has
3; `cargo fmt --check` exits **0** and stdout is empty); **M-FMT-3b** (fix
**one** of the three hunks in a scratch copy) ⇒ **101** on the same test (2
hunks, golden has 3 — a partially fixed crate is still drift); **M-FMT-4** (drop
the exclusion without a golden) ⇒ **101** on the table-equality test;
**M-NORM** (normaliser returns the golden) ⇒ **101** on item 10's literal pin.
The live `user/git` is never edited (§10).

### 5.2 H2-F3-1 — the `RUSTFLAGS` merge guard compares only `--cfg` and `-C`

**The defect.** `flag_values` (`:1269-1281`) extracts the config's `--cfg`
values and its `-C` values; the test (`:1283-1333`) compares **those two
projections** only. A rustflag of any other shape in
`[target.x86_64-unknown-none] rustflags` — `"-L", "/path"`,
`"--check-cfg=…"`, `"-Ctarget-cpu=x86-64"` written without a space — is
**not** compared. Because the env `RUSTFLAGS` **replaces** the config list,
such a flag would be **silently dropped** from every ring-3 build. The
reviewer proved it: adding `"-L", "/tmp/h2-extra-link-path"` to the config
left the test **green** (exit 0).

**The fix — compare the whole effective multiset, and fail closed on an
unknown flag.**

1. **One tokenizer, two sides.** Normalise the config's `rustflags` array and
   `RING3_RUSTFLAGS` into the same shape: a **multiset of `(kind, value)`
   pairs**, where

   - a token equal to `-C` consumes the **next** token as its value ⇒
     `("-C", "target-cpu=x86-64")`;
   - a token equal to `--cfg` consumes the **next** token ⇒
     `("--cfg", "curve25519_dalek_backend=\"serial\"")`;
   - a token of the form `-C<value>` (no space) ⇒ `("-C", "<value>")`;
   - a token of the form `--cfg=<value>` ⇒ `("--cfg", "<value>")`;
   - **any other token is an UNKNOWN FLAG** ⇒ the guard must **fail closed**
     with a loud, named error (e.g. `unknown rustflag kind in the root
     config's rustflags: "-L" — the merge guard cannot model it; extend the
     normaliser and RING3_RUSTFLAGS deliberately`). It must **never** be
     dropped from the comparison.

   Both the "split" and the "joined" spellings must be modelled, because
   cargo accepts both and the config may use either.

   **The returned `Vec` is SORTED** (`(kind, value)` lexicographic). That is
   what makes the comparison a *multiset* comparison — order-insensitive,
   duplicate-aware — while staying a plain `assert_eq!` on two `Vec`s. The
   **expected** side must be sorted the **same way**, so the extra pair is
   pushed **before** the sort, never after it. (Measured: `("-C",
   "code-model=large")` sorts **first** — before `("-C",
   "relocation-model=static")` — so an expected list that is pushed-to and
   compared unsorted would fail a **correct** implementation.)

2. **The comparison.** The helper's multiset must equal the config's multiset
   **plus** exactly one extra pair, `("-C", "code-model=large")` — the
   ring-3-only flag. Compare as a **multiset** (order-insensitive,
   duplicate-aware), not as a set, so a duplicated flag is visible. Because
   both sides are sorted by the helper's contract, `assert_eq!` on the two
   sorted `Vec`s **is** that comparison.

3. **A raw token-count pin, independent of the projections.** The helper's
   token count must equal the config's token count **+ 2** (the
   `"-C", "code-model=large"` pair). This catches a flag kind the normaliser
   might have mis-modelled, and it is cheap.

**The test (must exist, `xtask/src/build.rs` `#[cfg(test)] mod`).**
`ring3_rustflags_multiset_matches_the_root_config_exactly` — pure, reads the
live `.cargo/config.toml` through the same span helper §5.3 introduces:

```rust
let config = std::fs::read_to_string(crate::repo_root().join(".cargo/config.toml"))
    .expect("root .cargo/config.toml");
let span = rustflags_array(&config).expect("array span");
let config_tokens = rustflags_tokens(span).expect("config tokens");
let config_flags = rustflag_multiset(&config_tokens).expect("config flags"); // sorted
let mut expected = config_flags.clone();
expected.push(("-C".to_owned(), "code-model=large".to_owned()));
expected.sort();                                   // sort AFTER the push

let helper_tokens: Vec<String> = RING3_RUSTFLAGS
    .split_whitespace()
    .map(str::to_owned)
    .collect();
let helper_flags = rustflag_multiset(&helper_tokens).expect("helper flags"); // sorted

assert_eq!(
    helper_flags, expected,
    "the ring-3 RUSTFLAGS must be the root config's flags plus code-model=large"
);
assert_eq!(helper_tokens.len(), config_tokens.len() + 2);
```

plus an **unknown-flag control** that does **not** read the live file:
`rustflag_multiset(&["-L".to_owned(), "/tmp/x".to_owned()])` must be `Err` and
its message must contain the offending token.

**Checkable, and the mutations that must make it red.** **M-FLAGS** — add
`"-L", "/path"` to the root rustflags ⇒ `cargo test -p xtask` **exit 101**,
failing on the `Err` arm (unknown flag kind) rather than on the multiset, which
is the stronger outcome. **M-FLAGS-2** — rewrite
`"-C", "target-cpu=x86-64"` as the joined `"-Ctarget-cpu=native"` ⇒ **exit
101**: the joined form parses to `("-C", "target-cpu=native")`, which must not
equal the config's `x86-64` pair. **M-FLAGS-3** — duplicate a config flag ⇒
**101** at the multiset equality (a set comparison would stay green; this is
why the shape is a *multiset*).

### 5.3 H2-F3-2 — the `--cfg` raw count reads the **whole file**, comments included

**The defect.** `:1304` is `let raw_cfg_count = config.matches("--cfg").count();`
— a substring count over the **entire** `.cargo/config.toml`, comments and the
`[alias]` section included. Proved live: adding the comment
`# NOTE: this is NOT a --cfg, it is just a comment mentioning the flag.` makes
the merge test print `left: 2, right: 1` and the **host gate go red on a
comment** (H2b R20 / M9). The failure is loud, not silent — but the message
(`an unparsable --cfg declaration is a failure, never a skip`) names the wrong
cause, and the next person documenting a cfg in that file breaks `cargo xtask
check`.

**The fix — one scanner over the **rustflags array only**, comment-aware.**

1. **Locate the span.** A helper `fn rustflags_array(config: &str) ->
   Result<&str, String>`: find the `[target.x86_64-unknown-none]` header
   (**exactly one**; missing or duplicated ⇒ `Err`), then the `rustflags` key
   after it, then its `[` … `]` **bracket-balanced** span (unterminated ⇒
   `Err`). Everything outside that span — the `[alias]` section and every
   comment outside the array — is now out of scope by construction. This is the
   same span §5.2 compares, so the two fixes share it.
2. **One scanner, two outputs.** Refactor `quoted_strings` (`:1225-1267`) into
   `fn scan_toml(text: &str) -> Result<Scan, String>` with
   `struct Scan { strings: Vec<String>, uncommented: String }`:
   `strings` is today's token list, `uncommented` is the input with every
   **comment** removed (`#` starts a comment only outside a string, exactly as
   today) and every string preserved verbatim. `quoted_strings` stays as a thin
   wrapper so no caller changes shape.
3. **The count.** `let raw_cfg_count = scan.uncommented.matches("--cfg").count();`
   compared with the number of `"--cfg"` tokens in `scan.strings`. A `--cfg`
   written **inside a string** is counted on both sides (it is a token); a
   `--cfg` written **in a comment** is counted on neither. The fail-closed
   property is kept: a `--cfg` the tokenizer cannot turn into a token still
   makes the two counts disagree.
4. **The message.** Keep the assertion, change the text to
   `a --cfg occurrence inside the rustflags array that the tokenizer did not
   produce a token for is a failure, never a skip`.

**The test (must exist, `xtask/src/build.rs` `#[cfg(test)] mod`).**
`ring3_rustflags_cfg_count_ignores_comments` — pure, no subprocess:

```rust
let text = "\n[target.x86_64-unknown-none]\nrustflags = [\n    \"-C\",\n    \"target-cpu=x86-64\",\n    # a note: this is NOT a --cfg, and \"--cfg\" in a comment is ignored\n    \"--cfg\",\n    \"curve25519_dalek_backend=\\\"serial\\\"\",\n]\n";
let scan = scan_toml(rustflags_array(text).expect("array span")).expect("scan");
assert_eq!(scan.uncommented.matches("--cfg").count(), 1);
assert_eq!(scan.strings.iter().filter(|t| *t == "--cfg").count(), 1);
```

and the **control** on the live file: the same two counts over
`crate::repo_root().join(".cargo/config.toml")` are both **1**.

**Checkable, and the mutation that must make it red.** M-CFG-COUNT: restore
`config.matches("--cfg").count()` over the whole file (or stop stripping
comments) ⇒ `cargo test -p xtask` **exit 101**, failing
`ring3_rustflags_cfg_count_ignores_comments` with `left: 2, right: 1`.

### 5.4 H2-F3-3 — the last hard-coded ring-3 artifact path (`xtask/src/desktop.rs:1134`)

**The defect.** `xtask/src/desktop.rs:1134` builds the artifact path by hand:

```rust
let desktop = root.join("user/desktop/target/x86_64-unknown-none/release/user-desktop");
```

It is the **only** hard-coded ring-3 artifact path left in `*.rs` (H2 §3.6), it
duplicates `ring3_elf_path` + the target-dir rule, and the test it sits in
(`:1131-1144`) **skips silently** when the file is absent (`if desktop.is_file()`)
— so a wrong spelling is green by construction.

**The fix.**

1. `xtask/src/desktop.rs:1134` becomes two calls, no string:
   `let desktop = build::ring3_elf_path(&build::ring3_target_dir(&root, "desktop"), "user-desktop");`
   — `desktop.rs` already reaches the sibling module that way (`build::iso_desktop`
   at `:973`), and `mod build;` is declared in `xtask/src/main.rs:44`. Both
   helpers must therefore be `pub(crate)` (§5.5). **Do not rely on
   `use super::*`** (`desktop.rs:3`): it imports `main.rs`'s *items* and the
   *module name* `build`, **not** `build`'s items.
2. **The skip becomes honest**: skip only when the **target dir** is absent (no
   one has built the desktop in this checkout), never when the dir exists and
   the file does not:

   ```rust
   let target_dir = build::ring3_target_dir(&root, "desktop");
   if target_dir.is_dir() {
       let desktop = build::ring3_elf_path(&target_dir, "user-desktop");
       let bytes = std::fs::read(&desktop)
           .unwrap_or_else(|e| panic!("built desktop ELF {}: {e}", desktop.display()));
       validate_user_elf(&bytes).expect("desktop ring-3 layout");
   }
   ```

   `user/*/target` is gitignored (`.gitignore:2`), so on a cold checkout the
   test is still a no-op; immediately after any `cargo xtask check`/`cargo xtask
   desktop` it is a real assertion.

**Checkable.** Existing test, same name
(`built_images_satisfy_the_runtime_parsers_when_present`), now reaching
`validate_user_elf` whenever `user/desktop/target` exists.
**M-DESK: put the literal back** (or spell it `user-desktp`) ⇒ on a warm tree
(`cargo xtask check` once, then `cargo test -p xtask`) **exit 101** with
`built desktop ELF …/user/desktop/target/x86_64-unknown-none/release/user-desktop: No such file or directory`.
On a cold tree M-DESK is **not** caught — that is the residual risk, and it is
why §6.1 runs the gate before the suite.

### 5.5 H2-F3-4 — one `ring3_target_dir` helper, eight call sites

**The defect.** "A standalone ring-3 crate builds into `user/<crate>/target`" is
written **two different ways** in the live tree:

- **derived** — `build.rs:154`, `root.join("user").join(crate_dir).join("target")`;
- **literal** — `build.rs:347` (`user/net`), `:358` (`user/desktop`), `:387`
  (`user/git`), `:429` (`user/stdhello`), `:456` (`stdhello_elf_path`), and a
  **third** spelling at `:936`, `root.join(format!("user/{crate_dir}/target"))`
  (the demo builder) — plus the hand-joined string in `desktop.rs` (§5.4).

They agree today. A drift in any of them silently re-introduces the stale-ELF
bug the crate-local rule exists to prevent (the `demo` comment at `:927-929`
records that exact failure: "QEMU passed, hardware showed nothing").

**The fix.**

1. **One helper**, next to `ring3_elf_path` (`:39-41`), `pub(crate)` because
   `desktop.rs` uses it:

   ```rust
   /// The crate-local target directory every standalone ring-3 crate builds
   /// into. `user/hello` is the deliberate exception: it is a root workspace
   /// member and keeps the root `target/` (see `build_user`).
   pub(crate) fn ring3_target_dir(root: &Path, crate_dir: &str) -> PathBuf {
       root.join("user").join(crate_dir).join("target")
   }
   ```

2. **Replace all seven** `build.rs` spellings with it (`:154`, `:347`, `:358`,
   `:387`, `:429`, `:456`, `:936`) and use it in `desktop.rs:1134` (§5.4). The
   argument order stays `(root, crate_dir)`; the `format!` spelling at `:936`
   disappears entirely.
3. **`build_user` (`:314-337`) keeps `root.join("target")`** — it is the one
   real exception (root workspace member, root target dir, and the comment at
   `:315-317` explains that the large code model must not be set globally).
   Say so in the helper's doc comment (above), so the exception is **named**
   rather than accidental.

**Checkable, two pins.**
`ring3_target_dir_is_spelled_once`:

- **value pin:** for every `(crate_dir, _)` in `RING3_GATE_CRATES`,
  `ring3_target_dir(&root, crate_dir) == root.join("user").join(crate_dir).join("target")`
  — computed independently of the helper, so a changed helper is red;
- **shape pin:** `let source = include_str!("build.rs");` and, for each of the
  seven crate dirs, `assert!(!source.contains(&format!("user/{crate_dir}/target")))`
  — no literal spelling survives in the file. (`include_str!` on the file the
  code lives in is stable and needs no build-script plumbing.)

**Mutation.** **M-TD**: make the helper join `"targets"` (or
`user/<crate>/target/<crate>`) ⇒ **exit 101** on the value pin, and the gate's
own build tests fail; **M-TD-2**: re-spell `:387` as
`&root.join("user/git/target")` ⇒ **exit 101** on the shape pin.

### 5.6 H2-F3-5 — `user/hello/build.rs` points at a file that does not exist

**The defect, verified in the live tree.** `user/hello/build.rs:6-8` says

```rust
// Code model: see user/hello/.cargo/config.toml — it applies
// `-C code-model=large` to rustc for THIS crate only (the global
// .cargo/config.toml must not change the kernel's codegen).
```

`user/hello/.cargo` **does not exist** (`test -e user/hello/.cargo` → MISSING),
and `user/hello/build.rs` itself never emits `code-model=large` — it only emits
`-T{manifest}/user.ld`, `-z max-page-size=0x1000` and the two rerun hints
(`:9-17`). The flag actually arrives from `RING3_RUSTFLAGS` (`build.rs:7-12`)
through `run_ring3_build`'s `.env("RUSTFLAGS", …)` (`:59`). The five siblings
that mention the code model say exactly that
(`user/shell/build.rs:5`, `user/net/build.rs:5`, `user/git/build.rs:5`,
`user/edit/build.rs:5`, `user/logger/build.rs:5` — all `// Code model is scoped
to the xtask cargo invocation`); `user/desktop/build.rs` and
`user/stdhello/build.rs` are merely **silent**, which is not wrong.

**A second stale claim, same root cause.** `.cargo/config.toml:27-30` says the
flag is "scoped to that crate via its build.rs (cargo:rustc-link-arg)" — also
untrue: `build.rs` passes it as a **link arg** nowhere, and `code-model` is a
codegen flag, not a link arg.

**The fix — comments only, no flag moves.**

1. `user/hello/build.rs:6-8` → the sibling wording plus the real source, e.g.
   *"Code model is scoped to the xtask cargo invocation
   (`-C code-model=large` in `xtask/src/build.rs`'s `RING3_RUSTFLAGS`, applied
   by `run_ring3_build`); this crate has no cargo config of its own."*
2. `.cargo/config.toml:27-30` → *"… that flag is scoped to the ring-3 cargo
   invocation in `xtask/src/build.rs`, NOT here — setting it globally changes
   the kernel's codegen (observed: 2.4 MiB -> 3.6 MiB, boot broke)."*

**Forbidden, and why it is a STOP (§8, STOP 3):**

- **do not create `user/hello/.cargo/config.toml`** — it would be a third source
  of truth that `cargo xtask check` does not need (the env var already wins) and
  that a future reader would trust;
- **do not move `-C code-model=large` into `.cargo/config.toml`'s
  `[target.x86_64-unknown-none] rustflags`** — measured: the kernel goes
  2.4 → 3.6 MiB and **boot breaks**. `user/stdpal/.cargo/config.toml:12-20` is
  the honest precedent for a per-crate config, and it exists only because
  `stdpal` has its own JSON target and its own nightly.

**Checkable.** `ring3_code_model_has_exactly_one_source`:

- `assert!(!root.join("user/hello/.cargo/config.toml").exists())` — the promise
  stays unfulfilled **on purpose**;
- the root config's `rustflags` tokens (§5.2's parser) contain **no** token
  starting with `code-model`;
- `RING3_RUSTFLAGS` contains exactly **one** `-C code-model=large` pair;
- `include_str!("../../user/hello/build.rs")` contains `RING3_RUSTFLAGS` and
  does **not** contain `.cargo/config.toml`.

**Mutation.** **M-CFG**: add `"-C", "code-model=large"` to
`.cargo/config.toml:22-45` ⇒ **exit 101** on the second bullet (and the gate
would then also build the kernel with the large model, which §9 catches by
kernel size).

### 5.7 The residual both reviews recorded — `user/hello` is clippy-checked but **never link-checked**

**Name it; do not drop it.** This is **not** a finding against H2 or H2b — the
exclusion is deliberate and pinned — but two reviews recorded it and neither the
gate nor the suite closes it:

- `user/hello` is **not** in `RING3_GATE_CRATES`; its only stage in `check()` is
  `cargo clippy -p user-hello --release --target x86_64-unknown-none -- -D
  warnings` (`build.rs:228-242`, the `"user-hello"` argument at `:234`).
- **Clippy does not link.** Measured by H2b (§ R12/R13/R14): with
  `user/hello/user.ld` renamed away, the clippy stage exits **0**, while
  `cargo build` of the same crate fails with
  `rust-lld: error: cannot find linker script …/user/hello/user.ld` (cargo
  **101**), and `check_ring3_builds` stays **green**.
- Consequence: a **link-time** regression in `user/hello` (linker script, entry
  address, relocation model, a `.bss`/`NOBITS` change) first surfaces in the
  operator's lane (`cargo xtask user`, then `smoke-user`), not on the host.

**What this slice does about it — the wording, machine-pinned.** §5.12 corrects
the doc comment (`:16-17`) and the `BUILD_EXCLUSIONS` reason (`:1061`) so
neither claims coverage it does not have, and the shape test in §5.12 keeps the
word "link" in the reason. That is the **whole** of this slice's obligation: the
gap stays visible in the code instead of being implied closed.

**The proposal for the next slice (recorded, deliberately out of scope here).**
Add a **separate** stage, `check_user_hello_link(root)`, placed **after**
`&& check_ring3_builds(root)` (`:284`) in `check()`'s `&&` chain, which calls
`build_ring3(root, "hello", "user-hello", &root.join("target"))` and requires
`Some(_)` — the helper already supports the root member and the root target dir
(`:318` is exactly that call). Why not now:

1. it **changes what `cargo xtask check` compiles** (a link stage on a root
   workspace member, into the root `target/`), and §1 fixes this slice to "no
   visible behaviour change, host coverage only";
2. it needs its own measured cost line (warm `cargo xtask check` is **14–15 s**
   per H2 §3.10; the link stage adds a `user-hello` build the clippy pass does
   not currently trigger);
3. it is a gate **addition**, so it wants its own packet, its own mutation
   (`user.ld` renamed ⇒ gate red) and its own review — not a rider on a
   thirteen-finding closure.

**Machinery to keep it honest until then:** §5.12's test asserts `"hello"` is
**not** in `RING3_GATE_CRATES` **and** that its exclusion reason contains
`not link-checked`. Whoever adds the stage must flip that test deliberately.

### 5.8 H2b-F2-1 — "the build must succeed" is implemented but unpinned

**The defect.** `run_ring3_build`'s failure arm (`:63-73`) returns the `false`
at **`:67`** on a non-zero cargo exit. Nothing in `cargo test -p xtask` ever
makes cargo fail, so **H2b's M5** — `false` → `true` at `:67`, one token — turns
a failed ring-3 build into a **reported success** and leaves the **whole suite
green (exit 0)**. With M5 the gate goes green on a library-only crate that does
not compile (H2b R16, measured). This is the strongest counter-example in
either review.

**The fix — a failing fixture, both shapes.**

1. **New fixture** next to `scratch_ring3_library` (`:1082-1103`):
   `fn scratch_ring3_failing(test_name: &str) -> (PathBuf, PathBuf)` — the same
   layout (`<tmp>/reemplazo-h2-fail-<name>-<pid>/user/scratch`, own
   `[workspace]`, own `Cargo.lock` inside the scratch dir, unconditional
   `remove_dir_all` **before** the asserts, exactly like the existing fixture),
   but `src/lib.rs` is

   ```rust
   #![no_std]

   compile_error!("the ring-3 host gate must treat this as a failure");
   ```

2. **Two tests**, one per shape — a single test would stop at its first
   `assert!` and let the other shape rot:

   ```rust
   #[test]
   fn ring3_library_build_failure_is_a_failure() {
       let (root, target_dir) = scratch_ring3_failing("library-failure");
       let built = build_ring3_gate_crate(&root, "scratch", None, &target_dir);
       std::fs::remove_dir_all(&root).expect("H2b failure scratch crate must be removable");
       assert!(!built, "a failing library build must never be reported as success");
   }

   #[test]
   fn ring3_binary_build_failure_is_a_failure() {
       let (root, target_dir) = scratch_ring3_failing("binary-failure");
       let built = build_ring3_gate_crate(&root, "scratch", Some("h2b-scratch"), &target_dir);
       std::fs::remove_dir_all(&root).expect("H2b failure scratch crate must be removable");
       assert!(!built, "a failing binary build must never be reported as success");
   }
   ```

   The failure must be the **compile**, not a missing ELF: `compile_error!` makes
   cargo exit **101** before any artifact exists, so `build_ring3`'s
   `elf.is_file()` guard (`:82`) cannot mask a propagation bug.

**Checkable.** **M5** (`:67` `false` → `true`) ⇒ **exit 101**, and **both** tests
fail (`assertion failed: !built`). The `[deny]`-style message is not needed:
the test name says it.

### 5.9 H2b-F2-2 — the pinned-list test compares **names**, never the `Some`/`None` shape

**The defect.** `ring3_gate_coverage_matches` (`:1069-1080`) projects the list
with `map(|(name, _)| *name)` (**`:1073`**), and the second call site does the
same at **`:1137`**. The `_` throws the `Option<&str>` away, so
`("shell", Some("user-shell"))` and `("shell", None)` are **indistinguishable**
to the suite. **M6** (that exact edit, one token) leaves the suite green (76 + 8
at `d62a35f`, §5.11) while
`user/shell`'s ELF requirement silently disappears — and dropping the binary
name is the cheapest-looking "fix" the next time the gate reports *"cargo
succeeded but no ELF exists"*.

**The fix — pin the shape, twice (literal + tree-derived).**

**The test:** `ring3_gate_crates_pin_every_entry_shape` (new, `xtask/src/build.rs`
`#[cfg(test)] mod`). The two set-level tests stay exactly as they are.

1. **Literal pin** inside `#[cfg(test)] mod tests`:

   ```rust
   const RING3_GATE_PINNED: &[(&str, Option<&str>)] = &[
       ("shell", Some("user-shell")),
       ("edit", Some("user-edit")),
       ("logger", Some("user-logger")),
       ("net", Some("user-net")),
       ("git", Some("user-git")),
       ("desktop", Some("user-desktop")),
       ("stdhello", Some("user-stdhello")),
       ("gpui", None),
   ];
   ```

   and `assert_eq!(RING3_GATE_CRATES, RING3_GATE_PINNED, "the ring-3 gate list's
   per-entry shape changed: …");` — full tuple, order included.

2. **Tree-derived shape pin** (no TOML parser, which is why Measurement 3
   exists): in the same test, for every entry

   - `Some(binary)` ⇒ `user/<crate>/src/main.rs` exists, **and** the first
     `name = "…"` inside the manifest's `[package]` section equals `binary`
     (all seven declare no `[[bin]]`, so the implicit target is the package
     name — re-check that if a manifest ever gains one);
   - `None` ⇒ `user/<crate>/src/lib.rs` exists, **and**
     `user/<crate>/src/main.rs` does **not** (`user/gpui` is the only such
     entry; `user/stdpal` has a `main.rs` but is excluded, so it never reaches
     this rule).

3. **Keep** the set-level assertions (`covered == discovered - excluded`,
   `fmt_excluded ⊆ covered`, the literal `{"hello","stdpal"}` pin): they catch
   a crate added or dropped, which the shape pin cannot.

**Checkable.** **M6** (`("shell", Some("user-shell"))` → `("shell", None)`) ⇒
**exit 101** at the literal pin (`left: [… ("shell", None) …]`) and, with the
literal pin deleted, still **101** at the tree rule ("`user/shell` declares a
binary target but the list calls it library-only"). **M6-2** (append
`("gpui", Some("user-gpui"))`) ⇒ **101** at the tree rule (`src/main.rs` does
not exist).

### 5.10 H2b-F3-1 — the library path accepts a crate that compiled **nothing**

**The defect.** `build_ring3_library` (`:98-104`) returns `true` on cargo's exit
code alone and prints `built library (no ELF required)` (`:102`). cargo exits
**0** when every target of a crate is **skipped** — measured (H2b R18): a
manifest whose only `[[bin]]` sits behind an unmet `required-features` builds
zero artifacts and exits 0. The `Some` path has an artifact check (`elf.is_file()`,
`:82`); the `None` path has none, so the gate reports success for a crate it
never compiled.

**The fix — an artifact floor, still "no ELF".**

```rust
fn build_ring3_library(root: &Path, crate_dir: &str, target_dir: &Path) -> bool {
    if !run_ring3_build(root, crate_dir, target_dir) {
        return false;
    }
    let release = target_dir.join("x86_64-unknown-none/release");
    let rlib = std::fs::read_dir(&release)
        .map(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                entry.path().extension().is_some_and(|ext| ext == "rlib")
            })
        })
        .unwrap_or(false);
    if !rlib {
        eprintln!(
            "xtask ring-3 crate user/{crate_dir}: cargo succeeded but no .rlib exists in {} — the crate compiled nothing",
            release.display()
        );
        return false;
    }
    println!("xtask ring-3 crate user/{crate_dir}: built library (rlib present, no ELF required)");
    true
}
```

The **contract does not change**: `None` still means "no ELF". It gains the floor
§4.5 states. Do **not** require a specific `lib<name>.rlib` file name — the
crate's lib target may be named differently, and the point is "something was
compiled". Rewrite the doc comment at `:96-97` too: *"successful compilation is
the complete artifact contract"* is the sentence this finding disproves.

**The floor is a *presence* floor, not a *freshness* floor — name the residual.**
A stale `.rlib` left by an earlier successful build satisfies it on a warm tree,
so the gate still cannot distinguish "compiled now" from "compiled once". Do
**not** fix that with an mtime check: cargo does not rewrite an up-to-date
artifact, so a warm no-op build would then be reported as a failure and
`cargo xtask check` would break on its second run. The robust form is
`--message-format=json` plus counting `compiler-artifact` messages for this
package; that changes the shared invocation and is deliberately **out of scope**
here (record it in the report's "what remains"). The scenario that motivated the
floor — a manifest whose only target sits behind an unmet `required-features` —
is caught regardless, because the test drives a **fresh** scratch `target_dir`.

**Checkable.** `ring3_library_entry_rejects_a_build_that_produced_nothing` — a
third scratch fixture whose manifest is

```toml
[package]
name = "h2b-skipped"
version = "0.0.0"
edition = "2024"

[features]
extra = []

[[bin]]
name = "h2b-skipped"
path = "src/main.rs"
required-features = ["extra"]

[workspace]
```

(`src/main.rs` = `fn main() {}`; the feature is declared but **never enabled**)
⇒ `assert!(!build_ring3_gate_crate(&root, "scratch", None, &target_dir), "a
build that produced no artifact is not a success")`. Keep the existing positive
control (`ring3_library_entry_compiles_without_demanding_an_elf`, `:1191-1212`,
already asserts `rlib_exists`).

**Mutation.** **M-RLIB**: delete the `rlib` floor (keep the success line) ⇒
**exit 101** on the new test (`built == true`, `assert!(!built)` fails).

### 5.11 H2b-F3-2 — the commit message's test count was wrong (77 → **76**)

**The defect.** `d62a35f`'s message claims *"cargo test -p xtask: exit 0; 77 bin
+ 8 integration tests passed"*. Measured by the reviewer (H2b R1/R2): **76** bin
+ 8 integration at `d62a35f`, **73** + 8 at its parent — so H2b added three bin
tests, not four. Exit code and the integration count were right; the number was
off by one.

**The fix — measure, then write.** No test can pin a commit message, so the
closure is procedural and the reviewer re-measures it:

1. Run the suite **once**, capture the two `test result:` lines, and copy the
   **exact** numbers into the commit message, one line per binary:
   ```
   $ cargo test -p xtask 2>&1 | grep 'test result'
   test result: ok. <N> passed; 0 failed; …   # bin (xtask)
   test result: ok. 8 passed; 0 failed; …     # tests/elf_hostile.rs
   ```
   **Baseline measured at `c7ae7c4`: `114` bin + `8` integration, exit 0** —
   and **re-measured by the finishing pass at `fce6951`: `116` bin + `8`
   integration, exit 0** (two unrelated slices added bin tests in between; the
   integration count did not move). Expect **more** than 116 after this slice
   (the new tests in §5.1–§5.14); the message records **your** number, never
   this one.
2. **Do not amend `d62a35f`.** Its message is history; the correction is
   recorded here and in this slice's message.
3. The reviewer's own row in §6.1 is the check: if the message's number differs
   from `grep 'test result'`, the finding is re-opened.

**Why not a "count pin":** the number changes with every added test, so a
literal assertion on it would be a maintenance trap and a second source of truth
— exactly the class of defect this packet removes.

### 5.12 H2b-F3-3 — the doc comment and the exclusion reason repeat an inaccurate claim

**The defect.** Two places say `user/hello` is covered by the clippy pass
*as if that covered the link*:

- `xtask/src/build.rs:16-17` (written by H2b):
  *"`user/hello` is already covered by the root workspace's cross-clippy pass"*;
- `xtask/src/build.rs:1061` (the `BUILD_EXCLUSIONS` reason):
  *"root workspace member; already covered by the user-hello cross-clippy pass"*.

Clippy does not link (§5.7, measured: R12 exit 0 with `user.ld` missing, R13
build 101). The exclusion itself is correct and stays.

**The fix — one approved wording, twice.**

- `:16-19` (doc comment) →
  ```
  /// is a library-only crate and requires no ELF. `user/hello` is checked by the
  /// root workspace's cross-clippy pass, which does NOT link: its link stage
  /// belongs to `cargo xtask user`, not to this gate. `user/stdpal` has its
  ```
- `:1058-1067` (`BUILD_EXCLUSIONS`, the `hello` reason) →
  ```
  "root workspace member; clippy-checked, not link-checked — its link stage is covered by `cargo xtask user`, not by the host gate",
  ```

Leave `RING3_FMT_EXCLUSIONS`' reason (`:34-37`) alone: that one is accurate.

**Checkable.** `hello_exclusion_reason_states_the_link_gap`:

- the `BUILD_EXCLUSIONS` reason for `"hello"` contains `not link-checked` and
  does **not** contain `already covered`;
- `include_str!("build.rs")` does **not** contain
  `already covered by the root workspace's cross-clippy pass`;
- `RING3_GATE_CRATES` contains no `"hello"` entry (§5.7's machinery).

**Mutation.** **M-DOC**: restore either old sentence ⇒ **exit 101** on the
corresponding assertion.

### 5.13 H2b-F3-4 — the gate's red path is unpinned

**The defect.** `check_ring3_builds` (`:152-161`) is the only thing that turns a
per-crate failure into `false` (`:155-158`), and **no test calls it**. **M10**
(`let _ = build_ring3_gate_crate(…);`) leaves the whole suite green while the
gate can no longer fail on **any** ring-3 build error — for `Some` and `None`
alike.

**The fix — make the stage drivable against a scratch tree** (same shape as
§5.1's `check_ring3_format_in`):

```rust
fn check_ring3_builds_in(root: &Path, crates: &[(&str, Option<&str>)]) -> bool {
    for &(crate_dir, binary) in crates {
        let target_dir = ring3_target_dir(root, crate_dir);
        if !build_ring3_gate_crate(root, crate_dir, binary, &target_dir) {
            eprintln!("xtask check: ring-3 crate user/{crate_dir}: build failed");
            return false;
        }
    }
    true
}
fn check_ring3_builds(root: &Path) -> bool {
    check_ring3_builds_in(root, RING3_GATE_CRATES)
}
```

**Checkable.** `ring3_gate_builds_fail_when_any_member_fails` — a scratch root
with **two** crates: a good library (`scratch_ring3_library`'s body, package
`h2b-good`) and the failing one (§5.8's `compile_error!` body). The list under
test is `&[("good", None), ("broken", None)]`:

```rust
assert!(!check_ring3_builds_in(&root, &[("good", None), ("broken", None)]),
    "one failing member must make the whole ring-3 build stage fail");
assert!(check_ring3_builds_in(&root, &[("good", None)]),
    "the good member alone must pass (the red path must not be unconditional)");
```

The second assertion is the **anti-vacuity control**: a stage that always
returns `false` would otherwise pass the first one.

**Mutation.** **M10** ⇒ **exit 101** on the first assertion; **M10-2**
(`check_ring3_builds_in` returns `true` unconditionally) ⇒ **101** on both.

### 5.14 H2b-F3-5 — the `RUSTFLAGS` env is not pinned to the cargo invocation

**The defect.** `ring3_rustflags_merge_the_root_target_config` (`:1283-1333`)
compares the **constant** with the root config; nothing asserts that the
constant is **used**. **M8** (delete `.env("RUSTFLAGS", RING3_RUSTFLAGS)` at
`:59`) keeps the suite green (76 + 8 at `d62a35f`, §5.11). The real gate does catch it — at **link** time,
`relocation R_X86_64_32S out of range` (H2b R19, cargo 101) — but only after a
full ring-3 build, and only for crates that need the large model.

**The fix — make the invocation inspectable, without running it.**

1. Extract the command construction from `run_ring3_build` (`:55-62`) into

   ```rust
   fn ring3_command(root: &Path, crate_dir: &str, target_dir: &Path) -> Result<Command, String>
   ```

   which builds the `Command` exactly as today (manifest path, `["build",
   "--manifest-path"]`, `["--release", "--target", "x86_64-unknown-none"]`,
   `.env("RUSTFLAGS", RING3_RUSTFLAGS)`, `.env("CARGO_TARGET_DIR", target_dir)`,
   `.current_dir(root)`) and returns it. The **missing-manifest check** moves
   inside it as the `Err` (`:48-54`), so the caller has one failure path.
   `run_ring3_build` becomes: `match ring3_command(...) { Err(message) => {
   eprintln!("{message}"); false } Ok(mut command) => match command.status() {
   … the three existing arms unchanged, using the last line of the `Err`
   message as the diagnostic } }` — `?` is **not** usable in a `bool` function.
2. **The test** `ring3_invocation_carries_the_flags_and_the_target_dir`:
   - `cmd.get_envs()` contains exactly one `RUSTFLAGS` entry, value
     `RING3_RUSTFLAGS` (compare with `Some(OsStr::new(RING3_RUSTFLAGS))`);
   - exactly one `CARGO_TARGET_DIR`, equal to `ring3_target_dir(&root, "net")`;
   - `cmd.get_args()` equals the six expected args in order, with the manifest
     `root/user/net/Cargo.toml`;
   - `cmd.get_current_dir() == Some(root)`.

**Checkable.** **M8** ⇒ **exit 101**, failing this test alone (no link needed).
**M8-2** (change the value to `RING3_RUSTFLAGS` **minus** `-C code-model=large`)
⇒ **101** as well, and it also trips §5.2's multiset comparison.

---

## 6. Gates and mutation proofs

### 6.1 The host gates (you run these; exit codes are the contract)

Run in this order — the gate **before** the suite, because §5.4's warm-tree pin
needs `user/desktop/target` to exist:

| # | Command | Expected at `fce6951` | Expected after the slice |
|---|---|---|---|
| 1 | `cargo xtask check` | **0** | **0** |
| 2 | `cargo test -p xtask` | **0** — **116** bin + 8 integration (at `fce6951`; it was 114 + 8 at `c7ae7c4`) | **0**, bin count **at least 131** (116 + the 15 tests §5.1–§5.14 name, one each); a lower number means a named test was silently dropped — say which |
| 3 | `cargo clippy -p xtask --all-targets -- -D warnings` | **0** | **0** |
| 4 | `cargo fmt --all -- --check` | **0** | **0** |
| 5 | `cargo fmt --check` in each `user/<crate>` | 0 ×7 (`gpui` included); `user/git` **1** | unchanged — the drift is **pinned** |
| 6 | `git diff --check` | **0** | **0** |
| 7 | `git diff --stat` | — | touches **only** §10's files |

`cargo xtask check` is **not** a Docker lane, but the repository's dispatch rule
still requires the Docker daemon to be running before you report done (AGENTS.md
"Hard gates on every dispatch"). If the daemon is down, say so; do not report a
green gate you could not run.

**The golden, re-derived (§5.1 step 3):**

```
$ cd user/git && cargo fmt --check -- --color never > /tmp/g.out 2>/tmp/g.err
$ echo $?                       # 1
$ wc -c /tmp/g.out /tmp/g.err   # 1673 … 0
$ grep -c '^Diff in ' /tmp/g.out # 3
```

Normalise into the §5.1 record format and confirm **3 records / 19 lines /
861 B / SHA-256 `c21f6274…ed06c3`**. Commit the golden **and** the hash in the
message. If the hash moved and no `user/**` change explains it, **STOP 4**.

### 6.2 The mutation table (every one must turn a **named** test red)

Apply each mutation in a **throwaway worktree or on a scratch copy**, one at a
time, with a rebuilt binary; each row's expected result is `cargo test -p xtask`
**exit 101** and the named test failing. A mutation that leaves the suite green
means its pin is missing.

| ID | Mutation | Site | Test that must fail |
|---|---|---|---|
| **M5** | `false` → `true` in the cargo-failure arm | `build.rs:67` | `ring3_library_build_failure_is_a_failure` **and** `…_binary_build_failure_is_a_failure` |
| **M6** | `("shell", Some("user-shell"))` → `("shell", None)` | `build.rs:21` | `ring3_gate_crates_pin_every_entry_shape` (literal + tree rule, §5.9) |
| **M6-2** | append `("gpui", Some("user-gpui"))` | `build.rs:29` | the same test (§5.9) |
| **M8** | delete `.env("RUSTFLAGS", …)` | `build.rs:59` | `ring3_invocation_carries_the_flags_and_the_target_dir` |
| **M8-2** | drop `-C code-model=large` from `RING3_RUSTFLAGS` | `build.rs:11` | the same test **and** `ring3_rustflags_multiset_matches_the_root_config_exactly` |
| **M10** | `let _ = build_ring3_gate_crate(…)` | `build.rs:155` | `ring3_gate_builds_fail_when_any_member_fails` |
| **M10-2** | `check_ring3_builds_in` returns `true` | `build.rs:152` | the same test's control assertion |
| **M-CFG** | add `"-C","code-model=large"` to the root rustflags | `.cargo/config.toml:27` | `ring3_code_model_has_exactly_one_source` |
| **M-CFG-COUNT** | count `--cfg` over the whole file (no comment strip) | `build.rs:1304` | `ring3_rustflags_cfg_count_ignores_comments` |
| **M-FLAGS** | add `"-L","/tmp/x"` to the root rustflags | `.cargo/config.toml:43` | `ring3_rustflags_multiset_matches_the_root_config_exactly` (unknown flag ⇒ `Err`) |
| **M-FLAGS-2** | `"-C"`, `"target-cpu=x86-64"` → `"-Ctarget-cpu=native"` (joined spelling, forbidden value) | `.cargo/config.toml:23-24` | the same test (the joined form must be modelled, and `native` must not equal `x86-64`) |
| **M-FLAGS-3** | duplicate a config flag (`"-C","relocation-model=static"` twice) | `.cargo/config.toml:25-26` | the same test (multiset, not set) |
| **M-FMT** | restore the `continue` for excluded crates | `build.rs:125` | `ring3_format_pins_the_git_drift_instead_of_skipping_it` |
| **M-FMT-2** | append a fourth unformatted `fn` to `user/git/src/main.rs` (scratch copy only) | `user/git/src/main.rs` | the same test (4 hunks vs 3) |
| **M-FMT-3** | fix **all three** hunks (scratch copy only) | `user/git/src/main.rs` | the same test (0 hunks vs 3) |
| **M-FMT-3b** | fix **one** of the three hunks (scratch copy only) | `user/git/src/main.rs` | the same test (2 hunks vs 3) |
| **M-FMT-4** | drop the `git` exclusion **without** a golden | `build.rs:34` | `ring3_fmt_exclusions_have_exactly_one_golden` |
| **M-NORM** | make `normalise_rustfmt_output` return the golden verbatim | `build.rs` (new fn) | `rustfmt_normaliser_strips_colour_relativises_paths_and_drops_context` |
| **M-RLIB** | delete the `.rlib` floor | `build.rs:98-104` | `ring3_library_entry_rejects_a_build_that_produced_nothing` |
| **M-TD** | helper joins `"targets"` | `build.rs:154` | `ring3_target_dir_is_spelled_once` (value) |
| **M-TD-2** | re-spell `:387` as a literal | `build.rs:387` | the same test (shape) |
| **M-DESK** | restore the hard-coded desktop path | `desktop.rs:1134` | `built_images_satisfy_the_runtime_parsers_when_present` (warm tree) |
| **M-DOC** | restore "already covered by … cross-clippy pass" | `build.rs:16` or `:1061` | `hello_exclusion_reason_states_the_link_gap` |

**M1–M4** (H2b's own proofs: a `None` entry demanding an ELF, a `Some` entry
compiled only, a removed list entry, a forced-true coverage comparison) must
still be **101** — they are the regression net for the pins you are not
changing.

**M7** (`target-cpu=x86-64` → `native`) must still be **101** — the ISA guard is
load-bearing (SSSE3 ceiling, T7400).

**Out-of-repo discipline.** M-FMT-2/M-FMT-3 edit `user/git` **only** inside a
throwaway copy; the live `user/git` is never touched (§10). Every mutation is
reverted before the next; `git status --short` must be clean of them at commit
time.

### 6.3 The operator's lanes — not run by you, and not touched by this slice

`cargo xtask smoke`, `smoke-install`, `smoke-ssh`, `smoke-user`, `desktoptest`,
`wmtest`, `stdhello-test`, `iso`, `demo`, `run` are **not** run by the
implementer for this slice, and **no lane function changes**. The evidence that
they are untouched is §9's byte-identity protocol plus `git diff --stat`. If you
believe a lane must run, **STOP 2**.

---

## 7. The reviewer's attack list

Kimi runs these **read-only**, in a scratch worktree, and reports
`file:line`-anchored findings in severity order:

1. **Re-derive every §2.1 row** at the slice's own commit, not at `fce6951`
   (the finishing pass's HEAD).
2. **Re-run every §6.2 mutation** in a throwaway worktree; confirm **101** and
   the named test. A green mutation is an **F2** (`unpinned fail-closed
   property`).
3. **Try to keep the suite green while breaking a fail-closed property**: the
   `false`→`true` arm, the `Some`→`None` downgrade, a dropped `.env`, an
   ignored per-crate result. Any survivor is an F2.
4. **Try to make the golden vacuous**: an empty golden, a normaliser that
   returns a constant, a golden compared against itself. The golden must be
   compared against **live rustfmt stdout**.
5. **Try to make the §5.2 multiset pass with a dropped flag**: add `-L`,
   `--check-cfg=…`, `-Ctarget-cpu=x86-64` (joined), **and** a duplicated flag.
   All four must be red or explicitly modelled.
6. **Check the two comment-only files for a flag move** (`.cargo/config.toml`,
   `user/hello/build.rs`): `git diff` must be comments only; the rustflags
   token list must be **byte-identical**.
7. **Check `user/hello` was not added to the list** and that the reason now says
   `not link-checked`.
8. **Check the new tests are not order-dependent or parallel-unsafe**: every
   scratch dir carries the test name **and** the pid, and `remove_dir_all` runs
   **before** the asserts (the existing fixture's discipline, `:1082-1103`).
9. **Check `clippy -p xtask --all-targets -- -D warnings` is 0** — new test code
   is `-D warnings`-clean, no `#[allow]` added.
10. **Check the test module is still last** in `build.rs` (no
    `clippy::items_after_test_module`), and that `include_str!` paths resolve
    from `xtask/src/`.

---

## 8. STOP-and-report — do not improvise around these

1. **STOP 1 — a file in §10 is dirty with someone else's work.** `git status
   --short` shows `xtask/src/build.rs`, `xtask/src/desktop.rs`,
   `user/hello/build.rs` or `.cargo/config.toml` modified and it is not yours ⇒
   wait (D-28 §4). Do not "work around" it in another file.
2. **STOP 2 — a prescribed fix would change what a lane builds, stages or
   asserts.** Every lane path must stay byte-identical (§9). If a fix seems to
   require touching `smoke*`, `iso`, `demo`, an ISO config or a kernel file,
   you have misread the packet: stop and report.
3. **STOP 3 — you are about to move the code model.** Creating
   `user/hello/.cargo/config.toml`, or putting `-C code-model=large` into
   `.cargo/config.toml`'s `[target.x86_64-unknown-none] rustflags`, is
   **forbidden** (§5.6): the kernel goes 2.4 → 3.6 MiB and boot breaks.
   Comments only.
4. **STOP 4 — the golden's re-derived hash is not `c21f6274…ed06c3`.** Either
   `user/git`'s drift changed (someone edited the crate: then the golden is
   re-derived **deliberately**, and the message says which hunks moved and why)
   or the normaliser is wrong (then fix the normaliser, never the golden).
   Never "update the golden until the test passes" without naming the cause.
5. **STOP 5 — an anchor does not resolve.** §2.1's row does not match the code
   at your HEAD ⇒ re-derive it from the code and record the corrected anchor in
   the commit message. Do **not** invent a line number, and do **not** delete
   the row.
6. **STOP 6 — a host gate fails for a reason outside §10's files.** For example
   `cargo fmt --all --check` fails on a kernel file another slice has in flight,
   or `cargo test -p xtask` fails in `stdhello_test`/`ual6_pins`. That is not
   yours to fix: report the failing command, the test name and the dirty file.

---

## 9. The falsifier — the ring-3 ELFs must be byte-identical

The slice **must not change what any lane builds**. Prove it on **one absolute
path** (rustc embeds a hash of the crate's absolute source path in the symbol
disambiguator — measured: the same crate at two paths differs in `.strtab`
only, H2 §3.1):

```
$ P=/absolute/checkout/path        # same before and after, never relative
$ for c in shell edit logger net git desktop stdhello; do
    CARGO_TARGET_DIR=$P/user/$c/target \
    RUSTFLAGS='-C target-cpu=x86-64 -C relocation-model=static --cfg curve25519_dalek_backend="serial" -C code-model=large' \
      cargo build --manifest-path $P/user/$c/Cargo.toml --release --target x86_64-unknown-none
    sha256sum $P/user/$c/target/x86_64-unknown-none/release/user-$c
  done
```

Record the seven hashes **before** the change (at the slice's parent) and
**after**; all seven must be **identical** (`cmp` exit 0 each). (`sha256sum` is
Linux; on the macOS host use `shasum -a 256` — the same bytes either way.) Also
record:

- **`user/gpui`**: `cargo build --manifest-path user/gpui/Cargo.toml --release
  --target x86_64-unknown-none` produces an **rlib**; compare its hash too (the
  `None` path must not change the flags).
- **the kernel**: `cargo xtask build` → the ELF's **size** and SHA-256 are
  unchanged. This is the code-model falsifier: any leakage of
  `code-model=large` into the root config shows up as a size jump here.
- **`.cargo/config.toml`**: the **rustflags token list** (not the file bytes) is
  unchanged — comments changed, flags did not.
- **`user/git/src/main.rs`**: byte-identical (the drift is **pinned**, not
  fixed).

A single differing byte, other than the symbol-table path hash when the
checkout path changed, is a **STOP 2**.

---

## 10. Files you may touch, and no others

| File | Change |
|---|---|
| `xtask/src/build.rs` | §5.1–§5.3, §5.5, §5.8–§5.14: the golden comparison, the flag tokenizer, the target-dir helper, the new pins |
| `xtask/src/user_git_fmt.golden` | **new**, 861 B, the §5.1 golden (a reviewable artifact, not a `const`) |
| `xtask/src/desktop.rs` | §5.4: the helper calls + the honest skip in one test |
| `user/hello/build.rs` | §5.6: **comments only** (`:6-8`) |
| `.cargo/config.toml` | §5.6: **comments only** (`:27-30`) |

**Not touched, deliberately:** `user/git/**` (its drift is pinned, never
"fixed" here), `user/*/Cargo.toml`, `kernel/**`, `userlib/**`, `mmpolicy/**`,
`xtask/src/stdhello_test.rs`, `xtask/src/main.rs`, `docs/**` (the operator owns
the durable records), `tools/**`.

If a fix seems to need a sixth file, **STOP 2**.

---

## 11. The commit contract, and the report

**One commit**, conventional, `build(xtask):` or `fix(xtask):` — the subject
names the closure, not the mechanism, e.g.

```
fix(xtask): pin the ring-3 host gate's fail-closed properties (H2/H2b's 13 findings)
```

The body **records what was actually verified**, and nothing else:

1. **Per finding, one line**: `H2-F2-1`, `H2-F3-1…5`, `H2b-F2-1/2`,
   `H2b-F3-1…5`, plus the `user/hello` link-stage residual — closed, with the
   **test name** that pins it.
2. **The anchor re-derivation** (§2): the HEAD you started on, every corrected
   anchor, and the movement if it still applies. (For reference: the finishing
   pass measured **`+3` in `xtask/src/main.rs`** — `2f30b6f` — and **no**
   movement at all in `xtask/src/build.rs` or `xtask/src/desktop.rs`.)
3. **The measurements**: the golden's 3 records / 19 lines / 861 B / SHA-256;
   `cargo test -p xtask`'s **exact** bin + integration counts (measured, not
   copied — §5.11); the seven ELF hashes and the kernel's size/SHA-256 (§9).
4. **Every gate's exit code** from §6.1, and the mutation table's outcome (each
   mutation → 101, named test).
5. **Authorship and review state**: *authored by GLM-5.3-Flash
   (`nvidia/z-ai/glm-5.3-flash`); cross-review **PENDING** — Kimi K3.1 Pro
   (`nvidia/moonshotai/kimi-k3.1-pro`)*. A slice is **not** "verified" until
   that verdict lands (D-13); the message must not imply otherwise, and the
   reviewer's follow-up commit records the verdict.
6. **The packet's provenance**: the first pass was authored on
   `opencode/deepseek-v4.1-flash-free` after `nvidia/minimaxai/minimax-m3.1-flash`
   failed this task **three times with HTTP 429 "Too Many Requests"** (D-36);
   that free route then died with **"Free usage limit reached"** — the
   operator's **D-39** records the exhaustion — and the **finishing pass** was
   authored by **`nvidia/minimaxai/minimax-m3.1-flash`** (the packet's original
   intended author, D-30's documentation owner). **No paid route was used.**
   The packet carries **no code**: the code author is GLM-5.3-Flash and the
   reviewer of record is Kimi K3.1 Pro.

**Do not** put the packet's file in the commit — it is untracked and stays that
way until the operator decides its fate. Under the operator's documentation
policy of 2026-12-04 a brief is a **transient working packet**: when this slice
lands and its review is recorded, the brief is **deleted in the next commit**,
with its evidence living in `git log`. That policy also budgets a brief at
**≤ 400 lines**; this one is over it, which is itself a finding to resolve at
landing (trim to the open items or delete).

**The report to the operator** carries, in this order:

1. a table of **finding → fix → pinning test → mutation → exit code**;
2. the **gate table** (§6.1) with the measured numbers;
3. the **anchor corrections** §2 found;
4. anything **not** completed and why;
5. the **"what remains"** table this repository requires after every
   milestone — here: the `user/hello` link stage (§5.7), the artifact
   *freshness* floor for the library path (§5.10), the real-hardware
   validation of nothing-in-this-slice, and the open review verdict.
