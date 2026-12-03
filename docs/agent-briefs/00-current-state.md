# Current state — the ledger

**Snapshot:** 2026-12-02, branch `main`, HEAD `a029389`.
Keep this file short. It is the first thing an agent reads and the last thing
it should have to re-derive.

## What landed (newest first)

| Commit | What it is | Author / reviewer |
|---|---|---|
| `a029389` | docs: the ABI drift guard's cross-review verdict — PASS-WITH-FIXES (one F2: a declaration that does not start its line is invisible; two F3) | MiniMax-M3.1-Flash (reviewer) |
| `48182da` | fix: close the `std` S0 hardening findings (the preparer's ordering, the cargo pin, the symlink guard, the probe's anchor, the upstream caveat) | MiniMax-M3.1-Flash — **cross-review in flight** (Kimi) |
| `3724277` | docs: close the `std` S0 documentation contradiction and record the `smoke-ssh` fragility | MiniMax-M3.1-Flash — **cross-review in flight** (Kimi) |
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
| UAL-4b F3 remediation (stage A1) | **GLM-5.3-Flash** (Kimi's partial) | The slice is **complete in the working tree**: `sched.rs` has the single `publish_exited` helper (drain first, then publish) with all four call sites converted; `mmpolicy/src/lib.rs` owns the handle ABI (`surface_handle_encode/decode`, the `0x7FFF_FFFF` generation cap, saturated retirement); `gfx_surface.rs` uses them and refuses an exhausted slot with `ENOMEM`; `xtask/src/exit_guard.rs` is the host-side **textual** guard (not compiler-enforced — see brief 10 §9.1/§9.4); `mmpolicy/tests/policy.rs` has the handle-ABI tests; `docs/syscall-abi.md` §4 has the handle prose note. The operator's four found defects (a type error, three clippy `needless_borrow`s, a vacuous assertion, a missing negative test) are **closed**; the author also hardened the helper-body brace search and pinned the operator-rejection trace with a test. Gates green on a scratch copy: `cargo test -p mmpolicy` 0, `cargo test -p xtask --bin xtask` 0, `cargo clippy -p xtask --all-targets -- -D warnings` 0, `git diff --check` 0 — and the operator's **own lane now passes**: `cargo xtask smoke-user` **exit 0** (41 s), all **35** markers including `USER_SURFACE_OK`, `SCHED_RR_OK`, `USER_YIELD_OK` and `USER_FAULT_OK`, no leftover containers. **Cross-review in flight: MiniMax-M3.1-Flash** (it did not author it). The operator's own notes carry two open F3s the author has not seen: the guard does not assert that `sched_mut()` is still private, and `publication_sites` keys on the literal spelling `state = State::Exited`. |
| `smoke-ssh` window fix (stage A5) | **GLM-5.3-Flash** (A5.1–A5.3), **Kimi K3.1 Pro** (A5.4) | **The lane is still red**, with a *different* signature. A5.1–A5.3 landed (phase alignment, 3 accept windows, a bounded pre-banner liveness probe) and the gates are green, but the measured run shows the server **does** print `SSHD_LISTEN_OK` and the client dies one step later with `FATAL: ssh: connection closed before the server banner` — the server's raw serial log has **no** `client connected` line. **New diagnosis** (brief `14-…md` §8): the client's SYN reached the guest **before** the server armed its listener, so the guest RST'd it; the RST arrived only after the server's poll-free stretch (the git store), so A5.2's 500 ms silence deadline expired first and `peer_answered()` mistook silence for life. **A5.4 is in flight (Kimi)**: arm the listener **before** the long chain (never RST a client SYN) and make the pre-banner probe three-way (answered / closed-with-zero-bytes / silent), where only the two pre-banner shapes retry and everything post-banner stays fatal. The review must come from **MiniMax-M3.1-Flash**. |
| ABI guard F2 fix (stage A3) | **Kimi K3.1 Pro** | The review found one **F2**: a declaration that does **not start its line** is invisible to the guard, so a new syscall number in the kernel can pass the three-way check. The fix searches the code-only projection for `const` + `NR_` anywhere on the line, and closes the two F3s (the document's unchecked title; the first-match anchor's behaviour documented). Brief: `13-abi-guard-cross-review.md`. **The operator's review of the fix accepted the F2 closure** (the 9-case position battery is 0 mismatches; the macro hole is closed; the title's max *and* min are checked; legitimate growth still passes) and found **one new F3**: `&raw const NR_READ` — a *use* of a constant in Rust, not a declaration — made the guard panic. **That F3 is fixed** (the `NR_` + `:` discriminator) and the author replayed a 21-case scratch battery with 0 mismatches. **Cross-review in flight: GLM-5.3-Flash** (Kimi authored it). |
| `std` S0 review fixes (stage A2) | MiniMax-M3.1-Flash | **Landed** (`3724277` + `48182da`): all six findings closed, the `std` build still reports exactly **4** diagnostics, the preparer is idempotent, and all three failure modes were reproduced and closed. **The cross-review is still owed**: Kimi K3.1 Pro failed twice (HTTP 429 "Too Many Requests", then "Service temporarily overloaded"), so it was **explicitly reassigned to GLM-5.3-Flash** — a failed Kimi attempt is retried, never silently replaced by an unreviewed change. |
| UAL-5 blueprint (stage B) | MiniMax-M3.1-Flash | **Landed** and merged into `12-ual5-window.md`, with the operator's six open questions answered. Not started as code. |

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
