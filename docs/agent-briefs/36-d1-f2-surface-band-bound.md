# Stage D1b — bound the surface band's cumulative span (D1's F2-1)

**Status:** D1b landed as `cd295cb` (author Kimi K3.1 Pro). MiniMax-M3.1-Flash
returned **PASS-WITH-FIXES — 0 F1 / 1 F2 / 3 F3**. The review-fix slice below
closes F2-1, F3-1 and F3-2; **its own cross-model review is still required**.
F3-3 is a pre-existing scanner issue outside this slice.

## Review-fix addendum — measured call chains and source pins

D1b's delivered **4,336 B / 26.46 %** stack claim was false: it took a maximum
of per-function local sums rather than summing a call chain. The independent
pre-fix LLVM measurement was **6,904 B / 42.138672 %**, so **STOP 6 fired and
is reported here**. The old figure is superseded; D1's historical figures below
remain quoted only as the defects that prompted this work.

The fix keeps `ProcessMm::initialize`'s stack-local `VmaSet` (and therefore its
publish-only-after-validation guarantee), moves `sys_mmap`'s `frames`/`ptes`
arrays into static scratch under `IrqGuard`, and moves only the surface dry-run
`VmaSet` snapshot into that scratch. The real `mm.vmas` is still changed only by
the final successful insertion. Every scratch borrow is on the single boot core
with IF=0; vector `0x80` is an interrupt gate, and the scheduler/surface callers
also hold IF=0 guards.

Post-fix `objdump -d --demangle` frames (Apple LLVM 15, release
`x86_64-unknown-none`; frame = prologue pushes + `subq $N, %rsp`):

| function | bytes |
|---|---:|
| `sys_mmap` | 264 |
| `ProcessMm::initialize` | 2,744 |
| `elf::parse` | 792 |
| `dispatch_gfx_surface` | 168 |
| `sys_munmap` | 3,240 |
| `teardown_pid` | 3,176 |
| `dispatch_inner` | 440 |
| `syscall_hook` | 40 |
| `interrupt_dispatch` | 168 |

The analytic CPU + `isr_common` entry cost is **184 B** (40 B CPU ring-3 frame +
136 B stub/error/vector/GPR pushes + 8 B call return address), so total syscall
entry overhead is **440 + 40 + 168 + 184 = 832 B**.

| real chain | leaf frames | + entry | total | % of 16,384 B | free stack | below 4,915 B STOP threshold |
|---|---:|---:|---:|---:|---:|---:|
| `sys_mmap → initialize → elf::parse` | 264 + 2,744 + 792 = 3,800 | 832 | **4,632 B** | **28.271484 %** | 11,752 B | **283 B** |
| `dispatch_gfx_surface → initialize → elf::parse` | 168 + 2,744 + 792 = 3,704 | 832 | **4,536 B** | **27.685547 %** | 11,848 B | 379 B |
| `sys_munmap` | 3,240 | 832 | **4,072 B** | **24.853516 %** | 12,312 B | 843 B |
| `teardown_pid` | 3,176 | 832 | **4,008 B** | **24.462891 %** | 12,376 B | 907 B |

> **This table and its verdict were refuted by the fix's own cross-review**
> (MiniMax-M3.1-Flash, report `review-d1b-fix.md`): the four rows are all mm
> chains, the real worst per-PID chain was the **spawn/loader** chain
> (`int 0x80 → dispatch_spawn → load::load → elf::parse`, **8,760 B =
> 53.466797 %** — 3,845 B over the 4,915 B threshold, unchanged in the parent
> `cd295cb`), so **STOP 6 fired both before and after** `752af2b`. The
> teardown row also charged the 832 B syscall entry where the real caller is
> `exit_current` (a +256 B over-count), and the host model under-counted the
> measured mmap row (4,152 vs 4,632 B). **STOP 6 does not fire after the
> fix** below is superseded by the F1-fix subsection.

**STOP 6 does not fire after the fix.** The worst measured path is 4,632 B,
below 30 % with the breakdown above. This is a static release-frame bound, not
a runtime stack-watermark measurement; no Docker/QEMU lane was run.

