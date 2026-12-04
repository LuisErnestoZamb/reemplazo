# Current state — the ledger

**Snapshot:** 2026-12-03, branch `main`, HEAD `55c814e`.
Keep this file short. It is the first thing an agent reads and the last thing
it should have to re-derive.

> **This file is the durable record, and it carries only OPEN work.**
> Finished, gate-green, cross-reviewed slices are listed **one line each**
> in *Landed and verified* — they are in the git history and are **not**
> re-explained here. An item is **not** finished until a model other than its
> author has reviewed it, so a landed-but-unreviewed slice stays under
> *Open reviews*. (Rule: `AGENTS.md` § Workflow.)

## Open work — in flight

| Item | Owner | What it is doing |
|---|---|---|
| **D1 — the cap raise** | Kimi K3.1 Pro | raising four `mmpolicy` constants: `MAX_LIVE_PAGES` / `MAX_PAGES_PER_MAPPING` from the measured `std`-linked ELF (the **extents**, never the hash), and `MAX_LIVE_VMAS` / `MAX_WINDOW_SPAN` from an explicit **demand model** (D4's shape is one `mmap` per allocation with **no address reuse**, so the 16-VMA cap and the never-moving 1 MiB high-water window are the two bounds that make a `std` program abort). **Scope expanded** by the operator: `user/stdhello` (its hard-coded `MAX_MAPPING_BYTES` probe must **derive** from `mmpolicy` instead) and `kernel/src/userland/mm.rs` (the **cumulative** `MAX_TABLE_FRAMES_PER_PROCESS = 4` inventory, whose justification is explicitly tied to the **1 MiB** window, must move with the 4 MiB window and become **host-testable** in `mmpolicy`). The operator's finding: the table-frame array is **cumulative** (`table_count` never decreases; `reset_live` preserves it), and `map_surface` shares the same inventory — so the true worst case is **5–6**, not the 4 the agent first claimed. The agent's measurement: the `std`-linked ELF is **46 232 bytes**, **5 + 1 + 2 = 8** page-rounded `PT_LOAD` pages, **span 8** (the older fixture's span 7 shared a page), loader charge **12** pages. |
| **B4 — the pixel proof** | Kimi K3.1 Pro | the `desktoptest` PPM assertions: the desktop app's final phase creates a 200×150 surface, fills it yellow, marks the top-left magenta and the bottom-right green, creates the window at (660, 420) and presents it; the harness gains an HMP `screendump`, a `wait_window_pixels` step, a **loud** framebuffer-size gate (≥ 864×596) and the five assertions — one of which is **negative**. Packet: `19-ual5-b4-pixel-assertions.md`. |
| **★ the GPUI-shaped ring-3 API** | MiniMax-M3.1-Flash | the roadmap critical-path audit found that the user's headline GUI deliverable had **no roadmap row at all**. The execution packet is **written and committed** (`31-ual10-gpui-shaped-api.md`, 1304 lines; `55c814e`), together with the **UAL-10 roadmap row** and **D-17** (the packet's ten open choices, all taken as recommended). The packet settles the seven questions: the API shape (GPUI's *documented* surface, "shaped after, not compatible"), the font (a **1024-byte static** transcribed verbatim from `font8x8`, host-guarded), retained state with an immediate paint pass, a staged desktop migration, a polled `key_read()` until UAL-6, **no `std`** (one dependency: `userlib`), and a new standalone crate `user/gpui/`. **No new syscall.** G1 (the library + host unit tests + the `xtask` font guard) is **unblocked today** and needs no lane. The packet is **under cross-review** by GLM-5.3-Flash before G1 starts — five slices will be built from it. |

**Kimi concurrency: two agents active** (D1 and B4) — the cap.

**The Kimi queue, in order** (each waits for a slot; each is independent of
the others' file scopes):

1. **D4** — the mapping-backed `GlobalAlloc` (packet
   `28-std-d4-mapping-allocator.md`, cross-reviewed twice; both original F2s
   closed). **Blocked on D1 landing** — the packet's STOP item 1 says "do not
   pick numbers".
2. **G1** — the GPUI-shaped ring-3 API (packet
   `31-ual10-gpui-shaped-api.md`, committed `55c814e`; G1 itself is the
   library + host unit tests + the `xtask` font guard, **unblocked today**
   and needing no lane). **Start it after the packet's cross-review lands.**
3. **H2** — the host gate (packet `33-ual5-host-gate-ring3-builds.md`).
4. **B2d** — B2c's three F3 follow-ups (packet
   `34-ual5-b2c-f3-followups.md`): the `wm` panel handoff, the
   `fb`/`mmpolicy` glyph-scale drift, and the once-per-boot band-refusal
   diagnostic.

## Open reviews — landed, verdict not yet recorded

A landed slice is **not** verified until a model other than its author has
reviewed it. These are open:

| Commit | Author | Reviewer | What the review must attack |
|---|---|---|---|
| `1997372` | Kimi K3.1 Pro | GLM-5.3-Flash | B2b's deferred F3s: is the plain lane's forbidden-output check fail-closed and correctly wired at **every** `boot_assert` call site; does the new `AlreadyInstalled` serial line cause a false positive; does the new host test really pin the install's order and every outcome arm (non-vacuity proof); does `kernel/src/main.rs`'s new `AlreadyInstalled` assertion hold (a successful `wm` proof really leaves the compositor installed — otherwise the `wm` lane would **halt**)? |
| the **GPUI packet** (`31-…`, `55c814e`) | MiniMax-M3.1-Flash | GLM-5.3-Flash | the packet before **G1** starts — five slices will be built from it. Attack: does the API fit the substrate (no syscall, no allocation, no `String`/`Vec`/`Box`, no second writable `PT_LOAD`, no `.bss`)?; the 1024-byte font transcribed verbatim from `font8x8`, and does it match what the **kernel's** text mirror draws?; does `#![cfg_attr(not(test), no_std)]` + `userlib` really give host tests *and* a clean cross-target build?; is `poll_event`'s signature genuinely UAL-6-compatible (key, mouse, resize, close)?; are G1–G5's gates **non-vacuous**, and are G3's four PPM assertions independent?; is `smoke-user` 36 → 37 really insert-only?; does the packet forbid reintroducing B3's dead `< 100 ms` guard?; re-derive **15+ citations**; and any **disagreement** with D-17's ten choices. |
| the **H2 packet** (`33-…`) | operator (MiniMax-M3.1-Flash) | MiniMax-M3.1-Flash | the packet before the host-gate slice starts — it owns `xtask/src/build.rs`, the shared build path every other gate goes through. Attack: does the mechanism actually close the hole (an **injected** compile error must turn the gate **red**)?; the `RUSTFLAGS` duplication — is it actually removed, or does the packet add a seventh copy?; is the **byte-identical** ELF claim true (before/after SHA-256, and why they differ if they do)?; can **one** builder handle all seven heterogeneous crates?; is the hole able to **silently reopen** (a scratch-copy proof is a one-time proof, not a regression)?; does `cargo fmt --all -- --check` cover the standalone crates too, or only the build half?; and the gate's cost (time, disk, the six per-crate `Cargo.lock`s). |

**D4's packet** was cross-reviewed twice by GLM-5.3-Flash: round 1
PASS-WITH-FIXES (two F2, six F3 — all fixed), round 2 PASS-WITH-FIXES with
**both** original F2 closed and **one** new F2 (§5.4's mandated `rustc --test`
line needed `--check-cfg=cfg(test)`) plus two F3 — **all three applied** in
`bfde2d0`. The packet is ready to execute once **D1 lands**.

**B3's F1 fix (`1a11e59`) is verified** (GLM-5.3-Flash, PASS — 0 F1, 0 F2,
4 F3). The reviewer independently re-derived the whole chain and confirmed the
operator's finding: `time()` is PIT-tick-derived, the tick counter's **only**
advancer is the IRQ0 arm, and **IF is never 1 in the measurement span** — the
user frame's `rflags = 0x2`, `USER_INTERRUPT_GATE = 0xEE` is an interrupt gate
(so the CPU clears IF), **no code anywhere writes `frame.rflags`**, every
`IrqGuard` restores the entry IF, and the only ring-0 `sti` on a syscall path
is `idle_syscall`, reachable only from `sys_yield` — which the present never
calls. The old guard was load-bearing for nothing (it could neither fail on a
hang nor false-fail), and every other assertion in the ten-step proof
survived. The lane's `wait_for_markers` really does enforce the timeout, so a
hung present fails the lane. The four F3 are prose/environment only: "36
markers" is the boot-phase target while the vector holds 37 entries; brief 19
calls the nine PPMs "committed" when they are git-ignored `target/` evidence;
the comment could name `SMOKE_TIMEOUT`; and the shared live checkout's
in-flight files can fail workspace-wide gates independently of any slice.

