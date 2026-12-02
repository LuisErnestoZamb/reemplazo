# Stage A3 — cross-review of the ABI drift guard fix

**Status:** pending. Not started.

**Object of the review:** commit `ad137e3` — *"fix: make the ABI drift guard
see every syscall constant declaration"*, authored by **Kimi K3.1 Pro**. The
reviewer must be **GLM-5.3-Flash** or **MiniMax-M3.1-Flash**.

**Why:** the guard in `xtask/src/abi.rs` is the thing that keeps the kernel
dispatch constants, the `userlib` mirror and the `docs/syscall-abi.md` §4 table
in agreement. A hole in it is a hole in every future syscall change, and the
`std` port is about to add nineteen numbers.

## The history, so the reviewer does not have to reconstruct it

- `73c0c19` added the guard. Its cross-model review by **GLM-5.3-Flash** was
  **PASS-WITH-FIXES**: no F1; one F2 (the kernel parser silently skipped
  constants not spelled exactly `pub const NR_`; the flat `read_dir` missed
  subdirectories); two F3 (a parsed-but-unchecked prose minimum; a summary
  anchored on the first "live surface" occurrence anywhere in the document).
  The allowlists were verified to match reality exactly, and a next-slice
  simulation (adding 33–36) passed.
- The F2/F3 remediation was authored by Kimi (uncommitted at the time of the
  operator's review): it panics on any non-canonical `NR_` declaration, walks
  `kernel/src/userland/` recursively, compares the prose summary's stated
  **minimum** against the table's smallest number, and anchors the summary
  search on `live surface is the` before the §4 table header.
- **The operator then found a residual F2-class hole**: the word-splitting
  heuristic was defeated by a **block comment** —
  `pub const /* sneaky */ NR_HOLE_A: u64 = 37;` appended to
  `kernel/src/userland/console.rs` in a scratch copy left **all three ABI
  tests passing**. The number 37 was invisible: exactly the class the fix was
  meant to close. An **attribute on the same line** (`#[allow(dead_code)] pub
  const NR_HOLE_D: u64 = 37;`) was the same hole.
- `ad137e3` closes both: the line is normalised into pure code first (comments
  stripped, including multi-line `/* */`; leading `#[...]`/`#![...]` attributes
  removed; whitespace collapsed), and the remaining code must be the canonical
  `pub const NR_<NAME>: u64 = <N>;`.

## What the reviewer must attack

1. **The normaliser's own holes.** The operator's own battery (run in a
   scratch copy, never in the repo tree) is:

   | Mutation | Expected |
   |---|---|
   | `pub const /* sneaky */ NR_HOLE_A: u64 = 37;` | fails closed (the number is seen) |
   | `#[allow(dead_code)] pub const NR_HOLE_D: u64 = 37;` | fails closed |
   | `/// see NR_HOLE_B for details` | passes silently (a comment is not a declaration) |
   | `// see NR_HOLE_B for details` | passes silently |
   | `const S: &str = "NR_HOLE_E";` | passes silently |
   | `pub const NR_ISH: u64 = 5;` | fails closed (a name collision on 5) |
   | `pub  const NR_HOLE_F: u64 = 37;` | fails closed (the number is seen) |
   | `pub const NR_REAL: u64 = 37;` | fails closed with "live syscall number sets drifted apart" |
   | `const NR_HOLE_H: u64 = 37;` | fails closed (not canonical) |
   | `pub(crate) const NR_X: u64 = 37;` | fails closed |
   | `pub(super) const NR_X: u64 = 37;` | fails closed |
   | `pub(in crate::userland) const NR_X: u64 = 37;` | fails closed |
   | `pub const NR_HOLE_L: u32 = 37;` | fails closed (wrong type) |
   | a multi-line `pub const NR_HOLE_M:` | fails closed |
   | `const FOO: u64 = 1;` | passes silently |
   | a nested `kernel/src/userland/sub/mod.rs` declaration | the number is seen |
   | a `pub(crate)` declaration in `userlib/src/lib.rs` | fails closed, naming `userlib` |

   The reviewer should **invent its own mutations**, not only replay this table.
   In particular: a raw string containing `/*`; a block comment containing a
   fake `NR_FAKE` followed by a real declaration; a `'` char literal versus a
   lifetime (`'a`); a `#[cfg(...)]` attribute with a nested `]` inside a string;
   a declaration split across two lines; a `pub const NR_A: u64 = 37, NR_B:
   u64 = 38;` (two constants in one statement); a `static NR_X: u64 = 37;`;
   a macro that emits a constant.
2. **The additive simulations must still pass**: adding `NR_ALPHA = 37` …
   `NR_DELTA = 40` to the kernel and to `userlib`, four increasing §4 rows and
   the prose updated to "41 numbers `0..=40`" → **pass**; adding only 37 and
   40 with 38–39 reserved → **pass**. There must be no hardcoded maximum and
   no contiguity requirement.
3. **The regression proofs of the earlier fix** must still hold: the
   known-divergence and known-collision allowlists still catch a deliberate
   rename; the prose minimum is compared against the table's smallest number;
   the summary anchor is searched only before the §4 table header, so an
   earlier "live surface" decoy does not satisfy the check.
4. **The fail-closed property itself**: the guard must **panic**, never warn
   and never skip. A mutation that produces a warning instead of a panic is a
   finding.

## The reviewer's method

- Work in a scratch copy (`git archive HEAD | tar -x -C <scratch>`) — never
  mutate the repository tree.
- Restore every mutated file between cases, and prove the restoration (an
  empty `git diff` at the end).
- Report each mutation with its **exact text**, the **observed outcome**, and
  the exit code.
- Do **not** run any Docker/QEMU lane.

## Commands to run and report (with exit codes)

1. `cargo test -p xtask` → 0 (18 unit + 8 hostile ELF on the current tree).
2. `cargo test -p xtask abi::` → 0 (3 passed).
3. `cargo clippy -p xtask --all-targets -- -D warnings` → 0.
4. `cargo fmt --all -- --check` → 0.
5. `cargo xtask check` → 0.
6. `git diff --check` → 0.
7. `git status --porcelain` at the end — the repository must be unchanged by
   the review.

## Verdict format

State **PASS** or **PASS-WITH-FIXES** or **FAIL**, list every finding with a
severity (F1 blocker / F2 major / F3 minor), and for each finding give the
exact file and line, the claim, the evidence, and the suggested fix. A finding
without a reproduction is not a finding.
