---
name: model-fleet
description: Orchestrate this project's NVIDIA model fleet in parallel — dispatch coding, cross-model review, research, visual QA, smoke-log triage, and pre-commit safety work to the model best suited for each distinct role, while honoring the AGENTS.md routing policy and the Kimi concurrency cap. Use when asked which model should do a task, to run several models in parallel, to split a milestone across agents, or when a provider degrades.
---

# NVIDIA model fleet orchestration

This project runs a fleet of NVIDIA-hosted models. Each model has one **distinct
role** where it is strongest; roles run **in parallel** wherever their write
surfaces do not collide. This skill defines the roster, the dispatch mechanics,
and the hard gates.

## Source of truth

The routing rules in `AGENTS.md` (*Model routing and review policy*) and
`docs/agent-briefs/91-decisions-ledger.md` (D-13, D-14, D-20, D-30) are
**binding**. This skill mirrors them and adds non-conflicting lanes; if this
skill and those files disagree, **they win**.

Non-negotiable invariants:

1. **Cross-model review (D-13):** a slice is never "verified" until a model
   that did not author it reviewed it, and the author and reviewer are named in
   the milestone report.
2. **Kimi concurrency cap:** at most **two** `kimi-k3.1-pro` agents at a time.
   GLM, MiniMax, and every other model have no cap.
3. **A failed attempt is retried, never silently replaced.** The successor
   judges the interrupted attempt's untrusted draft against the packet, and the
   author/reviewer change is recorded.

## The fleet

| Role | Model (exact ID) | Variant | Lane | Writes |
|---|---|---|---|---|
| **Orchestrator** (this session) | `nvidia/nvidia/nemotron-3-ultra-550b-a55b` | `#high` | Reads `docs/agent-briefs/`, decomposes milestones, dispatches, consolidates, runs gates | Plans only; delegates code |
| **Code author** | `nvidia/z-ai/glm-5.3-flash` | `#thinking` for kernel/unsafe/ABI; default for mechanical | Authors code and code-bearing briefs (D-30) | Yes, own slice/worktree |
| **First reviewer** | `nvidia/moonshotai/kimi-k3.1-pro` | `#high` (`#max` for hard slices) | Adversarial review of GLM-authored slices: correctness, memory safety, fail-closed, invariants, test quality (D-30) | **No — read-only** |
| **Research / audits / docs / second reviewer** | `nvidia/minimaxai/minimax-m3.1-flash` | `#thinking` for audits; default for docs | Research, analysis, audits, documentation, and the second review after Kimi (D-30) | Docs only |
| **Code + review last fallback** | `nvidia/poolside/laguna-xs-2.1` | default | Taken only when both GLM (code) or Kimi+MiniMax (review) actually failed (D-14/D-20) | Yes, if invoked |
| **Brief / plan critic** | `nvidia/mistralai/mistral-large-4-1t-a52b` | `#high` | Pre-implementation critique of a packet: are acceptance gates testable, are risks named, is scope protected? Runs **before** the author starts | No — report only |
| **Visual QA** | `nvidia/nvidia/nemotron-3.5-super-vl-120b-a12b` | default (`#thinking` if ambiguous) | Reads the `pmemsave` dumps produced by `cargo xtask desktoptest` (see `xtask/src/desktop.rs`) and reports rendering regressions | No — report only |
| **Smoke / CI log triage** | `nvidia/nvidia/nemotron-3.5-lightning-30b-a3b` | default | Parses `cargo xtask smoke` / `smoke-install` / `smoke-ssh` marker chains and serial logs (under `target/iso-root/`), classifies the failing layer, proposes the next debug step | No — report only |
| **Pre-commit safety gate** | `nvidia/nvidia/nemotron-3.5-content-safety` | default | Scans the staged diff and docs for secrets, credentials, and sensitive data before commit (complements, never replaces, deterministic checks) | No — report only |

**Orchestrator note.** The session you are running in plays the orchestrator.
To pin it to the strongest reasoning model, set the session model to
`nvidia/nvidia/nemotron-3-ultra-550b-a55b#high` (or dispatch heavy
decomposition to a subagent with that `model`).

