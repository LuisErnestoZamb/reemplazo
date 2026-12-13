---
name: model-fleet
description: Orchestrate this project's model fleet — NVIDIA models in parallel lanes (orchestrating, coding, first-line review, research, visual QA, smoke-log triage, enforced pre-commit safety) with OpenRouter/OpenCode fallback routes — honoring AGENTS.md, decisions D-13/D-31/D-43/D-45, and the Kimi concurrency cap. Use when asked which model should do a task, to run several models in parallel, to split a milestone across agents, or when a provider degrades.
---

# Model fleet orchestration — NVIDIA primary, multi-provider fallback

This project runs a fleet behind **NVIDIA as the primary provider**, with
**OpenRouter/OpenCode as fallback providers**. Models fill operational lanes;
the first-line review slot is a pool assigned at dispatch (D-43 M2). Lanes run
**in parallel** wherever their write surfaces do not collide. Fallback routes
are used only after the higher-priority provider route fails. This skill
defines the roster, chains, dispatch mechanics, and hard gates.

## Source of truth

- The section **"The model fleet — every dispatch goes through it"** in
  `AGENTS.md` is the **binding summary** of this skill: a fresh session that
  reads only `AGENTS.md` still routes correctly. Where this skill and
  `AGENTS.md` or `docs/agent-briefs/91-decisions-ledger.md` disagree, **they
  win — the skill is advisory, the ledger is law.**
- The ledger decisions that govern routing: **D-13** (cross-model review),
  **D-14/D-20/D-30/D-32/D-34/D-36/D-39** (code chain), **D-31** (review chain
  and author eligibility), **D-41** (commissioned real-git lane), **D-43**
  (reviewer pool, lane isolation, worktrees, enforced safety gate), and
  **D-45** (push only at verified milestones).

Non-negotiable invariants:

1. **Cross-model review (D-13):** a slice is never "verified" until a model
   that did not author it reviewed it, and the author and reviewer are named
   in the milestone report.
2. **Never your own reviewer (D-31/D-43 M2):** a model never reviews its own
   work or work from its own model family. A GLM-authored slice skips GLM in
   the review chain.
3. **Kimi concurrency cap:** at most **two** `kimi-k3.1-pro` agents at a time.
   GLM, MiniMax, and every other model have no cap.
4. **A failed attempt is retried or immediately routed to an eligible
   successor, never silently replaced.** The successor judges the failed
   attempt's untrusted draft against the packet, and the author/reviewer
   change is recorded. D-43 M1 makes the fallback automatic and same-turn,
   with at most two chain hops.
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
| **Code author** | `nvidia/z-ai/glm-5.3-flash` | `#thinking` for kernel/unsafe/ABI; default for mechanical | Authors code and code-bearing briefs (D-30); fallback chain below | Yes — own worktree |
| **First-line reviewer pool — Kimi** | `nvidia/moonshotai/kimi-k3.1-pro` | `#high` (`#max` for hard slices) | Pool assigned at dispatch after a health probe; correctness, memory safety, fail-closed, invariants, tests (D-31/D-43 M2) | **No — read-only** |
| **First-line reviewer pool — MiniMax** | `nvidia/minimaxai/minimax-m3.1-flash` | `#thinking` for audits; default | Eligible pool member; author-family exclusion still applies (D-31/D-43 M2) | **No — read-only** |
| **First-line reviewer pool — GLM as reviewer** | `nvidia/z-ai/glm-5.3-flash` | default | Eligible only when the GLM family did not author the slice (D-31/D-43 M2) | **No — read-only** |
| **Research / audits / docs** | `nvidia/minimaxai/minimax-m3.1-flash` | `#thinking` for audits; default for docs | Research, analysis, audits, and documentation (D-30) | Docs only |
| **Code + review last fallback** | `nvidia/poolside/laguna-xs-2.1` | default | Taken only when the chain above actually failed (D-14/D-20/D-31) | Yes, if invoked |
| **Brief / plan critic** | `nvidia/mistralai/mistral-large-4-1t-a52b` | `#high` | Pre-implementation critique of a packet: are acceptance gates testable, are risks named, is scope protected? Runs **before** the author starts | No — report only |
| **Visual QA** | `nvidia/nvidia/nemotron-3.5-super-vl-120b-a12b` | default (`#thinking` if ambiguous) | Reads the `pmemsave` dumps produced by `cargo xtask desktoptest` (see `xtask/src/desktop.rs`) and reports rendering regressions | No — report only |
| **Smoke / CI log triage** | `nvidia/nvidia/nemotron-3.5-lightning-30b-a3b` | default | Parses `cargo xtask smoke` / `smoke-install` / `smoke-ssh` marker chains and serial logs (under `target/iso-root/`), classifies the failing layer, proposes the next debug step | No — report only |
| **Enforced pre-commit safety gate** | `nvidia/nvidia/nemotron-3.5-content-safety` | default | Blocking scan of every staged diff for secrets, credentials, and sensitive data (D-43 M7) | No — report only |

