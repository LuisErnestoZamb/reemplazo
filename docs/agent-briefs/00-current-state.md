# Current state — the ledger

**Snapshot:** 2026-12-05, branch `main`, HEAD `cd33c4d` (unpushed: the D-48 record + the packet commits ride with the next verified milestone, D-45).
**This file carries only OPEN work.** Finished slices are in the git history
(`git log --oneline`); the settled decisions are in `91-decisions-ledger.md`;
the stage map is `README.md`. An item is **not** finished until a model other
than its author has reviewed it.

## In flight

| Item | Owner | State |
|---|---|---|
| **D1b-F1** — the TLS handshake off the 16 KiB per-PID stack | Laguna XS 2.1 | `bigstack.rs` (64 KiB stack, BUSY latch, asm switch) + pins landed in the tree; the 3-step integration into `sys_tls_upgrade` (static arg slots → worker → call site + fail-closed errno) in progress. Dirty: `kernel/src/{main,memory,userland/net}.rs`, `mmpolicy/tests/std_caps.rs`, untracked `kernel/src/bigstack.rs`. **Not committed, not reviewed.** |
| **ISA-gate review** | Kimi K3.1 Pro (`#high`) | Cross-review of `cd0e4d3` (one scanner policy + kernel scan in `check`). In flight. |
| **UAL-6 pins review** | MiniMax-M3.1-Flash | Cross-review of `674a3ec` (the exact pins). In flight. Kimi's attempt died with HTTP 429; D-31 fall-through. |
| **Docs-system audit** | MiniMax-M3.1-Flash | Read-only diagnostic of the documentation system (operator commission). In flight. |
| **Packet `42-…`** (H2/H2b review fixes) | deepseek-free (D-36) | Finishing the untracked packet. **Must not be committed until the operator does.** |
| **Packet `34-…` correction r2** (B2d) | deepseek-free (D-36) | Applying Kimi's 3 F2 + 4 F3. **Uncommitted until re-review.** |

| **Tab-shell Fase 1 (D-40/D-44/D-47/D-48)** | packet finalized (`e0e6dfa`+`ce4b95e`+`45c67ec`+`cd33c4d`, 373 lines, triple-audited); the operator answered the §6 decisions (input = IPC 25/26 forwarding, no new syscall; app list = compiled-in roles; capacity = singleton + 2 app tabs). F1-0 landed (PCB recycling, real Exit, console transfer, fresh-child VMA — `smoke-user` GREEN). **The packet's own load-bearing correction: crash isolation did NOT land** — a user fault still reboots; the fault-resume fix is increment 1. | Next: the critic's verdict (Mistral, in flight) → ONE author builds the whole feature (the fault-resume fix + `user/tabshell/` + the `tabshell` lane, 3–5 increments) → ONE cross-model review of the whole diff → the operator's lanes at the boundary (D-47). |

## Open reviews — landed, verdict not yet recorded

