---
name: model-fleet
description: Orchestrate this project's model fleet — NVIDIA models in distinct parallel roles (orchestrating, coding, cross-model review, research, visual QA, smoke-log triage, pre-commit safety) with OpenRouter free/cheap routes as the provider fallback — honoring AGENTS.md, decisions D-13/D-31, and the Kimi concurrency cap. Use when asked which model should do a task, to run several models in parallel, to split a milestone across agents, or when a provider degrades.
---

# Model fleet orchestration — NVIDIA primary, OpenRouter fallback

This project runs a fleet of models behind **one primary provider (NVIDIA)**
and **one backup provider (OpenRouter, free/cheap routes)**. Each model has one
**distinct role** where it is strongest; roles run **in parallel** wherever
their write surfaces do not collide. OpenRouter is used **only** when the
NVIDIA provider degrades — it never replaces a roster role while NVIDIA is
healthy. This skill defines the roster, the fallback routes, the dispatch
mechanics, and the hard gates.

## Source of truth

- The section **"The model fleet — every dispatch goes through it"** in
  `AGENTS.md` is the **binding summary** of this skill: a fresh session that
  reads only `AGENTS.md` still routes correctly. Where this skill and
  `AGENTS.md` or `docs/agent-briefs/91-decisions-ledger.md` disagree, **they
  win — the skill is advisory, the ledger is law.**
- The ledger decisions that govern routing: **D-13** (cross-model review),
  **D-14/D-20** (code chain), **D-30** (GLM authors, Kimi reviews), **D-31**
  (review chain includes GLM; never your own reviewer), **D-32** (OpenRouter
  backup + minimum-budget whitelist).

Non-negotiable invariants:

1. **Cross-model review (D-13):** a slice is never "verified" until a model
   that did not author it reviewed it, and the author and reviewer are named
   in the milestone report.
2. **Never your own reviewer (D-31):** a model never reviews its own work.
   For a GLM-authored slice the review chain therefore skips GLM.
3. **Kimi concurrency cap:** at most **two** `kimi-k3.1-pro` agents at a time.
   GLM, MiniMax, and every other model have no cap.
4. **A failed attempt is retried, never silently replaced.** The successor
   judges the interrupted attempt's untrusted draft against the packet, and
   the author/reviewer change is recorded.
5. **Report every provider failure by name (operator rule, 2026-12-04):**
   whenever an agent fails with HTTP 429, "Service temporarily overloaded", a
   router `max_wait_ms` stall, or "OpenAI Chat stream ended without
   finish_reason", say **which model failed — name and exact ID — in the same
   turn**, together with the fallback actually taken. A silent retry hides the
   only signal that tells the operator whether to wait, switch, or reduce
   concurrency.

## The fleet (NVIDIA — the primary roster)

| Role | Model (exact ID) | Variant | Lane | Writes |
|---|---|---|---|---|
| **Orchestrator** (this session) | `nvidia/nvidia/nemotron-3-ultra-550b-a55b` | `#high` | Reads `docs/agent-briefs/`, decomposes milestones, dispatches, consolidates, runs gates | Plans only; delegates code |
| **Code author** | `nvidia/z-ai/glm-5.3-flash` | `#thinking` for kernel/unsafe/ABI; default for mechanical | Authors code and code-bearing briefs (D-30) | Yes, own slice/worktree |
| **First reviewer** | `nvidia/moonshotai/kimi-k3.1-pro` | `#high` (`#max` for hard slices) | Adversarial review of GLM-authored slices: correctness, memory safety, fail-closed, invariants, test quality (D-30) | **No — read-only** |
| **Research / audits / docs / second reviewer** | `nvidia/minimaxai/minimax-m3.1-flash` | `#thinking` for audits; default for docs | Research, analysis, audits, documentation, and the review after Kimi (D-30/D-31) | Docs only |
| **Code + review last fallback** | `nvidia/poolside/laguna-xs-2.1` | default | Taken only when the chain above actually failed (D-14/D-20/D-31) | Yes, if invoked |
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
3. When a coder goes idle, dispatch its reviewer — **checking eligibility
   first**: the reviewer must not be the author (D-13/D-31). For a
   GLM-authored slice: Kimi, else MiniMax, else Laguna (GLM is ineligible):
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
launching; never start a third. If both slots are busy, queue the review or
take the next eligible step of the review chain (**GLM if it is not the
author → MiniMax → Laguna**).

## Degradation and fallback

