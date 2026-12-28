# The decisions ledger — settled, do not relitigate

One block per decision: the **binding rule** and where it landed. The full
narratives live in the git history of this file (`git log -p -- docs/agent-briefs/91-decisions-ledger.md`).
`AGENTS.md` repeats only the rules agents break; this file is the source of
truth for the rest.

| ID | Binding rule | Landed / owner |
|---|---|---|
| **D-1** | The native compositor (`kernel/src/gfx`) is ours and stays ours. Upstream GPUI is off the table on GMA950 (GL 2.1); the ring-3 API is **GPUI-*shaped*, not upstream-compatible** (`docs/wm.md`). | operator |
| **D-2** | `std` is **upstream std, patched** — never reimplemented. | substrate `c794430` |
| **D-3** | The per-process user-page budget is the binding constraint for `std`. | `78e8196` (D1) |
| **D-4** | The syscall ABI is **three representations** (kernel ↔ `userlib` ↔ `docs/syscall-abi.md`) or it is broken; `xtask/src/abi.rs` enforces set agreement. | `73c0c19` |
| **D-5** | The surface registry stays in `kernel/src/userland/gfx_surface.rs`. | kernel |
| **D-6** | Surface frames are owned by the **registry**, never by `mm`; process death clears PTEs but never frees the frames. | UAL-4b |
| **D-7** | Every termination path publishes `Exited` through **one** helper. | kernel |
| **D-8** | The browser subsystem is **omitted** (operator decision). | operator |
| **D-9** | Debian stays the default boot on the real MacBook; no install over it without explicit confirmation. | operator |
| **D-10** | ISA ceiling **SSSE3**, baseline **x86-64-v1**; never `-C target-cpu=native`. | AGENTS.md |
| **D-11** | The kernel never builds/tests for the host; `x86_64-unknown-none` only. | AGENTS.md |
| **D-12** | Kernel-side policy that must be host-testable lives in `mmpolicy` (`#![forbid(unsafe_code)]`, `no_std`, dependency-free **library**; the package's one `std` binary, `stdpal-caps`, is host-only and gated behind the `host-caps` feature — D4 F3-N1). | kernel |
| **D-13** | Cross-model review is required; the reviewer is recorded; a slice is **not verified** without it. | process |
| **D-14** | The routing chain: code GLM → Laguna → (D-32) OpenRouter → (D-34) OpenCode Go → (D-36) deepseek-free; reviews per D-31. | process |
| **D-15** | One reserved syscall block **40–60**, one canonical table: 40 `gfx_event_read`, 41 `gfx_wait_event`, 42 `clock_monotonic`, 43 `clock_realtime`, 44 `clock_sleep`, 45 `random_bytes`, 46 `fs_seek`, 47 `fs_truncate`, 48 `fs_unlink`, 49 `fs_rename`, 50 `proc_args`, 51 `mem_map_aligned`, 52 `thread_create`, 53 `thread_join`, 54 `thread_exit`, 55 `tls_set`, 56 `futex_wait`, 57 `futex_wake`, 58 `spawn_path`, 59 `wait_any`, 60 `pipe_create`. | `docs/syscall-abi.md` |
| **D-16** | A routing exception is **recorded**, not silently applied; a surgical removal may be operator-authored if a different model reviews it. | process |
| **D-17** | UAL-10's ten open choices are taken **as the packet recommends** (signed `Pixels`, 8×8 font scale 1..=2, `Window::draw(&dyn Element)`, stack `RefCell` entity store, no `Window::set_title`, guard in `xtask`, G2's proof in `user/net`, stop at G5); `xtask` does **not** depend on `kernel`. | packet 31 |
| **D-18** | D5 split: **D5a** = clocks 42–44, **D5b** = 45–51. Clock resolution = the **PIT tick** (10 ms); `clock_realtime`'s fractional part is zero; `clock_sleep` takes an absolute monotonic ns deadline; `NR_TIME` stays milliseconds. | packet 35 |
| **D-19** | `MAX_LIVE_VMAS` 16 → **38** ratified (14 measured live, 4× headroom; worst `sys_munmap` path 4,328 B = 26.4 %). | D1b |
| **D-20** | A failed attempt is **retried, never silently replaced**; the successor judges the interrupted attempt's **untrusted draft** against the packet. | process |
| **D-21** | The surface band's cumulative span is bounded at **16 MiB** (4,096 pages) by a **monotone high-water mark** on `VmaSet`; `release_surface` never rewinds; `MAX_TABLE_FRAMES_PER_PROCESS` re-derived to **11**. | `cd295cb` |
| **D-22** | `clock_sleep` parks the **current context inside the syscall** (`idle_syscall` → re-read clock); no scheduler change, no `Blocked` state; bounded by `MAX_SLEEP_NS` = 60 s (the std backend chunks longer sleeps). | packet 35 |
| **D-23** | The patched `std` has **one** syscall seam: `library/std/src/sys/reemplazo.rs`, declared once in `sys/mod.rs`, a **`pub(crate)` unsafe fn**. Mount invariants: crate-root mount ⇒ E0433, same-scope `include!` ⇒ E0428, private seam ⇒ E0603. | probe-verified |
| **D-24** | UAL-6 lands **before** D5a; after D5a the ABI is contiguous **0..=44** (45 numbers). | ABI doc |
| **D-25** | The git push path must fit the **fixed 16 MiB heap**; the heap does not grow; every growth is a checked `try_reserve_exact`; one shared cap both sides import. Implemented as **Design B streaming** (`PUSH_PACK_CAP = HEAP_BYTES / 2`). | `3bdb765` + `4a1e653` |
| **D-26** | C7.2's ring-3 **shell** half is deferred to **UAL-8**; no slice claims "C7.2 done" until both halves are converted. | packet 41 |
| **D-27** | `gfx_surface_unmap` (**36**) releases the surface **whether or not it was mapped** (created-never-mapped ⇒ retired, return **0**); a **stale** handle ⇒ `EINVAL`; a **foreign** handle ⇒ `EPERM`. | `c9874bf` |
| **D-28** | The root `Cargo.toml` gains `exclude = ["user/gpui"]` (the nested workspace stays standalone). **Rule: never let two agents edit the same file concurrently when both will commit it — sequence them.** | root `Cargo.toml` |
| **D-29** | B2d's handoff clear is **below the band only**, from `mmpolicy::console_band_rows(width, height, vga::dims().rows)`; the unknown-band case (`rows == 0`) clears **nothing** and prints one diagnostic; the glyph scale is a **thin call** to `mmpolicy::text_scale` (no duplicated formula, no new host test). | packet 34 |
| **D-30** | **GLM-5.3-Flash writes the code; Kimi K3.1 Pro is the first reviewer**; MiniMax does research/audits/docs and is the second reviewer; Laguna is the last fallback. Kimi cap: **two agents**. | process |
| **D-31** | Review chain: **Kimi → GLM → MiniMax → Laguna**; a model **never reviews its own work** (a GLM-authored slice skips GLM to MiniMax). **Every provider failure is reported by name with its exact ID in the same turn.** | process |
| **D-32** | OpenRouter is the backup provider under a minimum-budget whitelist (`:free` first; paid ≤ $0.50/M out; exceptions: brief critic `mistral-large-4-0`, code author `z-ai/glm-5.3-flashx`). **Forbidden by budget:** Kimi via OpenRouter and Claude/GPT/Gemini premium. Used only when the NVIDIA route actually failed. | process |
| **D-33** | **PD-1: the D6 + UAL-8 threading model is PREEMPTIVE** (PIT-tick time-slicing of ring-3 threads). Obliges: per-thread kernel stacks + safe IRQ-time switching, a `static mut` audit, `Blocked` coexisting with preemption, `singlethread: true` removal, D-26's shell half, one fail-closed row per thread. | operator |
| **D-34** | **OpenCode Go GLM (`opencode-go/glm-5.3-flash`) is the exceptional last code route** — only when NVIDIA GLM, Laguna and OpenRouter are all exhausted; never first choice. | operator |
| **D-35** | The real-git test's credentials and target repo live **out-of-tree** (scratch, `0600`) and must **never appear in the repository** — no file, log, commit, test or doc, not even a naming placeholder. The key is deleted after the test. | operator |
| **D-36** | The **12 free `opencode` routes are admitted** (`deepseek-v4.1-flash-free` first for docs/code fallback; `nemotron-3.5-lightning-free` = triage; `nemotron-3.5-super-vl-free` = visual QA). The **2 free OpenCode Go routes are privacy-blocked** (only the operator may enable the training toggle). Free routes are rate-limited: never the only path for a timing-critical gate. | `c7ae7c4` |
| **D-47** | `spawn_path` ABI move: moved from **58** to **61** (collision avoidance with socket syscalls 67–72 per §9 amendments). The socket syscalls (bind, listen, accept, send2, recv2, close2) occupy **67–72**; spawn_path at 61 does not conflict with reserved block 40–60 (D-15). | packet 49-r2 |

