# Current state — the ledger

**Snapshot:** 2026-12-03, branch `main`, HEAD `ab6869b`.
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
| **The install-lane fix slice** (5 commits) | Kimi K3.1 Pro | (1) **`fix(git)`** — the push pack cap: `PUSH_PACK_CAP` (`kernel/src/git_store.rs:100`) is **2 MiB**, but the repo's graph is now **425 tree+blob objects** (+1 local commit) and the full non-delta `miniz_oxide`-level-1 encoding measures **2,101,002 bytes** — **3,850 bytes over**. Raise to **8 MiB** (3.99× headroom; peak push heap ≈ 3 copies ≈ 24 MiB ≈ 0.8 % of 2.9 GB). Do **not** change `PACK_ZLIB_LEVEL` (level 1 is a documented policy). Fix the stale comments ("123 blobs … well under 1 MiB"; "largest blob ~160 KiB" — actually **235,628 bytes**) and make the `PackTooLarge` line self-diagnosing via a new `PackWriter` length accessor + host test. (2) **`build`** — `INSTALL_TIMEOUT` 90 s → **300 s** with the measured phase breakdown. (3) **`test(mmpolicy)`** — pin the page-rounding clause the `9fff4e2` review found open (F2-1): one assertion `checked_surface_info(32, 32, 4096, 1, true) == Ok(SurfaceInfo{32,32})` kills the two survivors `+PAGE_SIZE` / `+PAGE_SIZE+1`. (4) **`build`** — the lanes must **fail fast** when the guest halts: the generic `wait_for_markers`/`boot_assert` collector in `xtask/src/main.rs` is the **only** one of eleven collectors without the codebase's existing `line.contains("FATAL")` check, so the install lane burned **505 s** waiting out its budget after the guest had already halted. Do **not** abort on `EXC:` (the plain smoke lane legitimately prints a **resumed** exception). (5) **`build`** — the push mock's capture ceiling: `xtask/src/mocks.rs` caps the POST at **4 MiB**, *below* the kernel's new 8 MiB `PUSH_PACK_CAP`, and overflows **silently** (`return None`) ⇒ the guest still prints `GIT_PUSH_OK` and the lane fails host-side with a confusing "capture missing". Raise to **9 MiB** (the mock must be the **more permissive** side) and make the overflow **loud**. |

**Three of the five commits have landed**: `b8c002d` (the pack-cap raise), `8b516c2` (the 300 s `INSTALL_TIMEOUT`) and `2d3eab8` (the `mmpolicy` page-rounding pin). The **first attempt died on provider saturation** mid-commit-4, leaving a non-compiling half-edit (`xtask/src/main.rs`: it consumed a new `Result<bool, String>` return that `wait_for_markers` never produced); the operator **reverted** it and saved the diff to `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/install-lane-partial-failfast.diff`. A **Kimi retry** is running for commits **4** and **5** only.
| **The GPUI packet amendment** | GLM-5.3-Flash | `docs/agent-briefs/31-ual10-gpui-shaped-api.md` must be made **implementable**. The packet's cross-review found **1 F1 + 1 F2 + 12 F3s**, and the **G1 author stopped before writing a line of code** on **5 further blocking contradictions**. The F1: `Pixels` is a **unit struct**, so `Bounds<Pixels>` carries no geometry (the sketch does not compile — `E0308 ×3`). Direction: make `Pixels` a **signed** numeric newtype over `i32`, which closes the geometry defect **and** the inexpressible negative-origin test. Also: `App` must be constructible (`App::new()`/`Default`); `KeyEvent::Extended`'s two representations (`0x80..=0x87` vs `0..=7`) reconciled; `glyph_row`'s contract vs its implementation reconciled (control/non-ASCII → `?`); the G2 read-back shape pinned against the **16 KiB** ring-3 stack (no whole-surface buffers); the font guard switched from brittle source-parsing to a **direct byte comparison** against `font8x8`; the marker-count clause (36 → 37 markers, vec 37 → 38 entries); the citation errors; clippy-safe names. The amended §2.3 must be **compiled** for host **and** `x86_64-unknown-none` (with the mandatory `RUSTFLAGS`), clippy-clean, and ELF-contract-clean (one writable `PT_LOAD`, no `.bss`). |

