# Current state — the ledger

**Snapshot:** 2026-12-04, branch `main`, HEAD `d765aa3`.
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
| **the install-lane review fix** | Kimi K3.1 Pro (**authored** `3bdb765`); MiniMax-M3.1-Flash (**reviewing + fixing**) | **LANDED** as `3bdb765` — Design **B** (streaming): a counting pass gives the exact `Content-Length`, a second pass streams head + command + pack object-by-object through one TCP connection; the shared cap lives in `git-pack` as `PackWriter::PUSH_PACK_CAP` = `HEAP_BYTES / 2`, compile-time asserted. The operator's lane was **RED** on it (a confirmed **F1**: the collector's bare `"tcp:"` / `"syscall:"` tokens matched **routine** kernel lines). The reviewer fixed it (`4a1e653`, substring **phrase** matching, with the routine lines pinned as negative cases) and **the operator's lane is now GREEN** — see *Operator evidence*. The reviewer's remaining attack list is still running. |
| **G1** (the GPUI-shaped ring-3 API) + the **U4c substrate amendment** | **GLM-5.3-Flash** (D-30) — the draft was Kimi's | G1's author **stopped with a genuine STOP**: the packet's §11 cleanup contract ("the surface is unmapped and destroyed" after a map refusal) is **not implementable** against the live ABI, because a surface that was created and **never** mapped **cannot be released at all** (`gfx_surface_unmap` refused it with `EINVAL`; only the owner's death freed it). The operator **decided D-27** — `gfx_surface_unmap` releases the surface **whether or not it was mapped** — and wrote the amendment's brief (**`docs/agent-briefs/39-gfx-surface-release-before-map.md`**). The same agent then stopped **again**, on a **workspace-resolution** blocker: `xtask`'s dev-dependency on the standalone `user/gpui` workspace made cargo refuse the whole repository ("multiple workspace roots"). The operator **decided D-28** and applied the root `Cargo.toml` `exclude` line, then **split** the two files the D-27, G1 and UAL-6 slices all needed (`xtask/src/main.rs`'s three `mod` lines and `docs/syscall-abi.md`'s three hunks), so each slice's commit carries **only** its own change. The UAL-6 slice has since **landed** (`8d9ba23`), so the file is free. The Kimi resume failed with **HTTP 429**; under **D-30** the slice was **re-dispatched to GLM**, which must audit the untrusted draft against the packet (D-20's rule) before committing. Two commits: the amendment, then G1. |
| **the UAL-6 review fixes** | **GLM-5.3-Flash** (D-30) — the implementation was Kimi's | **LANDED** as `8d9ba23` (`fix(userland): close UAL-6's cross-review findings F3-1..F3-6`, 7 files, +561/−89, GPG-signed). The review had landed **PASS-WITH-FIXES, 0 F1 / 1 F2 / 7 F3**; the **F2-1 was closed by the operator's QEMU lane** (mutated ⇒ exit 1, control ⇒ exit 0). Kimi's provider failed **three** times on the commit, so under **D-20** **GLM** completed the slice: it audited the untrusted draft (the 16 `encode_key` wire arms byte-identical, the `dropped()` increments **before** each diagnostic read, the claim→`EPERM`→record ordering real, every teardown op inside the owner guard, the pins' anchors present) and found **no change needed** to Kimi's F3-1…F3-5 code. It added **F3-6**: `perform_marker_action` now reads the QEMU monitor's reply, so a **rejected** `sendkey` is diagnosed **loudly and immediately** instead of 5 s later as a lane timeout; success stays silent, the address is injected so a fake-HMP host test can cover it. Two mutations (delete the reply phase; ignore the rejection) each exit 101. Gates: `cargo xtask check` **0**; `mmpolicy` **0** (87); `xtask` **0** (94 + 8); `userlib` **0** (2); fmt **0**; `git diff --check` **0**; clippy xtask **0** / kernel-target **0**; workspace clippy **101** (pre-existing, reproduced on the parent). **Cross-model review still required — Kimi is the reviewer of record under D-30. The operator's `smoke-user` has not yet been run on it.** |
| **D1b's F1 fix** | **GLM-5.3-Flash** (D-30) | The fix's cross-review landed: **FAIL — 1 F1, 1 F2, 7 F3** (MiniMax-M3.1-Flash; report `…/review-d1b-fix.md`). **The F1 is blocking**: the slice claims *"the measured worst path is 4,632 B, so STOP 6 DOES NOT FIRE"*, but a real per-PID chain it **never enumerated** measures **8,760 B = 53.47 %** of the 16 KiB per-PID stack — **3,845 B over** the repository's own 4,915 B (30 %) threshold: `int 0x80 → dispatch_inner → spawn::dispatch_spawn (3,208 B: subq $3160) → load::load (3,928 B: subq $3880) → elf::parse (792 B)`. Both `sub`s are in the **prologue**, so they are live across the nested calls; the chain is reachable from `NR_SPAWN` (`syscall.rs:124` → `spawn.rs:254`). The reviewer rebuilt the parent `cd295cb` and measured the **same** frames there ⇒ **the pre-fix worst path was also ≥ 8,760 B**, the fix does not touch this chain, and **STOP 6 fires both before and after** ⇒ the prior F2-1 is **not closed**. The **F2**: the tree's own proof asserts **5,168 B = 31 %** (above the threshold the commit says does not fire) and the ≤ 30 % guard is wired to only **two** of the four rows; adding the missing guard makes the suite fail immediately, and the "conservative" model **under-counts** the measured mmap row (4,152 model vs 4,632 measured). **Confirmed good** by the reviewer: all nine frame numbers reproduce exactly; the mm chains' arithmetic is right; F3-1's P1 swap dies; F3-2's projection is byte-identical and kills four cross-line mutations; the scratch refactor genuinely cuts `sys_mmap` 2,536 → 264 B and is safe under IF=0; the two-sided `KERNEL_STACK_BYTES ↔ KERNEL_STACK_SIZE` tie kills drift. **A Kimi attempt failed twice with provider errors; under D-30 the fix was re-dispatched to GLM.** **LANDED (Design A)**: the loader's heavy state (`ElfImage`, the `UserPageTable`, the `LoadedProcess`) moved to `load`'s static `LOADED` scratch (`memory::init_user_page_table` builds the table in place; `sys_spawn` uses `with_loaded`/`release_loaded`/`destroy_loaded`); the spawn chain measures **3,231 B = 19.72 %** with the slack terms (was 9,096 B = 55.52 % at this tree's parent — the entry term had regrown 440 → 776 B in `8d9ba23`, and the loader fix returns `dispatch_inner` to 440 B). The guard now enumerates **every** reachable per-PID chain, upper-bounds each measured chain (per-level return addresses + the ≤ 15 B `andq` slack), binds the ≤ 30 % rule to the **true worst row** (mmap/reset, 4,687 B = 28.61 %), pins the 4,915 B threshold itself, and pins the enumeration by call-site counts. TLS/net depth flagged, not asserted. **The fix's own cross-model review is still required (Kimi K3.1 Pro).** |
| **B2d** (packet 34's rewrite) | **GLM-5.3-Flash** (the rewrite) — the packet was authored by Kimi | The packet's cross-review landed: **PASS-WITH-FIXES, 0 F1 / 4 F2 / 7 F3** (MiniMax-M3.1-Flash; report `…/review-brief-34.md`). **All three defects are real** and the diagnosis is sound, but the packet was **not implementation-ready**: **F2-1** its F3-1 acceptance premise is **false** — the nine `wmtest` PPM frames are **not** all captured before the exit (frame 09 is captured *after* `wm::boot_proof` returns, `xtask/src/wmtest.rs:739`) and there is **no committed PPM baseline** at all, so §8 would force a false commit claim; **F2-2** F3-2's prescribed fix (keep the duplicate formula + a runtime check) is at the **wrong layer** — the reviewer mutated `fb.rs:268` and **both** `cargo xtask check` and `cargo test -p mmpolicy` stayed green, and the added `None` source would let `compositor.rs:867`'s `unwrap_or(0)` flush **into the console's band**; **F2-3** the ownership premises are **stale** ("D1 owns `mmpolicy` right now" is false — D1, D1b and its fix all landed), so §2 would **stop** its own implementer; **F2-4** the prescribed **whole-panel** clear silently weakens `wmtest`'s assertion 8 — after a whole-panel clear `pixel(0,0)` is `0x000000`, so the check passes whether or not the console ever repainted. The reviewer prototyped all three fixes in a scratch copy: `cargo xtask check` **0** with a 3-file diff. **The operator settled the two open choices as D-29** (the clear is **below the band only**, computed from `mmpolicy::console_band_rows` with `vga::dims()`'s row count and **not** the mirror-gated helper; the unknown-band case clears **nothing** and prints one diagnostic; the glyph scale becomes a **thin call** to `mmpolicy::text_scale`, so `mmpolicy` is **unchanged** and no host test is needed). **The packet was rewritten** (`6e3c75b`, 240 → 680 lines) with the review's eight-item list applied, and the rewrite recorded three corrections to the review's own evidence: the frame-09 baseline SHA was transcribed with a one-character error (the true SHA is `96c6d0fcbbf5…`; the **predicted** SHA `b2e2d8d7…` was re-derived independently and matches exactly), the five named WM colours account for 508,624 of the 512,000 non-black pixels, and the workspace-clippy failure is **not** "user/hello only" (the kernel's host-built targets fail too, pre-existing since `cd55cc1`). The rewrite also caught a trap D-29 implies but does not spell out: `mmpolicy::console_band_rows(w, h, 0)` returns `Some(0)`, so an unguarded `rows == 0` would clear from row 0 — the forbidden whole-panel clear. **The rewrite is not yet implemented and not yet re-reviewed.** |

**Kimi concurrency: two agents active** (G1 + U4c, UAL-6's review fixes) — the
cap. The H2 review-fix slice therefore **waits for a slot**; it is additive
work, so D-16's operator exception does not cover it.

**Queued for the next Kimi slot** (each is a small, self-contained fix slice):

0. **The kernel ISA-scan gate** — the operator's measurement (see *Operator
   evidence*) refutes the `tzcnt` finding: the kernel is **clean** under the
   repository's own two-argument Python scanner
   (`ISA_SCAN_OK instructions=367550 unique_mnemonics=204 … rep_bsf_bsr_aliases=143
   forbidden_target_features=0 cfg_target_features=1`). The residue is that
   **no gate ever scans the kernel ELF** — only `stdhello`'s — and the **two**
   scanners disagree on the alias policy (the Rust one in
   `xtask/src/stdhello_test.rs` bans `tzcnt` outright; the Python one accepts
   the v1-legal `rep bsf` lowering under the cfg gate). One slice: **one**
   policy for both artifacts (the alias acceptance + the cfg gate), and a
   **kernel** scan inside `cargo xtask check`, with the negative controls that
   prove it is non-vacuous.
1. **H2's review fixes** — the review (MiniMax-M3.1-Flash) landed:
   **PASS-WITH-FIXES, 0 F1 / 1 F2 / 5 F3**. **F2-1**: the `user/git` format
   exclusion is **crate-scoped, not drift-scoped** — `cargo fmt --check` is
   skipped entirely for `user/git`, so a **fourth** hunk or a new file is
   silently accepted; keep **running** the check and **pin the diff** to a
   golden of the three known hunks (`user/git/src/main.rs:509`, `:538`,
   `:613`). **F3-1** the `RUSTFLAGS` merge guard compares only `--cfg` and `-C`
   tokens, so any other config rustflag (e.g. `"-L"`) is silently dropped —
   compare the **whole** effective multiset and fail closed on an unknown flag.
   **F3-2** the `--cfg` raw-count guard counts `--cfg` in **comments** — a
   harmless comment turns the gate red with a misleading message. **F3-3** one
   hard-coded ring-3 artifact path survives in `xtask/src/desktop.rs:1122`.
   **F3-4** the crate-local target dir is spelled **two different ways**
   (five literals vs one derivation). **F3-5** `user/hello/build.rs` points at
   a **non-existent** `user/hello/.cargo/config.toml`. Plus the earlier
   review's residual: **`user/hello`'s link stage is outside the gate**
   (`cargo clippy` emits no ELF), so a link-only break in `user/hello/build.rs`
   leaves `cargo xtask check` green while `cargo xtask user` fails.

**A history incident, recovered.** The UAL-6 author ran `git commit --amend`
while the operator's ledger commit landed in between, which folded that
commit into the slice's commit (`249ed95`). The operator moved `main` back
atomically (`git update-ref refs/heads/main 07cc21e 249ed95`, **no** working
tree or index surgery) and re-landed the ledger refresh as `1caed9a`; the
slice's three commits are unchanged, and the packet plus the ABI doc's
live-number row landed as `45f9c24`. **Lesson for every agent: never
`git commit --amend` on a shared branch** — add a new commit instead.

**The code queue (D-30: GLM writes the code, Kimi reviews)** — each item is
independent of the others' file scopes:

1. **G1 + U4c** — the D-27 amendment and the GPUI-shaped ring-3 API, two
   commits. **In flight** (GLM).
2. **D1b's F1 fix** — the stack-budget measurement must cover every reachable
   per-PID chain and the repository's guard must measure the **true** worst
   one. **LANDED** (Design A, the loader scratch; see the row above); **the
   cross-model review by Kimi K3.1 Pro is still required**.
3. **H2's review fixes** — the F2-1 and the five F3s of H2, plus H2b's two F2s
   and five F3s, above. One commit. Its **execution packet is being written**
   (`42-…`). **Note the collision**: the packet's implementation touches
   `xtask/src/build.rs`, which the **G1** slice also touches (one line: the
   `("gpui", None)` entry in `RING3_GATE_CRATES`) ⇒ **G1 lands first**.
4. **D5a + UAL-7** — the three clocks (packet `35-std-d5a-ual7-clocks.md`).
   The rewrite's **third** review landed: **PASS-WITH-FIXES, 0 F1 / 2 F2 /
   8 F3** — no F1, and both prior F1s are **genuinely closed** (the reviewer
   compiled the prescribed seam shape ⇒ exit 0, and reproduced the broken one
   as **E0432**; seven compile probes confirmed §6.3's three negative claims
   exactly: crate-root mount ⇒ **E0433**, same-scope `include!` ⇒ **E0428**,
   private seam ⇒ **E0603**). The **two F2s are in the packet's gate/STOP
   prose, not its design**: **F2-1** §10 item 2's mandated mutation
   (`idle_syscall()` → `spin_loop()`) is **kernel-side**, so it cannot make
   §9.2's **ring-3** poll-count bound fail — and taken literally it **hangs
   the kernel**, because the `int 0x80` path runs with **IF=0**, so without the
   `sti` in `idle_syscall()` IRQ0 never fires, `pit::ticks()` freezes,
   `now_ns()` freezes, and §4.3's own exit condition (`now_ns() >=
   deadline_ns`) can never become true — an **infinite ring-0 spin** (the
   first review already had the correct formulation: "it does catch a
   *userland* spin"; the rewrite moved the mutation to the wrong layer);
   **F2-2** §11 item 5 fires on the packet's **own design** — §6.2 rows 2/3/5
   require editing `sys/mod.rs`, `sys/time/mod.rs` and `sys/thread/mod.rs`,
   while item 5 says the series may re-point `sys/alloc/reemplazo.rs` "but
   nothing else" (§11 item 10 correctly says "the seven files in §6.2", so the
   two STOP items contradict each other). The packet needs a **second
   correction pass** on the gate/STOP prose before it is implementable.
5. **D6 + UAL-8** — threads, TLS base publication and the futex (**52**–**57**),
   including the removal of `"singlethread": true` and D-26's deferred
   **shell-half** of C7.2. Its **execution packet is being written** (`41-…`).
6. **D5b** — the `std`-only remainder (**45**–**51**).
6. **D7 / UAL-9** — the generalised spawn / wait-any / pipes (**58**–**60**).
7. **B2d** — B2c's three F3 follow-ups (packet `34-ual5-b2c-f3-followups.md`).
   The packet's **cross-review landed** — **PASS-WITH-FIXES, 0 F1 / 4 F2 / 7
   F3** — and the packet is **not implementation-ready**: its F3-1 acceptance
   premise is **false**, its F3-2 fix is at the **wrong layer**, its ownership
   premises are **stale**, and its whole-panel clear **weakens a lane
   assertion**. **The operator settled the two open choices as D-29** (the
   clear is **below the band only**; the glyph scale becomes a **thin call**
   into `mmpolicy`, so `mmpolicy` is unchanged). The packet must be
   **rewritten** with the review's eight-item list applied, then re-reviewed,
   then implemented. **The rewrite is a GLM slot** (D-20: a code-bearing brief
   goes to Kimi first, GLM as the first fallback).
8. **D4's F3 backlog** (8 items, none blocking): the `mmpolicy/src/bin/
   stdpal-caps.rs` probe breaks `mmpolicy`'s `x86_64-unknown-none`
   buildability (E0463) and couples the standalone `stdpal` proof to the root
   workspace's dep graph; the caps parser reads cargo's merged stderr as
   program output; the kernel's window precondition is not asserted by the
   fake; no committed mutant pins the `mapping_len == None` refusal; the
   commit message's test count; `STD-BUILD-LOG.md`; the README's triple.

**A recorded deviation — the packet `42-…` (the H2 review fixes).** The
operator launched that packet's author on **MiniMax-M3.1-Flash**, which
**D-20** does not sanction for a code-bearing brief (D-20 reserves that for
Kimi first, GLM as the first fallback). The packet is a **document only** and
no code rides on it, so the work is **not** discarded. The deviation is
recorded here and is **cured** by making the packet's **anchor re-derivation
against the live tree** a **mandatory, recorded** pass by the **implementer**
(Kimi, or GLM under D-20) **before** any code is written — that pass is the
packet's cross-model review.

**B4's F3-1 is closed** — the framebuffer gate's floor is now the kernel's
**600**, not the window's 596 (`ce336ce`).

**The G1 STOP is settled by D-27** — the operator decided the substrate
question the G1 author raised (a created-but-never-mapped surface could not be
released), wrote the amendment's brief (**`docs/agent-briefs/39-gfx-surface-release-before-map.md`**)
and amended the GPUI packet's §11 matrix to name the amendment. The same agent
implements the amendment and G1 as **two commits**.

## Open reviews — landed, verdict not yet recorded

A landed slice is **not** verified until a model other than its author has
reviewed it. These are open:

| Commit | Author | Reviewer | What the review must attack |
|---|---|---|---|
| `cd295cb` (**D1b**) + `752af2b` (the review fix) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 1 F2 / 3 F3** (verdict landed); the fix's **own review is in flight** | The review **cleared** the bound, the monotone high-water mark, the one-source-of-truth reconciliation, the inventory re-derivation (11), all 7 named mutations dying and the crate shape. **F2-1**: the stack-budget figure is a max over per-function sums, not a chain sum — the real worst path was **≈6,904 B ≈ 42.1 %** of the 16 KiB per-PID stack, so **STOP 6 should have fired**; the delivered claim (4,336 B / 26.46 %) was false for the code D1b touched. **Closed** by `752af2b`: the real chains were measured along the call paths (**4,632 B = 28.27 %** worst, **STOP 6 does not fire**, tightest margin 283 B) and `sys_mmap`'s `frames`/`ptes` plus the surface dry-run snapshot moved to **static** scratch. **F3-1** (the `PrepareError` pin did not pin *which* cause is reported *where*) and **F3-2** (the source projection joined lines with `" "`, so a needle could match across two lines) are closed by the same commit. **F3-3** (the ISA scanner's objdump-dependence) is pre-existing and out of scope. |
| `db76389` (**H2**) + `d62a35f` (**H2b**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 1 F2 / 5 F3** (H2) and **PASS-WITH-FIXES, 0 F1 / 2 F2 / 5 F3** (H2b), both **landed** | H2's review re-verified the 7/7 byte-identical ELFs **in one absolute path**, the ISA scan on all seven, the injected compile errors, the cost (+2…+4 s warm) and the kernel ELF size (unchanged). **H2-F2-1**: the `user/git` format exclusion is **crate-scoped, not drift-scoped** — `cargo fmt --check` is skipped **entirely** for `user/git`, so a **fourth** hunk or a new file is silently accepted by `cargo xtask check`; keep **running** the check and **pin the diff** to a golden of the three known hunks (`user/git/src/main.rs:509`, `:538`, `:613`). **H2-F3-1**: the `RUSTFLAGS` merge guard compares only `--cfg` and `-C` tokens, so any other config rustflag (e.g. `"-L"`) is silently dropped from every ring-3 build. **H2-F3-2**: the `--cfg` raw-count guard counts `--cfg` in **comments**. **H2-F3-3**: one hard-coded ring-3 artifact path survives in `xtask/src/desktop.rs:1122`. **H2-F3-4**: the crate-local target dir is spelled **two different ways**. **H2-F3-5**: `user/hello/build.rs` points at a **non-existent** `user/hello/.cargo/config.toml`. Plus the residual: **`user/hello`'s link stage is outside the gate** (`cargo clippy` emits no ELF), so a link-only break in `user/hello/build.rs` leaves `cargo xtask check` green while `cargo xtask user` fails. **H2b's review** re-verified the H2b contract and proved the shipped code is fail-closed, but found **H2b-F2-1** (the library path's "require the build to succeed" is **unpinned** — mutating `false`→`true` keeps the suite green and turns the gate green on a **broken** library crate) and **H2b-F2-2** (the pinned-list test compares only crate **names**, never the `Some`/`None` shape, so `("shell", Some(...))` → `("shell", None)` silently drops `user/shell`'s ELF requirement), plus five F3s (the library path accepts a crate that compiled **nothing** yet prints "built library"; the commit message's test count; a doc comment that repeats the inaccurate "covered by the user-hello cross-clippy pass"; `check_ring3_builds` can ignore every result with the suite green; the `RUSTFLAGS` env drop is missed by the suite). **All queued for Kimi; the execution packet is being written** (`42-…`). |
| `b30ae5b` (**D4's harness F2 fix**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 0 F2 / 8 F3** | The verdict **landed** ⇒ **D4 is verified** (see *Landed and verified*). The review **closed** the F2 (the harness now reads the **compiled** cap; the cap=12 mutation dies with a loud mismatch) and five of the six F3s; the harness is **17/17** with **8** mutants killed. The open **F3-3** (the fake does not assert the kernel's `min(brk_end+4MiB, stack_base, user_end)` window precondition) and seven new F3s remain: the new `mmpolicy/src/bin/stdpal-caps.rs` **breaks `mmpolicy`'s `x86_64-unknown-none` buildability** (E0463) and makes the standalone `stdpal` proof depend on the **root workspace's** dep graph; the caps parser reads cargo's merged stderr as program output (a false red under concurrency); no committed mutant pins the `mapping_len == None` refusal; the commit message's "73 bin" xtask tests is really **72**; `STD-BUILD-LOG.md` still shows D4-era counts; the README still hardcodes the triple. All F3-level — queued as a backlog item, not a blocker. |
| `2e32c44` + `dc2a7b8` + `07cc21e` (**UAL-6a/b/c**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 1 F2 / 7 F3** (verdict landed) | The review re-derived the ownership rule, the overflow policy, the wire format, the deadline arithmetic and the wait's interrupt safety from the code, and **all hold**; **17 of the 17** attack items are PASS or PASS-with-F3. The **F2-1** (the timeout mutation, packet gate 12, was claimed on an **unauditable** host model) is **closed by the operator's QEMU lane** — see *Operator evidence*. The open F3s are queued for Kimi (see *the Kimi queue*). **F3-4** (the commit message's marker count is 38; the lane has **39** entries) and **F3-7** (the packet was published *after* the three code commits) are **record** corrections. The review **could not verify**: the `EPERM` second-consumer path, the queue-empty precondition at the first `gfx_event_read`, and the runtime 100 ms timing — the last of which is now **proven by the operator's lane**. |
| the **install-lane fix slice** (`3bdb765` + `4a1e653`) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **reviewing + fixing** | **LANDED** as `3bdb765` (Design **B**, streaming). The earlier review's verdict landed: **PASS-WITH-FIXES, 3 F2 + 4 F3**. The author closed the three F2s and the four F3s, but the **operator's lane was RED** — a **confirmed F1**: the new collector's bare halt tokens `"tcp:"` and `"syscall:"` matched **routine** kernel lines (`tcp: connected to …`, `tcp: {status}`, `tcp: connection closed cleanly`, `syscall: exit(0) -> back to idle`), so the lane declared a **guest halt** on the boot chain's **TCP_OK** proof. Fixed at `4a1e653` (substring **phrase** matching; the routine lines are pinned as negative cases; the four halting emissions are pinned as positives; the unterminated-ring-3-write shape is pinned). **The operator's lane is GREEN again** — see *Operator evidence*. The reviewer's remaining attack list (the two-pass determinism, the split POST over one connection, the heap arithmetic, the shared constant, the cap's boundary case) is still running. |
| the **GPUI packet** (`31-…`, amended at `5397caa`, fixes at `5a26bb8`, corrected at `ce336ce`) | GLM-5.3-Flash | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 3 F2 + 8 F3**, then a **second** pass on the fixes: **PASS-WITH-FIXES, 16 further findings** | Both verdicts **landed** and **every finding is closed**: the first pass's fixes at `5a26bb8`, the second pass's **sixteen** (four of them introduced by the first pass's own fixes) at `ce336ce`. The API design, the font decision and its guard, the signed-`Pixels` geometry, the fail-closed matrix, the scene and the marker arithmetic were re-derived by both reviewers and are **unchanged**. The second pass confirmed the packet's **single HEAD** is now `752af2b` (+ `ce336ce`), the `mmpolicy` anchors carry the **+9 → +7 → +5** chain, the `userlib` rows the **+4** from UAL-6, the `build.rs` rows the **+30** from H2b, the marker vector the **+7**, and the marker counts the re-derived **39 entries / 37 `_OK` markers** (G2's insert takes it to 38 markers / 40 entries). |

**D1's review landed: MiniMax-M3.1-Flash, PASS-WITH-FIXES** — 0 F1, **2 F2**,
4 F3. **F2-1 is closed by D1b** (`cd295cb`, review open above). **F2-2 is
closed by D-19** (the operator ratified the `MAX_LIVE_VMAS` 16 → 38 raise).

**B4's review landed: MiniMax-M3.1-Flash, PASS** — 0 F1, 0 F2, 6 F3. One F3
is worth acting on: the harness's framebuffer gate accepts height **596** while
the kernel's compositor refuses **< 600** (`kernel/src/gfx/mod.rs:60`), so a
596-row screen passes the gate and then fails later with a misleading
`ENOSYS`. One-line fix in `xtask/src/desktop.rs`; the other five F3s are
observations.

**D4's review landed: MiniMax-M3.1-Flash, PASS-WITH-FIXES** — the allocator
was **cleared** (all 18 attack items pass; the length/alignment/realloc/abort
contract re-derived against the live kernel; the ISA line reproduces exactly;
the 7 mutants all die). The one **F2** was in the *harness*, not the
allocator, and is fixed by `b30ae5b` — whose own review **closed** it ⇒ **D4
is verified**. Eight F3s remain (backlog, not a blocker).

**H2's review landed: MiniMax-M3.1-Flash, PASS-WITH-FIXES** — 0 F1, **1 F2**,
3 F3. The six earlier findings are closed and the 7/7 byte-identical ELFs,
the ISA scan, the injected compile errors and the cost were re-verified. The
one **F2** is `user/hello`'s **link** stage: `cargo clippy` emits no ELF, so a
link-only break leaves `cargo xtask check` green while `cargo xtask user`
fails. The fix is queued (Kimi).

**Not verified:** no Docker/QEMU lane was run by the author or the reviewer of
D1, D4, D1b, H2 or UAL-6 ⇒ the **runtime** behaviour of the raised caps, the
host gate, the allocator fit and the ring-3 event service is **unproven**. The
`std` rebuild itself, the demand-model probe script, the exact LLVM stack
frames and real hardware are likewise unverified.

## Operator evidence (the nine-lane matrix at `3f8da09`; the UAL-6 lane at `f60d9b4`; the UAL-6 timeout pair at `ce336ce`; the install lane at `3bdb765`; the kernel ISA scan at `8d9ba23`)

**The kernel's ISA scan is GREEN — the `tzcnt` finding is refuted (operator,
2026-12-04).** The UAL-6 fix's commit body (`8d9ba23`) records that *"the
kernel ISA scan fails under the repo's own scanner policy: 143 `tzcnt`
instructions"*. Measured against the repository's **own** scanner — the
two-argument Python one, `user/stdpal/scan_isa.py`, which is the source of
truth for the alias policy since D3b's fix (`f117668`) — the kernel is
**clean**:

```
$ objdump -d --no-show-raw-insn target/x86_64-unknown-none/release/kernel > kernel.dis
$ rustc --print cfg --target x86_64-unknown-none -C target-cpu=x86-64 > kernel.cfg
$ python3 user/stdpal/scan_isa.py kernel.dis kernel.cfg
ISA_SCAN_OK instructions=367550 unique_mnemonics=204 sse3_ssse3=0
sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=143
forbidden_target_features=0 cfg_target_features=1
exit=0
```

The **143** `tzcnt` are LLVM's v1-legal **`rep bsf`** lowering of
`trailing_zeros` (`F3 0F BC`), which the Merom executes as `BSF`; the scanner
**accepts** them under `REP_BSF_BSR_ALIASES` precisely because the **cfg gate**
proves BMI/LZCNT absent — the kernel's cfg prints exactly **one**
`target_feature` (`fxsr`), and `x86_64-unknown-none` leaves SSE/SSE2
**disabled** (the root `.cargo/config.toml` records this). The finding was
produced by the **other** scanner — the Rust one in
`xtask/src/stdhello_test.rs`, whose `FORBIDDEN_OTHER` bans `tzcnt` outright
with no alias allowance — so it is a **policy inconsistency between the two
scanners**, not an ISA violation. **The residual gap is real**: **no lane ever
scans the kernel ELF** (only `stdhello`'s), so the kernel's ISA compliance is
**not** machine-checked by any gate. Closing it (one scanner policy for both
artifacts + a kernel scan in `cargo xtask check`) is a **queued slice**, not a
done one.

**The install lane is GREEN on `4a1e653` — the streaming push is runtime-proven
(operator).** After the confirmed F1's fix landed, the operator re-ran the lane
in the same isolated clone (`…/T/opencode/lane-install-fix`, checked out at
`4a1e653`, the same warm `CARGO_TARGET_DIR`):

```
smoke| git: push: pack 2100723 bytes (426, full objects, no deltas), request body 2100843 bytes
smoke| git: push: POST body 2100843 bytes to 10.0.2.2:8091/git-receive-pack (head 154 bytes)
smoke| git: push: unpack ok; ok refs/heads/main
smoke| git: push: 426 object(s) in 2100723 bytes accepted by the mock
smoke| GIT_PUSH_OK
smoke-install: push pack ok — 426 object(s) reachable from 2da9a09…, pack 2100723 B
               (1 commit, 95 tree(s), 330 blob(s) at 333 path(s),
                parent 81df906… = .git/shallow)
