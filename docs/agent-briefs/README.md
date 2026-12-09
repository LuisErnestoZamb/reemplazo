# Agent briefs — the working set

**Read this file first.** An agent loads the **open GitHub issues** (open work —
the `00-current-state.md` ledger was retired on 2026-12-09, issue #18) plus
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
  (`91-decisions-ledger.md`, the roadmap) and are
  **batched** — ideally riding along with the code commit they describe.
  Target: **≤ 1 docs commit per milestone**.
- A new brief file is created only for a **multi-session slice**. Single-PR
  work carries its acceptance gate in the commit message.
- Budgets: a brief ≤ 400 lines; the ledger grows only by decisions.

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
| **TABSHELL (D-40)** | (brief 44 deleted — its open work is **issue #12**) | F1-0: ring-3 supervisor + real `Exit` + PCB slot recycling + keyboard focus; then F1: the tab shell (launcher tab, open/close = spawn/kill, crash closes only the tab) on `user-gpui` + windows 37–39 + events 40/41; F2: manifest + `spawn_path` **61** (`docs/syscall-abi.md` live truth; 58 reserved) + per-app quotas; F3: editor → agent (browser removed by operator). | Lane `cargo xtask tabshell` green; smoke lanes stay green or are rewritten with the operator's approval. | **F1 landed; F2/F3 = issue #12** |
| **E** — PORT-1 boundary | (in git history: `40-port1-architecture-boundary.md`, deleted while deferred) | The x86-64 entry/paging/exception/context/syscall layer as a neutral boundary. | The smoke lanes unchanged; the boundary testable in isolation. | not started (deferred; audit §4.3). **D-40: q35 (PORT-5) is the only ratified additional target**; UEFI/AArch64 listed but unratified — no port before per-target ratification. |
| **F** — verification | `90-verification-matrix.md` | The operator-owned lane matrix and the real-hardware list. | Every lane green, no leftover container. | available now |

## What is deliberately *not* a stage

- **Physical install over Debian** — blocked until the human explicitly confirms.
- **A real GitHub push, a real AI provider, `netinstall-real`** — they need
  credentials or a published `payload.tar` (the git test's credentials are
  staged out-of-tree, **D-35** — never in the repository).


### Recently landed — briefs deleted (2026-12-08; `git log` is the archive)

| Stage | What landed | Residuals tracked in |
|---|---|---|
| **D1b-F1** | `bigstack.rs` canary + F2-1 (`91d1881`/`c7c4e76`), F2-2 release-derived stack gate (`74f37fb`), F3-2 (`50f26cb`) | issue #8 (battery/review) |
| **F0 — netinstall** | GRUB `install.flag` entry + `netinstall_flag_boot` + smoke-install extension (`62c3bb8`/`47bfeaf`/`fb196d6`), reviewed | issue #8 |
| **D — std runtime** | Clocks 42–44, D5b 45–51, threads/TLS/futex 52–57, patch 0007 + `singlethread` removed (`6541f60`), stdio/TLS 0008 (`e78e227`) | issues #2 (spawn abort), #5 (probe), #9 (plan prose) |
| **G — GPUI API** | G1 fixes + G2 + G3 + G4 + G5 code (commits `a8c88d4`…`357e45a`), pixel gates | issue #8 (lane battery) |
| **B2d** | Packet 34 rewritten (D-29) + implemented (`caedaa4`/`7688b7e`/`f1f0844`) | issue #8 |
| **H2/H2b fixes** | Drift-scoped fmt + ELF gate (`b2890e7`/`157f9d9`) | — |
| **ISA-gate** | Landed as `cd0e4d3` (earlier milestone) | — |
| **Briefs 44/45/52 (tabshell F1, fan/mouse findings, visual p2)** | Tabshell F1 + lane green; fan/mouse hardware findings (mouse confirmed on silicon) + visual part 2 (I1-I4 + AA/widgets) all landed and cross-reviewed. | issues #10 (fan write path), #12 (tabshell F2/F3), #15 (pointer routing) |
| **Hardware automation / appletouch / userland split / ssh-sockets / visual p1 / F0 packets** | Landed across 2026-11-21…12-08 | issues #1 (netlog sky2), #7 (worktrees), #10 (fan/P-states) |


## What is deliberately *not* a stage

- **Physical install over Debian** — blocked until the human explicitly confirms.
- **A real GitHub push, a real AI provider, `netinstall-real`** — they need
  credentials or a published `payload.tar` (the git test's credentials are
  staged out-of-tree, **D-35** — never in the repository).