**B2's residual-F2 pin (`9fff4e2`) is verified** (MiniMax-M3.1-Flash, PASS —
0 F1, 0 F2, 5 F3). The review ran **22 mutants** against the pinned clauses:
the three the author named all turn the suite **red** (101), and the parent
(`fc45164`) leaves all three **green** (73 passed) while each turns a hostile
descriptor into `Ok(SurfaceInfo{..})` — a real fail-open defect, now closed.
The strongest evidence is a **differential**: nine one-clause weakening
variants × **7 286 976** tuples → **zero** fail-open. The five F3 are
observations: (1) the page-cap pin is **one-sided** — `pages == 1000` (the
1280×800 full-screen surface) is unpinned by any host test, and no lane
creates one (the proofs use 64×64, 96×64, 200×150); (2) the test hard-codes
`1024001/4096004/1001` instead of deriving from
`MAX_SURFACE_PAGES_PER_MAPPING`/`PAGE_SIZE`; (3) three clauses share one
`#[test]`, so a combined regression could mask two of them; (4) a
**pre-existing** kernel observation — `MAX_TABLE_FRAMES_PER_PROCESS = 4` can
make a 1000-page surface unmappable (PT-only allocation, frames never freed;
fail-closed) — which is **exactly** what **D1** is fixing; (5) the
page-rounding `checked_add` guard is subsumed by `required_pages == 0`.