**Kimi concurrency: one agent active** (the install-lane fix slice's retry) —
the cap is two, so a slot is free for **D1b** (D1's F2-1).

**The Kimi queue, in order** (each waits for a slot; each is independent of
the others' file scopes):

1. **D1b — D1's F2-1** (the surface band's cumulative span) — the D1 review
   landed **PASS-WITH-FIXES** (0 F1, **2 F2**, 4 F3). See the *D1's review*
   note below. **F2-1 is a real bug** (the cumulative surface band is never
   reclaimed, so repeated full-screen map/unmap cycles wedge the process) and
   needs kernel code. **The packet is written**:
   `36-d1-f2-surface-band-bound.md` — the bound is **16 MiB**
   (`MAX_SURFACE_SPAN_BYTES`, 4 full-screen lifetimes), enforced **in
   `mmpolicy`** by a monotone high-water mark on `VmaSet`; the inventory is
   re-derived to **11** PT frames; the kernel's `mm.surface_next` must be
   reconciled into **one** source of truth; and D1's three remaining F3s
   (the wrong stack-margin figure, the unpinned kernel-side array length, the
   unpinned `TableLimit`/`NoFrames` variants) are closed in the same slice.
   **F2-2 is closed by D-19** (the operator ratified the `MAX_LIVE_VMAS`
   16 → 38 raise).
2. **G1** — the GPUI-shaped ring-3 API (packet `31-…`, **being amended** now).
   G1 itself is the library + host unit tests + the `xtask` font guard,
   **unblocked today** and needing no lane. **Start it once the amendment lands
   and the amended packet has a fresh review.**
3. **H2** — the host gate (packet `33-ual5-host-gate-ring3-builds.md`).
   **Its review landed and all six findings are applied to the packet** (its
   §11 carries the record). It owns `xtask/src/build.rs`; UAL-10 adds only the
   one-line `user/gpui` entry to H2's pinned list, and **H2** wires it.
4. **B2d** — B2c's three F3 follow-ups (packet `34-ual5-b2c-f3-followups.md`):
   the `wm` panel handoff, the `fb`/`mmpolicy` glyph-scale drift, and the
   once-per-boot band-refusal diagnostic.
5. **D5a + UAL-7** — the three clocks (packet `35-std-d5a-ual7-clocks.md`,
   opened 2026-12-03). **Gated on D4** (STOP item 1): the `std`-side proof
   needs a real allocator. The order is settled by **D-18**:
   **D4 → D5a + UAL-7 → UAL-6 → D6 + UAL-8 → D5b → D7 + UAL-9.**

## Open reviews — landed, verdict not yet recorded

A landed slice is **not** verified until a model other than its author has
reviewed it. These are open:

| Commit | Author | Reviewer | What the review must attack |
|---|---|---|---|
| `78e8196` (**D1**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash | **review landed — PASS-WITH-FIXES (0 F1, 2 F2, 4 F3). See the *D1's review* note below. The two F2s are open.** |
| `ab6869b` (**D4**) | Kimi K3.1 Pro | *unassigned* | the mapping-backed `GlobalAlloc` for the patched `std`. Attack: does every allocation really become a **distinct mapping** at `page_round(layout.size())`, and does `dealloc` release **exactly** that base and length (a wrong release length is a silent corruption)?; is the `align > 4096` refusal **loud** and is the declared cost (no arbitrary alignment) **honest**?; is `realloc`'s R1 (map-new/copy-min/unmap-old) correct for **shrink**, **grow** and **zero**, and does a failed growth preserve the old block **byte-identically**?; do the **abort** paths (null release, double release, invalid layout) really avoid allocating and unwinding?; does the harness's accounting **match the kernel's real rules** (the caps are re-read from `mmpolicy` and `kernel/src/memory.rs` — prove they cannot drift)?; are the **seven mutations** non-vacuous and is the **zero-survivor** claim real?; is the patch **upstream-clean** (only `sys/alloc/reemplazo.rs`, the other 3,788 generated files byte-identical)?; and does the `std` build really stay at **0 diagnostics** after the patch? |
| `6632252` (**B4**) | Kimi K3.1 Pro | *unassigned* | the five pixel assertions: are they **independent**, and is assertion 5's **negative** form (`(662,443)` must **not** be `0xFFFF00`) really catching the `y+22` vs `y+24` client-origin drift?; is the `wait_window_pixels` polling step genuinely **evidence-driven** (no fixed sleep can produce success)?; is the ≥ **864×596** framebuffer gate **loud** and checked at the right moments?; does the 200×150 surface's read-back stay inside the **16 KiB** ring-3 stack? |
| the **H2 packet** (`33-…`) | operator (MiniMax-M3.1-Flash) | MiniMax-M3.1-Flash | **review landed — PASS-WITH-FIXES (2 F1, 2 F2, 4 F3). All six are now applied to the packet; see the packet's §11.** |
| the **install-lane fix slice** (**5** commits) | Kimi K3.1 Pro | *unassigned* | the pack-cap raise (is 8 MiB justified, and do the two mirrored constants really stay equal?); the `PackWriter` length accessor (is it the same quantity the writer's own cap check uses — excluding the caller's prefix?); the **push mock's capture ceiling** (`xtask/src/mocks.rs` caps the POST at **4 MiB**, *below* the kernel's new 8 MiB — the mock must be the **more permissive** side, and the overflow must be loud, not a silent drop); the `INSTALL_TIMEOUT` value against the measured breakdown; the **fail-fast** change (**does it abort on `EXC:`? can a legitimate line contain "FATAL"? is `stop_vm` still reached on the fatal path?**); and the `mmpolicy` page-rounding pin (does it really kill both survivors?). |
| the **GPUI packet** (`31-…`, `55c814e`) | GLM-5.3-Flash (review **and** amendment) | *unassigned — must not be GLM* | the packet before **G1** starts — five slices will be built from it. Attack: does the amended API fit the substrate (no syscall, no allocation, no `String`/`Vec`/`Box`, no second writable `PT_LOAD`, no `.bss`)?; the 1024-byte font transcribed verbatim from `font8x8`, and does it match what the **kernel's** text mirror draws?; is the host-test seam truly free of `userlib` syscall wrappers (they are a **real `int 0x80`** on this x86_64 host and fault)?; is `poll_event`'s signature genuinely UAL-6-compatible?; are G1–G5's gates **non-vacuous**, and are G3's four PPM assertions independent?; does the packet forbid reintroducing B3's dead `< 100 ms` guard?; re-derive **15+ citations**; and any **disagreement** with D-17's ten choices. |
| the **H2 packet** (`33-…`) | operator (MiniMax-M3.1-Flash) | MiniMax-M3.1-Flash | the packet before the host-gate slice starts — it owns `xtask/src/build.rs`, the shared build path every other gate goes through. Attack: does the mechanism actually close the hole (an **injected** compile error must turn the gate **red**)?; the `RUSTFLAGS` duplication — is it actually removed, or does the packet add a seventh copy?; is the **byte-identical** ELF claim true (before/after SHA-256, and why they differ if they do)?; can **one** builder handle all seven heterogeneous crates?; is the hole able to **silently reopen** (a scratch-copy proof is a one-time proof, not a regression)?; does `cargo fmt --all -- --check` cover the standalone crates too, or only the build half?; and the gate's cost (time, disk, the six per-crate `Cargo.lock`s). |

**H2's packet review landed: MiniMax-M3.1-Flash, PASS-WITH-FIXES** — 2 F1,
2 F2, 4 F3. The mechanism was **proven to work** by a reviewer-side
prototype (an injected compile error turns the gate red with the crate's
name in the message; a list mutation turns the pinned test red). The two
F1s were **both** about the refactor silently changing what a lane stages —
the kind of break **no host gate can catch**, because the packet forbids
the author from running the QEMU lane: `build_user_net` builds into the
**root** `target/` while `stage_net_module` reads the ELF from its own
literal (so the ISO would ship **without** `boot/hello.elf` while GRUB still
names it), and `build_user` (the `user/hello` site) is excluded from
`check()`, so a break there is **invisible to every gate and lane**. Both are
now in the packet's file scope, the helper takes the target dir as a
parameter, and `stage_net_module` must propagate its failure. The F2s: the
byte protocol was **impossible for `user/shell`** (there is no "before") and
**all seven** ELFs are path-dependent, so the comparison must happen in
**one absolute path** (§3.5); and the new code tripped the gate's own
`-D warnings` (a test-only const is `dead_code`; a mid-file test module
trips `clippy::items_after_test_module`). **All six findings are applied**
to the packet (its §11 carries the full record).

**D1's review landed: MiniMax-M3.1-Flash, PASS-WITH-FIXES** — 0 F1, **2 F2**,
4 F3. The reviewer re-derived the measurement from the author's artefact
(46,232 B ⇒ 5+1+2 pages ⇒ sum/span/distinct = **8/8/8**, loader charge **12**
pages) and confirmed the **loader table frames = 5** (root + 1 PDPT + 1 PD +
2 PTs) — correcting an earlier operator claim of "~7 frames" in `81df906`
(a 1 GiB delta is **one** PDPT, so the ELF and the stack share `PDPT[0]` and
differ at `PD[0]` vs `PD[511]`). All four of D1's stated arithmetic chains
recompute exactly (96 / 38 / 1024 / 5); the demand model is **conservative**
(579 charged against 768 real for a 96-cycle use); the ISA scan and its five
negative controls reproduce identically; all five author-named mutations and
**13 unnamed** mutations turn the suite red (no survivor) except three: M13
and M21 are **equivalent-code** survivors, and **M17 is a real gap** (see
F3-4). `9fff4e2`'s twenty pins still hold (they were generalised, not
relaxed).

| # | Sev | Finding | The fix |
|---|---|---|---|
| **F2-1** | F2 | **`MAX_TABLE_FRAMES_PER_PROCESS = 5` is derived from a false premise.** `mmpolicy/src/lib.rs:499-504` claims *"each range is at most 4 MiB"*, but the kernel's surface band is bounded by `stack_base` (~1 GiB), not 4 MiB — `mm.rs:752-763` shows `mm.surface_next` only **advances**, and `mmpolicy/src/lib.rs:1169-1171`'s `release_surface` returns the *live* budget but never **rewinds** the band. The reviewer's host model of the exact kernel rules: **three** full-screen (1,000-page) map/unmap cycles exhaust the 5-frame inventory ⇒ `allocate_table` → `TableLimit` → `ENOMEM`, and the burned frames are **never reclaimed** ⇒ the process is **permanently wedged** while the policy still admits the request. No shipped app triggers it (the desktop uses 3 of 5; `user/net` adds 0) — but it is a real defect. | Bound the **cumulative** band in `VmaSet::insert_surface` (`base + len ≤ limit + MAX_SURFACE_PAGES_PER_PROCESS*PAGE_SIZE` → `Errno::NoMemory`) Re-derive the inventory from it and add a host test that proves the **policy-level refusal**. **Packet: `36-d1-f2-surface-band-bound.md` (to be opened).** |
| **F2-2** | F2 | **`MAX_LIVE_VMAS` 16 → 38 contradicts the packet.** `docs/agent-briefs/26-…:109` says *"not changed by D1"*, `:171` says *"the 16-VMA limit … stay[s]"*, and the reviewer's own checklist `:224` assumes it. (The `MAX_WINDOW_SPAN` 1 MiB → 4 MiB change **is** permitted with justification, which D1 gives.) | **Operator ratification — D-19.** The raise is **ratified**: the measurement supports it (a measured peak of **14** concurrent VMAs against a cap of **38**) and it fits the stack budget (the reviewer's own worst path is **4,328 B = 26.4 %** of the 16 KiB stack). Brief 26 carries the operator amendment. |
| **F3-1** | F3 | The commit's *"1,256/16,384 = 7.67 %, leaving 15,128 bytes (92.33 %) margin"* **omits** the arrays sized by the raised `MAX_PAGES_PER_MAPPING` (`frames` 1,536 B, `ptes` 768 B, `releases`/`captured` 3,072 B each) and the extra `VmaSet` copies (`mm.rs:768`, `:146`→`set_vmas`). The real worst path (`sys_munmap`) is **4,328 B = 26.4 %** (73.6 % margin — still safe). | `mmpolicy/tests/std_caps.rs:250-258` enshrines the **wrong** number. Fix the figure and the test. |
| **F3-2** | F3 | The commit says `cargo test -p xtask → 62 bin + 8`; the tree has **60 bin + 8**. | The commit is immutable; record the correction here. |
| **F3-3** | F3 | The hashbrown *"allocate the replacement **before releasing the old**"* citation (`raw.rs:977-1017`, `:1547-1598`) points at the allocation, not the **ordering** — the ordering is `raw.rs:2905`/`2961`. | Re-cite. |
| **F3-4** | F3 | Mutations **M17** (the kernel re-hardcodes `table_frames: [u64; 4]`) and **M21** (`TableLimit` → `NoFrames`) **survive** — the **kernel** side of the new constant is unpinned. | One `xtask` **source-level** test that reads the kernel's table-frame declaration. |