Provider failures in this repo have been **infrastructural** (HTTP 429,
"Service temporarily overloaded", router `max_wait_ms` stalls, "OpenAI Chat
stream ended without finish_reason"), not quality signals.

### Level 1 — within NVIDIA (binding chains, D-14/D-20/D-31)

- **Code author degraded (GLM):** next author is `laguna-xs-2.1`.
- **Review degraded (Kimi):** next reviewer is `glm-5.3-flash`, then
  `minimax-m3.1-flash`, then `laguna-xs-2.1` — **skipping any model that
  authored the slice** (a GLM-authored slice goes Kimi → MiniMax → Laguna).
- Retry the same model first when the failure looks transient; switch only
  after an actual failure, and **record** the author/reviewer change.

### Level 2 — OpenRouter fallback (backup provider, D-32)

Use OpenRouter **only** when the NVIDIA route for a role actually failed (or
the operator asks for it), and only within the **minimum-budget whitelist**
(D-32): `:free` routes first, paid routes with **output ≤ $0.50 / 1M tokens**.

**Prerequisite:** the OpenRouter credential must be configured
(`OPENROUTER_API_KEY` / provider settings). A missing credential is reported
**by name** like any other provider failure (invariant 5) — never retried
silently.

| Role | OpenRouter route (exact ID) | in→out $/M |
|---|---|---|
| Orchestrator | `openrouter/nvidia/nemotron-3-ultra-550b-a55b:free` (paid alt: `openrouter/nvidia/nemotron-3-ultra-550b-a55b`) | 0 (0.50→2.15) |
| Smoke / CI log triage | `openrouter/nvidia/nemotron-3.5-lightning:free` (paid alt: `openrouter/nvidia/nemotron-3.5-lightning`) | 0 (0.06→0.16) |
| Visual QA | `openrouter/nvidia/nemotron-3.5-super-vl:free` (paid alt: `openrouter/nvidia/nemotron-3.5-super-vl`) | 0 (0.15→0.47) |
| Research / audits / docs / second reviewer | `openrouter/minimax/minimax-m3.1-flash` | 0.075→0.30 |
| Triage alternates | `openrouter/deepseek/deepseek-v4.1-flash-1017` · `openrouter/openai/gpt-oss-120b` · `openrouter/qwen/qwen3.8-flash` | →0.20 · →0.19 · →0.47 |
| Triage alternate (Google open models) | `openrouter/google/gemma-4-26b-a4b-it:free` · `openrouter/google/gemma-4-31b-it:free` — paid backups also within whitelist: `openrouter/google/gemma-4-26b-a4b-it` (→0.30), `openrouter/google/gemma-4-31b-it` (→0.40) — **❌ verified failing upstream 2026-12-04, unavailable (see status below)** | 0 (paid →0.30 / →0.40) |
| Safety-gate backup | `openrouter/meta-llama/llama-guard-4-12b` (purpose-built guard, paid — free routes are not used for gates) | 0.18→0.18 |

**Operational status — verified by real dispatches on 2026-12-04 (no credits spent):**

- ✅ **Working:** `openrouter/nvidia/nemotron-3-ultra-550b-a55b:free` (orchestrator),
  `openrouter/nvidia/nemotron-3.5-lightning:free` (triage) and
  `openrouter/nvidia/nemotron-3.5-super-vl:free` (visual QA) — each answered a
  real dispatch. **Level 2 today is these three routes only.**
- ❌ **Failing upstream:** `openrouter/google/gemma-4-26b-a4b-it:free` and
  `openrouter/google/gemma-4-31b-it:free` returned "Provider returned error"
  after 11 retries each — treat as **unavailable** until OpenRouter's free
  tier serves them again; do not retry past ~3 attempts before reporting.
- 🔒 **Paid routes are currently inaccessible:** the OpenRouter account holds
  no usable credits (a `openrouter/minimax/minimax-m3.1-flash` dispatch was
  rejected: *"can only afford 66272 of 256000 tokens"*). Until the account is
  topped up at `openrouter.ai/settings/credits`, a paid-route dispatch is
  expected to fail on credits — report that by name (invariant 5) instead of
  retrying.

**Budget exceptions — binding fleet roles only, recorded in D-32:**

- **Brief critic:** `openrouter/mistralai/mistral-large-4-0` (→2.10 — the
  same model as the roster; report-only, so output volume is tiny).
- **Code author:** `openrouter/z-ai/glm-5.3-flashx` (→1.25 — same family;
  only when both GLM and Laguna on NVIDIA are unavailable).
- **Reviewer:** there is **no** budget Kimi route on OpenRouter —
  `openrouter/moonshotai/kimi-k3` costs →16.00 output and is **forbidden by
  D-32**; when the whole NVIDIA review chain fails, the OpenRouter reviewer
  is **MiniMax** (0.30), respecting the D-31 order and the author-≠-reviewer
  invariant.

**Forbidden by budget (D-32):** Kimi via OpenRouter, and all Claude / GPT /
Gemini premium models.

**`:free` caveat:** free routes are rate-limited and queued — fine for triage,
visual QA, and light orchestration; never the only path when a gate's timing
depends on it. The hard gates themselves (`cargo xtask check`, the smokes) are
deterministic and model-independent.

## Hard gates on every dispatch

- The coder reports done only after `cargo xtask check` passes (Docker must be
  running; verify before dispatching). Boot-path changes additionally need
  `cargo xtask smoke` (or `smoke-install`/`smoke-ssh` as relevant).
- No slice is described as **verified** without a cross-model review by a model
  that did not author it (D-13/D-31).
- Commits are conventional and record what was actually verified, including
  author and reviewer.
- The safety gate (Content Safety) and deterministic secret scanning both pass
  before any commit.

## Response format for fleet reports

When reporting a fleet run: a table of role → provider/model → what it did →
verdict, then open items (failed gates, queued reviews, degraded providers —
**named with exact IDs per invariant 5**), then the next dispatch. Name the
author and reviewer of every slice.