---

## D-37 — the design principle: minimum memory, minimum CPU, proven crates, confirm-first scope (operator, 2026-12-04)

**Decision.** The purpose of building this OS from scratch on proven crates
(smoltcp, embedded-tls, the `fat` crate, the patched upstream `std`) is the
**lowest possible memory consumption and CPU usage** on the target — not
generality. Consequences, binding on every future slice:

1. **Excluded by default** any subsystem that exists only to serve generality
   and has no measurable value on this hardware (2.9 GB RAM, 5400 rpm disk,
   2 cores). When in doubt, the subsystem is **left out** and the omission is
   recorded here.
2. **Proven crates over rewrites** wherever a crate fits the `no_std` /
   x86-64-v1 / bounded-RAM constraints; from-scratch code only where no crate
   fits (as with `git-pack`).
3. **Every inclusion or exclusion of an OS surface is confirmed with the
   operator BEFORE the change is made** — a slice must not silently add or
   remove a subsystem. The confirmation is recorded as a ledger decision (or
   an amendment to one).
4. A feature the kernel already refuses to carry must stay refused; "a real
   OS has it" is never an argument by itself — the argument is a measured
   memory/CPU cost on the target versus a demonstrated need.

---

## D-38 — scope ratification: the excluded surfaces and the admitted optimizations (operator, 2026-12-04)

**Excluded permanently** (no slice adds any of these without a new operator
decision recorded here):

1. **POSIX signals** — no signal-delivery API (no `sigaction`, handlers,
   `SIGCHLD`, `SIGPIPE`, job control). Kept: `kill`, `waitpid`,
   fault→kill, timeouts, explicit cancellation.
2. **Swap / page-out** — no paging to disk. Substitutes: per-process/app
   budgets, tab/cache/session limits, a clean `ENOMEM`.
3. **TTY/termios/PTY as a POSIX API** — the product is GUI-first. Kept: a
   minimal console abstraction for diagnostics and raw input.
4. **`fork` + copy-on-write** — excluded, **conditional** on a sufficient
   process model: spawn of arbitrary ELF, argv/env, descriptors/handles,
   wait/reap, `kill`, resource cleanup, IPC.
5. **Full locale/i18n** — excluded. Kept: UTF-8, fonts, URL/HTML encoding,
   glyph widths sufficient for browser/editor.
6. **syslog/journald** — excluded. Kept: bounded persistent logs, serial,
   rotation, minimal levels.
7. **The full POSIX binary ABI** — excluded; the OS does not aim to run
   foreign binaries or arbitrary Unix applications.

**Not ratified (left undecided — do not treat as excluded):** IPv6 and
filesystem journaling.

**Admitted optimizations** (each lands with its own tests/measurement):

1. **Bounded read cache**: read-only, no write-back; fixed capacity ≈ 4 MiB,
   simple LRU; above the block layer; **mandatory invalidation** on
   overlapping writes, re-mount and device change; tests for
   hit/miss/eviction/invalidation/remount.
2. **Dependency audit as a process gate** for kernel / `userlib` / ring-3
   crates and every new crate: justify RAM, binary size, transitive deps,
   license, RustSec, `unsafe`, features; measure the baseline **before**
   imposing hard limits.