smoke-install: host git accepted the pushed pack (index-pack --strict …,
               cat-file commit 2da9a09…, ls-tree -r … = 333 path(s))
smoke-install: PASS — kernel reached BLK_OK + AHCI_OK + FAT_OK + FS_WRITE_OK +
               FS_TREE_OK + INST_OK + GIT_CHECKOUT_OK + GIT_STORE_OK +
               GIT_PUSH_OK + NETINST_OK
smoke-install-disk: PASS — kernel reached BOOT_OK + … + SHELL_OK
EXIT=0
```

**Zero** `FATAL:`/`PANIC:` lines, **no leftover container**, **no leftover QEMU**.
The **streaming** design (Design B) is therefore **runtime-proven**: the
counting pass's `Content-Length` matched the bytes the sending pass emitted
(the mock accepted the request and the **host's real `git index-pack --strict`
re-hashed the pack**), and the **split head/body over one TCP connection** was
accepted by the mock. The lane's full chain, the standalone target boot and
the host-side pack verification all hold on the fixed tree.

**The install lane is RED on `3bdb765` — a confirmed F1 (operator).** The
install-lane review-fix slice landed and the operator ran the lane in an
isolated clone (`…/T/opencode/lane-install-fix`, `CARGO_TARGET_DIR` outside the
repository, `<clone>/target` symlinked to it):

```
smoke-install| dns: github.com -> 140.82.112.3
smoke-install| DNS_OK
smoke-install| tcp: connected to 140.82.112.3:80
smoke-install: FAIL — guest halted after INST_OK (6/10 markers matched): tcp: connected to 140.82.112.3:80
EXIT=1
```

The guest **did not halt**. `tcp: connected to {ip}:80`
(`kernel/src/netstack.rs:977`) is a **routine** line, printed immediately
before the boot chain's HTTP GET on the **success** path of the `TCP_OK`
proof. The slice's new collector (`xtask/src/main.rs`, `HALT_TOKENS = ["FATAL:",
"PANIC:", "syscall:", "tcp:"]`) matches **whole whitespace tokens**, so the bare
tokens `"tcp:"` and `"syscall:"` catch every routine emission that starts with
them: `tcp: connected to …`, `tcp: {status line}`, `tcp: (status line contains
non-printable bytes)`, `tcp: connection closed cleanly (…)` and — the ring-3
process's **normal** exit — `syscall: exit(0) -> back to idle`
(`kernel/src/userland/mod.rs:52`). All of them appear in a **green** lane's log
at `ce336ce` (`lane-logs-ual6-timeout/smoke-user-control.log:150` and `:224`),
so the slice breaks **every** lane that reaches the boot chain's TCP proof and
every lane whose ring-3 process exits normally.

Only **four** emissions halt the guest: `FATAL: …`, `PANIC: …`,
`syscall: exit({code}) — no process scheduler yet` (the em-dash suffix is the
discriminator — the routine exit says `-> back to idle`) and
`tcp: connect rejected: {e:?}` (the phrase is the discriminator — the routine
line says `connected to`). The reviewer is fixing the classifier surgically and
pinning the routine lines as **negative** cases. The **operator's** lane stays
exclusive: the re-run is the operator's, after the fix.

**UAL-6's F2-1 — CLOSED by the operator's QEMU lane (packet gate 12).** The
review's finding was that the timeout mutation's evidence came from a
**host-side model** of the syscall, which is not in the repository and cannot
distinguish the real implementation from the model. The fix the reviewer asked
for is the packet-faithful one: **one operator lane run of the mutated ELF**.
Done in an isolated clone of the **committed** tree (`ce336ce`,
`CARGO_TARGET_DIR` outside the repository, `<clone>/target` symlinked to it),
the mutation being a single line in `kernel/src/userland/gfx_event.rs` — the
deadline is computed as *now*, so the wait returns immediately instead of
parking:

| Run | Mutation | `cargo xtask smoke-user` | The decisive line |
|---|---|---|---|
| **mutated** | `let deadline = crate::clock::now_ms();` | **exit 1** | `smoke-user\| FATAL: unet: event wait timeout/elapsed` — the guest **halts** at the proof's `elapsed >= 100 ms` assertion, and `USER_EVENT_WAITING` is **never** printed |
| **control** | none (the same tree, the same warm target dir) | **exit 0** | `smoke\| USER_EVENT_WAITING` → `smoke-user: marker action sendkey a` → `smoke\| USER_EVENT_OK`, the full **39-entry** chain, **zero** `FATAL:`/`PANIC:` lines |

The pair is the mutation proof: the assertion is **non-vacuous** in the real
guest, and the **control** proves the tree itself is green at `ce336ce`.
**No leftover container.** Logs: `…/T/opencode/lane-logs-ual6-timeout/`
(`smoke-user-mutated.log`, `smoke-user-control.log`); the scratch clone is
`…/T/opencode/lane-ual6-timeout/`.

**UAL-6's runtime proof — GREEN (operator, at `f60d9b4`).** The slice's
QEMU lane had never been run; it is now. In an isolated clone of the
committed tree (`…/T/opencode/lane-ual6`, `CARGO_TARGET_DIR` outside the
repository, `<clone>/target` symlinked to it):

```
smoke| USER_NET_OK polls=0
smoke| USER_EVENT_WAITING
smoke-user: marker action sendkey a
smoke| USER_EVENT_OK
smoke-user: PASS — kernel reached … USER_EVENT_WAITING + USER_EVENT_OK + …
EXIT=0
```

`cargo xtask smoke-user` **exit 0**, the full chain including the two new
markers, **zero** `FATAL:`/`PANIC:` lines, **no leftover container**. The
**mid-marker** action really did drive the QEMU monitor's `sendkey a`
between `USER_EVENT_WAITING` and `USER_EVENT_OK`, so the ring-3 wait, the
16-byte record and the kernel's encoder are proven **in the guest**. Log:
`…/T/opencode/lane-logs-ual6/smoke-user.log`.

**The nine-lane matrix, all GREEN, 0 leftover containers.** The install lane — which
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
to the xtask cargo invocation, so the bare form dies with dozens of
`relocation R_X86_64_32S out of range` errors. The working form adds
`RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static --cfg curve25519_dalek_backend=\"serial\" -C code-model=large"`.
**H2 has landed** (`db76389`): that string is now the single
`RING3_RUSTFLAGS` constant at `xtask/src/build.rs:7-12`, and a host test
(`build.rs:1155-1201`) pins it to the root config's **three** target rustflags
plus `code-model=large`. `RUSTFLAGS` **replaces** the config's list, so the
`--cfg` must be restated or the effective rustflags differ from the
repository's.

**The measured push-pack size** (`origin/main` = `81df906`, 425 tree+blob
objects + 1 local commit): `miniz_oxide` level 1 → **2,100,572 bytes**;
level 6 → 1,649,480 bytes. The cap was 2,097,152. The largest blob is
**235,628 bytes (≈230 KiB)**. A standalone measurement project lives at
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/packmeasure/`.
The cap is now **8 MiB** (`PUSH_PACK_CAP`), mirrored as `PACK_CAP` and tied by
a compile-time `assert!`; the host mock's capture ceiling is **9 MiB** — the
mock must be the **more permissive** side, or it hides pushes the kernel is
allowed to send. **The 8 MiB cap is not yet reachable** (the install-lane
F2-2, above).

