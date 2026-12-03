# Stage A3 — cross-review of the ABI drift guard fix

**Status:** **reviewed twice — PASS-WITH-FIXES both times.**

**Round 1** (of `ad137e3`, the normalisation fix): the reviewer was
**MiniMax-M3.1-Flash** (it did not author `ad137e3`, which was Kimi K3.1
Pro's). Verdict: one F2 (major), two F3 (minor). The method, the batteries and
the commands are all recorded below so the next reviewer can replay them.

**Round 2** (of `7031802`, the F2 fix): the reviewer was **GLM-5.3-Flash**.
Verdict: **PASS-WITH-FIXES**, no F1, with **two latent F2s** (a name/colon
split and a homoglyph `NR_` name — both fail open) and one F3 (the title's
range check disappears on a spelling variant). See *§"The F2 fix's own
cross-review"* below. **All three are independently reproduced by the
operator.**

**Object of the review:** commit `ad137e3` — *"fix: make the ABI drift guard
see every syscall constant declaration"*, authored by **Kimi K3.1 Pro**.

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
- The F2/F3 remediation was authored by Kimi (uncommitted at the time of
  the operator's review): it panics on any non-canonical `NR_` declaration, walks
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

## The verdict

**PASS-WITH-FIXES.** No F1. One **F2** (major) and two **F3** (minor).

The remediation did close the operator's two holes, and it closed them well:
the normaliser is careful about raw strings, char literals versus lifetimes,
nested brackets inside attribute strings, and multi-line block comments. The
three tests fail **closed** in every case the reviewer found — a panic, never a
warning. The additive simulations and the regression proofs hold.

But the guard still does **not** "see every syscall constant declaration",
which is the commit's own title: a declaration that does **not start its line**
is invisible, and one-line function bodies are ordinary Rust.

## F2 (major) — a declaration that does not start its line is invisible

**File and line:** `xtask/src/abi.rs:258-270` (`constant_declaration_rest`),
reached from `xtask/src/abi.rs:293`.

**The claim under test:** `ad137e3` — *"make the ABI drift guard see every
syscall constant declaration"*.

**The mechanism.** `constant_declaration_rest` only strips a **leading**
`pub`, `pub(...)` or `const`:

```rust
fn constant_declaration_rest(code: &str) -> Option<&str> {
    let rest = if let Some(after_pub) = strip_keyword(code, "pub") {
        ...
    } else {
        code
    };
    Some(strip_keyword(rest, "const")?.trim_start())   // <- leading only
}
```

`strip_keyword` requires the keyword at the **start** of the string. A line
that begins with anything else returns `None`, and `parse_constants` skips it
at `xtask/src/abi.rs:293-295`. So the guard only ever looks at declarations
that begin their line.

**The evidence.** Nine mutations in a scratch copy of HEAD, each restoring the
file afterwards. The **control** (the same declaration on its own line inside a
function) panics; every one-line variant passes silently.

| # | Mutation (appended to `kernel/src/userland/console.rs`) | Expected | Observed |
|---|---|---|---|
| P01 | `fn hidden() { pub const NR_HIDDEN: u64 = 37; }` | fails closed | **passed silently** |
| P02 | `fn hidden2() {`<br>`    pub const NR_HIDDEN2: u64 = 37;`<br>`}` | fails closed | **PANIC** (control) |
| P03 | `impl Hidden { pub const NR_HIDDEN3: u64 = 37; }` | fails closed | **passed silently** |
| P04 | `pub mod hidden { pub const NR_HIDDEN4: u64 = 37; }` | fails closed | **passed silently** |
| P05 | `'label: { pub const NR_HIDDEN5: u64 = 37; }` | fails closed | **passed silently** |
| P06 | `let _ = \|\| { pub const NR_HIDDEN6: u64 = 37; };` | fails closed | **passed silently** |
| P07 | `macro_rules! emit6 { () => { pub const NR_HIDDEN7: u64 = 37; } }` | fails closed | **passed silently** |
| P08 | the same as P01 in `userlib/src/lib.rs` | fails closed | **passed silently** |
| P09 | `fn hidden3() where pub const NR_HIDDEN9: u64 = 37;` | fails closed | **passed silently** |

**The consequence, proved directly.** The kernel declares a **new syscall
number 37** that `userlib` and the docs do not know about — the exact drift
the guard exists to prevent:

| # | Mutation | Observed |
|---|---|---|
| C01 | `pub const NR_NEW_SYSCALL: u64 = 37;` (canonical) | **PANIC** — "live syscall number sets drifted apart" |
| C02 | `fn new_syscall() { pub const NR_NEW_SYSCALL: u64 = 37; }` | **exit 0 — all three tests PASSED** |

So the guard's model of the kernel's syscall numbers can differ from the
compiled kernel, with the guard green. The same holds for the mirror: a
number added only to `userlib` inside a one-line body is invisible too.

**Why it matters more than a formatting nit.** The UAL-5 brief and the `std`
port plan both add numbers. A reviewer who writes `fn f() { pub const
NR_X: u64 = 37; }` — or an editor that folds a declaration onto one line —
produces a kernel whose live ABI silently disagrees with the mirror and the
document. Nothing fails; the next `std` slice inherits a false "the three
representations agree".

**The suggested fix.** Search the **code-only** projection (comments already
stripped by `strip_comments`, plus string and char literal contents blanked)
for the pattern `const` followed by an `NR_`-prefixed identifier, *anywhere*
on the line. If such a pattern is present, the line must be the canonical
declaration; otherwise panic. Concretely:

1. Add a projection beside `strip_comments` that blanks the **contents** of
   string, raw-string and char literals (the normaliser already tracks their
   spans) — so the search never fires inside a literal.
2. In `parse_constants`, replace the "does the line *start* with `const`?"
   gate with "does the line *contain* `const` followed by an `NR_`
   identifier?".
3. Keep the canonical-form check exactly as it is: once the declaration is
   located, the existing `pub const NR_<NAME>: u64 = <N>;` rule applies, so
   `pub(crate)`, `u32`, `0x25`, `-1`, a two-line split, two constants in one
   statement and a trailing comment keep failing closed.

**Why the fix does not fire on the match arms.** The dispatch tables reference
the constants as bare patterns — `NR_OPEN => sys_open(args[0], args[1], args[2]),`
— with no `const` keyword on the line. Every `NR_` occurrence in
`kernel/src/userland/` and `userlib/src/lib.rs` was enumerated on this tree:
**every declaration is the canonical one-line `pub const NR_<NAME>: u64 = <N>;`
and every other occurrence is a match arm or a use site.** The proposed rule
therefore has **zero false positives on the current tree**.

**The regressions the fix must preserve** (all of them already pass today and
must keep passing): the `/// see NR_HOLE_B for details` and `// see NR_HOLE_B`
comments (stripped by the normaliser), `const S: &str = "NR_HOLE_E";` and the
raw-string cases (blanked by the new projection), `const FOO: u64 = 1;` (no
`NR_`), and `static NR_X: u64 = 37;` (a `static` is not a `const`).

## F3 (minor) — the document's title states the range and nothing checks it

**File and line:** `docs/syscall-abi.md:1` —
`# Userland syscall ABI (live, numbers 0–36)`; the guard's summary check is
`xtask/src/abi.rs:672-751` and it searches only for the anchor
`live surface is the`.

**The evidence.**

| # | Mutation | Expected | Observed |
|---|---|---|---|
| R07 | add 37–40 to the kernel, `userlib` and the §4 table, update the prose to "41 numbers `0..=40`", leave the **title** at "numbers 0–36" | fails closed | **passed silently** |
| R08 | change only the title to "numbers 0–99" | fails closed | **passed silently** |

**Why it matters.** The title is the *second* human-facing statement of the
live range. Both the UAL-5 brief and the `std` port plan require it to be
updated **in the same change** as the table, and the guard checks only the
prose paragraph. So the title is an unchecked drift site by construction.

**The suggested fix.** Either (a) parse the title's `numbers MIN–MAX` — note
it uses an en dash `–`, not the prose's `..=` — and compare the minimum and
maximum with the table's, or (b) delete the parenthetical from the title so
there is exactly one statement of the range. (b) is the smaller change; (a)
keeps the useful redundancy. Either way the guard must **fail closed** if the
title states a range at all and it disagrees.

## F3 (minor) — the summary anchor takes the first match, so a decoy is a false positive

**File and line:** `xtask/src/abi.rs:679-687`.

**The evidence.** A paragraph inserted before the real summary —
`The live surface is the 99 numbers `1..=99`.` — makes the guard panic with
the **decoy's** count ("claims 99 numbers, but the §4 table has 37 rows"),
even though the real summary is correct.

**Why this is only a F3.** The behaviour is **fail-closed**: the guard
refuses to certify a document it cannot unambiguously read. That is the
correct side to err on. It is recorded here so the next author does not
"improve" it by taking the *last* match, which would turn a decoy into a
silent pass.

## What the reviewer found to be correct

The batteries are reproduced in full below. These all behaved as the brief
requires, and they are the reason the verdict is not FAIL:

- **39 of the operator's and the reviewer's first-round mutations behave
  exactly as specified**, including every one the brief lists: the block
  comment between `const` and the name (M01), the same-line attribute (M02),
  the doc comment (M03), the line comment (M04), the string literal (M05),
  the name collision on an existing number (M06), the doubled space (M07), a
  well-formed but unknown number (M08), `const` without `pub` (M09),
  `pub(crate)` (M10), `pub(super)` (M11), `pub(in crate::userland)` (M12), the
  wrong type (M13), the two-line split (M14), an unrelated constant (M15), the
  nested directory (M16), the `pub(crate)` declaration in `userlib` (M17).
- **The reviewer's own additions** behave correctly: a raw string containing
  `/*` (M18), a raw string containing a whole fake declaration (M19), a fake
  declaration inside a block comment followed by a real one (M20), a char
  literal (M21), a lifetime (M22), an attribute whose string contains `]`
  (M23), two constants in one statement (M24), a `static` (M25), a
  hexadecimal value (M27), a trailing comment (M28), a negative value (M29),
  an attribute on its own line (M30), a multi-line block comment with and
  without a real declaration (M31, M32), no spaces around `:` or `=` (M33), a
  space before the semicolon (M34), a comment between the name and the colon
  (M35), a multi-line macro body (M36), a whitespace-free declaration (M35).
- **The additive simulations pass**: 37–40 in all three representations (A01),
  a non-contiguous block with 38–39 reserved (A03).
- **The regression proofs hold**: a deliberate rename caught by the
  known-divergence allowlist (R01), a stale prose count (R02), a wrong prose
  minimum (R03), a decoy **after** the real summary (R10), and a duplicated
  §4 row (R11, R12 — the duplicate is caught by its own check,
  "duplicate live-table rows for syscall 36").
- **The fail-closed property itself holds**: every refusal is a **panic**
  (exit 101), never a warning and never a skip. No mutation produced a
  "failed without a panic".

## The commands that were run, with their exit codes

Run in a scratch copy of HEAD
(`/private/var/folders/…/T/opencode/a3-abi-review`, produced with
`git archive HEAD | tar -x -C <scratch>`). The repository tree was never
mutated.

| # | Command | Exit |
|---|---|---|
| 1 | `cargo test -p xtask` | **0** (18 unit + 8 hostile ELF) |
| 2 | `cargo test -p xtask --bin xtask abi::` | **0** (3 passed) |
| 3 | `cargo clippy -p xtask --all-targets -- -D warnings` | **0** |
| 4 | `cargo fmt --all -- --check` | **0** |
| 5 | `cargo xtask check` | **0** |
| 6 | `git diff --check` | **0** (run in the repository tree) |
| 7 | `git status --porcelain` at the end | the repository carries only the **other agents'** in-flight files; the review added nothing |

No Docker/QEMU lane was run.

## The batteries, so the next reviewer can replay them

The scratch copy holds three drivers, each of which backs up every mutated
file, mutates it, runs the guard's three tests, records the outcome and
restores the file:

- `battery.py` — the first round (46 cases): the operator's table plus the
  reviewer's additions and the additive simulations. 3 mismatches: M26
  (the macro hole), M37 (a macro invocation naming a constant), R05 (a decoy
  with the *same* value — not a hole, the guard simply read the decoy).
- `battery2.py` — the second round (12 cases): the macro hole isolated, the
  title, the anchor, the duplicated row, the summary's wording. 6
  mismatches: M38/M39/M40 (the macro hole), R07/R08 (the title),
  R13 (the summary's paragraph break — which turned out to be handled
  correctly, so the *expectation* was wrong, not the guard).
- `battery3.py` — the third round (9 cases): the position hole. 8
  mismatches — P01, P03–P09 — with P02 as the control.
- `consequence.py` — the decisive consequence (C01/C02/C03).

The M37 and R05 expectations in the first round were **the reviewer's own
mistakes**, not guard holes: a macro invocation that names a constant that
does not exist carries no declaration, and a decoy with the same value as the
real summary is indistinguishable to a first-match anchor. Both are recorded
as **not findings**.

## The F2 fix's own cross-review — **PASS-WITH-FIXES**, two latent F2s

**Author of the fix:** Kimi K3.1 Pro. **Reviewer:** **GLM-5.3-Flash** (it did
not author the fix). **Object:** commit `7031802` — *"fix: close the ABI drift
guard's F2 — a declaration that does not start its line"*.

**Verdict: PASS-WITH-FIXES.** No F1. The fix does what its commit message
claims and fails closed in every shape the reviewer could attack — but two
**latent fail-open residuals** were found and proved. **Neither is live
today**; both are recorded as mandatory follow-ups.

### The correction to the operator's own verification

The operator's earlier replay of the `&raw const NR_READ` case was run
against a **stale prebuilt binary** and therefore measured the *pre-fix*
behaviour. The reviewer caught this. On a **fresh** build of `HEAD`:

| mutation | observed on a fresh build | correct? |
|---|---|---|
| `&raw const NR_READ` (a *use*, valid Rust) | guard **exit 0** — the use is ignored | **yes** — the `NR_` + `:` discriminator works |
| the `enum`/declaration canonical shape | guard **exit 101** | yes |

The committed code was always correct on this point; the operator's
expectation in the stale battery was the thing that was wrong. The
reproduction commands are in the operator's notes below.

### F2-a (latent, major) — a declaration split between the name and the colon

`pub const NR_FOO` ⏎ `: u64 = 37;` is **valid Rust** (rustc compiles and runs
it), but the guard needs the colon on the **same line** as the name, so the
declaration is invisible: the kernel would carry a syscall number that
`userlib` and the docs do not know about — the exact drift class the guard
exists to prevent.

**Independently reproduced by the operator** (fresh build of `HEAD`, scratch
copy, `kernel/src/userland/console.rs`):

| case | mutation | observed |
|---|---|---|
| control | `pub const NR_FOO: u64 = 37;` (canonical) | **caught**, exit 101 ("live syscall number sets drifted apart") |
| **F2-a** | `pub const NR_FOO` ⏎ `    : u64 = 37;` | **exit 0 — fail open** |
| **F2-b** | `pub const NR_ОPEN: u64 = 37;` (Cyrillic `О`) | **exit 0 — fail open** |

Every other split shape leaves a dangling `:` or `=` and already panics; the
name/colon split is the one shape that escapes the otherwise fail-closed
lookahead.

### F2-b (latent, major) — a homoglyph `NR_` name is invisible

`pub const NR_ОPEN: u64 = 37;` — with a Cyrillic `О` — is **valid Rust** and
is a classic paste hazard. The guard's identifier scanner is ASCII-only, so
the name truncates at the non-ASCII character, the colon check fails, and the
line is silently ignored. The guard's own contract says an `NR_` declaration
anywhere on a line must be rejected unless canonical; the homoglyph breaks
that contract silently.

### F3 (minor) — the title's range check disappears on a spelling variant

The title's range is parsed from `numbers MIN–MAX`. A variant such as
`numbers: 0–36` (a colon instead of the dash) makes the parse return `None`,
and the check **silently disappears** rather than failing closed. The code
comment claims the range must "never silently disappear because its spelling
changed" — the colon variant does exactly that.

**Independently reproduced by the operator:** mutating the title to
`# Userland syscall ABI (live, numbers: 0–36)` → guard **exit 0**.

**Mitigation:** the prose summary's count/minimum/maximum remain checked, so
the range is still guarded *once* — the title is redundant, not load-bearing.

### What the reviewer proved correct

The reviewer ran **66 independent attack cases** plus the operator's
replayed batteries, and confirmed: the position hole is closed (one-line
function/macro bodies, same-line attributes, `impl`/`mod`/`where` prefixes all
panic); `&raw const`, `& raw const`, a split `&raw\nconst` and `*const` uses
are ignored as uses, not declarations; match arms, struct-literal fields,
labelled blocks, turbofish and inline-const blocks are ignored; `constant`,
`const_assert!` and `const fn` cannot trigger the discriminator; string,
raw-string, byte-string and char-versus-lifetime blanking all work; every
non-canonical shape fails closed (missing `pub`, wrong type, hex, `pub(crate)`,
`u32`, a duplicate number, an empty `NR_`, a trailing-`const` lookahead); the
title's **minimum and maximum** are both checked and a reversed range is
caught; legitimate growth (adding 37–38 everywhere) passes while a stale
title panics; the prose summary's stale count/minimum/maximum panic, a
missing anchor panics and a decoy **before** the real summary panics; all
three drift consequences are caught; and there are **zero false positives** on
the real tree (37 canonical kernel declarations + 37 in `userlib`).

The reviewer also re-ran the toolchain gates on a scratch copy of `HEAD`:
`cargo test -p xtask` exit 0 (36 bin tests), `clippy --all-targets -D
warnings` exit 0, `fmt --check` exit 0.

### How the slice may be described

**Verified** — the cross-model requirement is satisfied (Kimi authored,
GLM-5.3-Flash reviewed) and the slice's *stated scope* is achieved.

It must **not** be described as *"the guard now sees every syscall constant
declaration"* — that claim is falsified by F2-a and F2-b. The accurate
phrasing is:

> The guard sees every **one-line, canonical-shaped** `NR_` declaration; two
> **latent fail-open shapes** — a name/colon split and a homoglyph name —
> are recorded as follow-ups.

### The follow-up slice (mandatory before the `std` port adds nineteen numbers)

1. **F2-a** — the declaration's name and its colon must be joinable across
   lines (or the line-oriented parser must be replaced by a token-oriented
   one). The *simplest* close that matches the guard's existing style: treat
   a line whose code-only projection **ends** with an `NR_`-prefixed
   identifier as the head of a declaration and require the **next** code
   line to carry the `:` — anything else fails closed.
2. **F2-b** — the identifier scanner must accept **non-ASCII** identifier
   characters (Rust's `XID_Continue`) so a homoglyph is seen as a name and
   then rejected as non-canonical.
3. **F3** — the title's range must **fail closed** when the parenthetical is
   present but unparseable, rather than disappearing.

Each of the three needs a host-side regression test in `xtask/src/abi.rs` so
the shape cannot reopen silently.

## The remediation, when it lands

The F2 fix is the only mandatory one. It must:

1. close the position hole (search the code-only projection for `const` +
   `NR_` anywhere on the line);
2. keep all 39 first-round behaviours, both additive simulations and the four
   regression proofs;
3. add a **host-side test** in `xtask/src/abi.rs` that asserts the position
   hole is closed — a one-line function body and a one-line macro body — so
   the finding cannot regress silently;
4. be reviewed by a model that did not author it.

The two F3s may be closed in the same change or recorded as accepted: the
title check is cheap, and the anchor's first-match behaviour should be
**documented in the guard's own comment** so that nobody "fixes" it into a
silent pass.
