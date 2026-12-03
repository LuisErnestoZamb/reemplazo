# Agent briefs — the working set, staged

**Read this file first.** It is the entry point for any agent (or operator) that
picks up work in this repository. The point of this directory is that an agent
should be able to load **one short brief** instead of carrying the whole
conversation: every brief below is self-contained, names its own files, states
its own acceptance gate, and lists the commands that prove it.

The authoritative living roadmap is still `docs/roadmap.md`; the briefs here are
the **execution packets** derived from it. When the two disagree, the roadmap
wins and the brief is stale — say so in the review rather than silently
following the brief.

## How to use a brief

1. Read `00-current-state.md` (the ledger: what landed, what is in flight, what
   is blocked). It is short on purpose.
2. Read the one brief for your stage. Do not read the other briefs.
3. Check `91-decisions-ledger.md` **only** if your stage touches a decision that
   has already been settled — it exists so nobody relitigates a closed question.
4. Follow the brief's own "Files you may touch" list. If something outside it
   must change, **stop and report** instead of changing it.
5. Run the brief's verification commands and report exit codes.
6. Do **not** commit or push unless the brief says so. The operator commits and
   pushes.

## Operating rules (from `AGENTS.md`, repeated because they are the ones agents
break)

| Rule | Why it matters here |
|---|---|
| **Code is written by Kimi K3.1 Pro.** GLM-5.3-Flash and MiniMax-M3.1-Flash do research, analysis, audits, review reports and documentation — **and code only when the Kimi provider is degraded** (HTTP 429 / "Service temporarily overloaded"). | Keeps authorship attributable for the cross-model rule. |
| **Every slice needs a review by a model that did not author it.** The reviewer is recorded in the milestone report. | A slice without it is *not* "verified" and must not be described as such in a commit message, in `docs/roadmap.md`, or in a milestone report. |
| **A failed Kimi attempt is retried, never silently replaced** by an unreviewed MiniMax/GLM change. | A 429 is a provider failure, not a correctness signal. |
| **At most two Kimi agents concurrently**; prefer one when the provider is returning 429s. | The provider degrades under concurrency. |
| **Docker/QEMU lanes are exclusive.** One lane at a time, always reap containers and VMs on every exit path. | Two lanes at once produce flaky, meaningless results. |
| **Never build with `-C target-cpu=native`.** The ISA ceiling is SSSE3; the baseline is x86-64-v1. | The build host is a modern Mac; the target is a 2007 Core2 Duo. |
| **Do not replace Debian.** No wipe marker, no partition/GRUB/bootloader writes without explicit human confirmation. | The target machine is the user's daily driver. |
| **Commit conventionally, one milestone per commit, signed**, and push after each verified milestone. | `commit.gpgsign=true`, key `CB1299043CCBC609`. |
| **Never weaken a fail-closed gate.** Every refusal stays a loud panic or an explicit errno. | The whole safety argument of this OS rests on fail-closed paths. |
| **Every `unsafe` block needs a concrete `SAFETY` comment.** | The repo's rule. `mmpolicy` is `#![forbid(unsafe_code)]`. |

## The stage map

Work is cut into stages so that each one is one PR-sized slice with its own
brief, its own acceptance gate and its own review. Stages are ordered; a stage
may only start when the stage before it is committed, pushed and reviewed.