The host test deliberately uses a separate, conservative source-level chain
model (including the 832 B entry): mmap 4,152 B, surface 4,152 B, munmap 5,168 B,
teardown 5,168 B. Its 5,168 B conservative maximum is not presented as an LLVM
measurement. Exact chain/entry assertions and kernel-source structural pins make
dropping `elf::parse`, dropping entry overhead, or moving the arrays back onto
the stack fail the suite.

F3-1 now pins `allocate_table`'s construction sites: slot exhaustion is
`TableLimit`, allocator failure is `NoFrames`. F3-2 keeps the normalized
projection as one string per physical source line and matches within a line;
the ten existing classifier call sites retain their single-line behaviour, and
the production syscall guard still uses `parse_constants` unchanged.

**Known pre-existing issue, deliberately not fixed:** D3b's ISA scanner is
objdump-dependent. GNU renders `F3 0F BC` as allowed `repz bsfq`; Apple/LLVM
renders `tzcntq`, which the current forbidden-other list rejects. The ISA build
flags and target code generation baseline were not changed by this slice.

## F1-fix addendum — every reachable per-PID chain, measured (supersedes the verdict above)

The review's F1 is closed with **Design A** (the same static-scratch discipline
`752af2b` used for `sys_mmap`): the loader's heavy state — the parsed `ElfImage`
(672 B), the whole `UserPageTable` (~1.6 KiB) and the `LoadedProcess` the spawn
syscall used to materialise in its own frame — now lives in `load`'s static
`LOADED` scratch. `memory::init_user_page_table` builds the table **in place**,
so the 1.6 KiB value never exists on a kernel stack; `sys_spawn` reads the
loaded process through `load::with_loaded` and finishes it with
`release_loaded` (success) or `destroy_loaded` (failure). The scratch is
single-boot-core, IF=0 (vector 0x80 is an interrupt gate; the boot path never
enables interrupts), never yields while occupied, and a second `load` while one
is in flight is refused (`LoadError::ScratchBusy`) instead of overwriting.

Post-fix frames (`objdump -d --demangle`, release `x86_64-unknown-none`;
frame = prologue pushes + `subq $N, %rsp`): `dispatch_spawn` **72** (was
3,208), `load::load` **1,480** (was 3,928), `elf::parse` 792, `sys_mmap` 264,
`ProcessMm::initialize` 2,744, `dispatch_gfx_surface` 168, `sys_munmap` 3,240,
`teardown_pid` 3,176, `dispatch_inner` **440**, `syscall_hook` 40,
`interrupt_dispatch` 168, `sched::reset` 744, `sched::schedule` 88,
`exit_current` 184, `fault_proof_resume` 72, `first_frame` 88, `terminate` 40,
`fault_hook` 88. Entry terms: syscall **832** (184 + 168 + 40 + 440), IRQ
**352**, exit **392**.

Every reachable per-PID chain, with one 8 B return address per call level
beyond the entry term's own and the ≤ 15 B worst-case `andq $-16` slack
charged:

| chain (entry) | frames | + RAs + slack | total | % of 16,384 B |
|---|---:|---:|---:|---:|
| **NR_SPAWN** `dispatch_spawn → load::load → elf::parse` (832) | 3,176 | +40 +15 | **3,231 B** | **19.72 %** |
| `sys_mmap → initialize → elf::parse` (832) | 4,632 | +40 +15 | **4,687 B** | **28.61 %** |
| `sched::reset → initialize → elf::parse` (352, boot-time callers) | 4,632 | +24 +15 | 4,671 B | 28.51 % |
| `dispatch_gfx_surface → initialize → elf::parse` (832) | 4,536 | +40 +15 | 4,591 B | 28.02 % |
| `sched::schedule → initialize → elf::parse` (832) | 4,456 | +40 +15 | 4,511 B | 27.53 % |
| `sys_munmap` (832) | 4,072 | +24 +15 | 4,111 B | 25.09 % |
| `teardown_pid` via kill (832 + 72 + 40) | 4,120 | +40 +15 | 4,175 B | 25.48 % |
| `exit_current → initialize → elf::parse` (392) | 4,112 | +24 +15 | 4,151 B | 25.36 % |
| `sched::first_frame → initialize → elf::parse` (352, fault proofs) | 3,976 | +24 +15 | 4,015 B | 24.51 % |
| `fault_proof_resume → initialize → elf::parse` (352) | 3,960 | +24 +15 | 3,999 B | 24.41 % |
| `teardown_pid` via `exit_current` (392) | 3,752 | +24 +15 | 3,791 B | 23.14 % |
| `teardown_pid` via `fault_hook` (352 + 88) | 3,616 | +16 +15 | 3,647 B | 22.26 % |