**Not verified:** no Docker/QEMU lane was run by either the author or the
reviewer ⇒ the **runtime** behaviour of the raised caps (loader fit, D4
allocator fit, ring-3 `EINVAL`, kernel `ENOMEM`-on-table-exhaustion) is
**unproven**. The `std` rebuild itself, the demand-model probe script, the
exact LLVM stack frames (the reviewer's numbers are conservative source-level
sums) and real hardware are likewise unverified.

**The `1997372` review landed: GLM-5.3-Flash, PASS** (0 F1, 0 F2, 4 F3) — the
plain lane's forbidden-output check is fail-closed and correctly wired at
**every** `boot_assert` call site; the `AlreadyInstalled` serial line cannot
false-positive (the only install call sites run before the prompt, and the
plain lane stages no `hello` module, so it can never legitimately print the
string); the host test really pins the install's order and every outcome arm
(all four of the reviewer's own mutations turn the suite red for the intended
reason); and `kernel/src/main.rs`'s assertion holds — `COMPOSITOR` is written
exactly once behind `assert!((*slot).is_none())` and never unset. The four F3
are observations (the forbidden-list wiring and `main.rs`'s wm arm are not
source-pinned; the textual proxy can false-*fail* on a reformat but never
false-pass; and the `smoke-user` keyboard phase can be satisfied by the
kernel's queued `USER_FAULT_OK` rather than the typed echo — lane hygiene,
out of scope).