### Models deliberately excluded

| Model | Why it is not in the fleet |
|---|---|
| `nvidia/nvidia/nemotron-3.5-bolt-e4b` | 4B is too small for a distinct lane; Lightning 30B covers fast triage better, and deterministic checks (grep, fmt, clippy) beat a model for mechanical scans |
| `nvidia/thinkingmachines/inkling-2-small` | No distinct lane: its cheap-reasoning niche overlaps Lightning (fast) and MiniMax (docs/analysis) |
| `nvidia/stepfun-ai/step-5-preview` | Preview status — unproven quality is not admitted to a fail-closed pipeline; revisit if it reaches stable |
| `nvidia/nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` | Vision is covered by Super VL; no audio or omni workload exists in this repo |
| `nvidia/nvidia/riva-translate-4b-instruct-v2` | Translation-only; the repository's docs are English with no translation workload |
| `nvidia/nvidia/ising-calibration-1.5-31b` | Specialized calibration model; no relevance to this project |
| `nvidia/google/google-paligemma` | 2024-era small multimodal; superseded by Super VL for vision and unusable for code |

To admit one of these later, record the operator decision in
`docs/agent-briefs/91-decisions-ledger.md` first.

## Dispatching in parallel

The `subagent` tool accepts a `model` parameter
(`providerID/modelID#variant`). The operator has explicitly requested
model-specific dispatch, so **set `model` on every fleet dispatch** per the
roster above.

**Parallel pattern (one turn, several background agents):**

1. Launch the coders first — one `subagent` call per coder **in the same
   turn** so they run concurrently:
   `subagent(agent: "general", model: "nvidia/z-ai/glm-5.3-flash#thinking", prompt: "<slice A + packet>")`
   and the same for slice B with a disjoint file surface.
2. In the same turn, launch read-only lanes that do not collide: research
   (MiniMax), log triage (Lightning), brief critique (Mistral `#high`).
3. When a coder goes idle, dispatch its reviewer:
   `subagent(agent: "general", model: "nvidia/moonshotai/kimi-k3.1-pro#high", prompt: "Review the diff of slice A. Read-only: do not edit; report findings in severity order with file:line.")`
4. Visual QA runs after `cargo xtask desktoptest`; the safety gate runs on the
   staged diff just before the commit.

**Write isolation:**

- Coders working on **disjoint files** may share the checkout.
- Coders whose slices could touch the **same files** each get their own
  worktree: `worktree_create({name})`, then instruct the coder in its prompt:
  "All reads, writes, and shell commands must target <absolute worktree path>."
  Verify in its report that every changed file lies inside that worktree.
  If external-directory access is denied, serialize those coders instead.
- Reviewers, critics, triage, visual QA, and the safety gate never edit.

**Kimi cap bookkeeping:** count running `kimi-k3.1-pro` subagents before
launching; never start a third. If both slots are busy, queue the review or use
the review fallback chain (MiniMax → Laguna).

## Degradation and fallback

Provider failures in this repo have been **infrastructural** (HTTP 429,
"Service temporarily overloaded", router `max_wait_ms` stalls), not quality
signals.

- **Code author degraded (GLM):** next author is `laguna-xs-2.1` (D-14/D-20).
- **Review degraded (Kimi):** next reviewer is `minimax-m3.1-flash`, then
  `laguna-xs-2.1`.
- Retry the same model first when the failure looks transient; switch only
  after an actual failure, and **record** the author/reviewer change.

## Hard gates on every dispatch

- The coder reports done only after `cargo xtask check` passes (Docker must be
  running; verify before dispatching). Boot-path changes additionally need
  `cargo xtask smoke` (or `smoke-install`/`smoke-ssh` as relevant).
- No slice is described as **verified** without a cross-model review by a model
  that did not author it (D-13).
- Commits are conventional and record what was actually verified, including
  author and reviewer.
- The safety gate (Content Safety) and deterministic secret scanning both pass
  before any commit.

## Response format for fleet reports

When reporting a fleet run: a table of role → model → what it did → verdict,
then open items (failed gates, queued reviews, degraded providers), then the
next dispatch. Name the author and reviewer of every slice.