| Stage | Brief | Goal | Gate | State |
|---|---|---|---|---|
| **A1** | `10-ual4b-f3-remediation.md` | Close the two F3 findings of the UAL-4b cross-review (the false `Exited` invariant, the handle sign/generation wrap). | `cargo xtask check` + `cargo test -p mmpolicy` + `cargo test -p xtask` green; `smoke-user` green; a cross-review records the verdict. | **the fix landed** (`4f0ac0e`): the guard is now **value-keyed** (it detects the `Exited` *mention*, classifies variant-declaration / qualified / aliased / bare, exempts the read-only shapes, and requires exactly one publication inside `publish_exited` with the drain before it) and the walk covers **`kernel/src`** with a fail-closed `enum State` lookup. The operator's gates are green (`cargo xtask check` exit 0 on the committed state in an isolated copy, `cargo test -p mmpolicy` 63+1, `cargo test -p xtask` 46+8, both clippy runs, `fmt --check`, `smoke-user` 35/35). The **MiniMax re-review landed (PASS-WITH-FIXES, no F1)**: the two targeted F2 are closed, but **two new F2 are open — one a regression** (a publication in a match arm's expression body, and the value routed through a helper in a match-arm body, are invisible to the value-keyed detector). **Round 3 is in flight (MiniMax-M3.1-Flash)**; the slice is not yet called verified. |
| **A2** | `11-std-s0-review-fixes.md` | Close the F2 documentation contradiction and the five F3 hardening findings of the `std` S0 cross-review. | The committed README/plan no longer contradict the committed target JSON; the preparer is pinned and fails closed. | **landed and verified** (`3724277` + `48182da` + `18bbaf9`). The **GLM-5.3-Flash re-review of N1/N2 landed: PASS** — no F1, no F2; the reviewer independently reproduced both closures (the canary survives, the external directory stays **completely empty**, three legitimate invocations pass, the two guard blocks are byte-identical, both scripts run under `dash`) and listed four F3 hardening suggestions (a dangling symlink fails closed through `mkdir -p`; the guard's invariant is repo-wide rather than `target/`-scoped; an unreachable equality case's wording; the duplicated guard block). None invalidates the fix. |
| **A3** | `13-abi-guard-cross-review.md` | Get a cross-model review of the ABI drift guard fix (`ad137e3`). | A reviewer that did not author it records a verdict. | **landed and reviewed** (`7031802`) — **GLM-5.3-Flash**, PASS-WITH-FIXES, no F1. The position hole is closed with zero false positives on the real tree, but **two latent fail-open F2s** (a name/colon split; a homoglyph `NR_` name) and **one F3** (the title's range check disappears on a spelling variant) are recorded as follow-ups, all independently reproduced by the operator. |
| **A6** | `16-abi-guard-latent-shapes.md` | Close the ABI guard's three latent fail-open shapes. | The three shapes panic (exit 101); the clean tree and the legitimate growth pass; zero false positives. | **landed** (`4cad03a`, author Kimi K3.1 Pro) — `xtask/src/abi.rs` only. **F2-a**: a name/colon-split declaration enters a dedicated lookahead state (canonical continuation accepted as a declaration; malformed/absent continuation **panics**; the trailing-`const` behaviour unchanged; the cross-line context tracked so a split `&raw` / `const NR_READ` / `;` — a *use* — is still not a declaration head). **F2-b**: the identifier scanner walks `char_indices` and accepts non-ASCII identifier characters on UTF-8 boundaries, so a homoglyph or combining-mark name reaches the ASCII-only canonical parser and **panics**; a Unicode suffix (`consté`) no longer bounds a standalone `const`. **F3**: once the title contains `numbers`, an unparseable range **panics** instead of returning `None`. The author's 29/29 empirical cases matched (7 fail-closed at 101, 22 legitimate at 0); the host gates are green. **The cross-review by GLM-5.3-Flash is in flight**; the slice is not yet called verified. |
| **A4** | this directory + `docs/roadmap.md` | Record every review verdict, the author and the reviewer, in the roadmap. | Roadmap rows name reviewer + verdict. | partially done |
| **A5** | `14-smoke-ssh-window-fragility.md` | Restore the SSH regression net: the server's accept window opens at the **start** of its chain while the client dials at the **end** of its own (real-GitHub) chain, and the client's retry only covers a failed `connect`, not a connection that closes before the banner. | `smoke-ssh` green three times in a row; the other seven lanes stay green. | **landed and verified** (`39d06f6`) — the lane is **green three times in a row** and the other eight lanes are green on the committed tree. **The cross-review by GLM-5.3-Flash landed: PASS** — no F1, no F2. The reviewer attacked the smoltcp state machine, the three-way probe classification, the no-double-RST property, the interop unforgeability (only the exact authenticated user mints the marker), the fail-closed discipline and the time-budget arithmetic, and closed with margin in every reachable schedule. Two **F3**, both closed by the operator: the probe budget's *enforced* bound is 50 s (the deadline is checked between attempts) — the constant's doc comment now says so — and `AGENTS.md`'s stale "two sequential connections" sentence is fixed (it is three, and the interop marker is keyed by the authenticated user). |
| **A7** | `21-smoke-ssh-lane-decoupling.md` | Decouple the `smoke-ssh` lane from the installer's git proofs: its two VMs ran the FAT16 checkout, the object store and a 1.83 MB git push each, against one **serial** mock — so the lane was a coin flip (red 3/3 on the committed tree). | `smoke-ssh` green three times in a row; the other seven lanes stay green; the SSH lane pushes **nothing**. | **landed** (`7d314d0`, author MiniMax-M3.1-Flash — the operator's model). The sshd/probe **key read** no longer depends on the installer's source magic (the magic-filtered volume first — silent, it holds no key files — then the IDE units without the filter via `ata::list()`, all inside `if !production`), and the SSH lane's two volumes are now **ordinary** (unmarked) FAT16 volumes, with the BPB and `55 AA` still spec-shaped and a new host-side test pinning the mountability and the magic's absence. **The operator's matrix: 11/11 green** (`smoke-ssh` ×3 at 126 s / 65 s / 40 s, plus the other eight lanes), **0 leftover containers**; `cargo test -p xtask` 0 (51 bin + 8), `cargo test -p mmpolicy` 0, both clippy runs 0, `fmt --check` 0, `git diff --check` 0. **The cross-review by Kimi K3.1 Pro is in flight**; the slice is not yet called verified. |
| **B** | `12-ual5-window.md` (blueprint) + `15-ual5-b1-window-machinery.md` (B1) + `17-ual5-b2-window-syscalls.md` (B2) + `18-ual5-b3-ring3-proof.md` (B3) + `19-ual5-b4-pixel-assertions.md` (B4) | Ring-3 window over the native compositor (`Client::User`, the blit path, `USER_WINDOW_OK`). | `USER_WINDOW_OK` in `smoke-user`; `desktoptest` asserts pixels. | blueprint **landed**; all **four** execution packets are written. **B1** is **in flight (Kimi K3.1 Pro)** — pure kernel work, no ABI change, and the `wmtest` scene must stay byte-identical. **B2** is the only ABI change (37–39, the mirror, the docs and the `std` plan's renumber in one commit). **B3** is the ring-3 proof (`smoke-user` → 36 markers). **B4** is the pixel-level proof (`desktoptest`'s five PPM assertions). B3 and B4 are independent of each other. |
| **C** | `30-ual6-8-input-timers-threads.md` | UAL-6 unified ring-3 input, UAL-7 timers and frame pacing, UAL-8 threads + TLS. | Per-sub-stage gates in the brief. | not started |
| **D** | `20-std-port-s1.md` (+ `22-std-d2-io-error-pal.md` for D2) | The real `std` runtime: page-cap raise, `sys/io/error/reemplazo`, TLS key backend, mapping-backed allocator, clocks/fs/args. | A ring-3 binary linked against the patched `std` runs `format!`, allocates, writes, reads. | not started (S0 shipped; **A2 is verified** — the GLM re-review landed **PASS**). **D1–D3 need no new syscall number**, so they can run in parallel with the window track; only **D5–D7** wait for B2's renumber (37–39 → the plan's 40–58). **D2's packet is written** (`22-std-d2-io-error-pal.md`): the upstream facts (the `cfg_select!` site, the unconditional re-export at `sys/io/mod.rs:54`, the four signatures), the errno→`ErrorKind` table, the patch mechanism, and the gate — the diagnostic count must go **4 → 1** (the S1 brief's "4 → 3" was corrected: the three diagnostics share one cause). |
| **E** | `40-port1-architecture-boundary.md` | PORT-1's remainder: the x86-64 entry/paging/exception/context/syscall layer as a neutral boundary. | The smoke lanes are unchanged; the boundary is testable in isolation. | not started (one slice landed) |
| **F** | `90-verification-matrix.md` | The operator-owned verification matrix and the real-hardware validation list. | Every lane green, no leftover container. | available now |

## What is deliberately *not* a stage

- **Physical install over Debian** — blocked until the human explicitly
  confirms. No stage, no brief, no automation.
- **A real GitHub push, a real AI provider, `netinstall-real`** — they need
  credentials or a published `payload.tar`. They are listed in
  `00-current-state.md` under *Blocked*.