## Blocked

- **The `std` runtime** stays unusable in ring 3 beyond compilation: **D4
  landed** (`ab6869b`) and gives the patched `std` a mapping-backed
  `GlobalAlloc`, but a `std`-linked binary still needs stdio, a clock
  (**D5a + UAL-7**), `std::rt` and the TLS-destructor path (**D6 + UAL-8**)
  before it can *run* — there is still no ring-3 `std` lane. Real OS entropy
  needs D5b's `random_bytes`. `thread_local!` needs D4 **and** UAL-8's
  thread-exit path, and TLS destructors never run until UAL-8 exists.
- **Stage C vs stage D duplicate syscall requests** — UAL-7 (clocks) duplicates
  D5 and UAL-8 (threads/TLS) duplicates D6. D-15 assigns them the **same**
  numbers, and D-18/D-24 settle that they are **one** slice each, not two
  copies.
- **Infrastructure flakiness (dominant blocker):** Kimi agents repeatedly die
  on provider saturation ("Service temporarily overloaded", "router policy class
  \"default\" queue max_wait_ms limit reached"). **A failed Kimi attempt is
  retried, never silently replaced** by an unreviewed MiniMax/GLM/Laguna
  change. Use Laguna XS 2.1 when Kimi **and** GLM are unavailable. The
  D4-harness-fix agent died **after** committing `b30ae5b`; that commit is an
  **untrusted draft** until its cross-review returns.
