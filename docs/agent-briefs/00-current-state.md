# Current state — the ledger

**Snapshot:** 2026-12-04, branch `main`, HEAD `5397caa`.
Keep this file short. It is the first thing an agent reads and the last thing
it should have to re-derive.

> **This file is the durable record, and it carries only OPEN work.**
> Finished, gate-green, cross-reviewed slices are listed **one line each**
> in *Landed and verified* — they are in the git history and are **not**
> re-explained here. An item is **not** finished until a model other than its
> author has reviewed it, so a landed-but-unreviewed slice stays under
> *Open reviews*. (Rule: `AGENTS.md` § Workflow.)
>
> **The same rule governs compaction.** A compaction summary carries only the
> open work below; finished, gate-green, cross-reviewed slices are **excluded**
> from it, because they are already in the git history and in this file.

## Open work — in flight

| Item | Owner | What it is doing |
|---|---|---|
| **D1b** — D1's F2-1 | Kimi K3.1 Pro | Bound the surface band's **cumulative** span at **16 MiB** (`MAX_SURFACE_SPAN_BYTES`) with a monotone high-water mark on `VmaSet`; re-derive the table-frame inventory to **11**; reconcile `mm.surface_next` into **one** source of truth; close D1's remaining F3s. Packet: `36-d1-f2-surface-band-bound.md`. |
| **H2** — the ring-3 host gate | Kimi K3.1 Pro | Compile all seven standalone ring-3 crates inside `cargo xtask check`, with one shared builder and a pinned host test. Packet: `33-ual5-host-gate-ring3-builds.md`. **The first attempt died on a provider timeout with a partial draft in the tree; it was retried, not replaced.** |

**Kimi concurrency: two agents active** (D1b, H2) — the cap.