**Honest statement of the refuted claim:** the previous figure ("the measured
worst path is 4,632 B = 28.27 %, so STOP 6 does not fire") was **false**. The
true worst path at `752af2b` was **8,760 B = 53.466797 %** through the
spawn/loader chain the enumeration never covered — **3,845 B over** the 4,915 B
STOP-6 threshold — and at this tree's parent it measured **9,096 B =
55.517578 %** (the entry term had regrown 440 → 776 B in `8d9ba23`; the loader
fix also returns `dispatch_inner` to 440 B). **After this fix the worst
enumerated chain is the mmap/reset one at 4,632 B measured / 4,687 B with the
slack terms = 28.61 %**, so **STOP 6 does not fire on every enumerated
per-PID chain** — now machine-checked in `mmpolicy/tests/std_caps.rs`, bound
to the worst row, with the ≤ 30 % rule and the 4,915 B threshold themselves
pinned, and the enumeration pinned by call-site counts (a new `elf::parse`,
`initialize`, `load`, `publish_process`, `teardown_pid`, `map_surface` or
`dispatch_spawn` call site fails the suite until its chain is enumerated).

**Flagged, not asserted:** the console/fs/ipc/net/gfx_window/gfx_event dispatch
arms' full callee depth is not row-ed here — a linear-rsp walk over the binary
over-approximates multi-block functions (it estimates the TLS/net chain at
~19.5 KiB, which the green `TLS_OK`/`GIT_*` lanes refute as a reservation
claim), and the TLS chain's only runtime path today is the 128 KiB boot stack.
A ring-3 TLS dispatch would need its own measurement before it can be called
bounded. The `teardown_pid` row uses the three **real** entries; the old row's
832 B entry substitution (+256 B over-count) is gone. The frame constants are
transcribed from the listing (F3-7's documentation option) with the structural
scratch pins as the mutation-detectable counterpart; the `allocate_table`
order pin (F3-6) now lives in `xtask/src/abi.rs` beside the presence pins.

**The review of this fix is still required** (Kimi K3.1 Pro, reviewer of
record under D-30); no Docker/QEMU lane was run.

## 0. What this is

A **bug fix**, not a feature. D1 (`78e8196`, "feat(std): raise user mapping
caps for real std workloads") landed a **host-testable parent-frame
inventory**, `MAX_TABLE_FRAMES_PER_PROCESS = 5`, in `mmpolicy`. Its
cross-review (MiniMax-M3.1-Flash, PASS-WITH-FIXES) found that the
**derivation of the number 5 rests on a false premise**, and that the
consequence is a **permanent wedge**: a process that creates and destroys a
few full-screen surfaces can exhaust the inventory, and the burned frames are
**never reclaimed**.

The fix is to make the kernel's actual behaviour fit the derivation: **bound
the surface band's cumulative span**, enforce that bound **in the policy**,
and **re-derive** the inventory from it.

This slice also closes D1's three remaining **F3s** (a wrong stack-margin
figure in a test, and two unpinned kernel-side invariants).

**This slice does not change** `MAX_LIVE_PAGES`, `MAX_PAGES_PER_MAPPING`,
`MAX_LIVE_VMAS`, `MAX_WINDOW_SPAN`, `MAX_LIVE_SURFACES`,
`MAX_SURFACE_PAGES_PER_MAPPING` or `MAX_SURFACE_PAGES_PER_PROCESS`. It does
not touch the syscall ABI, and it does not touch `user/**`.

---

## 1. The defect, in the kernel's own words

### 1.1 The inventory

`kernel/src/userland/mm.rs:97` holds the per-process parent-frame
inventory:

```rust
table_frames: [u64; MAX_TABLE_FRAMES_PER_PROCESS],
```

`allocate_table` (`mm.rs:122-131`) is the **only** place a new parent frame
is created, and it is called from `prepare_current_leaf`
(`mm.rs:342-373`) for **every** missing parent — the root's PDPT, PD and PT
levels — on **both** the anonymous-mapping path (`sys_mmap`) and the surface
path. When the array is full, `allocate_table` returns
`PrepareError::TableLimit`, the mapping fails with `ENOMEM`, and the
process keeps running with the frames it already burned.

The array's size comes from `mmpolicy`:

```rust
pub const MAX_TABLE_FRAMES_PER_PROCESS: usize = match max_table_frames_for_adjacent_spans(
    MAX_WINDOW_SPAN,
    MAX_SURFACE_PAGES_PER_PROCESS as u64 * PAGE_SIZE,
) { ... };
```

`mmpolicy/src/lib.rs:499-504` states the premise in a comment:

> Each range is at most 4 MiB. Worst-case alignment intersects three PTs per
> range, and adjacent ranges share one boundary PT: 3 + 3 - 1 = 5.

### 1.2 The false premise

**"Each range is at most 4 MiB" is not true of the surface range.**

- The **live** surface-page budget *is* bounded: `insert_surface` refuses
  when `surface_pages + pages > MAX_SURFACE_PAGES_PER_PROCESS` (1024 pages
  = 4 MiB) — `mmpolicy/src/lib.rs:1127-1133`.
- The **band's span** is **not**. The kernel allocates each surface at
  `mm.surface_next` and then sets `mm.surface_next = end`
  (`kernel/src/userland/mm.rs:752`, `:855`) — the band only ever
  **advances**. `release_surface` returns the *live* page budget but never
  **rewinds** the band (`mmpolicy/src/lib.rs:1154-1171`). The only other
  bound on the band is the kernel's address-space check
  (`mm.rs:753`, `:761`): `end > layout.stack_base` ⇒ `ENOMEM`.

And `stack_base` is `USER_END - USER_STACK_SIZE` = `USER_BASE + 1 GiB −
16 KiB` (`kernel/src/userland/userptr.rs:38-43`,
`kernel/src/userland/sched.rs:259-261`). So the band can legitimately grow
to **hundreds of megabytes** of address space.

### 1.3 The consequence

The band can therefore require far more PT frames than the 5-frame
inventory holds. The reviewer's host model of the exact kernel rules: **three**
full-screen (1,000-page) map/unmap cycles exhaust the inventory ⇒
`allocate_table` → `TableLimit` → `ENOMEM`, and — because the parent frames
are **never reclaimed** by `munmap` or by process drain
(`mm.rs:958-961`: *"Empty parent page-table frames are never freed: they are
shared with the loader's mapping hierarchy"*) — the process is
**permanently wedged**: every later allocation that needs a new PT fails,
while the policy still *admits* the request.

**No shipped app triggers it today** (the desktop uses 3 of the 5 frames;
`user/net` adds 0). It is a **latent** defect, not an active one — which is
exactly why it must be fixed now rather than when an app hits it.

### 1.4 Why the derivation counts only PTs is *sound* (do not "fix" this)

`max_pt_frames_for_span` counts **PT** frames only. That is correct **here**:
the whole user window is **one** GiB — `USER_BASE = 0x0000_0080_0000_0000`
(512 GiB, PDPT-aligned) and `USER_END = USER_BASE + (1 << 30)`
(`kernel/src/userland/elf.rs:20-22`) — so the entire window lives in **one**
PDPT entry and **one** PD, and the loader already owns the root, that PDPT
and that PD. Only **PT** frames are ever new. **Do not** add PD/PDPT
accounting, and **do not** change `USER_BASE`/`USER_END`.

---

## 2. The fix

### 2.1 The invariant

> The **cumulative surface span** — from the band's base to the **highest**
> surface end ever allocated for one process — never exceeds a **named**
> bound.

"Ever allocated" is the operative word: the bound is **monotone**. Unmapping
a surface frees its *pages* but must **not** rewind the span. The "no
address reuse" rule (the band never reuses an address) stays.

### 2.2 The bound's value — the operator's decision

**`MAX_SURFACE_SPAN_BYTES` = 16 MiB** (4,096 pages).

Two rules decide it, and the author must state the value against both:

1. **The band must admit at least four full-screen surface lifetimes.** One
   full-screen surface is 1280 × 800 × 4 B = 4,096,000 B = 1,000 pages =
   3.906 MiB — and `MAX_SURFACE_PAGES_PER_MAPPING` (1,000) explicitly
   supports it. A 4 MiB band would admit **one** lifetime and nothing else,
   which would break the moment a GUI app resized its window. **16 MiB**
   admits **four**.
2. **The inventory must stay small.** The frames are never reclaimed, so the
   inventory is a **permanent** per-process kernel-frame cost in the worst
   case. At 16 MiB the band, the combined span with the 4 MiB anonymous
   window is 20 MiB, so
   `max_pt_frames_for_span(20 MiB)` = **11** PT frames — under the 16-frame
   ceiling, and 11 × 4 KiB = 44 KiB of physical kernel frames in the worst
   case per process, against a **4 GiB** tracked pool
   (`kernel/src/memory.rs:19`).

The **live** budgets are unchanged and remain the *concurrency* limits:
`MAX_LIVE_SURFACES` (2) and `MAX_SURFACE_PAGES_PER_PROCESS` (1,024 pages
= 4 MiB live). The new constant is the *churn* limit.

If the author believes a different value is right, they must state it and
justify it against **both** rules above. A value that satisfies neither rule
is a STOP (§6).

### 2.3 Where the bound is enforced — in the **policy**, not in a convention

The bound must be enforced by `mmpolicy`, because `mmpolicy` is the
**host-testable** half and the kernel's behaviour must not depend on a
convention the policy cannot see.

**The current shape is not sufficient.** `VmaSet::insert_surface(base,
mapped_len)` receives the base as an argument. The kernel always passes the
**current band end**, so `base + mapped_len` is the new band end — but the
policy cannot *know* that, and a caller passing a lower base would get a
weaker check. The policy must therefore **track the band end itself**:

- add a field to `VmaSet` that records the **highest** surface end ever
  inserted (the band's high-water mark);
- `insert_surface` refuses with `Errno::NoMemory` when the new end would
  exceed `limit() + MAX_SURFACE_SPAN_BYTES`, and advances the high-water
  mark **only on success** (every refusal leaves the set **unchanged**);
- `release_surface` must **not** rewind it.

**One source of truth.** The kernel's `mm.surface_next`
(`kernel/src/userland/mm.rs:104`, `:227`, `:752`, `:855`) duplicates the
policy's high-water mark. Either

- the kernel reads the policy's value (the preferred shape — delete
  `mm.surface_next`), **or**
- `mm.surface_next` is kept and the author **proves** the two agree, with a
  test or an assertion that cannot be violated silently.

A duplicate that can drift is a new bug. Say which shape you chose and why.

**Note the size consequence.** Adding a field changes
`size_of::<VmaSet>()` (currently **1,256** bytes) and therefore the
stack-margin arithmetic in §4. That is **expected** — see §4's F3-1 fix,
which replaces the wrong figure with a measured one.

### 2.4 Re-derive the inventory

`MAX_TABLE_FRAMES_PER_PROCESS` must now be derived from the **real** bound:

```rust
pub const MAX_TABLE_FRAMES_PER_PROCESS: usize = match max_table_frames_for_adjacent_spans(
    MAX_WINDOW_SPAN,
    MAX_SURFACE_SPAN_BYTES,
) { ... };
```

which is **11** at the chosen values. The comment above it must state the
premise **accurately**:

> The anonymous window spans at most `MAX_WINDOW_SPAN` and the surface band
> spans at most `MAX_SURFACE_SPAN_BYTES`; the two are adjacent, so they share
> one boundary PT. The whole user window is one GiB, so the loader already
> owns the root, the PDPT and the PD, and only PT frames are new here.

**`table_frame_inventory_admits(window_span, surface_span)` must keep
working** and must now be able to refuse a surface span that the policy
would never admit but a *caller* might ask about.

### 2.5 The kernel must consult the policy

The kernel's existing address-space check (`mm.rs:761`: `end > band_end`
⇒ `ENOMEM`) stays — it is the *address-space* bound. The **new** bound is
enforced by the policy's `insert_surface`, which the kernel already calls
twice: once on a snapshot copy (`mm.rs:768-771`, the dry run) and once for
real (`mm.rs:851`). Both must refuse identically. If the dry run and the
real insertion can disagree, that is a STOP.

**Do not weaken the dry run.** It exists so the PTE rollback never has to
undo a policy decision.

---

## 3. What lands

| Surface | File |
|---|---|
| policy | `mmpolicy/src/lib.rs` — the new constant, the band high-water mark, `insert_surface`'s refusal, the re-derived inventory, the corrected comment |
| policy tests | `mmpolicy/tests/std_caps.rs` (and/or a new `mmpolicy/tests/*.rs`) |
| kernel | `kernel/src/userland/mm.rs` — the one source of truth for the band end |
| ABI drift | `xtask/src/abi.rs` — **only** if the ABI guard must learn about the new constant; see §5 |
| kernel-source pins | `xtask/src/` — a **new** host test pinning the kernel-side invariants (F3-4) |

---

## 4. The review's F3s, closed here

### F3-1 — the stack-margin figure is **wrong**

D1's commit message says:

> `size_of::<VmaSet>()` = 1,256 bytes … 7.67 % of the 16 KiB kernel stack;
> leaving 15,128 bytes (92.33 %) margin.

That **omits** the arrays sized by the raised `MAX_PAGES_PER_MAPPING`
(`frames` 1,536 B, `ptes` 768 B, `releases`/`captured` 3,072 B each) and the
extra `VmaSet` copies (`mm.rs:768` — the dry-run snapshot — and
`mm.rs:146`→`set_vmas`). The reviewer's conservative source-level worst
path is **`sys_munmap` = 4,328 B = 26.4 %** (73.6 % margin — still safe).

`mmpolicy/tests/std_caps.rs:250-258` enshrines the **wrong** number
(`size_of::<VmaSet>() * 100 / KERNEL_STACK_BYTES == 7` and
`KERNEL_STACK_BYTES - size_of::<VmaSet>() == 15_128`).

**Fix:** replace the figure with a **measured** one that accounts for the
arrays, and re-state the margin against it. The test must fail if the real
worst path grows past the budget it claims. If `size_of::<VmaSet>()` changes
because of §2.3's new field, the test must follow it — and the **worst-path
figure must be re-derived**, not scaled.

### F3-2 — a commit-message figure

D1's commit says `cargo test -p xtask → 62 bin + 8`; the tree has
**60 bin + 8**. The commit is immutable; this slice must **not** amend it.
Record the correction in the slice's own commit message.

### F3-3 — a wrong upstream citation

D1 cites hashbrown's "allocate the replacement **before releasing the old**"
ordering at `raw.rs:977-1017` and `:1547-1598`, which are the
**allocations**; the **ordering** is at `raw.rs:2905`/`2961`. The commit is
immutable; record the corrected citation here.

### F3-4 — the kernel side of the new constant is **unpinned**

Two mutations survive the whole suite:

- **M17** — the kernel re-hardcodes `table_frames: [u64; 4]`, bypassing
  `MAX_TABLE_FRAMES_PER_PROCESS`. The policy's tests still pass, because
  they only test the policy.
- **M21** — `PrepareError::TableLimit` is renamed to `NoFrames`. The
  behaviour is **equivalent** (both map to `ENOMEM` at `mm.rs:562` and
  `:801`), but nothing pins it.

**Fix:** one **source-level** host test in `xtask` that reads the kernel's
source and pins:

1. the inventory array's type is `[u64; MAX_TABLE_FRAMES_PER_PROCESS]` — a
   literal length is a failure;
2. `TableLimit` and `NoFrames` are **distinct** variants and **both** map
   to `ENOMEM` on the two paths that consume them.

The test must be **fail-closed** (an unreadable or unparsable kernel source
is a **failure**, never a skip) and **non-vacuous** (mutating the kernel
source in a scratch copy must turn it **red** — quote the output).

`xtask/src/abi.rs` already does source-level parsing for the syscall ABI,
so the shape exists. Follow it; do not invent a second mechanism.

---

## 5. Scope

### 5.1 Files this slice may touch

- `mmpolicy/src/lib.rs`
- `mmpolicy/tests/*.rs`
- `kernel/src/userland/mm.rs`
- `xtask/src/` — **one new** file for the source-level pins, or an existing
  `xtask` module that is **not** owned by another agent. Check `git status`
  and `git diff` first: the install-lane slice owns `xtask/src/main.rs` and
  `xtask/src/mocks.rs`; H2 owns `xtask/src/build.rs`. **Do not touch those.**

### 5.2 Files this slice must **not** touch

- `kernel/src/userland/syscall.rs`, `kernel/src/userland/gfx_*.rs`,
  `kernel/src/userland/userptr.rs` — the ABI and the window machinery.
- `kernel/src/memory.rs`, `kernel/src/git_*.rs`, `git-pack/**`.
- `user/**` — the ring-3 crates are **not** edited by this slice.
- `userlib/**`, `user/stdpal/**`.
- `docs/**` — the operator owns the docs.
- `mmpolicy`'s **shape**: it stays `#![no_std]`, `#![forbid(unsafe_code)]`,
  with **zero** dependencies.

### 5.3 The shared tree

Other agents are landing in `xtask/src/main.rs`, `xtask/src/mocks.rs`,
`xtask/src/build.rs`, `user/stdpal/**` and `docs/**`. **Leave them alone.**
Never run a **writing** `cargo fmt` in the live tree — use
`rustfmt --edition 2024 <file>` on your own files only.

**Never run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — the operator owns those exclusively.

---

## 6. STOP-and-report

Stop and report — do not guess, do not expand the slice — if any of these
fires:

1. The band bound **cannot** be enforced by `mmpolicy` without a change to
   the crate's shape (`no_std`, no `unsafe`, no dependencies). Report it.
2. Enforcing the bound needs a change to the **live syscall ABI** or to
   `USER_BASE`/`USER_END`. Report it — neither is this slice's.
3. The kernel's `mm.surface_next` and the policy's high-water mark cannot be
   reconciled into **one** source of truth, or a **testable** proof that
   they agree. Report it.
4. The re-derived inventory would exceed **16** PT frames at any value that
   satisfies §2.2's rule 1. Report it — that means the rules conflict.
5. The policy's dry-run insertion and the real insertion can **disagree**.
   Report it.
6. The measured worst-path stack figure exceeds **30 %** of the 16 KiB
   per-PID kernel stack. Report the number and the breakdown.
7. Any change turns the `mmpolicy` crate's `size_of::<VmaSet>()` growth into
   more than **8 KiB**. Report it.
8. The fix would require weakening the **live** surface budgets
   (`MAX_LIVE_SURFACES`, `MAX_SURFACE_PAGES_PER_MAPPING`,
   `MAX_SURFACE_PAGES_PER_PROCESS`) or the "no address reuse" rule. Report
   it.

---

## 7. The gates

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo test -p mmpolicy` | **0** — report the counts |
| 2 | `cargo test -p xtask` | **0** — report the counts |
| 3 | `cargo xtask check` | **0** |
| 4 | `cargo fmt --all -- --check` | **0** |
| 5 | `git diff --check` | **0** |
| 6 | `cargo clippy -p mmpolicy --all-targets -- -D warnings` | **0** |
| 7 | `cargo clippy -p xtask --all-targets -- -D warnings` | **0** |
| 8 | `cargo clippy --workspace --all-targets -- -D warnings` | **101** — pre-existing (`user/hello`: duplicate `panic_impl` / `unwinding panics are not supported without std`). Reproduce it on the parent and say so. **Do not fix it as a side effect.** |
| 9 | the **mutation proofs** (§8) | every named mutation turns the suite **red** |
| 10 | the **ISA scan** and its five negative controls | unchanged and clean — the baseline is `ISA_SCAN_OK instructions=4906 unique_mnemonics=86 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=9 forbidden_target_features=0 cfg_target_features=4` |

**Do NOT run any Docker/QEMU lane.** The operator runs the matrix.

---

## 8. The required proofs — and the mutations that must die

This slice is about an **invariant**, so the proofs are about the invariant.

1. **The band bound is enforced.** A host test that inserts surfaces until
   the policy refuses, and proves the refusal is `Errno::NoMemory` and
   leaves the set **unchanged** (the high-water mark did not move).
2. **Unmapping does not rewind the band.** Insert a surface, release it,
   insert another — and prove the second insert is refused at the bound it
   would have been admitted at had the first not been released. This is
   **the** regression test for the defect.
3. **The inventory is sufficient.** A host test that shows the **worst-case**
   number of PT frames the kernel could need for the combined window+band
   span is **≤** `MAX_TABLE_FRAMES_PER_PROCESS` — for the worst
   *alignment*, not just the aligned case. If the policy cannot enumerate
   alignments, model the kernel's rule exactly and say so.
4. **The inventory cannot be exhausted.** A host model that replays the
   reviewer's scenario — repeated full-screen map/unmap cycles — and shows
   the policy now **refuses the request** instead of letting the kernel
   burn an unreclaimable frame.
5. **M17** (the kernel re-hardcodes the array length) → the suite **red**.
6. **M21** (`TableLimit` renamed `NoFrames`) → the suite **red**.
7. **The old bound is gone.** Relaxing `MAX_SURFACE_SPAN_BYTES` (or
   removing the check) → the suite **red**.
8. **F3-1's figure.** Changing an array's size so the worst path grows →
   the stack-budget test **red**.

Quote every mutation's failing output.

---

## 9. The reviewer's attack list

1. Is the bound's **premise** now **true**? Read the kernel's band
   allocation and prove the high-water mark can never exceed the bound.
2. Does the kernel **consult** the policy, and do the dry run and the real
   insertion agree?
3. Is the inventory **sufficient** for the worst alignment, and is the
   derivation's comment **accurate** (not aspirational)?
4. Is the high-water mark **monotone**? Try to rewind it.
5. Does the fix change any **lane's** behaviour? The `smoke-user`,
   `desktoptest` and `wmtest` lanes create surfaces; the bound must not
   change their outcomes.
6. Is the stack budget still respected, with the **arrays** counted?
7. Are the source-level pins **fail-closed** and **non-vacuous**?
8. Did the slice stay in scope — no ABI change, no `user/**`, no `docs/**`?

---

## 10. The commit

One commit, e.g.
`fix(mmpolicy): bound the surface band's cumulative span (D1's F2-1)`. The
body must record: the defect and its consequence, the bound's value and the
**two rules** that chose it, the re-derived inventory and the **corrected**
premise, the one-source-of-truth decision, the **measured** stack figure
(with the arrays counted), the F3-2 and F3-3 corrections (D1's commit is
immutable), every mutation's failing output, every gate's exit code, and
the cross-model review status (**pending** — the slice is not verified until
a model that did not author it reviews it). Git identity
`Luis Zambrano <luisezamb@gmail.com>`, GPG key `CB1299043CCBC609`
(`commit.gpgsign=true` is configured — verify with
`git log -1 --show-signature`). **Do not push.**

## 11. Report

Return concisely: the commit SHA; the bound's value and the derivation; the
new inventory and its proof of sufficiency; the one-source-of-truth shape;
the measured worst-path stack figure; the mutation table (each mutation, and
what turned red); every gate's exit code; whether you changed anything
outside §5.1 (you should not have); and anything you could not verify.
