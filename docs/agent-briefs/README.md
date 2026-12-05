# Agent briefs — the working set

**Read this file first.** An agent loads `00-current-state.md` (open work) plus
**one** brief for its stage. Finished work lives in the git history, not here.

The authoritative living roadmap is `docs/roadmap.md`; the briefs are the
execution packets derived from it. When the two disagree, the roadmap wins.

## Brief lifecycle policy (2026-12-04 — the docs are trimmed, keep them trimmed)

- A brief is a **transient working packet**, not an archive. When the slice it
  describes **lands and is cross-reviewed**, the brief is **deleted in the
  next commit** — `git log` is the archive, so nothing is lost.
- One-off evaluations, audits and research reports **do not enter the tree**;
  their conclusions go into the ledger decision or the commit message, the
  report stays in the scratch dir.
- Docs-only commits are limited to the durable records
  (`00-current-state.md`, `91-decisions-ledger.md`, the roadmap) and are
  **batched** — ideally riding along with the code commit they describe.
  Target: **≤ 1 docs commit per milestone**.
- A new brief file is created only for a **multi-session slice**. Single-PR
  work carries its acceptance gate in the commit message.
- Budgets: a brief ≤ 400 lines (exception: the open GPUI packet `31`); the
  ledger grows only by decisions; `00-current-state.md` ≤ 120 lines.

## Operating rules

**Do not duplicate them here** — read `AGENTS.md` (§ Workflow, § Model routing
and review policy, § The model fleet, § Documentation policy). They are the
law; this file used to repeat them and the copies drifted (the 2026-12-04
skill-vs-AGENTS.md contradiction, and the 2026-12-05 dedup that revealed the
fail-closed rule lived only here — it moved to AGENTS.md).

## The stage map — OPEN stages only

Finished stages are **one line** in `git log` and in the ledger; their briefs
are deleted. Only open work is listed:

| Stage | Brief | Goal | Gate | State |
|---|---|---|---|---|
| **D1b-F1** | (spec in the dispatch + `00-current-state.md`) | The TLS handshake on a dedicated 64 KiB kernel stack (`bigstack.rs`); then F2-1 (IRQ guard), F2-2 (release-derived stack gate), F3-2 (record fix). | `cargo xtask check` 0; mutation proofs; Kimi cross-review. | **in flight** (Laguna XS 2.1) |
| **TABSHELL (D-40)** | (the D-40 plan; briefs per-slice) | F1-0: ring-3 supervisor + real `Exit` + PCB slot recycling + keyboard focus; then F1: the tab shell (launcher tab, open/close = spawn/kill, crash closes only the tab) on `user-gpui` + windows 37–39 + events 40/41; F2: manifest + `spawn_path` **58** + per-app quotas; F3: browser → editor → agent. | New lane `cargo xtask tabshell` (cell-asserts); smoke lanes stay green or are rewritten with the operator's approval; **G1's 2 F2 + suite hang close first**. | **ratified, not started** |
| **F0 — netinstall without a terminal (D-40)** | (per-slice) | GRUB menu entry (`install.flag`) + the internal diagnostic path; the desktop's terminal tab deleted; `USER_SHELL_OK` deleted; `user/shell` deleted; `user/edit` kept; `SHELL_OK`/`KEYBOARD_OK` keep names with `pmemsave` cell-asserts. | `INST_OK`/`NETINST_OK` semantics identical; a `smoke-install-menu` lane (ratified in D-40's plan); no fail-closed assertion weakened. | **ratified, not started** |
| **D** — the real `std` runtime | `35-std-d5a-ual7-clocks.md` (D5a+UAL-7), `41-std-d6-ual8-threads-tls-futex.md` (D6+UAL-8) | Clocks (42–44), threads/TLS/futex (52–57), then 45–51, then D7/UAL-9 (58–60). D2/D3/D3b/D1/D4 **verified**. | A ring-3 binary linked against the patched `std` runs `format!`, allocates, writes, reads. | **D5a blocked** on packet 35's corrections; **D6's packet** written, uncommitted; threading model **preemptive** (D-33). |
| **G** — the GPUI-shaped API | `31-ual10-gpui-shaped-api.md` | Ring-3 widget toolkit with GPUI's vocabulary over the native compositor. **GPUI-*shaped*, not upstream-compatible** (D-1). | `user/gpui` builds for `x86_64-unknown-none`, paints via syscalls 33–39; `USER_GPUI_OK`. | **G1 landed** (`ebd77f0`); **G2–G5 superseded by the tab-shell gates (D-40)**; G1's 2 F2 + the suite hang close before the shell builds on the crate. |
| **B2d** | `34-ual5-b2c-f3-followups.md` | B2c's follow-ups; the handoff clear is below the band only (D-29). | The corrected packet re-reviewed, then implemented + reviewed. | packet correction r2 in flight (deepseek-free). |
| **H2/H2b fixes** | `42-xtask-host-gate-review-fixes.md` | The host-gate's F2s/F3s (drift-scoped fmt exclusion, RUSTFLAGS multiset, artifact paths). | `cargo xtask check` red on each mutation; byte-identical ELFs. | packet finishing in flight (deepseek-free). |
| **ISA-gate** | (landed as `cd0e4d3`; brief `43-…` deletes when its review lands) | One scanner policy + the kernel ELF scan inside `cargo xtask check`. | Review by Kimi records the verdict. | review in flight. |
| **E** — PORT-1 boundary | (in git history: `40-port1-architecture-boundary.md`, deleted while deferred) | The x86-64 entry/paging/exception/context/syscall layer as a neutral boundary. | The smoke lanes unchanged; the boundary testable in isolation. | not started (deferred; audit §4.3). **D-40: q35 (PORT-5) is the only ratified additional target**; UEFI/AArch64 listed but unratified — no port before per-target ratification. |
| **F** — verification | `90-verification-matrix.md` | The operator-owned lane matrix and the real-hardware list. | Every lane green, no leftover container. | available now |

## What is deliberately *not* a stage

- **Physical install over Debian** — blocked until the human explicitly confirms.
- **A real GitHub push, a real AI provider, `netinstall-real`** — they need
  credentials or a published `payload.tar` (the git test's credentials are
  staged out-of-tree, **D-35** — never in the repository).
