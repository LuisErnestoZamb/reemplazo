# Current state — the ledger

**Snapshot:** 2026-12-03, branch `main`, HEAD `1997372` (pushed; `main` is in
sync with `origin/main`).
Keep this file short. It is the first thing an agent reads and the last thing
it should have to re-derive.

## What landed (newest first)

| Commit | What it is | Author / reviewer |
|---|---|---|
| `1997372` | test(gfx): pin the plain lane's ring-3 neutrality and install outcomes (B2b's deferred F3s) | Kimi K3.1 Pro — **cross-review pending**. The plain `smoke` lane now **forbids** the string `gfx: ring-3 compositor`; `AlreadyInstalled` prints the non-marker `gfx: ring-3 compositor already installed`; a new host test (`userland_guard::tests::user_compositor_install_order_and_reporting_are_pinned`) pins the install's position and **every** outcome arm, with **four** mutations each exiting **101** for the intended reason. The operator's lanes confirm the neutrality: plain `smoke` **PASS**, **27** markers, **zero** `gfx: ring-3 compositor` lines. |
| `b1d098b` | docs: record D-15, the D3b PASS verdict, B3's F1 and the D4 packet | operator |
| `1a11e59` | fix(userland): remove the vacuous present-timeout guard (B3's F1) | operator (MiniMax-M3.1-Flash) — **cross-review pending** (GLM-5.3-Flash). A **removal** of an inert assertion plus a comment; the routing deviation (Kimi's slots were occupied) is recorded in the commit message. |
| `f117668` | fix(std): make the ISA scanner fail closed on post-v1 input (D3b's F2-1) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, **PASS** — no F1, no F2; "the F2 is genuinely closed"). The operator independently verified the two-argument scan on the real artifact (`ISA_SCAN_OK instructions=4906 … rep_bsf_bsr_aliases=9 forbidden_target_features=0 cfg_target_features=4`) and all five negative controls (bmi1 cfg, empty disassembly, a real `vpxord`, the one-argument CLI, a non-x86-64 cfg) — all fail closed; the unittest suite is **17 tests, all green**. **D3b is verified.** Four F3 follow-ups (the parity test must assert every quoted token is `[a-z0-9]+`; `in`-style 2-char hex mnemonics are mislabeled; `target-cfg.sh` could refuse when `RUSTFLAGS` is set; `mmx` in the allowlist is dead today). |
| `8cf4ae5` | feat(userland): the ring-3 window proof (UAL-5's B3 — `USER_WINDOW_OK`) | Kimi K3.1 Pro (the operator moved the window below the band and added the band-refusal step) — **reviewed** (MiniMax-M3.1-Flash, **NOT VERIFIED — one F1, no F2, six F3**): step 3's `< 100 ms` hang guard is **structurally incapable of failing** (the `time()` syscall is PIT-tick-derived and the user process runs with IF=0, so no IRQ0 can be delivered inside a present and the delta is always 0). The operator **re-derived the whole chain and confirms it**. The F1 is **closed by `1a11e59`**; the six F3s remain as follow-ups. |
| `80c5fde` | fix(gfx): split the panel between the text console and the compositor (B2b's F2-1) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, **PASS** — no F1, no F2; three F3 follow-ups → **B2c is verified**) |
| `9fff4e2` | fix(mmpolicy): pin the surface-layout overflow and page-cap clauses (B2's residual F2) | Kimi K3.1 Pro — **re-review pending** (MiniMax-M3.1-Flash) |
| `7a5628d` | feat(std): the upstream `std` random backend (D3b — `sys/random/reemplazo`) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES: no F1; the **one F2** — the proof instrument — is closed by `f117668`) |
| `fc45164` | fix(ual-5): close B2's two F2s — the live ABI sentence and the dead tests | Kimi K3.1 Pro — **re-reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES: no F1, one residual F2 → closed by `9fff4e2`) |
| `2ad9807` | feat(ual-5): install the compositor on the ring-3 path (B2b) | Kimi K3.1 Pro — **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES: no F1; the **one F2** — the panel ownership — is closed by `80c5fde`) |
| `998249c` | feat(std): the upstream `std` TLS-key backend (D3 — `sys/thread_local/key/reemplazo`) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, **PASS** → **D3 is verified**) |
| `f5b053a` | docs: correct D3's gate to the measured reality and write B2b's packet | operator |
| `612a9d0` | fix(gfx): make the compositor's aliasing impossible instead of documented (B1's F2-1) | Kimi K3.1 Pro — **reviewed** (MiniMax-M3.1-Flash, **PASS** → **B1's F2 is verified**) |
| `60c175b` | feat(std): the upstream `std` I/O-error backend (D2 — `sys/io/error/reemplazo`) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, **PASS** → **D2 is verified**) |
| `c0d99c0` | feat(ual-5): the ring-3 window syscalls (B2 — syscalls 37–39) | Kimi K3.1 Pro — **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES: no F1; both F2s closed by `fc45164` + `9fff4e2`) |
| `dbc6ffc` | fix: make the `smoke-ssh` lane deterministically push-free (A7's F2) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, **PASS** → **A7 is verified**) |
| `9bcf88e` | fix: close the exit guard's match-arm hole (F2-1, F2-2, F3-1, F3-2, F3-5) | MiniMax-M3.1-Flash — **reviewed** (GLM-5.3-Flash, **PASS** → **A1 is verified**) |
| `4431250` | docs: D2's execution packet for the `std` I/O-error PAL | operator |
| `b94ed09` | feat(gfx): the kernel-side window machinery for UAL-5's B1 | Kimi K3.1 Pro — **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES: no F1; the **one F2** — the unsound safe `&'static mut` accessor — is closed by `612a9d0`, which was re-reviewed **PASS**) |
| `cfbb876` | docs: close A5's two F3 findings and record its PASS verdict | operator |
| `a045113` | docs: record A6's landing, A7's slice and the A1 round-2 verdict | operator |
| `4cad03a` | fix: close the three latent ABI-guard shapes (F2-a, F2-b, F3) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, **PASS** → **A6 is verified**) |
| `7d314d0` | fix: decouple the `smoke-ssh` lane from the installer's git proofs | MiniMax-M3.1-Flash — **reviewed** (Kimi K3.1 Pro, PASS-WITH-FIXES: no F1; the **one F2** is closed by `dbc6ffc`) |
| `18bbaf9` | fix: close the `std`-port scripts' last two hardening findings (N1, N2) | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, **PASS** → **A2 is verified**) |
| `b5f90d0` | docs: UAL-5's B2 execution packet, and B1's registry scope corrected | operator |
| `0fa275c` | docs: Laguna XS 2.1 as the last fallback in the model routing chain | operator |
| `b6a9103` | docs: refresh the execution packets — the landed slices, the four open reviews, B1's packet | operator |
| `dec699f` | docs: record the A1, A2, A3 and A5 verdicts and the `smoke-ssh` diagnosis | operator |
| `7031802` | fix: close the ABI drift guard's F2 — a declaration that does not start its line | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES; two latent F2 and one F3 recorded as follow-ups) |
| `39d06f6` | fix: arm the sshd listener before the boot chain so an early SYN is never RST'd | Kimi K3.1 Pro — **reviewed** (MiniMax-M3.1-Flash, **PASS** → **A5 is verified**) |
| `c5aa00b` | fix: close the UAL-4b F3 findings — one drained `Exited` publication and a handle ABI | GLM-5.3-Flash (Kimi's partial) — **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES; the two F2 are closed by `9bcf88e` → **A1 is verified**) |
| `a029389` | docs: the ABI drift guard's cross-review verdict — PASS-WITH-FIXES (one F2: a declaration that does not start its line is invisible; two F3) | MiniMax-M3.1-Flash (reviewer) |
| `48182da` | fix: close the `std` S0 hardening findings (the preparer's ordering, the cargo pin, the symlink guard, the probe's anchor, the upstream caveat) | MiniMax-M3.1-Flash — **reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES; N1/N2 closed by `18bbaf9` → **A2 is verified**) |
| `3724277` | docs: close the `std` S0 documentation contradiction and record the `smoke-ssh` fragility | MiniMax-M3.1-Flash — **reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES) |
| `c119e85` | docs: cut the work into staged briefs under `docs/agent-briefs/` | operator |
| `cf96d4f` | docs: renumber the `std` port plan's proposed syscalls 33–51 → 37–55 (UAL-4b had taken 33–36) | operator |
| `940adf4` | fix: correct the stale blob-count wording in the push verifier (F1 of the `bfc6186` review) | operator, after GLM-5.3-Flash |
| `ad137e3` | fix: make the ABI drift guard see every syscall constant declaration (comment/attribute normalisation) | Kimi K3.1 Pro — **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES; the F2 fix landed as `7031802`, and A6's three latent shapes landed as `4cad03a` → **A6 is verified**) |
| `90c6463` | docs: record the UAL-4b commit and the operator regression matrix | operator |
| `bf6e7a3` | feat: the shared-surface syscalls 33–36 (`gfx_surface_create/map/read/unmap`) | Kimi K3.1 Pro — reviewed by GLM-5.3-Flash, PASS-WITH-FIXES |
| `968f8f6` | docs: measure the `std` loader charge and record the UAL-4a F3 closure | operator |
| `c794430` | build: the reproducible patched-`rust-src` substrate for the `std` port (S0) | Kimi K3.1 Pro — reviewed by MiniMax-M3.1-Flash, PASS-WITH-FIXES |
| `c7beaa0` | the UAL-4a F3 closure (`1aadb97` is the same work) | Kimi K3.1 Pro — reviewed by MiniMax-M3.1-Flash, PASS-WITH-FIXES |
| `73c0c19` | the ABI drift guard (`xtask/src/abi.rs`) | reviewed by GLM-5.3-Flash, PASS-WITH-FIXES |

Older milestones (the boot chain, the installer, git/ssh, the desktop) are
described in `docs/roadmap.md` and the subsystem docs; they are not repeated
here.

## In flight

| Item | Owner | State |
|---|---|---|
| A1's F2 fix (the exit guard) | **Kimi K3.1 Pro** | **Landed** (`4f0ac0e`): the guard is now **value-keyed** — it classifies every `Exited` mention as a variant declaration / qualified / aliased / bare, exempts the read-only shapes (comparison, match-arm pattern, struct-literal field, `matches!` argument), and requires exactly one publication inside `publish_exited`, as a plain `.state` assignment, with `teardown_pid(` before it. The walk covers **`kernel/src`** and the `enum State` lookup **fails closed**. The six silent bypasses are closed; F3-6 (publish only an allocated slot; the drain stays unconditional), F3-7 (the two fail-closed branches now have tests), F3-8, F3-5, F3-4 and F3-3 are closed too. **The operator's gates are green:** `cargo xtask check` exit 0 on the committed state in an isolated copy, `cargo test -p mmpolicy` 63+1, `cargo test -p xtask` 46+8, `clippy -p xtask` and `clippy -p kernel --target x86_64-unknown-none` both 0, `fmt --check` 0, and **`smoke-user` exit 0 with 35/35 markers** and no leftover container. **The MiniMax re-review landed (PASS-WITH-FIXES, no F1): the two targeted F2 are closed and independently reproduced, but two new F2 are open — one of them a REGRESSION: a publication in a match arm's expression body (`0 => p.state = State::Exited`) is invisible to the new value-keyed detector, while the old spelling-keyed one caught it; and the value routed through a helper in a match-arm body (`h2_take(p, State::Exited)`) is invisible too. Five F3 (compound assignment exempted but not documented; the `matches!` scanner's swallow on invalid Rust; the brief's stale "structural"; the substring-only F3-4 assertion — an accepted limitation; a stale test name). **Round 3 landed** (`9bcf88e`, author **MiniMax-M3.1-Flash**, one file: `xtask/src/exit_guard.rs`): the forward `=>` hunt is gone and each match block's **arm pattern regions** are computed (so a publication in an arm's **expression body**, or routed through a **helper call** in an arm body, is a candidate again — the regression is closed); the `=` rule excludes a comparison-after (the assigned-comparison false positive the author caught in its own battery); the **compound-assignment exemption is deleted** (F3-1); the `matches!` exemption is **bounded** (a malformed macro grants no read region and cannot swallow the file — F3-2); the stale test name is fixed (F3-5). **F3-4 stays an accepted limitation** (the assertion is a substring check). The author's empirical proof: mutations 1 and 2 are **red for the guard (101) while the kernel still compiles (0)** — the guard is the only thing that catches them. The **operator's gates are green**: `cargo test -p xtask --bin xtask` 0 (55), `cargo test -p xtask` 0 (55 + 8), `cargo clippy -p xtask --all-targets -D warnings` 0, `cargo clippy -p kernel --release --target x86_64-unknown-none -D warnings` 0, `rustfmt --check` 0, `git diff --check` 0. **The re-review by GLM-5.3-Flash landed: PASS** — no F1, no F2. The reviewer ran an **80-probe battery identically against the parent and the child** and proved the child's detection set is a strict **superset** (the child additionally catches 12 shapes the parent let through — the arm-expression publication, the helper-routed publication, the guarded arm, the or-pattern arm, the compound assignments, the malformed-`matches!` swallow, and — a **bonus finding in the parent** — a publication inside a `matches!` scrutinee, which is *valid* Rust and which the parent's own `matches!` exemption was hiding). Every refusal path was exercised: each one is an `Err` or a `panic!`, **none is a silent skip**; the two new match-scan refusals are hard errors. The file is **safe Rust** (no `unsafe`, so the `SAFETY` rule does not apply) and every one of its 17 panic sites sits on a refusal path. Five **F3**, all non-blocking: a block-expression scrutinee makes the scanner lock onto the wrong `{` (a **loud** false positive); a `match!`-named macro is skipped (consistent with the in-code comment); a depth-0 comma inside a turbofish cuts an arm early (invalid Rust only, but the helper's doc omits `<>`); the two new refusals name the file but not the line (cosmetic); and F3-4 (the substring assertion) stays open as the author declared, with the durable fix being the move into `mmpolicy`. **A1 is verified.**
| `smoke-ssh` cross-review (stage A5) | **MiniMax-M3.1-Flash** | A5 **landed** (`39d06f6`) and **cross-reviewed: GLM-5.3-Flash, PASS** — no F1, no F2; **A5 is verified**. The fix: the listener is armed **before** the long boot chain (300 s idle timeout, so an accepted connection survives), `serve_once` *ensures* rather than re-arms the listener, an expired window re-listens, the client's pre-banner probe is three-way (answered / closed-with-zero-bytes / silent) with only the two pre-banner shapes retrying, and the interop marker is keyed by the **authenticated user** (`reemplazo`), not by window index. The reviewer attacked the smoltcp state machine (`Listen` transmits nothing; `listen()` is legal from `TimeWait`; `ensure_listener` must not abort a live socket), the three-way classification (FIN-with-bytes → answered; orderly close → closed; RST → closed; silence → silent), the **no double-RST** property after `abort_probe`, the interop unforgeability (only the exact authenticated user mints the marker — the kernel's own client authenticates as `git`), the fail-closed discipline, and the **time-budget arithmetic** (3 × 45 s windows vs the interop's 60 s vs xtask's 90 s), and closed with margin in every reachable schedule. Two **F3**, both closed by the operator: the probe budget's *enforced* wall-clock bound is `PROBE_RETRY_MS` + one in-flight attempt's `connect()` deadline (10 s) + one in-flight attempt's liveness wait (10 s) = **50 s**, not 30 s (the deadline is checked *between* attempts) — the constant's doc comment now says so; and `AGENTS.md`'s "two sequential connections per `serve_once`" was stale (the slice raises it to **three**, and the interop marker is keyed by the authenticated user) — the sentence is fixed. |
| ABI guard cross-review (stage A3) | **GLM-5.3-Flash** (reviewer) | **Landed and reviewed** — the F2 fix (`7031802`) is **PASS-WITH-FIXES**, no F1. The reviewer ran 66 independent attack cases; the position hole is closed and there are **zero false positives** on the real tree. Two **latent fail-open F2s** and one F3 remain, all **independently reproduced by the operator**: a declaration whose name and colon are **split across lines** (`pub const NR_FOO` ⏎ `: u64 = 37;`) is invisible; a **homoglyph** `NR_` name (Cyrillic `О`) is invisible; and the title's range check **silently disappears** on a spelling variant (`numbers: 0–36`). None is live today; all three are mandatory before the `std` port adds nineteen numbers. **The operator's earlier `&raw const` reproduction was measuring a stale prebuilt binary** — on a fresh build of `HEAD` the use is correctly ignored (exit 0). |
| A2's N1/N2 (the `stdpal` scripts) | **Kimi K3.1 Pro** | A2 **landed** (`3724277` + `48182da`) and the cross-review landed (**GLM-5.3-Flash**, PASS-WITH-FIXES, no F1, no F2). The two documentation F3 are **closed by the operator** (the citations now name the roadmap *row*, not a line). The two script F3 **landed** in `18bbaf9`: **N1** the *probe* no longer deletes external content through an intermediate symlink (it resolves the physical destination and refuses before the `rm -rf`; the reviewer's canary survives), and **N2** the preparer's `mkdir -p` now runs **below** the physical check (a refusal creates nothing outside the repository). **The re-review by GLM-5.3-Flash landed: PASS** — no F1, no F2; the reviewer independently reproduced both closures (the canary survives, the external directory stays **completely empty**, the ordering holds, the legitimate paths still work, the two guard blocks are byte-identical, both scripts run under `dash`) and listed four F3 hardening observations only. **A2 is verified.** |
| UAL-5 **B1** (stage B) | **Kimi K3.1 Pro** | **Landed** (`b94ed09`, signed; six files: `kernel/src/gfx/{compositor,mod,surface,wm}.rs`, `mmpolicy/src/lib.rs`, `mmpolicy/tests/policy.rs`). `xtask/src/wmtest.rs` is **deliberately unchanged**. `Client::User(UserSurface)` (a 32-byte, frame-free carrier), the `UserBlit` function-pointer **seam**, `Window.id` widened to `u64` with per-slot generations, `add_user_window` / `remove_user_window` / a synchronous `present`, the one-shot compositor singleton (`install_compositor` / `compositor_mut`), and the `mmpolicy` arithmetic (`MAX_WINDOWS = 8`, the geometry/title constants, the window-id codec, generation retirement, the frame derivation, the fit checks, the title validation). `add_window` is now **private**, so a user window can only enter through the generation-checked path; `render` records a resolver failure and `flush_full` checks the flag **before its first hardware write**, so a failed user blit cannot leave a half-flushed frame. **The operator's gates are green:** `cargo xtask wmtest` **exit 0**, `cargo test -p mmpolicy` 0 (68 + 1 doctest), `cargo test -p xtask` 0 (55 bin + 8), both clippy runs 0, `fmt --check` 0, `git diff --check` 0, and **all nine PPM frames are byte-identical** to the committed baseline (SHA-256 unchanged) — the scene did not move by a pixel. **The cross-review by MiniMax-M3.1-Flash landed: PASS-WITH-FIXES — no F1, one F2, ten F3.** The reviewer Miri-reproduced the F2: `compositor_mut()` is a **safe** `pub fn` returning `Option<&'static mut Compositor>`, so **two safe calls** create two aliasing `&mut` with **zero** diagnostics (Miri: *"Undefined Behavior: attempting a read access using <595> at alloc1[0x10], but that tag does not exist in the borrow stack"*). The compiler's own verdict on the direct form is `E0133` ("mutable statics can be mutated by multiple threads: aliasing violations or data races will cause undefined behavior"); the `addr_of_mut!` form is lint-clean, so the lint is not the issue — the **semantics** are. No current call site overlaps (the `wm` event loop and B2's `int 0x80` handlers are mutually exclusive), but **B2 calls the accessor from three syscall handlers**, so a fourth call site becomes silently UB. The defect is in the **blueprint's** design (it said *"state this in the code comments at the accessor"*), not the author's execution. The reviewer verified the two candidate fixes under Miri (exit 0). **The fix landed** (`612a9d0`, author **Kimi K3.1 Pro**; packet `24-b1-f2-compositor-accessor.md`): the accessor is now the **scoped closure** `with_compositor<R>(f: impl FnOnce(&mut Compositor) -> R) -> Option<R>` — the aliasing is *unrepresentable*, not merely forbidden — plus a dynamic `CompositorBorrow` guard (`AtomicBool`) that rejects re-entrant acquisition before a second `&mut` can exist, and the three cheap F3s close with it (`clear_user_blit` on **every** path; the `is_none()` assert immediately before the `ptr::write`; `UserProofWindow`'s `Drop` as the exception-safe removal fallback). B2's three handlers were adapted to the closure form with their validation bodies and errno mappings unchanged. The repository's **first Miri lane** landed with it (`tools/compositor-miri/` + `tools/run-compositor-miri.sh` — the compile-fail half exits **1**, the Miri half exits **0**). **The operator's gates are green:** the runner **0**, `cargo xtask check` **0**, `cargo test -p mmpolicy` **0** (68 + 1 doctest), `cargo test -p xtask` **0** (59 + 8), `cargo clippy -p xtask --all-targets -- -D warnings` **0**, `cargo clippy -p kernel --release --target x86_64-unknown-none -- -D warnings` **0**, `cargo fmt --all -- --check` **0**, `git diff --check` **0**, and the three exclusive lanes **`wmtest` 0**, **`smoke-user` 0** (35 markers), **`desktoptest` 0** with **0** leftover containers — and all **nine** `wmtest` PPM frames are **byte-identical** to the committed baseline. **B1's F2 fix was then reviewed (MiniMax-M3.1-Flash): PASS → B1 is verified**; the eight-shape escape battery, the guard's corrected semantics (it fails closed and is not poisoned) and the eight F3 are recorded in the ledger below. Everything else the reviewer checked **held**: the `UserBlit` seam's HRTB is sound (the callee cannot leak the borrow — `Surface`'s `pixels` is private and no public method returns a reference into it); the flush ordering is correct (the flag is checked **before the first hardware write**, the render loop does not break on a failed blit, and the RAM back buffer is scratch while the hardware is untouched); the window-id arithmetic never reads as a negative errno (the largest encodable id is `9_223_372_036_854_775_559`, 248 short of `i64::MAX`); the geometry has **no overflow and no panic**; the title rules are exact (the `client_w < 7` guard runs **before** the subtraction, so no underflow); `row_mut` refuses a `y` beyond the visible height and returns a slice of exactly `self.width`; the ABI is **neutral** (the diff against `userlib` / the ABI doc / the syscall dispatch is empty). |
| UAL-5 **B2** (stage B) | **Kimi K3.1 Pro** | **Landed** (`c0d99c0`, signed; seven files: `kernel/src/userland/gfx_window.rs` (new), `kernel/src/userland/{gfx_surface,mod,syscall}.rs`, `userlib/src/lib.rs`, `docs/syscall-abi.md`, `docs/std-port-plan.md`). The **only ABI-carrying slice in UAL-5**: syscalls **37–39** (`gfx_window_create` / `gfx_window_present` / `gfx_window_destroy`), the window service, the registry's real pixel resolver (`with_surface` / `blit_user_surface` — **B2's row in the blueprint is authoritative**; B1 deliberately did not implement them), the `userlib` mirror, `docs/syscall-abi.md`'s three representations (§10's live `Numbers` row included — see A6's R1), and the `std` plan's renumber (**37–55 → 40–58**) — **all in one commit**. Packet: `17-ual5-b2-window-syscalls.md`. The **live ABI is now 40 numbers, `0..=39`**; the next free number is **40**. The author's fail-closed matrix: `pid == 0` → `EPERM`; no compositor → `ENOSYS`; malformed/stale surface → `EINVAL`; foreign surface → `EPERM`; unmapped/frameless surface → `EINVAL`; bad size / negative `x`,`y` / overflow / does-not-fit → `EINVAL`; title too long / does not fit / non-printable → `EINVAL`; unreadable title range → `EFAULT`; no free slot → `ENOMEM`; saturated generation → `ENOMEM`; malformed/unknown/stale/kernel-client id → `EINVAL`; foreign window → `EPERM`; a stale surface at present → `EINVAL` with the window **still registered**; a valid owned id at destroy (including a stale target) → `0`. **The compositor is never entered for an ordinary validation refusal**: present preflights **every** user surface before `Compositor::present` (so one stale window cannot cause a partial present) and destroy preflights the remaining scene **excluding** the target (so a stale target can still be destroyed). No new CR3 switch and no new user-page mapping: the present stays on the syscall's IF=0 path and samples physical frames through the supervisor identity map. `blit_user_surface` copies each row through the existing page-splitting `sample_to_raw` and **never reads `mapped_base` or any other user VA**. **The operator's gates are green:** `cargo xtask check` **0**, `cargo fmt --all -- --check` **0**, `cargo test -p mmpolicy` **0** (68 + 1 doctest), `cargo test -p xtask` **0** (59 + 8), `cargo test -p xtask --bin xtask abi::` **0** (17/17), `cargo clippy -p xtask --all-targets -- -D warnings` **0**, `cargo clippy -p kernel --release --target x86_64-unknown-none -- -D warnings` **0**, `cargo clippy -p userlib -- -D warnings` **0**, and the three exclusive lanes **`wmtest` 0**, **`smoke-user` 0** (all 35 markers, including `USER_SURFACE_OK`**), **`desktoptest` 0**, with **0 leftover containers**. All **nine** `wmtest` PPM frames are **byte-identical** to the committed baseline (SHA-256 unchanged). The author's ABI-guard demonstration: all three representations moved → 17/17 green; each of the four broken states (kernel-only number, missing from the docs, stale prose count, stale title range) → **101**. **Known gap, deliberately not closed here:** the committed `b94ed09` installs the compositor only in the `wm` lane, not in the ring-3 loader, so ring-3 window calls return `ENOSYS` until that installation gap is closed — the ring-3 window **proof** is B3's job. **The cross-review by MiniMax-M3.1-Flash landed: PASS-WITH-FIXES — no F1**, two F2s (the stale `docs/userland.md` count, fixed by the operator, and the three kernel unit tests that can never execute, because the kernel crate is only ever cross-**built** — the fix moved the two pure validators into `mmpolicy`, `fc45164`) and six F3. **The re-review landed: PASS-WITH-FIXES — one residual F2** (three fail-closed clauses of `checked_surface_info` were unpinned; a neighbouring clause caught each hostile input first, so three one-line mutations left `cargo test -p mmpolicy` green) and four F3. **The residual F2 is closed** (`9fff4e2`, tests only): three isolating assertions, each mutation red once. **B2's F2 chain is closed; the slice awaits the final re-review.** |
| The ABI guard's three latent shapes (stage A6) | **Kimi K3.1 Pro** | **Landed** (`4cad03a`, signed). `xtask/src/abi.rs` only. **F2-a**: a name/colon-split declaration now enters a dedicated lookahead state — the canonical continuation is accepted as a declaration, while a malformed or absent continuation **panics**; the trailing-`const` behaviour is unchanged and the cross-line context is tracked so a split `&raw` / `const NR_READ` / `;` (a raw-pointer qualifier, i.e. a *use*) is still not a declaration head. **F2-b**: the identifier scanner walks `char_indices` and accepts non-ASCII identifier characters on UTF-8 boundaries, so a homoglyph or combining-mark name reaches the ASCII-only canonical parser and **panics**; a Unicode suffix (`consté`) no longer bounds a standalone `const`. **F3**: once the title contains `numbers`, an unparseable range **panics** instead of returning `None`. The author's 29/29 empirical cases matched (each in a fresh scratch tree): 7 fail-closed cases at 101, 22 legitimate shapes at 0. Gates: `cargo test -p xtask --bin xtask` 0 (50 in isolation), `cargo test -p xtask` 0, `cargo clippy -p xtask --all-targets -- -D warnings` 0, `cargo fmt --all -- --check` 0, `cargo xtask check` 0, `git diff --check` 0. **The cross-review by GLM-5.3-Flash landed: PASS** — no F1, no F2. The reviewer independently re-established the parent's baseline (each of the three shapes is **green on the parent** — the latency was real) and proved each closure **red (101) for the intended reason**: the name/colon split now panics in the canonical join (`abi.rs:532`), the homoglyph reaches the ASCII-only canonical parser and panics (`abi.rs:537`), and an unparseable title range panics (`abi.rs:675`). A ~60-shape false-positive battery (31 `Ignore` classifications, 14 file-level greens, 19 file-level reds, 11 title cases) had **zero false positives**, and the **legitimate growth to 37** (kernel + `userlib` + the table row + the prose count + the prose `0..=37` + the title `0–37`) passes — the exact scenario the next slice performs. The reviewer also confirmed the guard **fails closed** when an input is missing (doc / userland / userlib missing or empty → 101 each). **A6 is verified.** Three **residual observations**, none blocking: **R1** §10's live row (`| Numbers \`0..=36\` | live and documented here |`) is still unguarded and goes stale when the 19-number slice lands — **B2 must update it** (its packet already lists §10's table); **R2** `repo_root()` is compile-time anchored, so a stale test binary would check the tree it was built in (not fail-open — cargo always rebuilds); **R3** `static NR_*` and non-`NR_`-prefixed names are invisible by contract (deliberate-evasion-only; all 37 real declarations are `pub const NR_*`). |
| Decoupling the `smoke-ssh` lane from the installer's git proofs (stage A7) | **MiniMax-M3.1-Flash** (the operator's model) | **Landed** (`7d314d0`, signed). **The measured defect:** the lane was **red three times in a row** (107 s / 101 s / 99 s) on the committed tree while the other eight lanes were green — because **both** of the lane's VMs ran the installer's disk proofs (the FAT16 checkout, the object store and a **1.83 MB git push**) against a **serial** push mock (`nc -l` one connection at a time), so the loser was reset (`tcp send rejected (connection lost)`) and its `FATAL` halted the boot chain **before** `sshd::serve_once`. The fix, in two parts: (1) the sshd/probe **key read** no longer depends on the installer's source magic — the magic-filtered volume first (silent: it holds no key files), then the IDE units **without** the filter via `ata::list()` (prints nothing), all inside `if !production`; (2) the SSH lane's two volumes are now **ordinary** (unmarked) FAT16 volumes (`write_fat16_image` takes `source_mark: bool`), with the BPB and `55 AA` still spec-shaped and a new host-side test pinning the mountability and the magic's absence. **The operator's matrix: 11/11 green** (`smoke-ssh` ×3 at 126 s / 65 s / 40 s, plus `desktoptest`, `smoke`, `smoke-git`, `smoke-user`, `stdhello-test`, `wmtest`, `smoke-production`, `smoke-install`), **0 leftover containers**; `cargo test -p xtask` 0 (51 bin + 8), `cargo test -p mmpolicy` 0, both clippy runs 0, `fmt --check` 0, `git diff --check` 0. The brief with the full attack list is `21-smoke-ssh-lane-decoupling.md`. **The cross-review by Kimi K3.1 Pro landed: PASS-WITH-FIXES — no F1, one F2, two F3.** The reviewer confirmed the race is gone **by construction** (both SSH images are unmarked ⇒ `source_disk` is `None` ⇒ neither VM reaches the push), that no other lane still asserts a marker its disk can no longer produce, that the key read is **silent** when the files are absent, that the **production path skips it entirely** (`if !production`), that the install lane's marked volume and its ten disk/install markers are untouched, and that **A5 remains necessary** (the early listener is armed before the 1.4 MB fetch, so an early SYN is still never RST'd). **F2-1**: the lane does **not deterministically** enforce "neither VM pushes" — nothing pins the two SSH call sites and the push mock is still running in that lane, so a regression to `true` at `xtask/src/main.rs:1181`/`:1192` leaves the **whole host suite green** (the reviewer reproduced it: 47 + 8 tests, exit 0) and the lane could still pass whenever the two pushes happened to serialise. **F3-1**: two stale comments still say both VMs push. **F3-2**: the successful **server** serial is written to `target/iso-root/sshd-server-serial.log` (later ISO builds wipe it) and printed only on failure, so a successful run's server stream is not available for independent review. **The fix landed** (`dbc6ffc`, author **Kimi K3.1 Pro**; two files: `xtask/src/main.rs`, `xtask/src/mocks.rs`): the push responders are **gone from the SSH lane** (no `write_push_mock`, no `push_mock_loop` — `:8090`/`:8091` stay **closed** there, so any future push **fails loudly**; the install lane is untouched and still gets the mock and still asserts `GIT_CHECKOUT_OK`, `GIT_STORE_OK`, `GIT_PUSH_OK`, `NETINST_OK`); both SSH volumes are built by one helper that the lane and a new host test **share**, and the test requires the source-magic-plus-checksum region to be **zero** on each; a shared pure predicate (`forbidden_ssh_serial_marker`) rejects the ten installer/push strings in **both** captured streams (after the client's stream is fully drained); the four client markers, the four server markers and `INTEROP_OK` are **unchanged**; the stale comments are fixed; and the successful **server** serial is now written with `create_new` to `target/smoke-ssh-logs/sshd-server-serial-<nanos>-<pid>.log` (outside `target/iso-root`) — a run **cannot pass** unless the retention succeeded. The author's mutations: flipping the two `source_mark` literals → **101**; restoring `push_mock_loop` → **101**; `:8090` in the SSH script → **101**; 10/10 forbidden strings rejected; 29/29 allowed markers accepted. **The operator's gates are green:** `cargo test -p xtask --bin xtask` 0 (59), `cargo test -p xtask` 0 (59 + 8), both clippy runs 0, `rustfmt --check` on both files 0, `git diff --check` 0, and **`smoke-ssh` 5/6 green** (89 s / 19 s / 15 s / 15 s / 15 s) with **0 leftover containers** — the one red was an **external** flake (the server VM's real GitHub fetch aborted `git: pack refused: TrailerMismatch`, the fail-closed verdict on a corrupted transfer; ~999 KB against a 2 MiB cap, so not a size limit). Every **retained** server serial was checked: **zero** forbidden markers, the four server markers in order. **A7 is verified.** The re-review by **GLM-5.3-Flash** landed: **PASS** — no F1, no F2. The F2 is closed deterministically at **three independent layers**: (1) the push responders are **gone from the SSH lane** (`:8090`/`:8091` stay **closed** there, so any future push gets *connection refused* and the kernel's `FATAL: git: push:` — fails loudly); (2) both SSH volumes are built by one helper that the lane and a host test **share**, and the test requires the source-magic-**and**-checksum region (bytes 62..80, exactly what the kernel's `has_magic` checks) to be zero — flipping either literal is host-test-visible (the reviewer reproduced **101** twice, once per literal); (3) a shared **pure** predicate rejects the ten installer/push strings in **both** captured streams, and the check catches the **attempt**, not only the success (every push path prints the `git: push:` prefix, including the first line before any network I/O). The reviewer checked **every pair** of allowed vs forbidden markers for substring collisions (notably: `NETINST_OK` contains `INST_OK` — both forbidden, so the verdict is identical) and confirmed the **install lane is byte-identical in behaviour** (still `write_disk_image`, still the push mock, still its four markers). The retention is fail-closed: `create_new` under `target/smoke-ssh-logs/` (a sibling of `target/iso-root`, so an ISO build cannot wipe it), and a run **cannot pass** unless the retention succeeded. Three non-blocking F3. |

## Running right now (the concurrency ledger)

| Item | Model | What it is doing |
|---|---|---|
| **D1 — the cap raise** | Kimi K3.1 Pro | raising **four** `mmpolicy` constants: `MAX_LIVE_PAGES` and `MAX_PAGES_PER_MAPPING` from the measured `std`-linked ELF (the **extents**, never the hash), and `MAX_LIVE_VMAS` and `MAX_WINDOW_SPAN` from an explicit **demand model** (D4's shape is one `mmap` per allocation with **no address reuse**, so the 16-VMA cap and the never-moving 1 MiB high-water window are the two bounds that actually make a `std` program abort). **Scope expanded** by the operator: `user/stdhello` (its hard-coded `MAX_MAPPING_BYTES` probe must derive from `mmpolicy` instead) and `kernel/src/userland/mm.rs` (the **cumulative** `MAX_TABLE_FRAMES_PER_PROCESS = 4` inventory, whose justification is explicitly tied to the **1 MiB** window, must move with the 4 MiB window — the bound must become host-testable in `mmpolicy`). The agent's own measurement: the `std`-linked ELF is **46 232 bytes**, **5 + 1 + 2 = 8** page-rounded `PT_LOAD` pages, **span 8** (the older fixture's span 7 shared a page), loader charge **12** pages. |
| **B4 — the pixel proof** | Kimi K3.1 Pro | the `desktoptest` PPM assertions: the desktop app's final phase creates a 200×150 surface, fills it yellow, marks the top-left magenta and the bottom-right green, creates the window at (660, 420) and presents it; the harness gains an HMP `screendump`, a `wait_window_pixels` step, a **loud** framebuffer-size gate (≥ 864×596) and the five assertions — one of which is **negative** |
| **B3's F1 fix cross-review** (`1a11e59`) | GLM-5.3-Flash | attacking the removal of the inert `< 100 ms` guard: is the lane timeout really the hang guard, is the present's own work really bounded, did any other assertion get weakened, and is the routing deviation honestly recorded? |
| **`9fff4e2`'s re-review** | MiniMax-M3.1-Flash | attacking B2's residual-F2 pin: are the new `mmpolicy` tests non-vacuous, do the page-cap clauses match what the kernel really enforces, and does the surface-layout overflow arithmetic hold against a malformed descriptor? |
| **D4's packet re-review** | GLM-5.3-Flash | attacking the two F2 fixes: is the named `reemplazo_syscall` seam genuinely implementable, and is the page-rounded length convention stated consistently with **no survivor** of the old exact-size wording? |
| **★ the GPUI-shaped ring-3 API** | MiniMax-M3.1-Flash | the roadmap critical-path audit found that the user's headline GUI deliverable has **no roadmap row at all**: writing the **UAL-10** row and its execution packet (the API shape, the font's home, immediate vs retained, the desktop app's migration, the event loop, the `std` dependency, the crate's build gate) |

**Kimi concurrency: two agents active** (D1 and B4) — the cap.

**Landed and lane-verified since the last snapshot:** **B2c** (`80c5fde`,
the spatial partition), **B3** (`8cf4ae5`, the ring-3 window proof) and the
**B2b F3s** (`1997372`, the plain lane's neutrality + the install outcomes).
The operator's matrix, re-run on `1997372`: `smoke-user` **PASS** with **36**
markers and `gfx: window intersects the console band` immediately before
`USER_WINDOW_OK`; `wmtest` **PASS** with all **nine** PPM frames
**byte-identical** to the committed baseline; `desktoptest` **PASS**; the
plain `smoke` **PASS** with **27** markers and **zero** `gfx: ring-3
compositor` lines; **0** leftover containers. Host gates: `cargo test -p
mmpolicy` **0** (78 + 1), `cargo test -p xtask` **0** (60 + 8),
`cargo xtask check` **0**, `cargo fmt --all -- --check` **0**, `git diff
--check` **0**.

**The operator's correction to the audit's host-side build command.** The
audit recorded `cargo build --manifest-path user/<crate>/Cargo.toml --release
--target x86_64-unknown-none` → exit 0. **That command does not link.** The
ring-3 crates' `build.rs` adds only `-T user.ld`; the code model is
deliberately scoped to the xtask cargo invocation (`xtask/src/build.rs:219-222`),
so the bare command dies with dozens of `relocation R_X86_64_32S out of
range` errors. The working form adds
`RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large"`.
Briefs 18 and 19 now carry the corrected command.

**Settled by the operator: D-15** (`91-decisions-ledger.md`) — one reserved
syscall block, **40–60**, with a single canonical table. UAL-6 takes **40** /
**41** (`gfx_event_read` / `gfx_wait_event`); the `std` plan's proposed block
shifts **+2** (40–58 → 42–60), which leaves `random_bytes` at **45** and
`mem_map_aligned` at **51**. The live numbers `0..=39` do not move. **The
renumbering is applied**: `docs/std-port-plan.md`'s table and its prose, brief
20's D5/D6/D7 rows, brief 30's stage table and the roadmap's UAL-3 row all
carry the new numbers.

**Next moves, in order:** collect D1 and B4 → the operator's lane matrix
again → cross-review **D1**, **B4**, **B2b's F3s** and **B3's F1 fix** →
launch **D4** (the mapping-backed `GlobalAlloc`, packet
`28-std-d4-mapping-allocator.md`) → the **GPUI-shaped API** slice.

## Reviews received, not yet recorded in the roadmap

- **UAL-5 B2's F2 re-review (`fc45164`)** — **MiniMax-M3.1-Flash,
  PASS-WITH-FIXES**: no F1; the F2-1 (the stale `docs/userland.md` count) is
  closed. **One residual F2:** three fail-closed clauses of
  `mmpolicy::checked_surface_info` were **unpinned** — a neighbouring clause
  caught each hostile input first, so `pixels.checked_mul(4)` →
  `wrapping_mul(4)`, `width.checked_mul(height)` → `wrapping_mul` and
  `pages > MAX_SURFACE_PAGES_PER_MAPPING` → `+ 1` each left
  `cargo test -p mmpolicy` **green** while the rule started accepting a
  hostile surface. **The fix landed** (`9fff4e2`, author Kimi K3.1 Pro,
  **tests only** — the implementation did not change): three assertions that
  isolate one clause each, and the author's mutation sweep turned the suite
  **red (101) exactly once per mutation** (M3, M6, M7). The reviewer also ran
  a differential harness over **all 2³² canonical encodings**, two 2³²
  high-/low-half sweeps, 50 M random `u64` and 5 M random surface tuples:
  **0 mismatches**.
- **UAL-5 B2b (`2ad9807`)** — **MiniMax-M3.1-Flash, PASS-WITH-FIXES**: no F1;
  the one-seam claim, the install ordering (after the module check, before
  the ELF load), the idempotence and the `smoke-user` pin all hold. **One
  F2:** on the ring-3 path the **text mirror stays enabled**, so the console
  and the compositor are two unarbitrated writers of the same panel —
  `gfx_window_present` → `flush_full` replaces the whole panel (discarding the
  mirrored console) and `NR_VGA_FLUSH` → `fb::cell` stamps a glyph **over** the
  presented window. Latent at `2ad9807`, **live in B3** (whose first present
  would land it silently, since B3 asserts return codes and not pixels). The
  operator's decision: the **spatial partition** — the console owns the top
  text band (`rows * 8 * scale` pixel rows), the compositor owns the rows
  below; the rule lives in `mmpolicy` (host-testable), `fb` exposes the band,
  `vga::clear_screen` stops wiping the compositor's area, `flush_full` writes
  only the rows the compositor owns, and `gfx_window_create` **refuses** a
  window that intersects the band with `EINVAL`. The fix is in flight. Seven
  **F3** (the plain-`smoke` neutrality is not machine-pinned; the third
  "already installed" outcome is silent; no `logdisk`/`rtc::trace` record for
  the install; two unreachable refusals are listed; the one-shot/fatal
  escalation is asymmetric; the install logic has no machine-checkable test;
  and the 4,096,000-byte back buffer is a static `.bss` charged to no budget).
- **`std` D3b (`7a5628d`)** — **GLM-5.3-Flash, PASS-WITH-FIXES**: no F1; the
  **2 → 0** gate is real (both ends reproduced, exit **101** before / **0**
  after, 0 warnings), the `cfg_select!` arm reaches the backend, the
  exclusion-list hunk is load-bearing (reverting it yields **E0255**),
  `RandomState` never routes through the aborting `fill_bytes`, and the
  example is a **real** link of the patched `std` (the final link argv carries
  both linker scripts, entry `0x8000001de0` = `main`). **One F2 — the proof
  instrument:** `user/stdpal/scan_isa.py` lacks the repository's
  `FORBIDDEN_OTHER` set (BMI/BMI2/ADX/AES/MOVBE/RDRAND/…) and **passes an
  empty disassembly** (`ISA_SCAN_OK instructions=0`). The reviewer also
  reported 9 `tzcnt` in the artifact and predicted silent wrong results on
  the Merom; **the operator's byte-level measurement refutes the harm claim**:
  the bytes are `F3 0F BC` = LLVM's deliberate **`rep bsf`** (the pinned
  `llc` emits `movl $32, %eax; rep bsfl` without BMI and `tzcntl` with BMI),
  which is **x86-64-v1-legal** and executes as BSF on the Merom, and **every
  one of the 9 sites is guarded by a zero-check branch** that jumps over the
  instruction — so the BSF-vs-TZCNT difference is unobservable. The
  instrument gap is real and is being closed (the forbidden set, the empty
  guard, the alias policy under a mandatory target-feature gate, and a
  stdlib-`unittest` fixture suite). Two **F3**: two quoted hashes with no
  re-derivable method, and "not unpredictable across boots" — the keys are
  **constant** across boots on this target (fixed user stack, no ASLR).
- **UAL-5 B1's F2 fix (`612a9d0`)** — **MiniMax-M3.1-Flash, PASS**: no F1, no
  F2; **B1's F2-1 soundness hole is genuinely closed and machine-checked**. The
  reviewer confirmed the old safe `pub fn compositor_mut() -> Option<&'static
  mut Compositor>` is **gone tree-wide** and ran an **eight-shape escape
  battery** against the model's byte-identical closure signature: returning the
  argument, reborrowing it, stashing it in a `static mut`, `mem::take`,
  capturing it in a `Box<dyn FnOnce()>` — every one is a **compile error**
  (`lifetime may not live long enough`, `E0521`, `E0277`), and the two that
  compile need `unsafe` to *use*. It corrected the guard hypothesis: the guard
  does **not** fail open and is **not** poisoned — `swap(true)` leaves the flag
  true on a refused attempt, the `assert!` fires **before** the guard value
  exists (so the refused attempt never owns a release), the outer guard keeps
  the flag, and after it drops a fresh acquisition succeeds. In production a
  re-entrancy is a **hard halt** (the kernel cannot unwind), which is
  fail-closed. Eight **F3**, of which **two are filed as follow-ups**:
  **F3-2** — the Miri lane proves the *model*, not production, and stays green
  if the old unsound API is restored verbatim (the operator reproduced this);
  **F3-4** — a **failed** install **burns** the one-shot back buffer (the flag
  flips *before* the construction, so every later install answers
  `BackBufferUnavailable`), latent today because `UnsupportedFormat`,
  `SurfaceMismatch` and the `Surface::new` failure are all unreachable. The
  other six: the runner never asserts the `COMPOSITOR_MIRI_OK` marker it
  documents (**F3-1**); the runner's `cargo miri run` has no `--bin`, so a
  second binary breaks it (**F3-3**); the "releases even if the closure
  unwinds" comment is false in production (**F3-5**); the model's second
  install **panics** where production returns `Err` (**F3-6**);
  `Compositor::new` is `pub`, so safe kernel code could build a second
  compositor (**F3-7**); and the same safe-`&'static mut`-accessor shape
  survives in **seven other** singletons, which is pre-existing and out of
  scope (**F3-8**). **Note the topology:** the packet named `f5b053a` as the
  parent, but that commit is the **child**; the true parent is `60c175b`.
- **`std` D3 (`998249c`)** — **GLM-5.3-Flash, PASS**: no F1, no F2; **D3 is
  verified**. The reviewer reproduced **both** ends of the ladder (the D2 tree
  is exactly **1** diagnostic and the D3 tree exactly **2**, so "1 → 2 is a
  lifted cascade, not a regression" is *proven*, not assumed), the patch's
  **0/0/1/0** identity quadruple, the **disjointness** of `0001`–`0003`'s
  upstream file sets, and the fact that a corrupted context line makes the
  preparer exit **1** with **no** tree left behind. It proved the dispatch arm
  is actually **reached** (`rustc --print cfg` shows **no** `target_family`
  and **no** `target_thread_local` for this target, so the outer dispatch
  selects the `os` backend, the guard selects `key_based`, and the new arm is
  the first match before `_ => {}`) and that the module path resolves to
  `sys/thread_local/key/reemplazo.rs`. It verified the **four-name API
  surface** item by item against upstream (`get`/`set` unsafe with matching
  signatures, `LazyKey::new`'s `const` + `Option<unsafe extern "C" fn(*mut
  u8)>`, `force(&self) -> super::Key` resolving to the *same nominal type*
  through the re-export, `Key: Copy`, `LazyKey: Sync`), and confirmed the
  **sentinel protocol** is a **static** property that holds (null / `1` / `2`
  round-trip verbatim; `cleanup_pending()` is true after `enable()`; the
  no-provenance pattern is identical to upstream's own `windows.rs`/`sgx.rs`)
  while being **unreachable at runtime today** — the docs never claim
  otherwise. It proved the **slot accounting** is loud and bounded (256
  claims succeed, the 257th aborts, the counter never wraps onto slot zero;
  the real key floor is ≈ **6–10**, so 256 is comfortable), the **publication
  order** is sound (Release/Acquire), the module trips **none** of the seven
  upstream-denied lints, and the "inherited Clippy envelope" claim is
  **measurable as stated** (a host-only harness compiling the exact generated
  module → exit **0**). Three **F3**: `Key` derives only `Clone, Copy`, so
  upstream's own shared `key/tests.rs::smoke()` (which needs `PartialEq +
  Debug`) cannot be wired in — the reviewer recommends adding the derives and
  the test module opportunistically later; the `lazy_init` comment could be
  misread as "thread-ready once `singlethread` goes away" (the *storage* is
  what must change); and the three SHA-256 values in the build log are quoted
  without naming the hash command. **No ISA scan was possible or claimed**
  (the build is red at `sys/random` by design).
- **UAL-5 B2 (`c0d99c0`)** — **MiniMax-M3.1-Flash, PASS-WITH-FIXES**: no F1;
  no memory-safety hole, no fail-open path, no panic path, no ABI drift and no
  errno drift; the `IF=0` concurrency argument holds on the real hardware
  mechanism (the `int 0x80` gate is an *interrupt* gate, so the CPU clears IF
  on entry). **Two F2s:** **F2-1** `docs/userland.md:15` still stated the
  pre-B2 ABI (*37 numbers, `0..=36`*) — a **fourth** representation of the
  live ABI that the `xtask/src/abi.rs` guard does not read; the operator has
  fixed it to *40 numbers, `0..=39`* (the fix folds into B2's F2-2 commit).
  **F2-2** the slice's **three new kernel unit tests can never execute**: the
  kernel crate is `no_std` and only ever built for `x86_64-unknown-none`, and
  `cargo xtask check` cross-**builds** but never cross-**tests** it — so the
  slice's canonicalisation and layout rules were unproven by the repo's own
  machinery. The prescribed fix is to move both pure validators into
  `mmpolicy` and test them there (`cargo test -p mmpolicy` **is** in the
  gate); the third test (`dispatch_gfx_window(u64::MAX, …) == None`) cannot
  move — the dispatch has a deep kernel dependency web — and stays as a
  documented limitation. The reviewer's own probe confirms the **behaviour**
  is correct (a proof gap, not a defect), and the **F3**s are six: the
  window id is taken as a `u64` although the ABI types it `i64` (negative
  ids are refused by bit layout rather than by rule), the window path
  collapses `EPERM` to `EINVAL` (currently unreachable, a latent trap), a
  short framebuffer write makes `destroy` report `EINVAL` *after* the window
  was destroyed, the `i64::try_from` on the publishable id can never fail,
  the slice had **zero runtime reachability** at its commit (the very gap B2b
  closed), and B2's `compositor_mut()` dependency was closed upstream by
  `612a9d0` with a purely mechanical re-wrap.
- **`std` D2 (`60c175b`)** — **GLM-5.3-Flash, PASS**: no F1, no F2. The
  reviewer independently reproduced the **4 → 1** gate (both diagnostic lists
  verbatim, exit **101** in both trees), the patch's four identity checks, the
  four-function surface against upstream's `unix.rs` (and proved that the
  unix-cfg'd `errno_location`/`set_errno` re-exports **cannot** activate on
  this target — `rustc --print cfg` shows no `target_family` at all), the
  errno table against the live ABI (the kernel's errno set is **exactly** the
  seven table entries), the preparer's five refusal reproductions, its
  idempotence (three runs → one identical content hash) and the fact that the
  installed toolchain is never modified. Four **F3** documentation-precision
  notes: `PATCHING.md` was stale (now fixed by the **series** table in
  `998249c`), the commit's hash prefixes are not reproducible as documented,
  the "any failure removes the whole generated tree" claim is scoped to the
  patch stage (a copy-stage failure can leave a partial *unpatched* tree),
  and the cited evidence logs live under gitignored `target/`. One
  recommendation: the errno→`ErrorKind`/message table has **no committed
  machine-checkable test** yet (the author's harness is uncommitted) — it
  should be committed in a later slice of the ladder.
- **UAL-4b F3 remediation (stage A1)** — the **round-2** review
  (MiniMax-M3.1-Flash, PASS-WITH-FIXES, no F1) is recorded in the roadmap
  row; the two F2 it opened (the match-arm regression and the helper-in-an-arm
  body) are **closed by round 3** (`9bcf88e`), whose re-review is in flight.
  The earlier findings, for the record: **F2-1** — the guard detected a
  *spelling*, not the invariant (six silent bypasses: a local binding, a
  `const` binding, `mem::replace`, `ptr::write`, a renamed field, an aliased
  variant path); **F2-2** — the guard's scope rested on an **unasserted privacy
  fact** (it walked only `kernel/src/userland/`, so a clean-compiling `&mut
  State` accessor plus a publication in `kernel/src/main.rs` compiled *and*
  passed the guard). The operator's own two findings were adjudicated: the
  `sched_mut` privacy finding was **confirmed but upgraded** to F2-2 (the
  `pub(crate)` spelling is caught by rustc's `private_interfaces` lint, not by
  the guard — the reviewer supplied the stronger, clean-compiling falsifier),
  and the "a rename silently disables the invariant" finding was **not
  reproducible as stated** (a global field *or* variant rename makes the guard
  fail loudly, exit 101 — the real shape of that risk is the indirection holes
  of F2-1).
- **ABI drift guard (`ad137e3`)** — MiniMax-M3.1-Flash, **PASS-WITH-FIXES**: no
  F1; one **F2** (a declaration that does not start its line is invisible, so a
  new syscall number in the kernel can pass the three-way check — proved
  directly) and two F3 (the document's unchecked title; the first-match
  anchor's fail-closed behaviour). Brief: `13-abi-guard-cross-review.md`.
  The fix is in flight.
- **UAL-4b (`bf6e7a3`)** — GLM-5.3-Flash, **PASS-WITH-FIXES**: no F1, no F2; two
  F3 (the false `Exited` invariant, the handle sign/generation wrap). Brief:
  `10-ual4b-f3-remediation.md`.
- **`std` S0 (`c794430`)** — MiniMax-M3.1-Flash, **PASS-WITH-FIXES**: one F2 (the
  committed README/plan contradict the committed target JSON) and five F3.
  Brief: `11-std-s0-review-fixes.md`.
- **`std` S0 review fixes (`3724277` + `48182da`)** — **GLM-5.3-Flash**,
  **PASS-WITH-FIXES**: **no F1, no F2**. The reviewer independently reproduced
  every claim: the preparer is idempotent (identical aggregate content hash
  over two runs), the `std` build still reports **exactly 4** diagnostics and
  no new one, the cargo pin is enforced *before* any copy, the opening-brace
  anchor fails closed on a BOM'd JSON, the repo-root guard precedes the
  `rm -rf` (a pre-seeded marker survives a refusal), and the `singlethread`
  codegen claim is **true as written** — an atomic probe compiled against both
  target variants is **byte-identical** (10 instructions, 3 `lock` prefixes in
  both). Four **F3** remain: **N1** the *probe* (not just the preparer) still
  deletes external content through an intermediate symlink, so F3-4 is only
  **partially** closed; **N2** the preparer's `mkdir -p` runs *before* the
  physical check, so a refusal still creates a directory outside the repo
  (the "untouched" claim is overstated); **N3** the plan quotes a sentence the
  F2 fix deleted, citing a now-wrong line; **N4** a stale line-number citation
  to the UAL-8 roadmap row (added by the very commit that wrote it). N3 and N4
  are **closed by the operator** (the citations now name the row instead of the
  line — the roadmap grows); N1 and N2 are shell-script changes and are queued
  for Kimi. Also recorded: the probe hard-fails once S2 removes `singlethread`
  (deliberate, fail-loud, by design).
- **`bfc6186` (the push verifier)** — GLM-5.3-Flash, **PASS-WITH-FIXES**: one
  F1 (a stale docstring — **fixed** in `940adf4`) and one optional F2 (an
  occurrence cap — **deliberately deferred**, with the reasoning recorded in
  that commit's message).

## The live ABI (the number that everything else depends on)

- **40 numbers, `0..=39`.** The next free number is **40**.
- Three representations that must agree, enforced by `xtask/src/abi.rs`:
  the kernel dispatch constants (`kernel/src/userland/syscall.rs` and its
  per-subsystem siblings), the `userlib` mirror (`userlib/src/lib.rs`), and the
  §4 table in `docs/syscall-abi.md`.
- 33–36 are the UAL-4b shared-surface calls. **37–39 are UAL-5's window
  calls** (`gfx_window_create` / `gfx_window_present` / `gfx_window_destroy`),
  landed in `c0d99c0`. 40+ are **proposed**, not live.
- The `std` port plan's proposals were renumbered to 37–55 in `cf96d4f`
  because UAL-4b had already taken 33–36; UAL-5 then took **37–39**, so
  `c0d99c0` renumbered the plan's block to **40–58 in the same change** —
  the operator's decision, recorded in `12-ual5-window.md` §2.

### Marker chains (do not weaken, do not reorder)

- **`cargo xtask smoke`** — 27 markers:
  `BOOT_OK → VGA_OK → FB_OK → MEM_OK → ALLOC_OK → RTC_OK → PCI_OK →
  USB_KBD_OK → E1000_OK → NET_OK → PING_OK → DHCP_OK → DNS_OK → TCP_OK →
  TLS_OK → HTTP_OK → GIT_LSREMOTE_OK → GIT_FETCH_OK → SSH_KEXINIT_OK →
  SSH_KEX_OK → INT_OK → TUI_OK → EDITOR_OK → AI_CHAT_OK → AI_EDIT_OK →
  SHELL_OK → KEYBOARD_OK`.
- **`cargo xtask smoke-user`** — 35 markers: the same boot chain with
  `TUI_OK`/`EDITOR_OK`/`AI_CHAT_OK`/`AI_EDIT_OK` replaced by `SHELL_OK`, plus
  `ELF_OK, USER_RUN_OK, SYSCALL_OK, USER_CONSOLE_OK, USER_SHELL_OK,
  USER_FS_OK, USER_EDITOR_OK, USER_SURFACE_OK, USER_NET_OK, USER_RETURN_OK,
  SCHED_RR_OK, USER_YIELD_OK, USER_FAULT_OK`.
  `USER_SURFACE_OK` sits between `USER_EDITOR_OK` and `USER_NET_OK`.

## The binding budgets

| Budget | Value | Where |
|---|---|---|
| Live anonymous pages per process | 64 (256 KiB) | `mmpolicy` |
| Live VMAs per process | 16 | `mmpolicy` |
| Pages per mapping | 64 | `mmpolicy` |
| Allocation window | 1 MiB | `mmpolicy` |
| Shared surfaces per process | 2 (1024 pages) | `mmpolicy` |
| Shared surfaces globally | 4 (4096 pages) | `mmpolicy` |
| Per-process kernel stack | 16 KiB, canaried | `kernel/src/userland/process.rs` |

**The measured `std` loader charge is the binding constraint for stage D:** the
current core-only ring-3 ELF charges **5 loader pages + 4 stack pages of the
64**, while a trivial host `std` program maps **76 pages** of text+data — the
loader charge alone crosses the cap. The cap raise must precede the allocator.

## Environment facts that are easy to get wrong

- **The `std` source override is `__CARGO_TESTS_ONLY_SRC_ROOT`, not
  `RUST_SRC_PATH`.** The pinned Cargo does not honour `RUST_SRC_PATH` for
  `build-std`; `__CARGO_TESTS_ONLY_SRC_ROOT` is the internal hook
  (`src/compiler/standard_lib.rs::detect_sysroot_src_path` at cargo commit
  `f93c676e3e7ab1aee08dc95d869700f6b99a1a20`). Build from `user/stdpal/`:
  `RUST_SRC=$(./prepare-sysroot.sh)` then
  `env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" CARGO_TARGET_DIR=target/stdpal/<dir> cargo +nightly-2026-11-20 -Zjson-target-spec build --release -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem --target targets/x86_64-reemplazo-user.json`.
- **The rustc target-spec field is `"singlethread": true`.** The plan's
  `max-threads` hypothesis is false; `max-threads` is rejected as an unknown
  field. The field is a **temporary S1 mutation** and must be **removed in
  S2**; the disclosure and the gate are now consistent across the README,
  `PATCHING.md`, the plan and the UAL-8 roadmap row (stage A2, closed).
- **`std::sys::pal` exists upstream** in the pinned nightly (it falls through to
  its `unsupported` PAL), so the port adds a `target_os = "reemplazo"` arm
  rather than inventing a module.
- **`cargo clippy --workspace --all-targets -- -D warnings` fails** in the
  untouched `user/hello` crate (a host-test `no_std` unwinding / duplicate
  `panic_impl` problem). It is pre-existing, `user/hello` is excluded from
  `default-members`, and the prescribed `cargo xtask check` gate does not hit
  it. **Do not "fix" it as a side effect of another slice.**
- **`user/net` is a standalone workspace root** with its own `Cargo.lock` and
  link args. It uses `use userlib as sys;`. Its own comment is a landmine: an
  all-zero `static mut` lands in `.bss` and rust-lld may emit a second R|W
  `PT_LOAD`, which the loader refuses — hence the stack-local read-back buffers
  in `user/net/src/surface.rs`.

## Blocked (not a defect, not work in progress)

- **Physical install over Debian** — needs explicit human confirmation. One-way
  trip on the target (no keyboard, no serial, no network on the native boot).
- **A real GitHub push** — needs credentials.
- **A real AI provider** — needs credentials.
- **`netinstall-real`** — needs a published `payload.tar`.
- **The native idle-CPU duty cycle** — needs a person next to the MacBook;
  the Debian host `192.168.1.67` was unreachable at the time of writing.
- **Full upstream GPUI on the GMA950** — off the table by hardware (GL 2.1, no
  Vulkan; `wgpu` needs GL 3.3+). The target is a GPUI-*shaped* API over the
  native compositor.
