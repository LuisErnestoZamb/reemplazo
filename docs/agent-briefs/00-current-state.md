# Current state — the ledger

**Snapshot:** 2026-12-02, branch `main`, HEAD `48182da`.
Keep this file short. It is the first thing an agent reads and the last thing
it should have to re-derive.

## What landed (newest first)

| Commit | What it is | Author / reviewer |
|---|---|---|
| `48182da` | fix: close the `std` S0 hardening findings (the preparer's ordering, the cargo pin, the symlink guard, the probe's anchor, the upstream caveat) | MiniMax-M3.1-Flash — **cross-review pending** |
| `3724277` | docs: close the `std` S0 documentation contradiction and record the `smoke-ssh` fragility | MiniMax-M3.1-Flash — **cross-review pending** |
| `c119e85` | docs: cut the work into staged briefs under `docs/agent-briefs/` | operator |
| `cf96d4f` | docs: renumber the `std` port plan's proposed syscalls 33–51 → 37–55 (UAL-4b had taken 33–36) | operator |
| `940adf4` | fix: correct the stale blob-count wording in the push verifier (F1 of the `bfc6186` review) | operator, after GLM-5.3-Flash |
| `ad137e3` | fix: make the ABI drift guard see every syscall constant declaration (comment/attribute normalisation) | Kimi K3.1 Pro — **cross-review pending** |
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
| UAL-4b F3 remediation (stage A1) | **GLM-5.3-Flash** (Kimi's partial) | Kimi failed **three** times with provider overload, so GLM is completing the slice from Kimi's **uncommitted partial** in the working tree: `sched.rs` has the `publish_exited` helper and all four call sites converted (F3-1's code half), `mmpolicy/src/lib.rs` has the handle ABI, `gfx_surface.rs` has the kernel wiring (F3-2's core). **Still missing:** `xtask/src/exit_guard.rs`, the `mmpolicy` handle-ABI tests, and the `docs/syscall-abi.md` §4 prose note. The **review must come from MiniMax-M3.1-Flash** (it did not author it). |
| `smoke-ssh` window fix (stage A5) | **GLM-5.3-Flash** | The lane is **red** (twice, identical signature) for a reason that is **not** in the OS. The diagnosis is in `14-smoke-ssh-window-fragility.md`: the server opens its accept window at the *start* of its boot chain while the client dials at the *end* of its own real-GitHub chain, and the client's retry only covers a failed `connect`, not a connection that closes before the banner. The review must come from **MiniMax-M3.1-Flash**. |
| `std` S0 review fixes (stage A2) | MiniMax-M3.1-Flash | **Landed** (`3724277` + `48182da`): all six findings closed, the `std` build still reports exactly **4** diagnostics, the preparer is idempotent, and all three failure modes were reproduced and closed. **Awaiting a cross-review** by GLM-5.3-Flash or Kimi. |
| UAL-5 blueprint (stage B) | MiniMax-M3.1-Flash | **Landed** and merged into `12-ual5-window.md`, with the operator's six open questions answered. Not started as code. |

## Reviews received, not yet recorded in the roadmap

- **UAL-4b (`bf6e7a3`)** — GLM-5.3-Flash, **PASS-WITH-FIXES**: no F1, no F2; two
  F3 (the false `Exited` invariant, the handle sign/generation wrap). Brief:
  `10-ual4b-f3-remediation.md`.
- **`std` S0 (`c794430`)** — MiniMax-M3.1-Flash, **PASS-WITH-FIXES**: one F2 (the
  committed README/plan contradict the committed target JSON) and five F3.
  Brief: `11-std-s0-review-fixes.md`.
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