**The Kimi queue, in order** (each waits for a slot; each is independent of the
others' file scopes):

1. **G1** — the GPUI-shaped ring-3 API (packet `31-…`). The packet's
   **amendment landed** (`5397caa`): the F1, the F2, the five G1 author
   contradictions and the twelve F3s are closed, and the amended §2.3
   compiles for host and target with 31 host tests green and a clean ELF
   contract. **G1 starts only after that packet has a fresh review by a model
   that is not GLM.**
2. **B2d** — B2c's three F3 follow-ups (packet `34-ual5-b2c-f3-followups.md`):
   the `wm` panel handoff, the `fb`/`mmpolicy` glyph-scale drift, and the
   once-per-boot band-refusal diagnostic.
3. **D5a + UAL-7** — the three clocks (packet `35-std-d5a-ual7-clocks.md`).
   Gated on D4 (landed). The order is settled by **D-18**:
   **D4 → D5a + UAL-7 → UAL-6 → D6 + UAL-8 → D5b → D7 + UAL-9.**

## Open reviews — landed, verdict not yet recorded

A landed slice is **not** verified until a model other than its author has
reviewed it. These are open:

| Commit | Author | Reviewer | What the review must attack |
|---|---|---|---|
| `ab6869b` (**D4**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash | the mapping-backed `GlobalAlloc` for the patched `std`. Attack: does every allocation really become a **distinct mapping** at `page_round(layout.size())`, and does `dealloc` release **exactly** that base and length (a wrong release length is a silent corruption)?; is the `align > 4096` refusal **loud** and is the declared cost (no arbitrary alignment) **honest**?; is `realloc`'s R1 (map-new/copy-min/unmap-old) correct for **shrink**, **grow** and **zero**, and does a failed growth preserve the old block **byte-identically**?; do the **abort** paths (null release, double release, invalid layout) really avoid allocating and unwinding?; does the harness's accounting **match the kernel's real rules** (the caps are re-read from `mmpolicy` and `kernel/src/memory.rs` — prove they cannot drift)?; are the **seven mutations** non-vacuous and is the **zero-survivor** claim real?; is the patch **upstream-clean** (only `sys/alloc/reemplazo.rs`, the other 3,788 generated files byte-identical)?; and does the `std` build really stay at **0 diagnostics** after the patch? |
| the **install-lane fix slice** (**5** commits: `b8c002d`, `8b516c2`, `2d3eab8`, `edf38a9`, `3f8da09`) | Kimi K3.1 Pro | MiniMax-M3.1-Flash | the pack-cap raise (is 8 MiB justified, and do the two mirrored constants really stay equal?); the `PackWriter` length accessor (is it the same quantity the writer's own cap check uses — excluding the caller's prefix?); the **push mock's capture ceiling** (`xtask/src/mocks.rs` capped the POST at **4 MiB**, *below* the kernel's new 8 MiB — the mock must be the **more permissive** side, and the overflow must be loud, not a silent drop); the `INSTALL_TIMEOUT` value against the measured breakdown; the **fail-fast** change (**does it abort on `EXC:`? can a legitimate line contain "FATAL"? is `stop_vm` still reached on the fatal path?**); and the `mmpolicy` page-rounding pin (does it really kill both survivors?). |
| the **GPUI packet** (`31-…`, amended at `5397caa`) | GLM-5.3-Flash | *unassigned — must not be GLM* | the packet before **G1** starts — five slices will be built from it. Attack: does the amended API fit the substrate (no syscall, no allocation, no `String`/`Vec`/`Box`, no second writable `PT_LOAD`, no `.bss`)?; the 1024-byte font transcribed verbatim from `font8x8`, and does it match what the **kernel's** text mirror draws?; is the host-test seam truly free of `userlib` syscall wrappers (they are a **real `int 0x80`** on this x86_64 host and fault)?; is `poll_event`'s signature genuinely UAL-6-compatible?; are G1–G5's gates **non-vacuous**, and are G3's four PPM assertions independent?; does the packet forbid reintroducing B3's dead `< 100 ms` guard?; re-derive **15+ citations**; and any **disagreement** with D-17's ten choices. |
| the **D5a + UAL-7 packet** (`35-…`) | operator | MiniMax-M3.1-Flash | the packet before that slice starts. Attack: the upstream `std` facts (does `Instant` actually route through `sys/time`? if not, the packet's headline claim is false as specified); the PIT time base and the 10 ms resolution's honesty; `clock_realtime`'s UTC-vs-local decision and the CMOS UIP bit; the sleep's rounding and the scheduler's real `Blocked` path; the tick hook's IRQ-safety; the ABI guard's contiguity requirement and the doc's title range; and the packet's internal scope consistency. |

**B4's review landed: MiniMax-M3.1-Flash, PASS** — 0 F1, 0 F2, 6 F3. The
reviewer re-derived every geometry number from the kernel source **and** from
real QEMU framebuffer dumps, ran **15** mutations against the real
`assert_window_pixels` (no survivors), and reproduced every host gate. One F3
is worth acting on: the harness's framebuffer gate accepts height **596** while
the kernel's compositor refuses **< 600** (`kernel/src/gfx/mod.rs:60`), so a
596-row screen passes the gate and then fails later with a misleading
`ENOSYS`. One-line fix in `xtask/src/desktop.rs`; the other five F3s are
observations.

**D1's review landed: MiniMax-M3.1-Flash, PASS-WITH-FIXES** — 0 F1, **2 F2**,
4 F3. **F2-1 is open** (closed by D1b). **F2-2 is closed by D-19** (the
operator ratified the `MAX_LIVE_VMAS` 16 → 38 raise). The three open F3s are
closed by D1b too.

**Not verified:** no Docker/QEMU lane was run by either the author or the
reviewer of D1 or D4 ⇒ the **runtime** behaviour of the raised caps (loader fit,
D4 allocator fit, ring-3 `EINVAL`, kernel `ENOMEM`-on-table-exhaustion) is
**unproven**. The `std` rebuild itself, the demand-model probe script, the
exact LLVM stack frames (the reviewer's numbers are conservative source-level
sums) and real hardware are likewise unverified.

## Operator evidence (current tree, at `3f8da09`)

**All nine lanes are GREEN, 0 leftover containers.** The install lane — which
had failed **three times, identically** — now passes its **full** chain.

| Lane | Result | Time |
|---|---|---|
| `cargo xtask smoke-install` | **PASS** — `BLK_OK → AHCI_OK → FAT_OK → FS_WRITE_OK → FS_TREE_OK → INST_OK → GIT_CHECKOUT_OK → GIT_STORE_OK → GIT_PUSH_OK → NETINST_OK`, **plus** the standalone target boot (`BOOT_OK … SHELL_OK`). **Zero** `FATAL` lines. | 2 m 42 s |
| `cargo xtask smoke` | **PASS**, **27** markers, **zero** `gfx: ring-3 compositor` lines (the plain lane's neutrality) | 27 s |
| `cargo xtask smoke-user` | **PASS**, **36** markers, exactly **one** `gfx: window intersects the console band` immediately before `USER_WINDOW_OK` | 17 s |
| `cargo xtask wmtest` | **PASS** — `WM_OK` + the PPM cursor/focus/drag/clamp/text frames + Escape/`SHELL_OK` | 34 s |
| `cargo xtask desktoptest` | **PASS** — B4's five pixel assertions fired at 1280×800; the framebuffer gate passed | 61 s |
| `cargo xtask stdhello-test` | **PASS** — `ALLOC_P0` proved in ring 3 twice (identical results); the 27-marker boot chain unchanged | 70 s |
| `cargo xtask smoke-git` | **PASS** | 17 s |
| `cargo xtask smoke-production` | **PASS** — local shell echo, no slirp, disks, mocks or external proof output | 14 s |
| `cargo xtask smoke-ssh` | **PASS** — the real OpenSSH client authenticated (`INTEROP_OK`) | 17 s |

**The install lane's acceptance.** The pack-cap raise (`b8c002d`) plus the
mock-cap raise (`3f8da09`) unblocked `GIT_PUSH_OK`, and the 300 s budget
(`8b516c2`) covers the measured breakdown. The lane's log is at
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/lane-logs-install/smoke-install.log`;
the matrix's logs are under `…/lane-logs-matrix/`.

**Host gates** (on the install-lane tree): `cargo test -p mmpolicy` **0**
(78 policy + 4 `std_caps` + 1 doctest) · `cargo test -p xtask` **0** (69 bin +
8 integration) · `cargo xtask check` **0** · `cargo fmt --all -- --check` **0**
· `git diff --check` **0** · `cargo clippy -p xtask --all-targets -- -D
warnings` **0**. `cargo clippy --workspace --all-targets -- -D warnings` fails
**101** in the untouched `user/hello` (pre-existing; not this tree's finding).

**The corrected host-side ring-3 build command.** The bare
`cargo build --manifest-path user/<crate>/Cargo.toml --release --target
x86_64-unknown-none` **does not link** — the code model is deliberately scoped
to the xtask cargo invocation (`xtask/src/build.rs:219-222`), so the bare form
dies with dozens of `relocation R_X86_64_32S out of range` errors. The working
form adds
`RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large"`.
Briefs 18, 19 and 90 carry it.

**The measured push-pack size** (`origin/main` = `81df906`, 425 tree+blob
objects + 1 local commit): `miniz_oxide` level 1 → **2,101,002 bytes**;
level 6 → 1,649,480 bytes. The cap was 2,097,152. The largest blob is
**235,628 bytes**. A standalone measurement project lives at
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/packmeasure/`.
The cap is now **8 MiB** (`PUSH_PACK_CAP`), mirrored as `PACK_CAP` and tied by
a compile-time `assert!`; the host mock's capture ceiling is **9 MiB** — the
mock must be the **more permissive** side, or it hides pushes the kernel is
allowed to send.

## Blocked

- **The `std` runtime** stays unusable in ring 3 beyond compilation: **D4
  landed** (`ab6869b`) and gives the patched `std` a mapping-backed
  `GlobalAlloc`, but a `std`-linked binary still needs stdio, a clock
  (**D5a + UAL-7**), `std::rt` and the TLS-destructor path (**D6 + UAL-8**)
  before it can *run* — there is still no ring-3 `std` lane. Real OS entropy
  needs D5b's `random_bytes`. `thread_local!` needs D4 **and** UAL-8's
  thread-exit path, and TLS destructors never run until UAL-8 exists.
- **Host-gate hole (H2)** — seven ring-3 crates are standalone workspaces that
  `cargo xtask check` compiles **none** of, so a ring-3 compile error surfaces
  only as a failed boot in the operator's lane. **In flight.**
- **Stage C vs stage D duplicate syscall requests** — UAL-7 (clocks) duplicates
  D5 and UAL-8 (threads/TLS) duplicates D6. D-15 assigns them the **same**
  numbers, but the two briefs still read as separate stages.
- **Infrastructure flakiness (dominant blocker):** Kimi agents repeatedly die
  on provider saturation ("Service temporarily overloaded", "router policy class
  \"default\" queue max_wait_ms limit reached"). **A failed Kimi attempt is
  retried, never silently replaced** by an unreviewed MiniMax/GLM/Laguna
  change. Use Laguna XS 2.1 when Kimi **and** GLM are unavailable.
- **External-network flakiness in lanes:** `smoke-install` once failed on
  `FATAL: net: response is not a complete HTTP/1.x header block`; `smoke-ssh`
  once failed on `git: pack refused: TrailerMismatch`.
- B3's foreign-handle `EPERM` path cannot be exercised from a single-process
  lane (recorded gap).
- Full upstream GPUI on GMA950: off the table by hardware.
- Real GitHub push, real AI provider, and `netinstall-real`: need credentials
  / a published `payload.tar`.
- Physical install over Debian: intentionally blocked until explicit user
  confirmation.
- Native (non-QEMU) idle measurement on the 2007 MacBook: one-way trip (no
  keyboard/serial/network); Debian host `192.168.1.67` unreachable.
- PORT-1 remainder (x86-64 entry/paging/exception/context/syscall layer),
  PORT-2..8, UAL-6..9: not started. Audit §4.3 recommends **deferring**
  PORT-1..8 as outside the stated objective (PORT-1's E5 is already shipped via
  PORT-0 — that row is struck).

## Next moves, in order

1. Collect the **D1b** and **H2** slices; apply each confirmed F1/F2
   surgically, pinned by a machine-checkable test.
2. Collect the **D4**, **install-lane** and **GPUI-packet** reviews; apply the
   confirmed findings.
3. Give the amended GPUI packet (`5397caa`) a **fresh** review by a model that
   is **not** GLM, then launch **G1** — the headline GUI deliverable, host-only,
   no lane.
4. Apply B4's **F3-1** (the framebuffer gate's 596 vs the compositor's 600).
5. Launch **B2d**, then **D5a + UAL-7 merged**, then **UAL-6** (numbers 40/41
   per D-15), then **D6 + UAL-8 merged** (which must also remove
   `"singlethread": true`), then **D5b**, then D7/UAL-9.
6. Refresh `docs/roadmap.md`'s "What remains" table, this ledger, and
   `docs/agent-briefs/README.md`'s stage map in one docs commit.
7. Push the local commits to `origin/main` once the reviews land.

## Landed and verified

One line each. The **detail** is in the commit messages and in
`docs/roadmap.md`; the **open** follow-ups (if any) are above or in
`91-decisions-ledger.md`.

| Commit | What it is | Author / reviewer |
|---|---|---|
| `5397caa` | docs: close the UAL-10 packet's blocking contradictions (review + G1 author) | GLM-5.3-Flash — **review still open** |
| `3c5e840` | docs: record the install lane's PASS and the nine-lane green matrix | operator |
| `3f8da09` | build: keep the push mock's capture ceiling above the kernel's pack cap | Kimi — **review still open** |
| `edf38a9` | build: fail the lane fast on a guest `FATAL:` instead of waiting out the budget | Kimi — **review still open** |
| `8b516c2` | build: give the install lane a 300 s budget against the measured breakdown | Kimi — **review still open** |
| `b8c002d` | build: raise the push pack cap to 8 MiB (the measured pack is 2,101,002 B) | Kimi — **review still open** |
| `2d3eab8` | test(mmpolicy): pin the page-rounding clause (the two surviving mutants) | Kimi — **review still open** |
| `ab6869b` | feat(std): a mapping-backed `GlobalAlloc` for the patched std (D4) | Kimi — **review still open** |
| `cc4c9ce` | docs: open the D5a, D1b and H2 packets; record the D-20 routing change | operator |
| `78e8196` | feat(std): raise user mapping caps for real std workloads (D1) | Kimi — MiniMax, PASS-WITH-FIXES; the two F2s open |
| `6632252` | feat(desktop): assert the ring-3 window's exact pixels (UAL-5's B4) | Kimi — MiniMax, **PASS** (0 F1, 0 F2, 6 F3) → **B4 verified** |
| `1997372` | test(gfx): pin the plain lane's ring-3 neutrality and install outcomes (B2b's deferred F3s) | Kimi — GLM, **PASS** (0 F1, 0 F2, 4 F3) |
| `1a11e59` | fix(userland): remove the vacuous present-timeout guard (B3's F1) | operator (MiniMax) — GLM, **PASS** → **B3 verified** |
| `f117668` | fix(std): make the ISA scanner fail closed on post-v1 input (D3b's F2-1) | Kimi — GLM, **PASS** → **D3b verified** |
| `8cf4ae5` | feat(userland): the ring-3 window proof (UAL-5's B3 — `USER_WINDOW_OK`) | Kimi — MiniMax; the F1 closed by `1a11e59` → **B3 verified** |
| `80c5fde` | fix(gfx): split the panel between the text console and the compositor (B2b's F2-1) | Kimi — GLM, **PASS** → **B2c verified** |
| `9fff4e2` | fix(mmpolicy): pin the surface-layout overflow and page-cap clauses (B2's residual F2) | Kimi — MiniMax, **PASS** → **B2 verified**; its residual page-rounding F2 is closed by `2d3eab8` |
| `7a5628d` | feat(std): the upstream `std` random backend (D3b — `sys/random/reemplazo`) | Kimi — GLM, PASS-WITH-FIXES; the one F2 closed by `f117668` |
| `fc45164` | fix(ual-5): close B2's two F2s — the live ABI sentence and the dead tests | Kimi — MiniMax, PASS-WITH-FIXES; the residual F2 closed by `9fff4e2` |
| `2ad9807` | feat(ual-5): install the compositor on the ring-3 path (B2b) | Kimi — MiniMax, PASS-WITH-FIXES; the one F2 closed by `80c5fde` |
| `998249c` | feat(std): the upstream `std` TLS-key backend (D3 — `sys/thread_local/key/reemplazo`) | Kimi — GLM, **PASS** → **D3 verified** |
| `612a9d0` | fix(gfx): make the compositor's aliasing impossible instead of documented (B1's F2-1) | Kimi — MiniMax, **PASS** → **B1 verified** |
| `60c175b` | feat(std): the upstream `std` I/O-error backend (D2 — `sys/io/error/reemplazo`) | Kimi — GLM, **PASS** → **D2 verified** |
| `c0d99c0` | feat(ual-5): the ring-3 window syscalls (B2 — syscalls 37–39) | Kimi — MiniMax, PASS-WITH-FIXES; both F2s closed by `fc45164` + `9fff4e2` |
| `dbc6ffc` | fix: make the `smoke-ssh` lane deterministically push-free (A7's F2) | Kimi — GLM, **PASS** → **A7 verified** |
| `9bcf88e` | fix: close the exit guard's match-arm hole (F2-1, F2-2, F3-1, F3-2, F3-5) | MiniMax — GLM, **PASS** → **A1 verified** |
| `b94ed09` | feat(gfx): the kernel-side window machinery for UAL-5's B1 | Kimi — MiniMax, PASS-WITH-FIXES; the one F2 closed by `612a9d0` |
| `4cad03a` | fix: close the three latent ABI-guard shapes (F2-a, F2-b, F3) | Kimi — GLM, **PASS** → **A6 verified** |
| `7d314d0` | fix: decouple the `smoke-ssh` lane from the installer's git proofs | MiniMax — Kimi, PASS-WITH-FIXES; the one F2 closed by `dbc6ffc` |
| `18bbaf9` | fix: close the `std`-port scripts' last two hardening findings (N1, N2) | Kimi — GLM, **PASS** → **A2 verified** |
| `39d06f6` | fix: arm the sshd listener before the boot chain so an early SYN is never RST'd | Kimi — GLM, **PASS** → **A5 verified** |
| `48182da` | fix: close the `std` S0 hardening findings (the preparer's ordering, the cargo pin, the symlink guard, the probe's anchor, the upstream caveat) | MiniMax — GLM, PASS-WITH-FIXES; N1/N2 closed by `18bbaf9` → **A2 verified** |
| `ad137e3` | fix: make the ABI drift guard see every syscall constant declaration | Kimi — MiniMax, PASS-WITH-FIXES; the F2 fix landed as `7031802`, A6's three latent shapes as `4cad03a` → **A6 verified** |
| `bf6e7a3` | feat: the shared-surface syscalls 33–36 (`gfx_surface_create/map/read/unmap`) | Kimi — GLM, PASS-WITH-FIXES |
| `c794430` | build: the reproducible patched-`rust-src` substrate for the `std` port (S0) | Kimi — MiniMax, PASS-WITH-FIXES |
| `73c0c19` | the ABI drift guard (`xtask/src/abi.rs`) | Kimi — GLM, PASS-WITH-FIXES |

Older milestones (the boot chain, the installer, git/ssh, the desktop) are
described in `docs/roadmap.md` and the subsystem docs; they are not repeated
here.

## Settled decisions

- **D-20** (`91-decisions-ledger.md`) — **GLM-5.3-Flash is the FIRST code
  fallback** when Kimi does not respond. MiniMax-M3.1-Flash is the
  **review-side** model (and stays primary for research, analysis, audits and
  reviews). A failed Kimi attempt is still **retried**, never silently
  replaced; the successor judges the interrupted attempt's **untrusted draft**
  against the packet rather than inheriting it. The cross-model requirement is
  unchanged — a GLM-authored slice needs a reviewer that is **not** GLM.
  Laguna XS 2.1 remains the last fallback. The Kimi concurrency cap of two
  applies to **Kimi** agents specifically.
- **D-15** — one reserved syscall block, **40–60**, one canonical table. UAL-6
  takes **40**/**41** (`gfx_event_read` / `gfx_wait_event`); the `std` plan's
  block shifts **+2** (40–58 → 42–60), leaving `random_bytes` at **45** and
  `mem_map_aligned` at **51**. The live numbers `0..=39` do not move.
- **D-16** — a routing exception is recorded, not silently applied: when the
  Kimi concurrency cap blocks a verification-critical fix and the change is a
  *surgical removal* or a *comment*, the operator may author it and have a
  **different** model review it, provided the deviation is in the commit
  message and in the ledger. Additive work still goes to Kimi first; the
  cross-model requirement is never waived.
- **D-17** — the GPUI packet's ten open choices, all taken as recommended.
- **D-1 / `docs/wm.md:42-45`** — the GPUI path is **GPUI-*shaped*, not
  upstream-compatible**; the backend is our own native compositor.
- **D-2** — `std` is upstream `std`, patched — never reimplemented.
- **D-13** — every slice needs a review by a model that did not author it;
  the reviewer is recorded.
- **D-14** — the model-routing chain: Kimi → GLM → Laguna XS 2.1 (the last
  fallback), at most two Kimi agents at once.