**First-line review is a pool, not a serial queue (D-43 M2).** Kimi is the
first reviewer in the D-31 chain, but assign Kimi, MiniMax, or
GLM-as-reviewer at dispatch after a health probe. Apply D-31's author-family
exclusion and keep the Kimi cap at ×2. Kernel/unsafe/ABI slices get a
two-layer parallel review: one reviewer attacks memory/unsafe/ABI and another
attacks semantics/tests.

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
   turn**, each in its own worktree:
   `subagent(agent: "general", model: "nvidia/z-ai/glm-5.3-flash#thinking", prompt: "<slice A + packet>; all work targets <absolute worktree path>")`.
2. In the same turn, launch read-only lanes that do not collide: research
   (MiniMax), log triage (Lightning), brief critique (Mistral `#high`).
3. When a coder goes idle, select an eligible reviewer from the D-43 M2
   pool after a health probe; apply D-31's author-family exclusion. Use two
   parallel reviewers for kernel/unsafe/ABI slices.
4. Visual QA runs after `cargo xtask desktoptest`; the content-safety gate
   runs on the staged diff immediately before the commit and blocks landing
   on failure (D-43 M7).

**Write isolation:**

- Give **every coder its own worktree by default** (D-43 M6):
  `worktree_create({name})`, then put the absolute path in its prompt:
  "All reads, writes, and shell commands must target <absolute worktree path>."
  Verify in its report that every changed file lies inside that worktree.
  If external-directory access is denied, serialize those coders instead.
- The D-43 M3 one-lane/one-module split is **in flight**: `xtask/src/main.rs`
  keeps dispatch and shared helpers move to a shared module. Sequence agents
  that must edit the same file (D-28).
- Reviewers, critics, triage, visual QA, and the safety gate never edit.

**Lane isolation (D-43 M4):** exclusivity is **per lane**, not global.
Different lanes may run concurrently; a second run of the same lane fails
closed. Use each lane's port range, lock file, and container/VM names, and
reap every container and VM on every exit path.

**Kimi cap bookkeeping:** count running `kimi-k3.1-pro` subagents before
launching; never start a third. If both slots are busy, assign another
eligible pool member; queue only when no eligible pool member is healthy.

**Re-review scope (D-43 item 8):** review the fix delta plus the invariants
it can affect. A closed F3 is not re-attacked unless the fix touched the same
region as the F1/F2.

## Degradation and fallback

