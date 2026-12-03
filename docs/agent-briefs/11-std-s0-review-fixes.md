# Stage A2 — `std` port S0: review fixes

**Status:** pending. Not started.

**Origin:** the cross-model review of `c794430` by **MiniMax-M3.1-Flash**.
Verdict: **PASS-WITH-FIXES**. The substrate is real, reproducible, idempotent
and fail-closed, and the 11 → 4 diagnostic result is genuine and correctly
attributed. One **F2** must be fixed before the slice may be described as a
"documented substrate", plus five F3 hardening findings.

## What the reviewer independently reproduced

- `BEFORE` (pristine src, no field) = 11 errors; `PATCH_ONLY` = 8;
  `SL_ONLY` = 7; `AFTER` (patched + `singlethread`) = **4**. The patch removes
  the three `sys/alloc` diagnostics; the field removes the four `no_threads`
  ones.
- The installed toolchain is never modified (the preparer copies `library/` out
  and patches the copy).
- `RUST_SRC_PATH` is ignored; `__CARGO_TESTS_ONLY_SRC_ROOT` is honoured and
  fails closed on a wrong value (exit 101).
- Running the preparer twice yields a byte-identical tree
  (`8607694a785a02f4c7ddd1d1c50d0d946c49267747fa170ad38f69d4f917b315`).
- The measured effect of `singlethread` on this toolchain is **only** the
  `target_has_threads` cfg: the `target_has_atomic*` cfg sets are identical and
  the normalised disassembly of an atomic probe is identical (the `lock`
  prefixes survive). Upstream's doc comment says atomics *may* be lowered;
  they are not, here.
- The TLS diagnostic survives `singlethread` because
  `library/std/src/sys/thread_local/mod.rs:36-58` never consults it — which is
  exactly why the 4th remaining error is the TLS one.

## F2-1 — the committed docs contradict the committed target JSON (must fix)

`user/stdpal/targets/x86_64-reemplazo-user.json:19` sets
`"singlethread": true`, but:

- `user/stdpal/README.md:136-137` says *"The target deliberately does **not**
  set `singlethread`: hiding the thread requirements would be dishonest for the
  intended std/GPUI userland."*
- `user/stdpal/README.md:309` says *"Do not hide this with `singlethread`."*
- `docs/std-port-plan.md:76-77` repeats the rule; §5.4 (`:302-318`) still says
  the field name is *"not verified in this repository"*; R6 (`:743-760`) still
  says the name is *"assumed, not verified"* with the mitigation *"do not put it
  in any committed file"*; R5 (`:739-741`) requires the probe to be *"explicitly
  labelled as temporary in the fork's README"* and any permanent decision to be
  *"gated on the UAL-8 roadmap row"*.

The slice touched only `PATCHING.md`, `STD-BUILD-LOG.md`, the patch, the two
scripts and one line of the target JSON. **README.md and the plan were never
updated**, so a reader of the README and the target JSON gets two contradictory
statements from committed files. The disclosure exists only in
`user/stdpal/PATCHING.md:101-104`.

**Mandated fix:**

1. `user/stdpal/README.md`: replace lines 136-137 with the temporary S1
   exception plus a pointer to `PATCHING.md` and the S2 removal condition, and
   add a `singlethread = true (temporary, S1-only; removed in S2)` row to the
   field table at 120-134. Fix line 309 the same way.
2. `docs/std-port-plan.md` §5.4: retitle it from *"deliberately left open"* to
   the recorded result — the field is `singlethread`, verified at rustc
   `6905905bb`; the literal `max-threads` hypothesis is false; the measured
   effect is the `target_has_threads` cfg only.
3. `docs/std-port-plan.md` R6: mark it **resolved** by
   `user/stdpal/probe-max-threads.sh`. R5: record the UAL-8 gate so the
   permanent-decision gate exists as R5 demands — add a line to the UAL-8 row
   of `docs/roadmap.md` owning *"remove `singlethread` from the target JSON in
   S2"*.
4. Record in the plan that a **supported alternative exists**: a custom
   toolchain whose sysroot contains the patched `rust-src` makes Cargo's
   default path pick it up with no env var and no test hook
   (`rustup toolchain link patched-review <sysroot>` → the identical 4
   diagnostics, verified end-to-end by the reviewer). The env var is a
   **temporary** S0/S1 mechanism; S1 should migrate to the custom sysroot.

## F3-1 — the preparer destroys the tree before validating (fail-closed, but ugly)

`user/stdpal/prepare-sysroot.sh:35-37` does `rm -rf "$WORK"` and `cp -R`
**before** the repo-root validation at `:41` and the patch check at `:52`.
Reproduced outside a git checkout: exit 128, the pre-seeded `MARKER.txt` was
deleted, and the tree was left **unpatched**.

