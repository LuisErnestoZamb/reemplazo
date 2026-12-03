# Current state — the ledger

**Snapshot:** 2026-12-02, branch `main`, HEAD `a029389`.
Keep this file short. It is the first thing an agent reads and the last thing
it should have to re-derive.

## What landed (newest first)

| Commit | What it is | Author / reviewer |
|---|---|---|
| `18bbaf9` | fix: close the `std`-port scripts' last two hardening findings (N1, N2) | Kimi K3.1 Pro — **cross-review in flight** (GLM-5.3-Flash) |
| `4f0ac0e` | fix: key the exit guard on the value, not the assignment spelling | Kimi K3.1 Pro — **re-review in flight** (MiniMax-M3.1-Flash) |
| `b5f90d0` | docs: UAL-5's B2 execution packet, and B1's registry scope corrected | operator |
| `0fa275c` | docs: Laguna XS 2.1 as the last fallback in the model routing chain | operator |
| `b6a9103` | docs: refresh the execution packets — the landed slices, the four open reviews, B1's packet | operator |
| `dec699f` | docs: record the A1, A2, A3 and A5 verdicts and the `smoke-ssh` diagnosis | operator |
| `7031802` | fix: close the ABI drift guard's F2 — a declaration that does not start its line | Kimi K3.1 Pro — **reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES; two latent F2 and one F3 recorded as follow-ups) |
| `39d06f6` | fix: arm the sshd listener before the boot chain so an early SYN is never RST'd | Kimi K3.1 Pro — **cross-review in flight** (MiniMax-M3.1-Flash) |
| `c5aa00b` | fix: close the UAL-4b F3 findings — one drained `Exited` publication and a handle ABI | GLM-5.3-Flash (Kimi's partial) — **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES; the two F2 are in flight) |
| `a029389` | docs: the ABI drift guard's cross-review verdict — PASS-WITH-FIXES (one F2: a declaration that does not start its line is invisible; two F3) | MiniMax-M3.1-Flash (reviewer) |
| `48182da` | fix: close the `std` S0 hardening findings (the preparer's ordering, the cargo pin, the symlink guard, the probe's anchor, the upstream caveat) | MiniMax-M3.1-Flash — **reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES; N1/N2 are in flight) |
| `3724277` | docs: close the `std` S0 documentation contradiction and record the `smoke-ssh` fragility | MiniMax-M3.1-Flash — **reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES) |
| `c119e85` | docs: cut the work into staged briefs under `docs/agent-briefs/` | operator |
| `cf96d4f` | docs: renumber the `std` port plan's proposed syscalls 33–51 → 37–55 (UAL-4b had taken 33–36) | operator |
| `940adf4` | fix: correct the stale blob-count wording in the push verifier (F1 of the `bfc6186` review) | operator, after GLM-5.3-Flash |
| `ad137e3` | fix: make the ABI drift guard see every syscall constant declaration (comment/attribute normalisation) | Kimi K3.1 Pro — **reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES; the F2 fix is in flight) |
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
| A1's F2 fix (the exit guard) | **Kimi K3.1 Pro** | **Landed** (`4f0ac0e`): the guard is now **value-keyed** — it classifies every `Exited` mention as a variant declaration / qualified / aliased / bare, exempts the read-only shapes (comparison, match-arm pattern, struct-literal field, `matches!` argument), and requires exactly one publication inside `publish_exited`, as a plain `.state` assignment, with `teardown_pid(` before it. The walk covers **`kernel/src`** and the `enum State` lookup **fails closed**. The six silent bypasses are closed; F3-6 (publish only an allocated slot; the drain stays unconditional), F3-7 (the two fail-closed branches now have tests), F3-8, F3-5, F3-4 and F3-3 are closed too. **The operator's gates are green:** `cargo xtask check` exit 0 on the committed state in an isolated copy, `cargo test -p mmpolicy` 63+1, `cargo test -p xtask` 46+8, `clippy -p xtask` and `clippy -p kernel --target x86_64-unknown-none` both 0, `fmt --check` 0, and **`smoke-user` exit 0 with 35/35 markers** and no leftover container. **The MiniMax re-review landed (PASS-WITH-FIXES, no F1): the two targeted F2 are closed and independently reproduced, but two new F2 are open — one of them a REGRESSION: a publication in a match arm's expression body (`0 => p.state = State::Exited`) is invisible to the new value-keyed detector, while the old spelling-keyed one caught it; and the value routed through a helper in a match-arm body (`h2_take(p, State::Exited)`) is invisible too. Five F3 (compound assignment exempted but not documented; the `matches!` scanner's swallow on invalid Rust; the brief's stale "structural"; the substring-only F3-4 assertion — an accepted limitation; a stale test name). Round 3 (the arm-region fix) is in flight with MiniMax-M3.1-Flash; the slice is **not** called verified. |
| `smoke-ssh` cross-review (stage A5) | **MiniMax-M3.1-Flash** | A5 **landed** (`39d06f6`) and **cross-reviewed: GLM-5.3-Flash, PASS** — no F1, no F2; **A5 is verified**. The fix: the listener is armed **before** the long boot chain (300 s idle timeout, so an accepted connection survives), `serve_once` *ensures* rather than re-arms the listener, an expired window re-listens, the client's pre-banner probe is three-way (answered / closed-with-zero-bytes / silent) with only the two pre-banner shapes retrying, and the interop marker is keyed by the **authenticated user** (`reemplazo`), not by window index. The reviewer attacked the smoltcp state machine (`Listen` transmits nothing; `listen()` is legal from `TimeWait`; `ensure_listener` must not abort a live socket), the three-way classification (FIN-with-bytes → answered; orderly close → closed; RST → closed; silence → silent), the **no double-RST** property after `abort_probe`, the interop unforgeability (only the exact authenticated user mints the marker — the kernel's own client authenticates as `git`), the fail-closed discipline, and the **time-budget arithmetic** (3 × 45 s windows vs the interop's 60 s vs xtask's 90 s), and closed with margin in every reachable schedule. Two **F3**, both closed by the operator: the probe budget's *enforced* wall-clock bound is `PROBE_RETRY_MS` + one in-flight attempt's `connect()` deadline (10 s) + one in-flight attempt's liveness wait (10 s) = **50 s**, not 30 s (the deadline is checked *between* attempts) — the constant's doc comment now says so; and `AGENTS.md`'s "two sequential connections per `serve_once`" was stale (the slice raises it to **three**, and the interop marker is keyed by the authenticated user) — the sentence is fixed. |
| ABI guard cross-review (stage A3) | **GLM-5.3-Flash** (reviewer) | **Landed and reviewed** — the F2 fix (`7031802`) is **PASS-WITH-FIXES**, no F1. The reviewer ran 66 independent attack cases; the position hole is closed and there are **zero false positives** on the real tree. Two **latent fail-open F2s** and one F3 remain, all **independently reproduced by the operator**: a declaration whose name and colon are **split across lines** (`pub const NR_FOO` ⏎ `: u64 = 37;`) is invisible; a **homoglyph** `NR_` name (Cyrillic `О`) is invisible; and the title's range check **silently disappears** on a spelling variant (`numbers: 0–36`). None is live today; all three are mandatory before the `std` port adds nineteen numbers. **The operator's earlier `&raw const` reproduction was measuring a stale prebuilt binary** — on a fresh build of `HEAD` the use is correctly ignored (exit 0). |
| A2's N1/N2 (the `stdpal` scripts) | **Kimi K3.1 Pro** | A2 **landed** (`3724277` + `48182da`) and the cross-review landed (**GLM-5.3-Flash**, PASS-WITH-FIXES, no F1, no F2). The two documentation F3 are **closed by the operator** (the citations now name the roadmap *row*, not a line). The two script F3 **landed** in `18bbaf9`: **N1** the *probe* no longer deletes external content through an intermediate symlink (it resolves the physical destination and refuses before the `rm -rf`; the reviewer's canary survives), and **N2** the preparer's `mkdir -p` now runs **below** the physical check (a refusal creates nothing outside the repository). **The re-review by GLM-5.3-Flash landed: PASS** — no F1, no F2; the reviewer independently reproduced both closures (the canary survives, the external directory stays **completely empty**, the ordering holds, the legitimate paths still work, the two guard blocks are byte-identical, both scripts run under `dash`) and listed four F3 hardening observations only. **A2 is verified.** |
| UAL-5 **B1** (stage B) | **Kimi K3.1 Pro** | **In flight.** The blueprint landed (`12-ual5-window.md`, with the operator's six questions answered) and both execution packets are written: **B1** (`15-ual5-b1-window-machinery.md` — pure kernel work, no ABI change) and **B2** (`17-ual5-b2-window-syscalls.md` — the only ABI change: 37–39, the mirror, the docs and the `std` plan's renumber in one commit). B1's proof is a **kernel-owned static pattern** installed through a test resolver, rendered, read back through the existing `verify_full_frame` machinery and **removed before** the two seeded clients — so the `wmtest` scene and every PPM assertion stay **byte-identical**. The operator diffs the PPM output. |
| The ABI guard's three latent shapes (stage A6) | **Kimi K3.1 Pro** | **Landed** (`4cad03a`, signed). `xtask/src/abi.rs` only. **F2-a**: a name/colon-split declaration now enters a dedicated lookahead state — the canonical continuation is accepted as a declaration, while a malformed or absent continuation **panics**; the trailing-`const` behaviour is unchanged and the cross-line context is tracked so a split `&raw` / `const NR_READ` / `;` (a raw-pointer qualifier, i.e. a *use*) is still not a declaration head. **F2-b**: the identifier scanner walks `char_indices` and accepts non-ASCII identifier characters on UTF-8 boundaries, so a homoglyph or combining-mark name reaches the ASCII-only canonical parser and **panics**; a Unicode suffix (`consté`) no longer bounds a standalone `const`. **F3**: once the title contains `numbers`, an unparseable range **panics** instead of returning `None`. The author's 29/29 empirical cases matched (each in a fresh scratch tree): 7 fail-closed cases at 101, 22 legitimate shapes at 0. Gates: `cargo test -p xtask --bin xtask` 0 (50 in isolation), `cargo test -p xtask` 0, `cargo clippy -p xtask --all-targets -- -D warnings` 0, `cargo fmt --all -- --check` 0, `cargo xtask check` 0, `git diff --check` 0. **The cross-review by GLM-5.3-Flash is in flight**; the slice is not yet called verified. |
| Decoupling the `smoke-ssh` lane from the installer's git proofs (stage A7) | **MiniMax-M3.1-Flash** (the operator's model) | **Landed** (`7d314d0`, signed). **The measured defect:** the lane was **red three times in a row** (107 s / 101 s / 99 s) on the committed tree while the other eight lanes were green — because **both** of the lane's VMs ran the installer's disk proofs (the FAT16 checkout, the object store and a **1.83 MB git push**) against a **serial** push mock (`nc -l` one connection at a time), so the loser was reset (`tcp send rejected (connection lost)`) and its `FATAL` halted the boot chain **before** `sshd::serve_once`. The fix, in two parts: (1) the sshd/probe **key read** no longer depends on the installer's source magic — the magic-filtered volume first (silent: it holds no key files), then the IDE units **without** the filter via `ata::list()` (prints nothing), all inside `if !production`; (2) the SSH lane's two volumes are now **ordinary** (unmarked) FAT16 volumes (`write_fat16_image` takes `source_mark: bool`), with the BPB and `55 AA` still spec-shaped and a new host-side test pinning the mountability and the magic's absence. **The operator's matrix: 11/11 green** (`smoke-ssh` ×3 at 126 s / 65 s / 40 s, plus `desktoptest`, `smoke`, `smoke-git`, `smoke-user`, `stdhello-test`, `wmtest`, `smoke-production`, `smoke-install`), **0 leftover containers**; `cargo test -p xtask` 0 (51 bin + 8), `cargo test -p mmpolicy` 0, both clippy runs 0, `fmt --check` 0, `git diff --check` 0. The brief with the full attack list is `21-smoke-ssh-lane-decoupling.md`. **The cross-review by Kimi K3.1 Pro is in flight**; the slice is not yet called verified. |