- **External-network flakiness in lanes:** `smoke-install` once failed on
  `FATAL: net: response is not a complete HTTP/1.x header block`; `smoke-ssh`
  once failed on `git: pack refused: TrailerMismatch`.
- B3's foreign-handle `EPERM` path cannot be exercised from a single-process
  lane (recorded gap); the same gap applies to UAL-6's event-service `EPERM`
  path.
- Full upstream GPUI on GMA950: off the table by hardware.
- Real GitHub push, real AI provider, and `netinstall-real`: need credentials
  / a published `payload.tar`.
- Physical install over Debian: intentionally blocked until explicit user
  confirmation.
- Native (non-QEMU) idle measurement on the 2007 MacBook: one-way trip (no
  keyboard/serial/network); Debian host `192.168.1.67` unreachable.
- PORT-1 remainder (x86-64 entry/paging/exception/context/syscall layer),
  PORT-2..8, UAL-7..9: not started. Audit §4.3 recommends **deferring**
  PORT-1..8 as outside the stated objective (PORT-1's E5 is already shipped via
  PORT-0 — that row is struck).

## Next moves, in order

1. Collect the **install-lane fix's** remaining review (the two-pass
   determinism, the split POST over one connection, the heap arithmetic, the
   shared constant, the cap's boundary case) and apply each confirmed F1/F2
   surgically, pinned by a machine-checkable test. **The F1 is closed and the
   operator's lane is GREEN** (`4a1e653`).