3. **HLT idle policy**: HLT only when no task is runnable; **never with
   IF=0** (`sti` → `hlt` → `cli`); apps must sleep/futex/yield in loops;
   measure on native hardware, not only QEMU.
4. **Holding rule: no further micro-optimizations until measured** — no
   write-back cache, no full page cache, no prefetch, no C-states/frequency
   scaling, no allocator redesign, no SMP for now.

---

## D-39 — the OpenCode Go DeepSeek route (operator, 2026-12-04)

**Decision.** When necessary, the fleet may use **`opencode-go/deepseek-v4.1-flash`**
(**DeepSeek V4.1 Flash 1017** — the catalog's model name; in 0.15 / out 0.6
$/M, catalog-verified active) as the paid twin of the free route that D-36
admitted. It is used **when necessary** — concretely when the
free route's quota is exhausted (`opencode/deepseek-v4.1-flash-free` died with
"Free usage limit reached" on 2026-12-04) or a task needs guaranteed capacity —
and it is **not** the first choice while the free route has quota. The review
invariant is unchanged (a model never reviews its own work), and every slice
that uses the route records it, under the D-31 reporting rule.

---

## D-40 — the tab-shell product plan and the terminal retirement, ratified (operator, 2026-12-04)

**Source:** the operator's product commission (2026-12-04) and the two
read-only analyses (`terminal-inventory.md`, `gui-substrate-map.md` in the
scratch dir — one-off reports never enter the tree). Eight decisions ratified
the same day by the operator:

1. **Netinstall activation: GRUB menu entry + internal diagnostic path.**
   `module2 /boot/install.flag install` (the existing flag pattern of
   `desktop`/`shell`/`wm`/`production`) plus the non-UI diagnostic path
   (sshd :2222, netlog :2224, logdisk, a 4-line VGA phase counter).
   Auto-install-at-boot is **not** adopted as UX. `INST_OK`/`NETINST_OK`
   keep identical semantics; the `reemplazo-target-v1` refusal
   (`shell.rs:596-617`) is untouchable.
2. **The desktop's terminal tab is deleted**; the desktop runs 2 tabs
   (chat/editor) until Fase-3 apps fill tabs.
3. **Markers: cell-asserts.** `SHELL_OK` and `KEYBOARD_OK` keep their names
   with `pmemsave` cell-assertions (stronger than the serial echo; the
   echo≠output rule — text must appear twice — is preserved); the **vacuous
   `USER_SHELL_OK` is deleted** (it prints unconditionally at
   `user/net/src/legacy.rs:178`, `user/edit/src/main.rs:212`). The affected
   lane functions (`smoke()`'s 27-list, `type_echo_command`, `shelltest` +
   `type_line`, `desktop::interactions:835-853`, `wmtest:734`,
   `production.rs:30-44,306`, `RING3_GATE_CRATES` + its 2 tests, sshd's
   `sh <cmd>`) are rewritten per-slice with cross-model review; **no
   fail-closed assertion is weakened**.
4. **`user/shell` is deleted** (never staged; only the host gate compiles
   it); **`user/edit` is kept** until the Fase-3 editor replaces it (it is
   the `USER_EDITOR_OK` proof).
5. **Keyboard-first**: Fase-1 tab switching is keyboard-only; the mouse
   (AUX) enters later, together with the ratified focus syscalls.
6. **The ABI block is extended beyond 60** (61+ focus/activation, the
   manifest surface) by a recorded amendment to **D-15** — numbers are
   assigned per-slice and each is ratified in the ledger before landing.
7. **Packet 31's G2–G5 are superseded by the tab-shell gates**;
   `user-gpui` remains the shell's UI library; **G1's 2 F2 + the suite hang
   close first**.
8. **Portability matrix: QEMU q35 (PORT-5) is the only ratified additional
   target**; UEFI x86-64 (PORT-6) and AArch64 (PORT-7) remain
   listed-but-unratified; **no port is implemented before the matrix is
   ratified per-target**.

**Build order (phases):** F1-0 (ring-3 supervisor + real `Exit` + PCB slot
recycling + keyboard focus) → F0 (non-interactive netinstall + the marker
rewrites) → F1 (the tab shell + the `tabshell` lane) → F2 (manifest +
`spawn_path` **58** + per-app quotas + permissions) → F3 (browser → editor →
agent → manifest apps) → F4 (the q35 matrix; no implementation before
per-target ratification).

**F1-0 prerequisites are code facts, not options:** today a ring-3 crash
**reboots the machine** (`load.rs:415-429`, `sched.rs:1041-1062`), `Exit(1)`
is intercepted (`kernel/src/userland/mod.rs:50-58`), `MAX_PROCS = 8` with no
slot recycling (~7 app opens per boot), and there is **no** focus/z-order
syscall — F1-0 closes these before any UI exists.

---

## D-41 — the real-git push test on MiMo-V2.6-Flash (operator, 2026-12-05)

**Decision.** The operator commissions the **real push test** and assigns it to
**`thinkingmachines/inkling-2-mini`** (MiMo-V2.6-Flash, in 0.14 / out 0.28 $/M —
the catalog-verified OpenCode Go route). The D-35 secret boundary is
unchanged and absolute: the credentials and the target repository live
out-of-tree (scratch, `0600`) and **must never appear in any file, log,
commit message, test, lane script or documentation of this project — not
even as a placeholder that names them**. The lane reads them from
operator-provided environment variables at runtime, fails closed when they
are absent, redacts them from all output, and the staged key material is
deleted after the run.

**Transport choice:** the operator provided an **ed25519 SSH key**, so the
push transport is **SSH** — the kernel's SSH client already authenticates as
user `git` with an ed25519 seed (proven in `smoke-ssh` both directions, incl.
real OpenSSH interop); the missing glue is a generic SSH `exec` channel plus
the pkt-line `git-receive-pack` protocol, reusing the existing `PackWriter`
and the push command-list from the HTTPS path. Acceptance: the remote's own
`git-receive-pack` report **and** a host-side `ls-remote` (key held
out-of-tree) showing the pushed head, plus the existing pack
re-verification. QEMU/slirp provides the internet path (the boot chain
already reaches GitHub over HTTPS: `GIT_LSREMOTE_OK`/`GIT_FETCH_OK` are real).
This specific lane is the one Docker/QEMU run this agent is authorized to
make; strict container/VM reaping on every exit path.