## Operator evidence (current tree)

**Lanes — all green, 0 leftover containers:**

| Lane | Result |
|---|---|
| `cargo xtask smoke-user` | **PASS**, **36** markers (`USER_WINDOW_OK` between `USER_SURFACE_OK` and `USER_NET_OK`; `gfx: window intersects the console band` immediately before it) |
| `cargo xtask smoke` | **PASS**, **27** markers, **zero** `gfx: ring-3 compositor` lines (the plain lane's neutrality) |
| `cargo xtask wmtest` | **PASS**, all **nine** PPM frames **byte-identical** to the committed baseline |
| `cargo xtask desktoptest` | **PASS** |

**Host gates:** `cargo test -p mmpolicy` **0** (78 + 1 doctest) · `cargo test -p
xtask` **0** (60 + 8) · `cargo xtask check` **0** · `cargo fmt --all -- --check`
**0** · `git diff --check` **0**. `cargo clippy --workspace --all-targets --
-D warnings` fails **101** in the untouched `user/hello` (pre-existing; not
this tree's finding).

**The corrected host-side ring-3 build command.** The bare
`cargo build --manifest-path user/<crate>/Cargo.toml --release --target
x86_64-unknown-none` **does not link** — the code model is deliberately scoped
to the xtask cargo invocation (`xtask/src/build.rs:219-222`), so the bare form
dies with dozens of `relocation R_X86_64_32S out of range` errors. The working
form adds
`RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large"`.
Briefs 18, 19 and 90 carry it.

## Blocked

- **D4** (the mapping-backed `GlobalAlloc`) waits on **D1**; the packet says
  STOP if D1 has not landed.
- **The `std` runtime** stays unusable beyond compilation: it needs **D1**
  (the caps) **and** **D4** (the mapping-backed `GlobalAlloc`). A working
  `thread_local!` needs D4, and TLS destructors never run until UAL-8's
  thread-exit path exists. Real OS entropy needs D5–D7's `random_bytes`.
  `HashMap::new()` aborts under S0 until D4.
- **A `std`-linked binary cannot *run* in ring 3 yet** — it needs stdio, a
  clock, `std::rt` and the TLS-destructor path; no ring-3 `std` lane exists.
- **Host-gate hole (H2)** — seven ring-3 crates are standalone workspaces that
  `cargo xtask check` compiles **none** of, so a ring-3 compile error surfaces
  only as a failed boot in the operator's lane. Packet: `33-ual5-host-gate-ring3-builds.md`.
- **The kernel's own inventories** may bind before `mmpolicy`'s:
  `kernel/src/memory.rs` has `MAX_USER_TABLES = 64` and `MAX_USER_PAGES = 128`.
  **The operator has resolved this: they do not bind.** They are filled by
  `memory::map_user_page`, whose only callers are the **loader**
  (`kernel/src/userland/load.rs:105` for the ELF's page-rounded `PT_LOAD`
  extents, `:135` for the 4-page stack), while `sys_mmap` — the path D4's
  allocator uses — maps through `prepare_current_leaf` + `write_entry_phys`
  and **bypasses `map_user_page`/`record_page` entirely**
  (`kernel/src/userland/mm.rs:941-959`). The loader's charge is **8 + 4 =
  12** pages against the 128 cap and about **7** table frames against the 64
  cap (`USER_BASE` and `USER_END` differ by 1 GiB, so they land in
  **different PDPT entries** — 0 vs 1). D4's STOP item 7 therefore does **not**
  fire after D1; the derivation is recorded in the D4 packet.
  `kernel/src/userland/mm.rs`'s `MAX_TABLE_FRAMES_PER_PROCESS = 4` **does**
  bind, and its stated premise is the at-most-1-MiB window — **D1 must move
  it** (it is inside D1's authorised scope).
- **Stage C vs stage D duplicate syscall requests** — UAL-7 (clocks) duplicates
  D5 and UAL-8 (threads/TLS) duplicates D6. D-15 assigns them the **same**
  numbers, but the two briefs still read as separate stages.
- **Infrastructure flakiness (dominant blocker):** Kimi agents repeatedly die
  on provider saturation ("Service temporarily overloaded"). Relaunch with
  patience; use Laguna XS 2.1 when Kimi **and** GLM are unavailable.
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

1. Collect **D1** and **B4**; run the operator's lane matrix again.
2. Cross-review **D1**, **B4**, `1997372` and the **GPUI packet** (the **H2**
   packet's review is in flight).
3. Launch **D4** (the mapping-backed `GlobalAlloc`, packet
   `28-std-d4-mapping-allocator.md`) — the `std` runtime's next blocker.
4. Launch **G1** (the GPUI-shaped API) once its packet's review lands.
5. Launch **H2** (the host gate) and **B2d** (B2c's F3 follow-ups).
6. Then **D5** + UAL-7 merged, then **UAL-6** (numbers 40/41 per D-15), then
   D6/UAL-8.
7. Refresh `docs/roadmap.md`'s "What remains" table, this ledger, and
   `docs/agent-briefs/README.md`'s stage map in one docs commit.

## Landed and verified

One line each. The **detail** is in the commit messages and in
`docs/roadmap.md`; the **open** follow-ups (if any) are above or in
`91-decisions-ledger.md`.

| Commit | What it is | Author / reviewer |
|---|---|---|
| `55c814e` | docs: land the GPUI-shaped ring-3 API packet (UAL-10) and take its ten choices (D-17) | operator |
| `d0ee27d` | docs: record the Kimi queue and the next-move order in the ledger | operator |
| `8de4c9d` | docs: open the B2c F3 follow-up packet (panel handoff, scale drift, refusal spam) | operator |
| `159fe7b` | docs: add the G (UAL-10) and H2 stages to the brief stage map | operator |
| `82b7784` | docs: sharpen the H2 packet's file scope against B4's two `xtask` files | operator |
| `dc405d8` | docs: record B3's F1 fix as verified (GLM-5.3-Flash, PASS) | operator |
| `3c936a5` | docs: make the ledger carry only open work, and rule compaction accordingly | operator |
| `25a5c22` | docs: correct the verification matrix's marker count and record the H2 hole | operator |
| `bfde2d0` | docs: apply the D4 packet's round-2 review and open the H2 host-gate packet | operator |
| `8ea2572` | docs: record the F1 fix, the B2b F3s landing and the routing exception (D-16) | operator |
| `1997372` | test(gfx): pin the plain lane's ring-3 neutrality and install outcomes (B2b's deferred F3s) | Kimi — **review open** |
| `b1d098b` | docs: record D-15, the D3b PASS verdict, B3's F1 and the D4 packet | operator |
| `1a11e59` | fix(userland): remove the vacuous present-timeout guard (B3's F1) | operator (MiniMax) — GLM, **PASS** (0 F1, 0 F2, 4 F3) → **B3 verified** |
| `f117668` | fix(std): make the ISA scanner fail closed on post-v1 input (D3b's F2-1) | Kimi — GLM, **PASS** → **D3b verified** |
| `8cf4ae5` | feat(userland): the ring-3 window proof (UAL-5's B3 — `USER_WINDOW_OK`) | Kimi — MiniMax, **NOT VERIFIED (one F1)**; the F1 is closed by `1a11e59`, which is now **PASS** → **B3 verified** |
| `80c5fde` | fix(gfx): split the panel between the text console and the compositor (B2b's F2-1) | Kimi — GLM, **PASS** → **B2c verified** |
| `9fff4e2` | fix(mmpolicy): pin the surface-layout overflow and page-cap clauses (B2's residual F2) | Kimi — MiniMax-M3.1-Flash, **PASS** (0 F1, 0 F2, 5 F3) → **B2 verified** |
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

- **D-15** (`91-decisions-ledger.md`) — one reserved syscall block, **40–60**,
  one canonical table. UAL-6 takes **40**/**41** (`gfx_event_read` /
  `gfx_wait_event`); the `std` plan's block shifts **+2** (40–58 → 42–60),
  leaving `random_bytes` at **45** and `mem_map_aligned` at **51**. The live
  numbers `0..=39` do not move. **The renumbering is applied** across
  `docs/std-port-plan.md`, briefs 20 and 30 and the roadmap's UAL-3 row.
- **D-16** — a routing exception is recorded, not silently applied: when the
  Kimi concurrency cap blocks a verification-critical fix and the change is a
  *surgical removal* or a *comment*, the operator may author it and have a
  **different** model review it, provided the deviation is in the commit
  message and in the ledger. Additive work still goes to Kimi first; the
  cross-model requirement is never waived.
- **D-1 / `docs/wm.md:42-45`** — the GPUI path is **GPUI-*shaped*, not
  upstream-compatible**; the backend is our own native compositor.
- **D-2** — `std` is upstream `std`, patched — never reimplemented.
- **D-13** — every slice needs a review by a model that did not author it;
  the reviewer is recorded.
- **D-14** — the model-routing chain: Kimi → MiniMax → GLM → Laguna XS 2.1
  (the last fallback), at most two Kimi agents at once.