Provider failures in this repo have been **infrastructural** (HTTP 429,
"Service temporarily overloaded", router `max_wait_ms` stalls, "OpenAI Chat
stream ended without finish_reason"), not quality signals.

### Binding chains

**Code chain (D-14/D-20/D-30/D-32/D-34/D-36/D-39):**
`nvidia/z-ai/glm-5.3-flash` → `nvidia/poolside/laguna-xs-2.1` →
`openrouter/z-ai/glm-5.3-flashx` (small contexts only, D-32) →
`opencode-go/glm-5.3-flash` (exceptional; only after NVIDIA GLM, Laguna, and
OpenRouter are exhausted, D-34) → DeepSeek pair:
`opencode/deepseek-v4.1-flash-free` first while quota remains (D-36), then
`opencode-go/deepseek-v4.1-flash` (DeepSeek V4.1 Flash 1017) when necessary
(D-39). The other admitted free `opencode` routes remain available for
docs/code fallback, triage, and visual QA (D-36).

**Review chain (D-31):** **Kimi → GLM → MiniMax → Laguna**, skipping the
author or the author's model family. A GLM-authored slice therefore walks
**Kimi → MiniMax → Laguna**. D-43 M2 assigns a healthy, eligible member of
the three-model pool at dispatch; this chain is the failure order.

**Fallback timing (D-43 M1):** on HTTP 429, "Service temporarily overloaded",
`max_wait_ms`, or stream truncation, walk the applicable chain **immediately
in the same turn**; do not manually re-dispatch or stack retries on a dead
provider. Name every failed hop by exact ID in that turn; after at most **two
chain hops**, report the error and fallback taken. The successor judges the
failed attempt's draft as untrusted (D-20).

### Backup-provider routes (D-32/D-34/D-36/D-39/D-41)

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
| Research / audits / docs / reviewer | `openrouter/minimax/minimax-m3.1-flash` | 0.075→0.30 |
| Triage alternates | `openrouter/deepseek/deepseek-v4.1-flash-1017` · `openrouter/openai/gpt-oss-120b` · `openrouter/qwen/qwen3.8-flash` | →0.20 · →0.19 · →0.47 |
| Triage alternate (Google open models) | `openrouter/google/gemma-4-26b-a4b-it:free` · `openrouter/google/gemma-4-31b-it:free` — paid backups also within whitelist: `openrouter/google/gemma-4-26b-a4b-it` (→0.30), `openrouter/google/gemma-4-31b-it` (→0.40) — **❌ verified failing upstream 2026-12-04, unavailable (see status below)** | 0 (paid →0.30 / →0.40) |
| Safety-gate backup | `openrouter/meta-llama/llama-guard-4-12b` | Purpose-built guard, paid; free routes are not used for gates | 0.18→0.18 |

**Operational status — verified by real dispatches on 2026-12-04 (no credits spent):**

- ✅ **Working:** `openrouter/nvidia/nemotron-3-ultra-550b-a55b:free` (orchestrator),
  `openrouter/nvidia/nemotron-3.5-lightning:free` (triage) and
  `openrouter/nvidia/nemotron-3.5-super-vl:free` (visual QA) — each answered a
  real dispatch. Other routes require a current health/credit check.
- ❌ **Failing upstream:** `openrouter/google/gemma-4-26b-a4b-it:free` and
  `openrouter/google/gemma-4-31b-it:free` returned "Provider returned error"
  after 11 retries each — treat as **unavailable** until OpenRouter's free
  tier serves them again; do not retry past ~3 attempts before reporting.
- 🔒 **Paid routes were inaccessible in the 2026-12-04 check:** the OpenRouter
  account held no usable credits (a `openrouter/minimax/minimax-m3.1-flash`
  dispatch was rejected: *"can only afford 66272 of 256000 tokens"*). Re-check
  credits before use; on a credit failure, report it by name (invariant 5)
  instead of retrying.

**Budget exceptions — binding fleet roles only, recorded in D-32:**

- **Brief critic:** `openrouter/mistralai/mistral-large-4-0` (→2.10 — the
  same model as the roster; report-only, so output volume is tiny).
- **Code author:** `openrouter/z-ai/glm-5.3-flashx` (→1.25 — same family;
  only when both GLM and Laguna on NVIDIA are unavailable).
- **Reviewer:** there is **no** budget Kimi route on OpenRouter —
  `openrouter/moonshotai/kimi-k3` costs →16.00 output and is **forbidden by
  D-32**; when the whole NVIDIA review chain fails, the OpenRouter reviewer
  is **MiniMax** (0.30), respecting the D-31 order and the author≠-reviewer
  invariant.

**Forbidden by budget (D-32):** Kimi via OpenRouter, and all Claude / GPT /
Gemini premium models.

**`:free` caveat:** free routes are rate-limited and queued — fine for triage,
visual QA, and light orchestration; never the only path when a gate's timing
depends on it. The hard gates themselves (`cargo xtask check`, the smokes) are
deterministic and model-independent.

### OpenCode routes

| Use | Route (exact ID) | Rule |
|---|---|---|
| Exceptional code fallback | `opencode-go/glm-5.3-flash` | Only after NVIDIA GLM, Laguna, and OpenRouter are exhausted (D-34). |
| Docs/code fallback | `opencode/deepseek-v4.1-flash-free` | First free route while quota remains; rate-limited (D-36). |
| Paid docs/code fallback | `opencode-go/deepseek-v4.1-flash` | DeepSeek V4.1 Flash 1017; use when free quota is exhausted or capacity is required (D-39). |
| Commissioned real-git lane | `thinkingmachines/inkling-2-mini` | Operator-commissioned only; D-35 secrets stay out-of-tree (D-41). |

The 12 free `opencode` routes are admitted (D-36); the two free OpenCode Go
routes remain privacy-blocked unless the operator enables their training
toggle.

## Hard gates on every dispatch

- The coder reports done only after `cargo xtask check` passes (Docker must be
  running; verify before dispatching). Boot-path changes additionally need
  `cargo xtask smoke` (or `smoke-install`/`smoke-ssh` as relevant).
- No slice is described as **verified** without a cross-model review by a model
  that did not author it (D-13/D-31/D-43 M2).
- Commits are conventional and record what was actually verified, including
  author and reviewer.
- **The safety gate is ENFORCED (D-43 M7):** every commit's staged diff must
  pass the content-safety model and the deterministic secret scan before
  landing. Primary: `nvidia/nvidia/nemotron-3.5-content-safety`; the D-32
  backup is allowed only after a named primary-provider failure. The gate
  blocks; it is not advisory.
- **Push policy (D-45):** push to `origin/main` only at **VERIFIED
  milestones**; no scheduled or automatic push.

## Response format for fleet reports

When reporting a fleet run: a table of role → provider/model → what it did →
verdict, then open items (failed gates, queued reviews, degraded providers —
**named with exact IDs per invariant 5**), then the next dispatch. Name the
author and reviewer of every slice.