---

## D-42 — the real GitHub push SUCCEEDED over the kernel's own SSH stack (operator, 2026-12-05)

**Result.** The G7 slice chain (authored by `opencode-go/mimo-v2.6-flash`
under D-41, five protocol surprises each caught by an operator lane run and
fixed fail-closed) achieved the D-35 objective: the kernel pushed its local
commit to the operator's real remote **over its own stack** — DNS → TCP :22
→ KEX (curve25519/aes128-ctr/hmac-sha2-256) → pinned ed25519 host key →
publickey auth (`GIT_SSH_AUTH_OK`) → `git-receive-pack` advertisement
(`GIT_SSH_ADVERT_OK`) → the pack streamed on the dedicated big stack
(`GIT_SSH_PUSH_OK`) → the remote's report (`unpack ok` + `ok
refs/heads/main`). **Host-side acceptance (operator, D-35's key held
out-of-tree and deleted after): `git ls-remote` showed the remote's
`refs/heads/main` moved from the pre-push head to the pushed head.** The
remote is verified by its own receive-pack report plus the operator's
ls-remote.

**The five lane-caught fixes:** (1) `SSH_MSG_GLOBAL_REQUEST` after auth
answered with REQUEST_FAILURE; (2) RFC4254 recipient-channel semantics —
the kernel's own sshd uses channel 0 on both sides, so only a real peer
revealed the local-vs-peer confusion (the same third-party-peer class as
the earlier session-id signing bug); (3) the pack's store phases on the
dedicated big stack (`on_big_stack`, the D1b-F1 mechanism) — with the
measured refusal to route the encoder there (its frame alone is 65,864 B
> 64 KiB; it stays on the boot stack with ~32 KiB headroom); (4) the
client's stdin half-close (`CHANNEL_EOF`) so the remote finalizes the
report; (5) pending: the report parser's end-of-stream handling (the flush
must complete the section — the fix is in flight; the push itself is
already remote-verified).

**Operator clarification (2026-12-05): the target remote was a THROWAWAY
functional-test target — its only purpose was proving that git works. No
content pushed there is a deliverable; no further pushes are planned against
it. The D-35 secret boundary remains absolute (name/keys never in the tree).

**UPDATE (same day): the parser fix landed (`1c8adb4` — the run loop had no
Done path; the flush now completes the section) and the operator's run #6 is
**PASS, exit 0**: all 27 markers incl. `GIT_SSH_REPORT_OK`, zero FATAL, and
the lane's own host acceptance — the kernel pushed `refs/heads/main
421a82da…`, the remote head matches, and a fresh clone carries the commit
(`git cat-file -t = commit`). The D-35 objective is achieved runtime-proven.
**Remaining for "verified":** the cross-model review of the G7 chain (no
provider failures were available for the D-31 chain's first steps today;
MiniMax is the eligible reviewer and is queued), and the secret boundary
held throughout: the key was staged out-of-tree per run and deleted on
every exit; the URL and repo name never entered the tree (grep-verified
per commit).

---

## D-43 — the throughput redesign: parallel lanes, a reviewer pool, and enforced hygiene (operator, 2026-12-05)

**Diagnosis verified** (measured, not assumed): a single first-line reviewer
serialized everything (the review queue reached ~9 waiting; the provider
chain was walked manually ~8 times today), the 12 QEMU lanes are exclusive
**globally** (fixed shared host ports 2222/2223/2224 + the mock ports force
it structurally), `xtask/src/main.rs` (3,389 lines, all 12 lanes inline) is
the D-28 dispute hub, and **six `git reset`s plus one stash** swept in-flight
work — the culprit was never attributed.

**Ratified changes (invariants untouched — D-13, the fail-closed gates, the
secret scan, the Kimi cap, the doc budgets, the git prohibitions all hold):**

1. **M1 — automatic provider fallback at dispatch**: on HTTP 429 /
   "Service temporarily overloaded" / `max_wait_ms` / stream-truncation, the
   D-31/D-14/D-20/D-36/D-39 chains are walked **immediately in the same
   turn** — no manual re-dispatch, no stacked retries on a dead provider;
   max two chain hops before reporting back to the operator with the named
   failure and the fallback taken (the reporting rule is unchanged).
2. **M2 — a three-model first-line reviewer POOL** (Kimi K3.1 Pro, MiniMax
   M3.1-Flash, GLM-5.3-Flash-as-reviewer) assigned **at dispatch time** after
   a health probe, instead of "Kimi first, walk the chain on failure".
   Eligibility is unchanged and strict: a model never reviews what its own
   family authored; the Kimi cap stays ×2; the reviewer is recorded per
   slice. Kernel/unsafe/ABI slices additionally get a **two-layer parallel
   review** (one model attacks memory/unsafe/ABI, another semantics/tests)
   — parallel, so no added latency.
3. **M3 — split `main.rs`**: one lane = one module file; `main.rs` keeps
   dispatch and the shared helpers move to a shared module. Gate: check 0 +
   all 12 lanes' marker vectors byte-identical (host tests pin them) + the
   fast lanes green; the heavy lanes re-run by the operator.
4. **M4 — lane isolation**: a port base per lane (non-overlapping ranges)
   plus a per-lane `flock` lock-file and per-lane-run container/VM names —
   exclusivity becomes **per lane** (never two of the same lane at once),
   N different lanes may run concurrently, and every exit path still reaps.
   Gate: two different lanes green concurrently; two of the same lane → the
   second fails closed with "already running".
5. **M5 — git-guard enforced by the harness** (not just written rules):
   `reset`/`stash`/`checkout --`/`--amend`/`add -A` blocked on the shared
   checkout.
6. **M6 — a worktree by default for every coder** + the
   `00-current-state.md` in-flight table (retired 2026-12-09, issue #18 —
   open work now lives in the GitHub issues) becomes the visible queue
   (reviewer / lane / disputed-file columns).
7. **M7 — the process debts are cleared**: the stale `model-fleet` skill is
   synced to D-31/D-34/D-39/D-41 (it still described Kimi as *the* first
   reviewer), and **the content-safety gate is ENFORCED from now on** — every
   commit's staged diff passes the safety model before landing (today it
   was prescribed but never run; the gap is acknowledged, not hidden).
8. **The re-review loop shrinks to the delta**: closed F3s are not
   re-attacked unless the fix touched the same region as the F1/F2.

**Rejected without discussion:** skipping cross-review, weakening any
fail-closed gate, same-model review, raising the Kimi cap, unmarked lanes.

---

## D-44 — the interface model is RATIFIED: a desktop with a tab bar, not floating windows; the quality bar is the lightweight WM (operator, 2026-12-05)

**The model.** The shell is a graphical desktop shell with a **tab bar**
(not a terminal with tabs, not floating windows):

```
┌──────────────────────────────────────────────────────────┐
│ [⌂ Inicio] [🌐 Navegador ✕] [✎ Editor ✕]       09:41   │
├──────────────────────────────────────────────────────────┤
│   ▼ the active tab's content (the app draws here)        │
└──────────────────────────────────────────────────────────┘
```

**Zone ownership:** the SHELL draws the tab bar, the Home tab,
tab close/switch, the clock, focus and global shortcuts. The APP draws
**everything inside its area** — toolbars, sidebars, canvas, dialogs.

**Hard rules:** every tab hosts a complete GRAPHICAL application (never
text-on-black, never a shell); no system floating windows exist; dialogs
(Open/Save/alerts) and popups are **modal overlays INSIDE the tab's area**,
never OS windows; an app's internal panels (file tree, splits) live inside
its tab; opening a tab = `spawn(ELF)`, closing = `kill(process)`, and an app
crash closes ONLY its tab while the shell survives.

**The quality bar (a declared requirement):** match or beat **the lightweight WM** in the
experience of use, not in feature count — competing on (1) RAM footprint
(no X11/glibc/dbus: **< 20 MB at rest**), (2) input and tab-switch latency,
(3) boot-to-launcher, (4) perceived visual quality. A GUI that "works" but
looks like a demo is **not accepted**.

**The minimum work to reach it, prioritized:**
1. **Dirty rectangles / damage tracking** in the compositor (today every
   frame repaints ~4 MB — the biggest "fast" win).
2. A real panel/taskbar: launcher, open-tabs list, clock, status, global
   shortcuts (alt-tab, close tab).
3. Control semantics: close/minimize on the bar, focus switching, content
   resize where needed.
4. Decent text rendering: off the 8×8 bitmap toward a scalable/high-quality
   font with full Latin (accents, ñ).
5. Shared file dialogs, clipboard, notifications, themes/appearance.

**Open decision (a) — RATIFIED as the operator proposed:** the `std` track
does **NOT block Phase 3**. Apps are written `no_std` + `userlib` +
`ALLOC_P0`, like today's. The std track (D5a/D6/D5b/D7) moves to a
**parallel, resumable** line with explicit triggers (in-process threads,
collections/format, a crate that demands std). It is **not frozen**: clocks
**42–44** (D5a + UAL-7) and **spawn_path 58** continue now because they are
PRODUCT requirements, not std requirements.

---

## D-45 — pushes happen only at VERIFIED milestones; the auto-push experiment is reverted (operator, 2026-12-05)

**Decision.** The same-day auto-push experiment (a 10-minute automation) was
deleted, and the standing rule returns, now written explicitly into
`AGENTS.md`: **push to `origin/main` only at VERIFIED milestones** — a slice
is verified when a model other than its author has cross-reviewed it
(D-13). Local commits of unverified slices stay local until their review
closes; the history records author/reviewer status per commit, so the
review state is traceable without pushing.

---

## D-47 — the slice unit is a COMPLETE FEATURE, not a micro-slice (operator, 2026-12-05)

**Decision.** The default slice size is a **full coherent feature** — one
packet defining the feature and its acceptance gates, one author building
every file of it, **one cross-model review of the whole feature diff**, and
the operator's lanes running **once at the feature boundary**. Rationale,
measured on 2026-12-05: the F1-0 feature needed 8 commits + 4 lane
iterations + 3 review cycles; and the two gravest bugs of the day (the inert
bigstack switch, the damage tracker's 8-slot overflow) passed every
per-function host test and were caught by the **review** and the **lanes** —
the two safeguards whose cost is amortized over a bigger unit, while
per-function mutation proofs showed diminishing returns.

**The rules that make it safe:**
1. Tests are written **with** the code, in the same commits — the banned
   pattern is code landing without its acceptance tests, not testing at the
   end. The feature's acceptance tests are defined in the packet before
   implementation.
2. The author commits **3–5 increments** while building (the sweeps showed
   uncommitted work is destroyed); the REVIEW UNIT is the whole feature
   diff.
3. D-13 holds per feature: a model other than the author reviews the whole
   diff; kernel/unsafe/ABI features get the two-layer parallel review
   (D-43 M2).
4. The lanes run once at the feature boundary (operator-owned, unchanged);
   mutations are reserved for the feature's critical invariants (e.g. PID
   anti-aliasing), not per-function.
5. **Micro-slices remain** for surgical post-review fixes to landed code and
   for ABI/unsafe changes where blast radius matters.
6. Pushes only at VERIFIED features (D-45 unchanged); "verified" = the
   feature's lanes green + its cross-review landed.

---

## D-48 — the real GitHub push is VERIFIED (operator, 2026-12-05)

**Result.** The G7 chain's cross-model review landed (MiniMax-M3.1-Flash,
hop 2 of the D-31 chain after MiniMax's own stream truncation, Kimi's
`max_wait_ms` and GLM's 429 — the pool walked exactly as D-43 M1 ratified):
**PASS-WITH-FIXES — no correctness, memory-safety, fail-closed or
secret-boundary defect across the six commits** (`49ac78a`…`1c8adb4`).
The operator pushed `38bfcbc..ce4b95e` (verified-milestone push, D-45).
Five open findings, all docs/contract level (queued as one micro-slice):
F1 the IF=0 claim is false for the G7 caller (bounded today — IRQ0 only,
pit refuses ring-0 preemption — but a latent trap if the push ever moves to
ring 3); **F2 the big stack has no guard/canary** (an overflow silently
corrupts `install::payloads::KERNEL_COPY` — the boot stack has a 16 KiB
guard + canary, the "safe" stack has neither); F3 the frame-budget numbers
are estimates (measured: boot-side 107.16 KiB, margin 20.84 KiB; big-stack
45.15 KiB); F4/F5 two doc traps (trailing bytes after the flush; the BUSY
check lives in the callers, not `on_big_stack`).

**The tab-shell packet is finalized** (`e0e6dfa` by DeepSeek-go + the
anchor-audit corrections `ce4b95e` and the second sweep `45c67ec` + the
§6 reconciliation `cd33c4d`, all by MiniMax — the D-46 health check
caught the duplicate dispatch and the re-dispatch audited instead of
duplicating). The operator answered its three §6 decisions: **input = IPC
forwarding (no new syscall), app list = compiled-in roles of the staged
image, capacity = singleton per role + 2 app tabs**. Its load-bearing
correction: **crash isolation did NOT land with F1-0** — a user fault still
reboots (`idle_resume` → `power::reboot()`); the packet makes the
fault-resume fix its increment 1.

---

## D-49 — FIRST REAL-HARDWARE BOOT: the tab shell runs on the MacBook2,1 (operator, 2026-12-05)

**Result.** The operator booted Reemplazo on the actual MacBook2,1 (Debian's
GRUB chainloading the four staged artifacts from `/boot/reemplazo/` — no USB,
no installer; Debian remains the default boot, D-9 intact). **The ring-3 tab
shell with its graphical interface runs on real silicon:**

- The **tab bar** (Inicio/Demo tabs) and the **Demo app window** render on
  the real GMA950 at 1280×800 — the compositor + damage tracking on real
  silicon, not QEMU's emulated display.
- **The real i8042 keyboard works**: keys route through the shell's IPC
  forwarding to the focused app (`TABSHELL_KEY_ROUTED` visible in the boot
  ring); the Demo tab's echo showed typed characters (`eco: h`).
- **The fault-resume fix works on hardware**: the operator triggered the
  crash test (`page_fault … killing task` in the boot ring) and the shell
  **resumed** (`TABSHELL_FAULT_RESUME_OK`) — the machine did not reboot.
- The real **hwtest** saw hardware QEMU lacks (bluetooth present/disabled).

**Measured findings (the operator's first real-hardware report):**
1. **The fan spins up after minutes** — the D-38 idle/HLT policy is ratified
   but not fully implemented across all paths; the busy-poll at 100 Hz PIT
   is now a MEASURED problem, not a theoretical one. Priority #1 of the D-44
   polish queue.
2. **The mouse does not move** — the tabshell mode does not initialize the
   i8042 AUX controller (only the `wm` mode does); the pointer renders but
   is inert. Small fix, queued with the F1.5 polish.

**The evidence is the operator's photograph** (held out-of-tree, never in
the repository — same boundary as D-35). The boot path was Debian's GRUB
chainloading the four staged artifacts; the connection details for the
target host are out-of-tree secrets under the D-35-class boundary.

---

## D-50 — the batched delta re-review + the hardware-automation slice (operator, 2026-12-06)

**Decision.** Two accelerations, ratified after the measured cadence review:

1. **Test-only delta re-reviews are BATCHED**: a delta that touches ONLY
   tests/pins/projections (no product behavior change) no longer gets a
   dedicated re-review cycle — it is folded into the NEXT feature's review,
   which re-verifies the pins as part of its own pass. Rationale: the pins
   only strengthen proofs; the batching risk (a broken pin briefly
   unverified) is bounded by the next review. Product-behavior deltas
   (kernel/scheduler/unsafe) KEEP their dedicated fresh sign-off (the F1
   HIGH class).
2. **The hardware-automation slice** (the operator's request: less manual
   intervention per validation): (a) **network bring-up in tabshell mode**
   (sky2+DHCP at boot — which is also the FIRST real-silicon test of the
   sky2 driver); (b) a **framebuffer screenshot over the network** (the
   kernel dumps the 4 MB framebuffer as PPM via netlog/sshd to the host —
   the operator reads the desktop state remotely); (c) a **`reboot`
   command via sshd** (the OS had no self-reboot — a genuine missing
   feature). The operator's intervention per validation session drops to:
   boot → touch the trackpad → report (the trackpad verification stays
   human by explicit operator request).

**D-56 addendum — a D-28 VIOLATION by the orchestrator (2026-12-06):** packet 48
was double-dispatched on the SAME file (GLM first, then Laguna when GLM froze;
GLM delivered late and collided with Laguna's committed version). Resolution
(D-20, judged against the dispatch): GLM's 238-line version stands (`8a33b20`)
— a superset with the anchor corrections the Laguna draft lacked; both are in
history. LESSON: a frozen dispatch is not dead until pinged AND its session
error is observed — never overlap same-file dispatches. The provenance
correction (`69cab73`) named the wrong author for the surviving version and is
superseded by `8a33b20`'s own provenance statement (GLM-5.3-Flash authored the
surviving packet).
**Tooling note (the operator, 2026-12-06):** blaze discarded (the backend is
AArch64-only; the kernel is x86_64 cross-compiled; the gates stay cargo).

**D-54 addendum #5 — a WORKING-TREE SWEEP erased the in-flight draft (2026-12-06 ~14:07):** the
status-bar author (DeepSeek, died on the Go weekly limit) left 12+ uncommitted
files; at 14:06-14:07 the working tree was restored to HEAD byte-exact (a
checkout/restore — no reflog trace; the window coincides with the GLM
packet-48 session's collision report). The 80%-done draft is lost from disk.
Consequences: (1) the M5 git-guard hook moves from pending to URGENT — a
second tree-sweep day cannot be survived by luck; (2) the re-dispatched
continuation builds from HEAD, not the draft; (3) the sweep's culprit is
UNATTRIBUTED (the second unattributed sweep day — the 2026-12-05 six-sweep
incident is the precedent).

**D-54 addendum #6 — the sched-lane HIGH + the second attributed reset (2026-12-06):**
(1) the sched review lane (SubQ) found a HIGH: `sched.rs:498`'s spawn queue
(`[u32; 8]`, never compacted) panics → halt on the 8th spawn since boot —
reachable from the tab shell; the fix dispatched to the finder (SubQ).
Also confirmed: the packet-44 §8-9 IPC-generation hazard is still open, and
`mm.rs`'s "pids are not re-issued" safety comment is false under F1-0.
(2) A second `git reset` (15:28:24, `HEAD~1`, content preserved and
re-committed as `810ec71`) — ATTRIBUTED this time: the Laguna packet-r2
session's amend-by-recommit. The ban stands; the pattern (the 14:07 sweep +
this) makes the M5 git-guard hook the top infrastructure priority.

---

## D-58 — session #6: the remote cycle is 90% alive; the data-stream accept is the last break (orchestrator, 2026-12-06)

**What worked 100% remotely (no operator at the machine):** the OS's sshd
accepted the orchestrator's ssh (the lease at 192.168.1.79 — the timer-pump
DHCP WORKS on the real router, twice), the exec allow-list fired
(screenshot armed — the peer-binding and the OWN-IP hint fix verified on
silicon), and the artifact staging + the grub-reboot + the boot were driven
entirely over the network.

**The one break (precisely localized):** the :2226 screenshot's ACCEPT lives
in the sshd's serve window (`serve_once`) — the fetch arriving after the
window closes is never accepted (0 bytes, twice, with the arm verified). The
netlog :2224 also streams 0 bytes on hardware (the same class — the
serial-ring tap may not exist without a UART; diagnose with the same fix).
**The fix (next slice): the accept + the dump + the netlog tap live on the
TIMER path — the exec only sets the armed flag + the peer. The D-54 rule
applies to data streams: "the yield path adds state, the timer path prints
(and streams) it."**

**The other session-#6 findings:** (1) the OS `reboot` exec FROZE the machine
— the 8042 reset line does not exist on this hardware (the boot ring says so);
the ACPI `RESET_REG`/0xCF9 path is required (HIGH — it breaks the loop-back);
(2) the fan at full sustained with honest `idle: 100%` — the thermal source is
NOT CPU work (the SMC/P-state investigation queued); (3) the click
hit-testing gap confirmed twice (queued — the shell's mouse-click wiring);
(4) the spawn-queue HIGH fix landed (`d326d3f`, SubQ — compact-then-append,
fail-soft, the boot proof; cross-review pending).

**The free-fleet verdict (D-54 addendum #4 extended):** SubQ built the whole
status-bar slice + fixed the socket stubs; Iceman delivered the netstack lane
(16 halts inventoried), the status-bar review (PASS), and the packet-49
critique (10 findings). The free tier is a productive fleet layer.

**D-57/A ABI amendment (the ratification recorded, 2026-12-06):** the two
independent socket-impl reviews (GLM + Iceman) RATIFIED the numbering:
`spawn_path = 61` (the D-40 per-slice extension pool — 61 is NOT pre-claimed
for focus/activation; that pool assigns per-slice), the socket syscalls
`67-72`, the reserved/unassigned ranges `42-60` (except the moved spawn_path)
and `62-66` stay unassigned. The ledger corrections: D-15's `spawn_path 58`
row → 61; D-40's item-6 wording → the per-slice extension statement; the
D-47-adjacent socket ratification row gets its own id (D-47 is TAKEN by the
slice-unit decision). The ABI gate (`xtask/src/abi.rs`) still checks only
kernel↔userlib↔docs — the ledger-reservation check remains a named gap (the
fuzz/pen-test program's item).

**D-54 addendum #7 — the double-dispatch resolution + the canary that does not reproduce (2026-12-06):**
the sshd wedge fix was double-dispatched (the orchestrator's error — SubQ first,
Iceman on the silent-death re-dispatch; BOTH delivered). Resolution: **Iceman's
`ca45850` stands** (committed, reviewed PASS by Laguna, pushed, and the
orchestrator's 3 reproduction runs of `tabshell` on HEAD are clean — zero
canary hits). **SubQ's parallel `5782349` (worktree `sshd-bounded-step`) is
QUARANTINED**: its own lane runs hit `FATAL: sched: kernel stack canary pid=0`
in 8/10 runs (the auth-step corruption of `KERNEL_STACKS[0]`'s guard — its own
honest finding, never attributed to a mechanism, needing a QEMU watchpoint).
NEVER merge `5782349` as-is; the worktree is kept for the record. The
orchestrator's double-dispatch pattern (packets 48, the wedge, the cleanup ×2)
is now the top process finding — the dispatch ledger must gate same-file
re-dispatches on the FIRST dispatch's observed death (the ping + the session
error), not on silence alone.

## D-59 — Claude models only: Opus codes, Sonnet and Haiku do the rest (operator, 2026-12-23)

**Binding rule.** Only Claude models are used. **Opus** writes the code;
every other delegated task runs in an agent on **Sonnet** or **Haiku**. The
role table lives in `AGENTS.md` (§ The model fleet).

**Supersedes** the model rosters, fallback chains and the Kimi cap of D-14,
D-20, D-30, D-31, D-32, D-34, D-36, D-39 and D-43 (M1, M2). **Still binding:**
D-13 (cross-model review), D-31's "a model never reviews its own work", D-20's
"retried, never silently replaced", D-28, and the rest of D-43. Sonnet reviews
Opus code. Older entries keep their model names as history.

## D-60 — any x86-64 computer; drivers on demand (operator, 2026-12-24)

**Binding rule.** The OS targets any x86-64 computer. The MacBook2,1 becomes
the reference machine; its BIOS boot path and its tests stay.

- **Minimum image:** generic drivers for screen, keyboard, disk and wired
  network, plus UEFI boot (PORT-6 of #22 is approved; AArch64 and SMP are not).
- **Every other driver** is requested from the operator's service, downloaded
  compiled and signed, and loaded without a reboot. If it does not exist, the
  service has Claude write it in the `drivers` repository, whose CI builds it.
- The contract is `docs/driver-protocol.md`. Nothing is signed without review.

**Supersedes** the MacBook-only scope of the earlier entries, and the first
proposal in #44 (a full system image and a reboot). **Still binding:** the
x86-64-v1 baseline, D-9 and D-35 (Debian is not replaced without confirmation).

## D-61 — the user's files on disk (issue #40; awaiting the operator's confirmation, D-37)

- The installer makes a third partition of 3 MiB with its own GPT type. No
  other partition is ever written by it.
- `filestore`, from scratch: every file has two copies and a save replaces the
  older one. FAT, and the `fat` crate, update tables in place, so a power cut
  can lose the old file with the new one.
- Limits: 32 files and directories of 32 KiB. They cost 1 MiB of memory.
- Without that partition the files are temporary and the editor says so.
- Where the session of #35 is kept: D-63.

## D-62 — an unmarked disk can be allowed on the install screen (operator, 2026-12-24)

- On the install screen of the user ISO, a disk without the wipe marker can be
  erased after typing `MARCAR` and then `BORRAR`. The screen shows what is on it.
- The permission is for that disk and that install, and only in memory: leaving
  or a refusal leaves the disk as it was. Right before writing, its boot sector
  and GPT header must still be the ones that were listed.
- The shell's `install` / `netinstall` and the boot proofs still need the marker.

**Still binding:** D-9. No agent installs over Debian without explicit confirmation.

## D-63 — a signed-in account is required, and its session is on disk (issue #35; operator, 2026-12-24)

- The user ISO and a disk installed from it start the tabs only with a session.
  There is no way to skip it. The `account` boot module asks for it; the test
  ISOs do not carry it.
- What the service grants is saved, never the token the user types. It goes in
  the files' partition after the files, where no program can read it. The disk
  is not encrypted: whoever has the machine can read it. The operator accepts it.
- Trying the system from the ISO on a machine that has it installed uses that
  disk's files and session.
- A saved session opens the tabs without a network.
- **Amended 2026-12-25:** the service now takes a six-character code that works
  once, instead of an email and a token, and what it grants does not expire. The
  list of devices without a driver is shown and sent only after a yes; the answer
  is remembered for that list. No answer about it closes the way to the tabs.
- **Amended again 2026-12-25 (operator):** a licence needs two values, its email
  and its code. The form asks for both, and the service has to refuse a code sent
  with the email of another licence.

## D-64 — few tokens: a model review only where a mistake is costly (operator, 2026-12-24)

- The operator asked to spend fewer tokens and to drop validations by Sonnet or
  Haiku that are not needed. Tests, `cargo xtask check` and the lanes verify a slice.
- **One Sonnet review, once,** only for: `unsafe`, memory ownership, context
  switching; the syscall ABI; disk writes, installer, boot chain; credentials,
  crypto, parsing network data.
- **Dropped:** every other model review, second rounds, parallel reviews, and
  Haiku altogether. `tools/secret-scan.sh` replaces its scan before each commit.
- **Accepted cost:** in issue #42 Sonnet also found defects in the tab shell that its
  tests had passed. Such defects now have to be caught by better tests or in use.

**Amends** D-13, D-43 and D-59. Still binding: a model never reviews its own work.

## D-65 — one tab system; a tab is an ordinary program (issue #42; operator, 2026-12-24)

- `user/desktop` is the only tab system, with its look and one process per program.
  Drivers is a program of its own; `user/testapp` exists only for the lanes.
- A tab only replaces a window: a program starts when the user opens it and ends,
  giving its memory back, when its tab closes. At boot none is open, loaded or
  preloaded. The ISO is the exception: the kernel cannot read a DVD, so GRUB leaves
  the programs' files in memory there.
- Chat, Editor, Terminal and `tabshell` go away; the tab system stays.
- Nothing may freeze the system, in any component (issue #65).

## D-66 — system calls that wait let the others run (issue #65, 2026-12-25)

- `spawn_path` answers before the program is read; an error while loading is the
  child's exit code. `kill` may answer before the process ends, and `waitpid` says
  `EBUSY` until its open files are saved. Network calls that do not wait answer
  `EAGAIN` while another process uses the stack. Texts: `docs/syscall-abi.md`.
- The call numbers and arguments are the same, so the ABI number does not change.
- The lanes fail over 20 ms with interrupts off, 120 ms without scheduling and
  60 ms without input. A breach passes only if the emulator's host was measured to
  stop at least as long in that boot, and never twice for one cause.
- Threads of one program still wait for each other; no shipped program has them.

## D-67 — the kernel first; drivers come from the service (operator, 2026-12-25)

- The work here is the kernel and the basic programs: nothing freezes, and threads,
  locks and priorities work as in a modern system. Issues #66 (threads that wait),
  #67 (priorities), #68 (more than 8 processes) and #69 (second core), in that order.
- **SMP is approved** (#69), which amends the note in D-60. It lands in stages that
  each leave the system working.
- Drivers for one device are made by the Cloudflare service, and their issues live in
  `LuisErnestoZamb/drivers`. The image carries only what is needed to start, install
  and reach that service: screen, keyboard, disk and wired network. After what the
  MacBook2,1 needs, generic ones: NVMe, xHCI, and Realtek and Intel network cards.

## D-68 — the model roster: Haiku first, Sonnet next, Opus for a persistent bug (operator, 2026-12-26)

**Amends** D-59. Routine work (edits, commands, lanes, mechanical changes) runs on Haiku. Other delegated work runs on Sonnet. Opus is used for code generation (operator update, 2026-12-26) and for a bug that persists after Sonnet's attempt; the commit message says so. The second-model review of D-64 and the rule that a model never reviews its own work are dropped: no review by another model is required or recorded.