| Commit | Author | Status |
|---|---|---|
| `cd0e4d3` (ISA-gate) | Laguna XS 2.1 | Kimi in flight (see above) |
| `674a3ec` (UAL-6 pins) | Laguna XS 2.1 | MiniMax in flight |
| `d765aa3` (F3-6 lane fix) | GLM-5.3-Flash | Kimi: **PASS-WITH-FIXES — 1 F2 open** (malformed CSI can fail open). Fix sequenced after `xtask/src/main.rs` frees. |
| `03abd8a` (D1b's F1 fix) | Kimi K3.1 Pro | **FAIL** — the F1 (TLS chain on the 16 KiB stack) is being fixed by the D1b-F1 slice; **F2-1** (the IF=0 / single-flight invariant is false), **F2-2** (the stack guard is fail-open → needs a release-derived gate in `xtask/src/main.rs`) and **F3-2** (the `ElfImage`-in-scratch records are false) remain. Its "guest regression" F1 is **refuted** by operator measurement (see below). |
| `4a1e653` (install-lane collector) | MiniMax-M3.1-Flash | MiniMax: **PASS-WITH-FIXES — 4 F3 open** (`<=` vs `==` in the cap message; the split-POST order pinned by nothing; the host/container capture-ceiling asymmetry). Sequenced after `xtask/src/main.rs`. |
| **G1** (`ebd77f0`, GPUI crate) | GLM-5.3-Flash | MiniMax: **PASS-WITH-FIXES — 2 F2 open** (`Window::draw` fabricates `Refused(EINVAL)` locally; `Application::run` ignores `&mut App` and never `close()`es) **plus a real bug: the full `user-gpui` test suite hangs** in `hostile_extents_neither_panic_nor_wrap` (an unbounded ~2³² row loop; only passes filtered with a timeout). All three must close **before G2**. |

| packet `34-…` (B2d) r3 | deepseek-free (D-36) | MiniMax: **READY-WITH-FIXES — 0 F1 / 1 F2 / 5 F3** (M3 is **not lane-observable** — the whole-panel clear is restored by the band repaint, so its claimed signature cannot be exhibited; §11 anchors 4/6/8 off-by-one or stale; trim-first budget verdict). Fix pass queued. |

## The code queue (in order)

1. **D1b remediation** (after D1b-F1 lands): F2-1's IRQ-save guard + `Free→Loading→Loaded` state, F2-2's **release-derived** stack gate (`xtask/src/stack_budget.rs` wired into `check`), F3-2's record correction. Cross-review by Kimi after.
2. **D5a + UAL-7** (clocks, `35-…`) — blocked on its packet's **2 F2 + 5 F3** correction (the ring-3 poll mutation layer and `docs/syscall-abi.md` §8).
3. **D6 + UAL-8** (threads/TLS/futex, `41-…`) — packet written (1,639 lines, **uncommitted**); commit it, Kimi reviews it, then implement. **D-33: the threading model is PREEMPTIVE** (operator choice).
4. **D5b** (45–51), **D7 / UAL-9** (58–60).
5. **B2d** — after packet `34`'s correction re-review.
6. **H2/H2b review fixes** — after packet `42` is committed + reviewed. **G1 landed, so `xtask/src/build.rs` is free**, but D-28 sequencing still applies.
7. **D4's 8-F3 backlog** (none blocking). Triaged at `57e2a45`: **F3-N1 fixed** (`mmpolicy`'s `stdpal-caps` bin now requires the `host-caps` feature, so `cargo build -p mmpolicy --target x86_64-unknown-none` passes); **F3-N6/N7 obsolete** (D-56 trimmed `STD-BUILD-LOG.md` to 32 lines and rewrote `README.md`; the stale table and the hard-coded triple are gone). **F3-N2/N3/N4/N8 blocked on MiMo's `userland/user/stdpal/**`.** N2 is worse than the review knew: `-p mmpolicy` no longer resolves through the userland workspace (members are only `user/hello` + `userlib`), so the caps step fails outright and must be repointed (root manifest + `--features host-caps`, or the review's separate package); N4 still lacks the `mapping_len` mutant; N8 still lacks the window-precondition assert. **F3-N5 corrected**: `b30ae5b`'s `cargo test -p xtask` count is **72 bin + 8 `elf_hostile`** (the message's 73 was taken from a later tree; amend is forbidden).
8. **`smoke_user` budget raise** (30 s → 60 s, keeping `smoke` at 30 s) — a `xtask/src/main.rs` change, sequenced after the D1b slice frees it.

## Operator evidence (compressed — the full logs are in the git history and the scratch dir)

- **The nine-lane matrix is GREEN** (install `smoke-install` 2 m 42 s, `smoke` 27 markers, `smoke-user` 36 markers, `wmtest`, `desktoptest`, `stdhello-test`, `smoke-git`, `smoke-production`, `smoke-ssh` with `INTEROP_OK`). Install lane **GREEN on `4a1e653`** (streaming push runtime-proven, 426 objects / 2,100,572 B).
- **The "guest triple fault" was a misdiagnosis**: `smoke-user` is GREEN ×2 at `d765aa3` (39 markers, `boots=1`); the one RED run was a **30 s timeout**, not a fault. `smoke_user`'s budget is measurably tight.
- **The kernel ISA scan is GREEN** (143 `tzcnt` = v1-legal `rep bsf`; cfg gate proves BMI/LZCNT absent) and is now **machine-checked** by `cd0e4d3`.
- **The real-git test is staged out-of-tree (D-35)**: credentials + target repo live outside the repository (scratch, `0600`); they must never appear in the tree. Launch the test agent when the current blockers clear.

## Blocked

- **The `std` runtime is unusable in ring 3 beyond compilation** until **D5a + UAL-7** (clocks) and **D6 + UAL-8** (threads/TLS/rt) land. Real OS entropy needs D5b.
- **Infrastructure flakiness:** Kimi/GLM/MiniMax/OpenRouter all died with HTTP 429 or stream truncation this session; the fallback chains are D-14/D-20/D-31/D-32/D-34/D-36. **Report every provider failure by name (D-31 rule).** A failed attempt is retried, never silently replaced.
- Real GitHub push / real AI provider / `netinstall-real`: need credentials or a published `payload.tar`.
- Physical install over Debian: blocked until explicit user confirmation.
- PORT-1..8: deferred (audit §4.3).

## Next moves

1. Land **D1b-F1**; collect Kimi's ISA-gate and MiniMax's pins verdicts.
2. Fix `d765aa3`'s F2 and `4a1e653`'s F3s (one `xtask/src/main.rs` sequence), then raise `smoke_user`'s budget.
3. Commit packets `41`/`42`/`34` after their reviews; route packet `35`'s corrections to deepseek-free (D-36).
4. Launch **D5a + UAL-7** → **D6 + UAL-8** → **D5b** → **D7/UAL-9**.
5. Close G1's 2 F2 + the suite hang before **G2**.
6. Push to `origin/main` once the open reviews land.
