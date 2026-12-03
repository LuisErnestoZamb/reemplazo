# Stage A6 — close the ABI guard's three latent fail-open shapes

**Status:** in flight (Kimi K3.1 Pro). The evidence is in
`docs/agent-briefs/13-abi-guard-cross-review.md` §"The F2 fix's own
cross-review" — read that section first; this brief is the **execution
packet**.

**Object:** `xtask/src/abi.rs` — the **only** file this slice may touch.
Its tests live in the same file.

**Why it matters:** the ABI drift guard is in the pre-commit gate
(`cargo xtask check` runs `cargo test -p xtask`). It keeps the kernel's
syscall constants, the `userlib` mirror and `docs/syscall-abi.md` §4 in
agreement. The `std` port is about to add **nineteen** numbers; a
fail-open shape in the guard is a hole in every one of those additions.

**Reviewer:** a model that did not author it (GLM-5.3-Flash reviewed the
preceding slice, so MiniMax-M3.1-Flash or Kimi may review this one — the
reviewer is recorded either way).

## The three findings

All three were found by **GLM-5.3-Flash** in the review of `7031802` and
**independently reproduced by the operator** on a fresh build of `HEAD`.
**None is live today**; all three are **mandatory before the `std` port
adds nineteen numbers**.

### F2-a (latent, major) — a declaration split between the name and the colon

`pub const NR_FOO` ⏎ `: u64 = 37;` is **valid Rust** (rustc compiles and
runs it), but the guard needs the colon on the **same line** as the name, so
the declaration is invisible. The kernel would then carry a syscall number
that `userlib` and the docs do not know about — the exact drift class the
guard exists to prevent.

**Every *other* split shape already panics.** The existing
`ends_with_declaration_const` handles the mirror-image split (`pub const` ⏎
`NR_X: u64 = 37;`). The name/colon split is the one shape that escapes the
otherwise fail-closed lookahead.

### F2-b (latent, major) — a homoglyph `NR_` name is invisible

`pub const NR_ОPEN: u64 = 37;` — with a Cyrillic `О` — is **valid Rust** and
is a classic paste hazard. The guard's identifier scanner is ASCII-only, so
the name truncates at the non-ASCII character, the colon check fails, and
the line is **silently ignored**. The guard's own contract says an `NR_`
declaration anywhere on a line must be rejected unless canonical; the
homoglyph breaks that contract silently.

### F3 (minor) — the title's range check disappears on a spelling variant

The title's range is parsed from `numbers MIN–MAX`. A variant such as
`numbers: 0–36` (a colon instead of the dash) makes the parse return
`None`, and the check **silently vanishes** rather than failing closed. The
function's own doc comment already promises the opposite: *"once a numeric
range is present it must use the en-dash form and valid decimal bounds,
never silently disappear because its spelling changed."*

**Mitigation:** the prose summary's count/minimum/maximum remain checked, so
the range is still guarded *once* — the title is redundant, not load-bearing.

## The mandate

1. **Close all three loudly.** Every refusal is a **panic** (exit 101),
   never a warning, never a silent skip.
2. **Zero false positives on the real tree.** The repository's own `NR_`
   declarations are all canonical one-liners. Prove the guard still passes
   on the clean tree.
3. **Do not break the legitimate uses**, which the guard ignores today:
   match arms (`NR_OPEN => sys_open(...)`), `&raw const NR_READ`,
   `& raw const NR_READ`, a split `&raw\nconst`, `*const`, string and char
   literals, line/doc/nested/multi-line block comments, attributes,
   turbofish, inline-const blocks, labelled blocks, `static NR_X`, and
   non-`NR_` constants.
4. **Do not change the guard's contract in any other way.** Do not "improve"
   the first-match anchor (it is deliberately fail-closed on a decoy, and
   the existing comment says so). Do not weaken any existing panic.
5. **One host-side regression test per finding**, inside
   `xtask/src/abi.rs`, so the shape cannot reopen silently.

## The machinery you must fit into

Read `xtask/src/abi.rs` first — it is ~1000 lines and the parser is
line-oriented.