**Fix:** move `REPO_ROOT=$(git -C "$SCRIPT_DIR" rev-parse --show-toplevel)` and
the `case "$WORK" in "$REPO_ROOT"/*)` guard **above** the `rm -rf`, and on any
post-copy failure `rm -rf "$WORK"` before exiting.

## F3-2 — upstream's `singlethread` semantics are broader than the slice says

Upstream (`compiler/rustc_target/src/spec/mod.rs:2139-2142`) says the field
*"affects both optimizations (e.g., atomics can be lowered to regular
operations) and is also exposed as cfg(target_has_threads)"*. `PATCHING.md:96-104`
mentions only the cfg effect.

**Fix:** add one sentence to `PATCHING.md`'s probe section recording upstream's
caveat **and** the S0 measurement (no codegen effect here, `lock` prefixes
preserved, `target_has_atomic*` cfg sets identical). Optionally extend
`probe-max-threads.sh` to assert the `target_has_atomic*` cfg set is unchanged
between the baseline and the `singlethread` target — it is currently unchecked.

## F3-3 — the preparer pins rustc but not cargo

The whole source-selection contract is a **cargo** implementation detail
(`src/compiler/standard_lib.rs::detect_sysroot_src_path` at cargo commit
`f93c676e3e7ab1aee08dc95d869700f6b99a1a20`), but `prepare-sysroot.sh:12`
checks only `rustc "+$TOOLCHAIN" -Vv`.

**Fix:** add a sibling assertion
`cargo "+$TOOLCHAIN" -Vv | grep -F "commit-hash: f93c676e3e7ab1aee08dc95d869700f6b99a1a20"`
so a changed cargo cannot silently change the source-selection semantics.

## F3-4 — the scratch tree is reachable through an intermediate symlink (bounded)

The `case` guard checks the literal path only; with `target` → a symlink to an
external directory, `rm -rf "$WORK"` deletes `<external>/stdpal/rust-src`
(intermediate symlinks are traversed; a final-component symlink is only
unlinked). The blast radius is still the script's own logical subtree and the
installed toolchain is never touched.

**Fix (optional):** resolve `$WORK` (`cd -P`) and assert the resolved path is
under the resolved `target/` directory before `rm -rf`.

## F3-5 — probe robustness nit

`probe-max-threads.sh:23-26` inserts the candidate fields by anchoring on
`"max-atomic-width"`. If that key were renamed, the `max-threads` variant would
silently become identical to the baseline, rustc would **accept** it, and the
script would exit 1 with the misleading message "unexpectedly accepted
max-threads". The `singlethread` variant is likewise validated as a *reordered*
JSON rather than as the tracked file itself.

**Fix:** anchor on a key that cannot be renamed without breaking the target, or
fail closed when the mutated variant is byte-identical to the baseline.

## Files you may touch, and no others

- `user/stdpal/README.md`
- `user/stdpal/PATCHING.md`
- `user/stdpal/prepare-sysroot.sh`
- `user/stdpal/probe-max-threads.sh`
- `docs/std-port-plan.md`
- `docs/roadmap.md` (the UAL-8 row only — the `singlethread` removal gate)

Do **not** touch `user/stdpal/targets/x86_64-reemplazo-user.json` (the field
stays: it is what clears the four `no_threads` diagnostics), the patch, or
`STD-BUILD-LOG.md`.

## Verification to run and report (with exit codes)

1. `sh -n` and `dash -n` on both scripts → 0.
2. `sh user/stdpal/prepare-sysroot.sh` → 0 and it prints the `library` path;
   run it twice and show the aggregate tree hash is unchanged.
3. `sh user/stdpal/probe-max-threads.sh` → 0 with the recorded three-line
   result.
4. The F3-1 reproduction: run the preparer in a **non-git** scratch directory
   and show the tree is **not** left behind (the marker survives / the path is
   removed on failure).
5. The F3-3 assertion: show the cargo commit check passes.
6. The std build with the patched src and the `singlethread` target still
   reports exactly **4** diagnostics and no new one (the build is expected to
   exit non-zero: it is a diagnostic count, not a success).
7. `cargo xtask check` → 0.
8. `git diff --check` → 0; `git status --porcelain` lists only the files above.

**Do not run any Docker/QEMU lane.** Do not commit or push.

## After this stage

The operator commits and pushes, and records the verdict in `docs/roadmap.md`.
This stage is documentation plus two shell scripts: the author may be any
model, but the **review** must come from a model that did not author it.

---

# 6. The cross-review verdict, and what it left open