2. Collect **G1 + U4c** (two commits) and **UAL-6's** review fixes; apply each
   confirmed F1/F2 surgically, pinned by a machine-checkable test.
3. Collect the **D1b** fix's review; apply the confirmed findings.
4. Launch the **H2 review-fix** slice on the next Kimi slot.
5. **Re-request** the MiniMax review of packet **35** (D5a + UAL-7) after its
   corrections are committed, then launch **D5a + UAL-7**.
6. Launch **D6 + UAL-8** (which must also remove `"singlethread": true`), then
   **D5b**, then **D7 / UAL-9**, then **B2d**.
7. Refresh `docs/roadmap.md`'s milestone rows and "What remains" table, this
   ledger, and `docs/agent-briefs/README.md`'s stage map in one docs commit.
8. Push the local commits to `origin/main` once the reviews land.

## Landed and verified

One line each. The **detail** is in the commit messages and in
`docs/roadmap.md`; the **open** follow-ups (if any) are above or in
`91-decisions-ledger.md`.

| Commit | What it is | Author / reviewer |
|---|---|---|
| `4a1e653` | fix(xtask): do not read the routine `tcp:` / `syscall:` lines as guest halts (the install slice's confirmed F1) | MiniMax-M3.1-Flash — **the operator's install lane is GREEN on it; the review's remaining attack list is still running** |
| `3bdb765` | fix(install): stream the push pack and fail fast on a guest halt | Kimi — **MiniMax reviewing; the F1 fix is `4a1e653` and the operator's lane is GREEN** |
| `752af2b` | fix(mmpolicy): measure the kernel stack budget along the real call chains (D1b's F2-1) | Kimi — **review still open** |
| `d62a35f` | build(xtask): let a library-only crate through the ring-3 gate (H2b) | Kimi — **review still open** |
| `ce336ce` | docs: close the GPUI packet's sixteen re-review findings and the desktop's framebuffer floor | operator |
| `5f533a0` | docs: refresh the roadmap's stale rows and record UAL-6's runtime proof | operator |
| `f60d9b4` | docs: open the install lane's review-fix packet and record the H2/D4 verdicts | operator |
| `5110078` | docs: record D1b's verdict, UAL-6's landing and D-25 | operator |
| `45f9c24` | docs: the UAL-6 packet and the ABI doc's live-number row | operator |
| `5397caa` | docs: close the UAL-10 packet's blocking contradictions (review + G1 author) | GLM-5.3-Flash — MiniMax, PASS-WITH-FIXES (3 F2 + 8 F3), fixes in `5a26bb8` |
| `3c5e840` | docs: record the install lane's PASS and the nine-lane green matrix | operator |
| `3f8da09` | build: keep the push mock's capture ceiling above the kernel's pack cap | Kimi — **review still open** |
| `edf38a9` | build: fail the lane fast on a guest `FATAL:` instead of waiting out the budget | Kimi — **review still open** |
| `8b516c2` | build: give the install lane a 300 s budget against the measured breakdown | Kimi — **review still open** |
| `b8c002d` | build: raise the push pack cap to 8 MiB (the measured pack is 2,100,572 B) | Kimi — **review still open** |
| `2d3eab8` | test(mmpolicy): pin the page-rounding clause (the two surviving mutants) | Kimi — **review still open** |
| `ab6869b` + `b30ae5b` | feat(std): a mapping-backed `GlobalAlloc` for the patched std (D4), and the harness's F2 fix | Kimi — MiniMax, PASS-WITH-FIXES; the one F2 closed by `b30ae5b` and **re-reviewed closed** → **D4 verified** |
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

- **D-27** — `gfx_surface_unmap` (**36**) releases the surface **whether or
  not it was mapped**: a created-but-never-mapped surface is retired and the
  call returns **0**. A **stale** handle still returns `EINVAL` and a foreign
  one `EPERM`; the mapped path is untouched; 36's errno set is unchanged. The
  amendment's brief is **`docs/agent-briefs/39-gfx-surface-release-before-map.md`**.
- **D-24** — UAL-6 lands **before** D5a; the post-D5a ABI is **contiguous**
  `0..=44` (**45 numbers**). The ABI doc's title range and its "live surface
  is the …" prose are **machine-checked** by `xtask/src/abi.rs`.
- **D-23** — the patched `std` has exactly **one** syscall seam, in a shared
  module `std/src/sys/reemplazo.rs`, declared once and reached by all three
  backends through `super::super::reemplazo`. D4's private seam is
  module-private (`E0603`).
- **D-22** — `clock_sleep` parks the **current** context inside the syscall
  (`idle_syscall` → re-read the clock → return the incoming frame). The
  scheduler is **not** touched: the tick hook ignores ring-0 frames and
  `schedule` forces the old pid back to `Running`. The wait is bounded at
  **60 s**; the `std` backend chunks a long sleep.
- **D-21** — the surface band's **cumulative** span is bounded at **16 MiB** by
  a **monotone high-water mark**; `release_surface` must **not** rewind it.
  `MAX_TABLE_FRAMES_PER_PROCESS` = **11**.
- **D-25** — the git push path must fit the **16 MiB** kernel heap: the heap
  does **not** grow to accommodate a feature; remove the second pack-sized
  copy, stop reserving the whole cap for a small pack, tie the cap to
  `HEAP_BYTES` by a compile-time assertion, and share the constant via
  `mmpolicy` (D-12).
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