| item | line | role |
|---|---|---|
| `leading_identifier` | `:288` | ASCII-only; slices by byte index |
| `identifier_character` | `:295` | ASCII-only; bounds the `const` keyword |
| `after_standalone_const` | `:301` | bounds both ends of `const` |
| `contains_syscall_declaration` | `:320` | `const` + an `NR_` identifier + a `:` **on the same line**; the colon is what separates a declaration from a use such as `&raw const NR_READ` |
| `const_is_type_qualifier` | `:332` | `*const` / `&raw const` are qualifiers, not declarations |
| `ends_with_declaration_const` | `:350` | the existing **one-line lookahead** for the *other* split shape — must keep panicking |
| `parse_canonical_constant` | `:361` | the canonical shape; the name must be ASCII uppercase/digits/underscore |
| `LineDecision` | `:380` | `Ignore` / `Declaration` / `IncompleteDeclaration` / `RejectUnsupported` / `RejectMalformed` |
| `classify_line` | `:395` | the pure per-line decision |
| `parse_constants` | `:412` | walks the files, applies `classify_line` per line |
| `doc_title_range` | `:582` | the title's optional `numbers MIN–MAX` statement |
| `assert_doc_title_range` | `:608` | compares the title's bounds with the §4 table's |

### The suggested shape of the fixes

- **F2-a:** a code-only line that **contains a standalone `const`** and
  **ends with an `NR_`-prefixed identifier** is the **head** of a
  declaration. It needs a **one-line lookahead**: the next code line must
  carry the `:` and complete the canonical shape. If the continuation is
  not canonical → **reject**. If the head is the last line of the file →
  **reject**.
  **Guard the false positive:** a line that merely *ends* with an `NR_`
  identifier **without** a `const` on that line is a **use**, not a head
  (e.g. a match arm split across lines) and must stay ignored.
- **F2-b:** make the identifier scanner accept **non-ASCII** identifier
  characters, so the name is scanned to its real end, the colon check
  succeeds, and the line is then **rejected as non-canonical** by
  `parse_canonical_constant` (whose name rule is already ASCII-only). Watch
  the byte indexing: scan with `char_indices`, so the slice ends on a **char
  boundary**. Widen `identifier_character` consistently — `consté` must not
  be read as the standalone keyword `const`.
- **F3:** distinguish **"the title states no range"** (allowed — the omission
  is documented and deliberate) from **"the title states a range we cannot
  parse"** (must **panic** with a precise message). Concretely: if the
  title contains the token `numbers` at all, the range must parse.

**Recorded observation, not a required fix:** `docs/syscall-abi.md` §8
(line ~306) and §10 (line ~331) carry two further `0..=36` statements the
guard does not check. Extending the guard there is **optional** — only do it
if it is cheap and cannot introduce a false positive, and say so explicitly
in the report either way.

## Files you may touch

- `xtask/src/abi.rs` — **only**. (Its tests are in the same file.)

**Not** `xtask/src/exit_guard.rs`, `xtask/src/main.rs`, `xtask/src/wmtest.rs`,
`kernel/**`, `userlib/**`, `user/**`, `docs/**`, `Cargo.toml`.

## Verification to run and report (with exit codes)

1. `cargo test -p xtask --bin xtask` → 0 (the count rises from **46**)
2. `cargo test -p xtask` → 0 (46 bin + 8 integration)
3. `cargo clippy -p xtask --all-targets -- -D warnings` → 0
4. `cargo fmt --all -- --check` → 0
5. `cargo xtask check` → 0
6. `git diff --check` → 0
7. `git status --porcelain` → show it; confirm you changed only
   `xtask/src/abi.rs`

**Do not run any Docker/QEMU lane** — reserved for the operator.

## The empirical proof (in a scratch copy under
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/` — NEVER
in the repo tree)

For each mutation: mutate, **rebuild**, run the guard, record the **exit
code**, restore.

| # | mutation | expected |
|---|---|---|
| 1 | `pub const NR_FOO` ⏎ `    : u64 = 37;` in `kernel/src/userland/console.rs` | **panic** (101) |
| 2 | `pub const NR_ОPEN: u64 = 37;` (Cyrillic `О`) | **panic** (101) |
| 3 | the document title spelled `numbers: 0–36` | **panic** (101) |
| 4 | `pub const NR_FOO: u64 = 37;` (canonical control) | **panic** (101) — the drift class |
| 5 | the clean tree | **pass** (0) |
| 6 | legitimate growth (37–38 everywhere + prose + title) | **pass** (0) |
| 7 | the legitimate uses listed above, one at a time | **pass** (0) each |

Also prove the **new** false-positive risk is absent:

- a match arm split so that a line **ends** with an `NR_` identifier and no
  `const` is on it (`NR_OPEN` ⏎ `    => sys_open(),`) → still **ignored**;
- a match arm split so that `const` **is** on the line but the identifier is
  not at the end (`NR_OPEN =>` ⏎ `    sys_open(),`) → still **ignored**.

The value of this slice is in the **evidence**: the three holes must be
closed **loudly**, and the guard must not become a false-positive flood that
blocks the team's normal syscall work.