**D4's packet** was cross-reviewed twice by GLM-5.3-Flash: round 1
PASS-WITH-FIXES (two F2, six F3 — all fixed), round 2 PASS-WITH-FIXES with
**both** original F2 closed and **one** new F2 (§5.4's mandated `rustc --test`
line needed `--check-cfg=cfg(test)`) plus two F3 — **all three applied** in
`bfde2d0`. The packet is ready to execute.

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
hung present fails the lane. The four F3 are prose/environment only.

**B2's residual-F2 pin (`9fff4e2`) is verified** (MiniMax-M3.1-Flash, PASS —
0 F1, 0 F2, 5 F3) — with **one residual F2-1** later found by a second
reviewer and **not yet closed**: the page-rounding clause is still unpinned.
Two one-line mutations (`checked_add(PAGE_SIZE - 1)` → `+PAGE_SIZE` and →
`+PAGE_SIZE+1`) leave the whole suite green while **widening** the policy's
accept set by one page; they bite on `pixel_len ≡ 0 (mod 4096)` — the *common*
case (32×32×4, and **96×64×4 = B3's own proof surface**). The third case
cannot catch them (`4096004 mod 4096 = 4`, and it is refused at the cap before
the rounding runs). **The fix is in flight** with the install-lane slice.

## Operator evidence (current tree, at `6632252`)

**Lanes — all green except `smoke-install`, 0 leftover containers:**

| Lane | Result |
|---|---|
| `cargo xtask stdhello-test` | **PASS** (D1's raised caps) |
| `cargo xtask desktoptest` | **PASS** — B4's five pixel assertions fired at 1280×800; the framebuffer gate passed |
| `cargo xtask wmtest` | **PASS**, all **nine** PPM frames **byte-identical** to the committed baseline |
| `cargo xtask smoke-user` | **PASS**, **36** markers (`USER_WINDOW_OK` between `USER_SURFACE_OK` and `USER_NET_OK`; `gfx: window intersects the console band` immediately before it) |
| `cargo xtask smoke` | **PASS**, **27** markers, **zero** `gfx: ring-3 compositor` lines (the plain lane's neutrality) |
| `cargo xtask smoke-git` | **PASS** |
| `cargo xtask smoke-production` | **PASS** — local shell echo with no slirp, disks, mocks or external proof output |
| `cargo xtask smoke-ssh` | **PASS** — the real OpenSSH client authenticated (`INTEROP_OK`, attempt 1) |
| `cargo xtask smoke-install` | **FAIL** (twice, identically) — **root-caused, not contention**: the guest fetched the pack, checked out **333** files and stored **426** loose objects, then the push encoder refused: `FATAL: git: store: push: pack object refused: PackTooLarge`. The fix is in flight (see above). |

**The measured install-lane phase breakdown** (from a timestamped run — the
guest reached the push refusal at **108.1 s**, so the old 90 s budget was
already too tight for a 333-file repo):

| phase | elapsed |
|---|---|
| boot + network + git fetch (1,644,690-byte pack over TLS from GitHub) | ≈ 55 s |
| checkout (333 files / 94 dirs) | ≈ 34 s |
| store (426 loose objects + index + 95 rebuilt trees) | ≈ 11 s |
| fresh-mount verification | ≈ 3 s |
| push pack encode → refused | ≈ 4 s |

The lane then **wasted 505 s** waiting out the remaining budget, because the
generic `boot_assert` collector does not notice that the guest halted — the
fix is in flight.

**Host gates:** `cargo test -p mmpolicy` **0** (78 + 4 + 1 doctest) · `cargo
test -p xtask` **0** (62 + 8) · `cargo xtask check` **0** · `cargo fmt --all
-- --check` **0** · `git diff --check` **0**. `cargo clippy --workspace
--all-targets -- -D warnings` fails **101** in the untouched `user/hello`
(pre-existing; not this tree's finding).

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

## Blocked

- **The `std` runtime** stays unusable in ring 3 beyond compilation: **D4
  landed** (`ab6869b`) and gives the patched `std` a mapping-backed
  `GlobalAlloc`, but a `std`-linked binary still needs stdio, a clock
  (**D5a + UAL-7**), `std::rt` and the TLS-destructor path (**D6 + UAL-8**)
  before it can *run* — there is still no ring-3 `std` lane. Real OS entropy
  needs D5b's `random_bytes`. `thread_local!` needs D4 **and** UAL-8's
  thread-exit path, and TLS destructors never run until UAL-8 exists.
- **A `std`-linked binary cannot *run* in ring 3 yet** — it needs stdio, a
  clock, `std::rt` and the TLS-destructor path; no ring-3 `std` lane exists.
- **Host-gate hole (H2)** — seven ring-3 crates are standalone workspaces that
  `cargo xtask check` compiles **none** of, so a ring-3 compile error surfaces
  only as a failed boot in the operator's lane. Packet: `33-ual5-host-gate-ring3-builds.md`.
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

1. Collect the install-lane slice's last **two** commits and re-run
   `cargo xtask smoke-install` — it should now pass and, with the fail-fast
   collector, fail in ~110 s instead of ~613 s if anything else breaks. Then
   re-run the whole lane matrix.
2. Cross-review **D4** (`ab6869b`), **B4** (`6632252`), the **install-lane
   slice** and the **GPUI packet amendment** — each by a model that did not
   author it.
3. Launch **D1b** (D1's F2-1) from packet `36-d1-f2-surface-band-bound.md`.
4. Collect the **GPUI packet amendment**; give it a **fresh** review by a model
   that is **not** GLM; then launch **G1** (the GPUI-shaped API) — the
   headline GUI deliverable, host-only, no lane.
5. Launch **H2** (the host gate — its packet is corrected) and **B2d**.
6. Then **D5a + UAL-7 merged**, then **UAL-6** (numbers 40/41 per D-15), then
   **D6 + UAL-8 merged** (which must also remove `"singlethread": true`),
   then **D5b**, then D7/UAL-9.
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
| `1997372` | test(gfx): pin the plain lane's ring-3 neutrality and install outcomes (B2b's deferred F3s) | Kimi — GLM, **PASS** (0 F1, 0 F2, 4 F3) |
| `b1d098b` | docs: record D-15, the D3b PASS verdict, B3's F1 and the D4 packet | operator |
| `1a11e59` | fix(userland): remove the vacuous present-timeout guard (B3's F1) | operator (MiniMax) — GLM, **PASS** (0 F1, 0 F2, 4 F3) → **B3 verified** |
| `f117668` | fix(std): make the ISA scanner fail closed on post-v1 input (D3b's F2-1) | Kimi — GLM, **PASS** → **D3b verified** |
| `8cf4ae5` | feat(userland): the ring-3 window proof (UAL-5's B3 — `USER_WINDOW_OK`) | Kimi — MiniMax, **NOT VERIFIED (one F1)**; the F1 is closed by `1a11e59`, which is now **PASS** → **B3 verified** |
| `80c5fde` | fix(gfx): split the panel between the text console and the compositor (B2b's F2-1) | Kimi — GLM, **PASS** → **B2c verified** |
| `9fff4e2` | fix(mmpolicy): pin the surface-layout overflow and page-cap clauses (B2's residual F2) | Kimi — MiniMax-M3.1-Flash, **PASS** (0 F1, 0 F2, 5 F3) → **B2 verified**; its residual **F2-1** (page-rounding) is open — fix in flight |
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
- **D-17** — the GPUI packet's ten open choices, all taken as recommended.
- **D-1 / `docs/wm.md:42-45`** — the GPUI path is **GPUI-*shaped*, not
  upstream-compatible**; the backend is our own native compositor.
- **D-2** — `std` is upstream `std`, patched — never reimplemented.
- **D-13** — every slice needs a review by a model that did not author it;
  the reviewer is recorded.
- **D-14** — the model-routing chain: Kimi → MiniMax → GLM → Laguna XS 2.1
  (the last fallback), at most two Kimi agents at once.
