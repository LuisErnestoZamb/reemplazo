# Current state — the ledger

**Snapshot:** 2026-12-04, branch `main`, HEAD `45f9c24`.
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
| **UAL-6** | Kimi K3.1 Pro | **LANDED** — three commits: `2e32c44` (the event service + `gfx_event_read`, **40**), `dc2a7b8` (the bounded `gfx_wait_event`, **41**), `07cc21e` (the `userlib` mirror + the `EventRecord` decoder, the `xtask` mid-marker `sendkey` action, the ABI doc). The packet is published as `45f9c24`. **The cross-review is still open** — see below. |
| **H2b** | Kimi K3.1 Pro | The one-line-shape follow-up to the landed H2: `RING3_GATE_CRATES` becomes `&[(&str, Option<&str>)]` so the gate accepts a **library-only** ring-3 crate (`None` ⇒ compile, expect no ELF). **G1 cannot start until this lands** — the pinned-list host test auto-discovers `user/gpui` and the gate must not demand an ELF from a library. |
| **D1b's review fix** | Kimi K3.1 Pro | Close the D1b cross-review's **F2-1** (the stack-budget figure is a max over per-function sums, not a chain sum; the real worst path is **≈6,904 B ≈ 42.1 %** of the 16 KiB per-PID stack, so the packet's **STOP 6** should have fired), plus **F3-1** (the `PrepareError` pin does not pin *which* cause is reported *where* — probe P1 survives) and **F3-2** (the source projection is line-agnostic). |

**Kimi concurrency: two agents active** (H2b, D1b's review fix) — the cap.

**A history incident, recovered.** The UAL-6 author ran `git commit --amend`
while the operator's ledger commit landed in between, which folded that
commit into the slice's commit (`249ed95`). The operator moved `main` back
atomically (`git update-ref refs/heads/main 07cc21e 249ed95`, **no** working
tree or index surgery) and re-landed the ledger refresh as `1caed9a`; the
slice's three commits are unchanged, and the packet plus the ABI doc's
live-number row landed as `45f9c24`. **Lesson for every agent: never
`git commit --amend` on a shared branch** — add a new commit instead.

**The Kimi queue, in order** (each waits for a slot; each is independent of the
others' file scopes):

1. **G1** — the GPUI-shaped ring-3 API (packet `31-…`). Unblocked once H2b
   lands **and** the packet's fix-verification returns. **Host-only, no lane.**
2. **The install-lane review's fixes** — packet
   `38-install-lane-review-fixes.md`, written: **F2-1** (the lane collector
   must abort on `PANIC:`, `syscall: exit(` and `tcp: connect rejected`, not
   only on `FATAL:`), **F2-2** (the 8 MiB pack cap is **unreachable**: the
   pack is written *into* the request, so the path holds **two** pack-sized
   copies against a **fixed 16 MiB heap** at `kernel/src/heap.rs:44`; the
   symptom is `"request allocation refused"`, not `PackTooLarge`), **F2-3**
   (one shared cap constant, so the mock's guard is non-vacuous), and the four
   F3s. **The operator's decision is D-25**: do **not** grow the heap; remove
   the second copy; stop reserving the whole cap for a small pack; tie the cap
   to `HEAP_BYTES` by a compile-time assertion; share the constant (D-12).
3. **D5a + UAL-7** — the three clocks (packet `35-std-d5a-ual7-clocks.md`,
   rewritten). Gated on the rewrite's review.
4. **D6 + UAL-8** — threads, TLS base publication and the futex (**52**–**57**),
   including the removal of `"singlethread": true`.
5. **D5b** — the `std`-only remainder (**45**–**51**).
6. **D7 / UAL-9** — the generalised spawn / wait-any / pipes (**58**–**60**).
7. **B2d** — B2c's three F3 follow-ups (packet `34-ual5-b2c-f3-followups.md`):
   the `wm` panel handoff, the `fb`/`mmpolicy` glyph-scale drift, and the
   once-per-boot band-refusal diagnostic.
8. **Two one-line fixes** (can ride along with any of the above):
   **H2's F2-1** (`xtask/src/build.rs`: link `user/hello` through the shared
   helper — `cargo clippy` emits no ELF, so a link-only break is invisible to
   the gate) and **B4's F3-1** (`xtask/src/desktop.rs`: the framebuffer gate's
   height **596** must be the compositor's **600**).
9. **D4's F3 backlog** (8 items, none blocking): the `mmpolicy/src/bin/
   stdpal-caps.rs` probe breaks `mmpolicy`'s `x86_64-unknown-none`
   buildability (E0463) and couples the standalone `stdpal` proof to the root
   workspace's dep graph; the caps parser reads cargo's merged stderr as
   program output; the kernel's window precondition is not asserted by the
   fake; no committed mutant pins the `mapping_len == None` refusal; the
   commit message's test count; `STD-BUILD-LOG.md`; the README's triple.

## Open reviews — landed, verdict not yet recorded

A landed slice is **not** verified until a model other than its author has
reviewed it. These are open:

| Commit | Author | Reviewer | What the review must attack |
|---|---|---|---|
| `cd295cb` (**D1b**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 1 F2 / 3 F3** | The verdict **landed**; the **fix is in flight** (Kimi, above). The review **cleared** the bound, the monotone high-water mark, the one-source-of-truth reconciliation, the inventory re-derivation (11), all 7 named mutations dying and the crate shape. **F2-1**: the stack-budget figure is a max over per-function sums, not a chain sum — the real worst path is **≈6,904 B ≈ 42.1 %** of the 16 KiB per-PID stack (`sys_mmap` 2,536 + `initialize` 2,744 + `elf::parse` 792 + entry 832), so **STOP 6 should have fired**; the delivered claim (4,336 B / 26.46 %) is false for the code D1b touched. **F3-1**: the `PrepareError` pin does not pin *which* cause is reported *where* (probe P1 survives). **F3-2**: the source projection joins lines with `" "`, so a needle can match across two lines. **F3-3** (the ISA scanner's objdump-dependence) is pre-existing and out of scope. |
| `db76389` (**H2**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 1 F2 / 3 F3** | The verdict **landed**; the **fix is queued** (Kimi). The review **cleared** the six earlier findings (the staging failure now propagates, the byte protocol holds, the exclusions const is test-only, the per-crate fmt and the `RUSTFLAGS` merge test are in place), and re-verified the 7/7 byte-identical ELFs **in one absolute path**, the ISA scan on all seven, the 7/7 injected compile errors, and the cost (+1.51 s steady state). **F2-1**: `user/hello`'s **link** stage is still outside the gate — `cargo clippy` emits **no ELF**, so a link-only break in `user/hello/build.rs` leaves `cargo xtask check` green while `cargo xtask user` fails. Fix: link it through the shared helper with the root target dir. **F3-1**: `user/git`'s format exclusion is permanent and masks future drift. **F3-2**: the `--cfg` merge guard counts `--cfg` in raw text — a comment mentioning it turns the gate red with a misleading message. **F3-3**: the quoted fail-closed staging evidence (`cannot read … Permission denied`) does not reproduce (cargo re-uplifts the artifact); the *property* is real and was verified separately. |
| `b30ae5b` (**D4's harness F2 fix**) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 0 F1 / 0 F2 / 8 F3** | The verdict **landed** ⇒ **D4 is verified** (see *Landed and verified*). The review **closed** the F2 (the harness now reads the **compiled** cap; the cap=12 mutation dies with a loud mismatch) and five of the six F3s; the harness is **17/17** with **8** mutants killed. The open **F3-3** (the fake does not assert the kernel's `min(brk_end+4MiB, stack_base, user_end)` window precondition) and seven new F3s remain: the new `mmpolicy/src/bin/stdpal-caps.rs` **breaks `mmpolicy`'s `x86_64-unknown-none` buildability** (E0463) and makes the standalone `stdpal` proof depend on the **root workspace's** dep graph; the caps parser reads cargo's merged stderr as program output (a false red under concurrency); no committed mutant pins the `mapping_len == None` refusal; the commit message's "73 bin" xtask tests is really **72**; `STD-BUILD-LOG.md` still shows D4-era counts; the README still hardcodes the triple. All F3-level — queued as a backlog item, not a blocker. |
| `2e32c44` + `dc2a7b8` + `07cc21e` (**UAL-6a/b/c**) | Kimi K3.1 Pro | *unassigned* | The ring-3 event service and the bounded wait. Attack: the **16-byte** wire format and its three-way agreement (kernel ↔ `userlib` ↔ `docs/syscall-abi.md`); is `gfx_event_read` genuinely **non-blocking** and does `gfx_wait_event` honour the relative `timeout_ms` (0 = don't wait, > 60 000 = `EINVAL`)?; does the overflow **refuse** rather than overwrite, and is the once-per-boot report correct?; is ownership exclusive via the console's `claim_or_check` token (a second consumer ⇒ `EPERM`)?; does the bounded poll use `power::idle_syscall()` safely (ring 0, IF=0, no live scheduler borrow)?; does the **marker chain** stay 36 → **38** markers, with the mid-marker `sendkey` action derived from the marker list and **loud** on failure?; the two new `*_raw` wrappers — do they ever dereference the caller's pointer in `userlib`?; the ABI doc's §8 "Live code" row (42 numbers, `0..=41`). |
| the **install-lane fix slice** (**5** commits: `b8c002d`, `8b516c2`, `2d3eab8`, `edf38a9`, `3f8da09`) | Kimi K3.1 Pro | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 3 F2 + 4 F3** | The verdict **landed**; the **fixes have not been applied**. F2-1: the collector matches only `FATAL:`, but `PANIC:`, `syscall: exit(` and `tcp: connect rejected` also halt — each burned the whole deadline, and the doc claim "every halt line starts with `FATAL:`" is false. F2-2: the pack-cap justification uses the **wrong denominator** (the pack is written *into* the request ⇒ two copies, and the binding limit is the **fixed 16 MiB heap**, not 24 MiB) ⇒ the 8 MiB cap is currently **unreachable** and the symptom is `"request allocation refused"`, not `PackTooLarge`. F2-3: the mock-cap guard is **vacuous** — `xtask/src/mocks.rs` hardcodes the kernel's 8 MiB; raising **both** caps to 16 MiB left the suite green. Fix: one shared constant both sides import. |
| the **GPUI packet** (`31-…`, amended at `5397caa`, fixes at `5a26bb8`) | GLM-5.3-Flash | MiniMax-M3.1-Flash — **PASS-WITH-FIXES, 3 F2 + 8 F3** | The verdict **landed**; the fixes are **applied in `5a26bb8`** and a **verification** of the fixes is in flight. The F2s: the host-gate chapter was written against a **pre-H2** tree (it claimed six repeated `RUSTFLAGS` blocks and that `cargo xtask check` does not compile the ring-3 crates); G1's H1 gate could not go green as specified (the landed list demands an ELF and `user/gpui` is a **library**); G1's binding gate **contradicted itself** on `xtask/src/build.rs`. |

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

## Operator evidence (the nine-lane matrix at `3f8da09`; the UAL-6 lane at `f60d9b4`)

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

1. Collect the **UAL-6** third commit and the **H2b** slice; apply each
   confirmed F1/F2 surgically, pinned by a machine-checkable test.
2. Collect the **D1b**, **H2**, **D4-harness-fix**, **UAL-6a/b**, **GPUI-packet**
   and **D5a-packet** reviews; apply the confirmed findings.
3. Launch **G1** — the headline GUI deliverable, host-only, no lane — once
   H2b lands and the GPUI packet's fix-verification returns.
4. Apply B4's **F3-1** (the framebuffer gate's 596 vs the compositor's 600).
5. Apply the **install-lane review's** three F2s and four F3s (F2-1 after
   UAL-6's third commit).
6. Launch **B2d**, then **D5a + UAL-7**, then **D6 + UAL-8** (which must also
   remove `"singlethread": true`), then **D5b**, then D7/UAL-9.
7. Refresh `docs/roadmap.md`'s milestone rows and "What remains" table, this
   ledger, and `docs/agent-briefs/README.md`'s stage map in one docs commit.
8. Push the local commits to `origin/main` once the reviews land.

## Landed and verified

One line each. The **detail** is in the commit messages and in
`docs/roadmap.md`; the **open** follow-ups (if any) are above or in
`91-decisions-ledger.md`.

| Commit | What it is | Author / reviewer |
|---|---|---|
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