**Reviewer:** GLM-5.3-Flash (Kimi was the first choice and **failed twice**
with provider overload — HTTP 429 "Too Many Requests", then "Service
temporarily overloaded"; the project's rule is that a failed Kimi attempt is
**retried, never silently replaced by an unreviewed change**, so it was
explicitly reassigned; the slice's author was MiniMax-M3.1-Flash, so the
cross-model rule holds). **Verdict: PASS-WITH-FIXES — no F1, no F2.**

**Status of the six original findings:** F2-1 **closed**, F3-1 **closed**,
F3-2 **closed**, F3-3 **closed**, F3-5 **closed**, F3-4 **partially closed**
(see N1 below).

**What the reviewer independently reproduced:** the preparer is idempotent
(identical aggregate content hash over two consecutive runs); the `std` build
still reports **exactly 4** diagnostics and no new one (exit 101, the four
named); the cargo pin is enforced **before any copy** (a zeroed commit exits
1 with no tree created); the opening-brace anchor **fails closed** on a
BOM'd JSON (and on leading whitespace); the repo-root guard precedes the
`rm -rf` (a pre-seeded marker survives a refusal); a corrupted patch hunk
leaves **no leftover tree**; and legitimate invocations (a path with a space, a
relative invocation from another cwd, an invocation through a symlinked repo
path) are **not** refused.

**The `singlethread` codegen claim is true as written.** The reviewer compiled
the same `#![no_std]` atomic probe (`fetch_add` / `compare_exchange` / `fence`,
all SeqCst) against the probe-generated **baseline** and **`singlethread`**
target JSONs (core built per variant with `build-std`, so the compile is real)
and disassembled with the toolchain's `llvm-objdump`: **10 instructions,
byte-identical** between the two targets, with **3 `lock` prefixes in both**
(`lock xaddq`, `lock cmpxchgq`, `lock orl`). The `target_has_atomic*` cfg sets
are identical. The one thing the reviewer could **not** verify locally is the
plan's *upstream compiler* citations — the installed `rust-src` component
ships `library/` only, not compiler sources; they are consistent with the
observed behaviour, and every operative claim was verified directly.

## 6.1 The four F3 that remain

- **N1 (F3-4 is only partially closed)** — `user/stdpal/probe-max-threads.sh:18`
  does `rm -rf "$WORK"` with **no physical-parent guard anywhere in the
  script**. The reviewer reproduced it: a scratch repo with
  `stdpal/target` → a symlink to an external directory, a canary pre-seeded
  in the external tree, and the probe **exit 0** with the canary **gone** and
  the probe tree built inside the external directory. The preparer got the
  guard; the probe did not. The roadmap's unqualified claim ("the physical
  destination is asserted inside the physical repository, closing the
  intermediate-symlink hole") must be qualified until this is fixed.
  **Fix:** apply the preparer's physical-parent guard to the probe (resolve
  the physical path with `cd -P` and assert it is inside the physical
  repository **before** the `rm -rf`).
- **N2 (a side effect of the F3-4 fix)** — `user/stdpal/prepare-sysroot.sh:66`
  runs `mkdir -p "$SCRIPT_DIR/target/stdpal"` **before** the physical check at
  `:67-74`. With a fresh, empty external directory behind a `target` symlink
  the script correctly **exits 1**, but the external directory gained an
  empty `stdpal/`. Nothing is deleted — the dangerous half is closed — but
  "the external directory is untouched" is **not literally true**.
  **Fix:** move the `mkdir -p` **below** the physical check.
- **N3 (F2-1 residue)** — `docs/std-port-plan.md` §2 still quoted *"Do not hide
  this with `singlethread`" (`user/stdpal/README.md:309`)* — a sentence the
  F2 fix had **deleted**, cited to a line that now reads something else.
  **Closed by the operator:** the sentence is restated against the current
  rule (a temporary S1-only exception, removed in S2, gated by the UAL-8 row).
- **N4 (a stale citation added by the slice)** — `docs/std-port-plan.md` cited
  the UAL-8 roadmap row as `docs/roadmap.md:444`, but it was at **451** on the
  very commit that wrote the citation. **Closed by the operator:** the plan
  now cites the roadmap **by row name** ("the UAL-8 row of
  `docs/roadmap.md`"), because the roadmap grows and a line number drifts.

## 6.2 Recorded for the S2 operator

The probe **hard-fails** once S2 performs its mandated removal of
`singlethread`: it refuses unless the tracked target carries the field, and
exits 1 with a precise message instead of running. That is fail-loud and
deliberate — the probe is an S0/R6 artifact — but the S2 operator must know
it, or they will read it as a regression.

## 6.3 Status

N3 and N4 are **closed**. N1 and N2 are shell-script changes and are **queued
for Kimi K3.1 Pro**.