## Reviews received, not yet recorded in the roadmap

- **UAL-4b F3 remediation (stage A1, uncommitted)** — MiniMax-M3.1-Flash,
  **PASS-WITH-FIXES**: **no F1**. The slice's *behaviour* is correct today (the
  only `Exited` publication is `sched::publish_exited`, which drains
  `mm::teardown_pid(pid)` first; the handle ABI is exactly as specified and was
  independently re-verified, including that the largest usable encoding is
  exactly `i64::MAX` and that a retired slot is skipped, never re-encoded; the
  registry remains the **sole** freer of the surface frames; every error path
  refuses loudly) and every gate is green. But two **F2** must be closed:
  - **F2-1** — the guard detects a *spelling*, not the invariant: six silent
    bypasses keep it green (a local binding, a `const` binding,
    `mem::replace`, `ptr::write`, a renamed field, an aliased variant path).
  - **F2-2** — the guard's scope rests on an **unasserted privacy fact**: it
    walks only `kernel/src/userland/`, so a clean-compiling `&mut State`
    accessor plus a publication in `kernel/src/main.rs` compiles *and* passes
    the guard. One-line fix: walk `kernel/src`.
  The operator's own two findings were adjudicated: the `sched_mut` privacy
  finding was **confirmed but upgraded** to F2-2 (the operator's `pub(crate)`
  spelling is caught by rustc's `private_interfaces` lint, not by the guard —
  the reviewer supplied the stronger, clean-compiling falsifier), and the
  "a rename silently disables the invariant" finding was **not reproducible as
  stated** (a global field *or* variant rename makes the guard fail loudly,
  exit 101 — the real shape of that risk is the indirection holes of F2-1).
  The fix is **in flight (Kimi K3.1 Pro)**; MiniMax re-reviews it.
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

- **37 numbers, `0..=36`.** The next free number is **37**.
- Three representations that must agree, enforced by `xtask/src/abi.rs`:
  the kernel dispatch constants (`kernel/src/userland/syscall.rs` and its
  per-subsystem siblings), the `userlib` mirror (`userlib/src/lib.rs`), and the
  §4 table in `docs/syscall-abi.md`.
- 33–36 are the UAL-4b shared-surface calls. 37+ are **proposed**, not live.
- The `std` port plan's proposals were renumbered to 37–55 in `cf96d4f`
  because UAL-4b had already taken 33–36. **Stage B will take 37–39**
  (`gfx_window_create/present/destroy`) and renumber the plan's block to
  **40–58 in the same change** — the operator's decision, recorded in
  `12-ual5-window.md` §2.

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
