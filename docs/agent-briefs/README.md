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

| **A1** | `10-ual4b-f3-remediation.md` | Close the two F3 findings of the UAL-4b cross-review (the false `Exited` invariant, the handle sign/generation wrap). | `cargo xtask check` + `cargo test -p mmpolicy` + `cargo test -p xtask` green; `smoke-user` green; a cross-review records the verdict. | **verified** (`4f0ac0e`, `9bcf88e`; reviewer GLM-5.3-Flash, PASS) |
| **A2** | `11-std-s0-review-fixes.md` | Close the F2 documentation contradiction and the five F3 hardening findings of the `std` S0 cross-review. | The committed README/plan no longer contradict the committed target JSON; the preparer is pinned and fails closed. | **verified** (`3724277` + `48182da` + `18bbaf9`; reviewer GLM-5.3-Flash, PASS) |
| **A3** | `13-abi-guard-cross-review.md` | Get a cross-model review of the ABI drift guard fix (`ad137e3`). | A reviewer that did not author it records a verdict. | **verified** (`7031802`; reviewer GLM-5.3-Flash, PASS-WITH-FIXES, no F1) |
| **A6** | `16-abi-guard-latent-shapes.md` | Close the ABI guard's three latent fail-open shapes. | The three shapes panic (exit 101); the clean tree and the legitimate growth pass; zero false positives. | **verified** (`4cad03a`; reviewer GLM-5.3-Flash, PASS) |
| **A4** | this directory + `docs/roadmap.md` | Record every review verdict, the author and the reviewer, in the roadmap. | Roadmap rows name reviewer + verdict. | partially done |
| **A5** | `14-smoke-ssh-window-fragility.md` | Restore the SSH regression net: the server's accept window opens at the **start** of its chain while the client dials at the **end** of its own (real-GitHub) chain. | `smoke-ssh` green three times in a row; the other seven lanes stay green. | **verified** (`39d06f6`; reviewer GLM-5.3-Flash, PASS) |
| **A7** | `21-smoke-ssh-lane-decoupling.md` | Decouple the `smoke-ssh` lane from the installer's git proofs (its two VMs pushed against one serial mock — red 3/3). | `smoke-ssh` green three times in a row; the other seven lanes stay green; the SSH lane pushes **nothing**. | **verified** (`7d314d0` + `dbc6ffc`; reviewer GLM-5.3-Flash, PASS) |
| **B** | `12-ual5-window.md` (blueprint) + `15-…` (B1) + `17-…` (B2) + `18-…` (B3) + `19-…` (B4) | Ring-3 window over the native compositor (`Client::User`, the blit path, `USER_WINDOW_OK`). | `USER_WINDOW_OK` in `smoke-user`; `desktoptest` asserts pixels. | **B1–B4 verified** (`b94ed09`/`612a9d0`, `c0d99c0`/`fc45164`/`9fff4e2`, `8cf4ae5`/`1a11e59`, `6632252`). B4's review landed (MiniMax-M3.1-Flash): **PASS** — 0 F1, 0 F2, 6 F3; the only F3 worth acting on (**F3-1**: the harness's framebuffer gate accepted height **596** while the kernel's compositor refuses **< 600**) is **closed** at `ce336ce`. **B2d** (B2c's three F3 follow-ups, brief `34`) is **not implementation-ready**: its cross-review landed (**PASS-WITH-FIXES, 0 F1 / 4 F2 / 7 F3**) and the two open choices are settled by **D-29** (the handoff clear is **below the band only**; the glyph scale becomes a **thin call** into `mmpolicy`) ⇒ the packet must be **rewritten**, re-reviewed, then implemented. |
| **G** | `31-ual10-gpui-shaped-api.md` | **UAL-10 — the GPUI-shaped ring-3 API**: a `no_std` ring-3 widget toolkit with GPUI's vocabulary (`Application` / `Window` / `Element` / `Context` / `Entity`) over the **live** syscall substrate (`gfx_surface_*` 33–36, `gfx_window_*` 37–39, `key_read` 30) and the project's own native compositor. It is **GPUI-*shaped*, not upstream-compatible** (**D-1**, `docs/wm.md:42-45`) — upstream GPUI needs GL 3.3+ and the GMA950 has GL 2.1 with no Vulkan. | A ring-3 crate (`user/gpui/`) builds for `x86_64-unknown-none` and paints through the existing surface + window syscalls; the host-side compile gate is wired; **no new syscall number**. | **packet amended and cross-reviewed twice; every finding closed** (`5397caa` → `5a26bb8` → `ce336ce`; MiniMax-M3.1-Flash, PASS-WITH-FIXES, then 16 further findings on the fixes). **G1 is in flight**, behind the **U4c** amendment below. |
| **U4c** | `39-gfx-surface-release-before-map.md` | **D-27** — `gfx_surface_unmap` (**36**) releases a surface **whether or not it was mapped**. G1's author stopped with a genuine STOP: a surface created and **never** mapped could not be released at all (only its owner's death freed it), so the packet's §11 cleanup contract was **not implementable**. The operator settled the question and wrote this brief. | A created-but-never-mapped surface unmap returns **0**; the same handle again returns **`EINVAL`**; a stale handle still fails closed. | **in flight** (Kimi K3.1 Pro) — the amendment and **G1** are **two commits**, by the same agent, in that order. |
| **H2** | `33-ual5-host-gate-ring3-builds.md` | Close the **host-gate hole**: seven ring-3 crates (`user/shell`, `user/edit`, `user/logger`, `user/net`, `user/git`, `user/desktop`, `user/stdhello`) are **standalone workspaces** that `cargo xtask check` compiled **none** of, so a ring-3 compile error surfaced only as a failed boot inside the operator's exclusive Docker/QEMU lane. One shared ring-3 builder (the `RUSTFLAGS` were repeated in six places), the seven crates in the check, a pinned host test, and an injected-error proof that the gate goes red. | `cargo xtask check` compiles every ring-3 crate for `x86_64-unknown-none`; an injected compile error turns it **red**; the produced ELFs are **byte-identical** to the pre-refactor ones. | **landed** (`db76389`, Kimi K3.1 Pro) — the cross-review landed (MiniMax-M3.1-Flash): **PASS-WITH-FIXES, 0 F1 / 1 F2 / 5 F3**; **H2b landed** (`d62a35f`), so a **library-only** crate passes the gate. The F2-1 (the `user/git` format exclusion is **crate-scoped, not drift-scoped**) and the five F3s are **queued for Kimi**; **H2b's** own review added two F2s (the library path's success check is **unpinned**; the pinned-list test compares only crate **names**, never the `Some`/`None` shape) and five F3s. The execution packet is **being written** (`42-…`). |
| **D1b** | `36-d1-f2-surface-band-bound.md` | Close D1's **F2-1**: the surface band's **cumulative span** is never reclaimed, so repeated full-screen map/unmap cycles burn the unreclaimable parent-frame inventory and **permanently wedge** the process (`TableLimit` → `ENOMEM` while the policy still admits the request). Bound the band at **16 MiB** (`MAX_SURFACE_SPAN_BYTES` — four full-screen surface lifetimes), enforce it **in `mmpolicy`** with a monotone high-water mark on `VmaSet`, re-derive `MAX_TABLE_FRAMES_PER_PROCESS` from it (**11**), reconcile the kernel's `mm.surface_next` into **one** source of truth, and close D1's remaining **F3s** (the wrong stack-margin figure, the unpinned kernel-side array length, the unpinned `TableLimit`/`NoFrames` variants). | `cargo test -p mmpolicy` and `cargo test -p xtask` green; the **unmapping-does-not-rewind** regression test is present; every named mutation turns the suite red; a cross-review records the verdict. | **landed** (`cd295cb`, Kimi K3.1 Pro) — the cross-review landed (MiniMax-M3.1-Flash): **PASS-WITH-FIXES, 0 F1 / 1 F2 / 3 F3**; the **F2-1** (the stack-budget figure was a max over per-function sums, not a chain sum, so the delivered 4,336 B / 26.46 % was false) is **closed** by `752af2b` — the real chains were measured (worst **4,632 B = 28.27 %**; **STOP 6 does not fire**; tightest margin 283 B). The fix's **own** review is **in flight**. Decision: **D-21**. |
| **C** | `30-ual6-8-input-timers-threads.md` + `37-ual6-ring3-input-events.md` | UAL-6 unified ring-3 input, UAL-7 timers and frame pacing, UAL-8 threads + TLS. | Per-sub-stage gates in the brief. | **UAL-6 landed** (`2e32c44`, `dc2a7b8`, `07cc21e` — the event service and `gfx_event_read` **40**, the bounded `gfx_wait_event` **41**), **runtime-proven** by the operator (`smoke-user` exit 0: `USER_EVENT_WAITING` → `sendkey a` → `USER_EVENT_OK`), and **cross-reviewed** (MiniMax-M3.1-Flash): **PASS-WITH-FIXES, 0 F1 / 1 F2 / 7 F3** — the F2-1 is **closed** by the operator's mutated-vs-control lane; the F3 fixes are **in flight**. **UAL-7 is D5a** (one slice, not two — D-15/D-18/D-24). **UAL-8 is D6** and must also remove `"singlethread": true`; its packet is being written (`41-…`). |
| **D** | `20-std-port-s1.md` (+ `22-…` D2, `23-…` D3, `25-…` D3b, `26-…` D1, `28-…` D4, `35-…` D5a+UAL-7, `41-…` D6+UAL-8) | The real `std` runtime: page-cap raise, `sys/io/error/reemplazo`, TLS key backend, random backend, mapping-backed allocator, clocks/fs/args, threads/TLS/futex. | A ring-3 binary linked against the patched `std` runs `format!`, allocates, writes, reads. | **D2, D3, D3b, D1, D1b, D4 verified** (D4's one F2 closed by `b30ae5b` and **re-reviewed closed** ⇒ D4 verified). **D5a + UAL-7** is next: the packet was **rewritten** (`5a26bb8`) after its first review **FAILED**; the rewrite's review **FAILED** again (**F1 × 1, F2 × 3, F3 × 6**), the corrections are committed, and the **third** review is **in flight**. **D6 + UAL-8**'s packet is **being written** (`41-…`). |
| **E** | `40-port1-architecture-boundary.md` | PORT-1's remainder: the x86-64 entry/paging/exception/context/syscall layer as a neutral boundary. | The smoke lanes are unchanged; the boundary is testable in isolation. | not started (one slice landed) |
| **F** | `90-verification-matrix.md` | The operator-owned verification matrix and the real-hardware validation list. | Every lane green, no leftover container. | available now |

**A finished stage's detail is not repeated here.** The verdict, the commit and
the reviewer are one line; the evidence lives in the **commit message**, in
`docs/roadmap.md` and in `docs/agent-briefs/00-current-state.md`'s *Landed and
verified* table. Only **open** work is expanded (see the **D1b**, **G**,
**U4c**, **H2**, **C** and **D** rows).

## What is deliberately *not* a stage

- **Physical install over Debian** — blocked until the human explicitly
  confirms. No stage, no brief, no automation.
- **A real GitHub push, a real AI provider, `netinstall-real`** — they need
  credentials or a published `payload.tar`. They are listed in
  `00-current-state.md` under *Blocked*.
