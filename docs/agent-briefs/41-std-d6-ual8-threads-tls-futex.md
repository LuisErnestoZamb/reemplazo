# Stage D6 + UAL-8 — threads, TLS base publication, and the futex (52–57)

**Status: PACKET — written, not yet implemented, not yet reviewed.** The
slice's **reviewer of record** is **Kimi K3.1 Pro** (D-30, 2026-12-04); this
packet must be reviewed **before** any implementation starts. The packet
document itself was authored by **GLM-5.3-Flash** against the live tree at
HEAD `d765aa3`; every `file:line` below was re-derived against that tree, and
§18 records the verification passes (including the compile probes of §8.3).

**The slice's author and reviewer are the packet's routing** (D-30): the
**code** is authored by **GLM-5.3-Flash**, and the reviewer of record for a
GLM-authored slice is **Kimi K3.1 Pro**. A model never reviews its own work
(D-13/D-31); if Kimi's provider fails, the review chain is
Kimi → MiniMax-M3.1-Flash → Laguna XS 2.1 (GLM is **ineligible** for its own
slice's review).

This is the `std` port's **S2** stage and, at the same time, **UAL-8**
(threads + TLS). The two are **the same work** — decision **D-15**
(`91-decisions-ledger.md`) publishes one canonical table for the reserved
block 40–60, and UAL-8's row (`docs/roadmap.md`) and the plan's S2 stage name
the **same six numbers**. **UAL-8 == D6; the same set of numbers lands
together, never split.**

> **Read this first — what this slice owns, all at once.**
>
> Six syscalls land in one change: **52** `thread_create`, **53**
> `thread_join`, **54** `thread_exit`, **55** `tls_set`, **56**
> `futex_wait`, **57** `futex_wake` — in the kernel, in the `userlib`
> mirror, in `docs/syscall-abi.md`, and in the plan's table (§10). The
> numbers are **fixed by D-15**; do not renumber, do not reorder, do not
> take any other number from the block.
>
> The slice also carries **three standing obligations** that are bound to it
> by decisions, not by choice:
>
> 1. **The FS-base MSR publication** (§4) — the Merom has **no `FSGSBASE`
>    instructions**, so the kernel publishes each thread's FS base through
>    **`wrmsr` to `IA32_FS_BASE` (`0xC000_0100`)**, replacing today's
>    blanket *zeroing* of FS/GS on every user entry
>    (`kernel/src/userland/sched.rs:563-568`, `:1088`). This is the
>    roadmap's UAL-8 row: *"stop clearing FS/GS for threads that own an FS
>    base — the GPUI prerequisite."*
> 2. **The `"singlethread": true` removal** (§8.1) — a **gated obligation**
>    of the UAL-8 roadmap row: the temporary target-spec flag at
>    `user/stdpal/targets/x86_64-reemplazo-user.json:19` must be **removed
>    in S2**, with its gate.
> 3. **D-26's deferred C7.2 *shell* half** (§9) — the shell's poll loop
>    (`user/shell/src/main.rs:64-89`) is converted to sleep instead of
>    spin, exactly as the desktop's already is. **No slice may claim
>    "C7.2 is done" until both halves are converted** — the desktop half
>    landed with D5a, the shell half is this slice's.
>
> **The order is settled by D-18/D-24:**
> **D4 → UAL-6 → D5a + UAL-7 → D6 + UAL-8 → D5b → D7/UAL-9.**
> D5b (**45**–**51**) has **not** landed and this slice must **not** assume
> it (§1.4). D7/UAL-9 (**58**–**60**) is not this slice.

---

## 0. What this milestone is, and what it is not

**It is** six syscalls that give ring-3 code a real thread model:

- a **thread** created inside the calling process, with its own user stack,
  its own FS base, and its own kernel stack;
- a **join** that reaps a thread's exit code exactly once;
- an **exit** that ends the calling thread — and the process when it is the
  last one;
- a **TLS base publication** (`tls_set` → FS base) that survives context
  switches;
- a **futex** — the blocking primitive `std`'s `Mutex`, `Condvar`, `RwLock`,
  `Once` and `Parker` are all built from upstream — with wait and wake.

…landed in the kernel, mirrored in `userlib`, documented in
`docs/syscall-abi.md`, wired into the patched upstream `std` as the S2
backends (§8), and proved from **two directions** in one change: the `std`
side (a `thread-harness` host harness over a fake kernel, §8.5) and the
ring-3 side (a two-thread proof in the `smoke-user` chain, §12.2).

**It is not** the rest of the `std` port. D5b (**45**–**51**:
`random_bytes`, `fs_seek`, `fs_truncate`, `fs_unlink`, `fs_rename`,
`proc_args`, `mem_map_aligned`) is **not** this slice — do not implement
those numbers, and do not take them. D7/UAL-9 (**58**–**60**:
`spawn_path`, `wait_any`, `pipe_create`) is not this slice.

**It is not** a change to the live ABI's *existing* numbers: the live ABI
keeps every number it has and this slice adds **52**–**57**. The block
**40–60** is D-15's; take numbers from that table, never invent one.

**It is not** a scheduler rewrite. The threading model is **proposed, not
decided** (§3): this packet recommends the **cooperative** model and the
operator ratifies the choice before implementation. Neither option turns
the scheduler into an SMP scheduler — the kernel is single-core, the APs
are never started, and no part of this slice changes that.

**It is not** a heap growth. Per-thread kernel stacks are **allocated from
the existing 16 MiB kernel heap** (`kernel/src/heap.rs:44`) under the D-25
discipline: checked allocation, bounded counts, a compile-time tie between
the thread budget and `HEAP_BYTES` (§5.2).

---

## 1. Preconditions — what must land first

### 1.1 D1, D1b, D4 — landed

`78e8196` (D1) raised `MAX_LIVE_PAGES` to **96**, `MAX_PAGES_PER_MAPPING`
to **96**, `MAX_LIVE_VMAS` to **38** and `MAX_WINDOW_SPAN` to **4 MiB**.
`cd295cb` + `752af2b` (D1b and its fix) bounded the surface band at
**16 MiB** with a monotone high-water mark and rebuilt the kernel
stack-budget guard on **every** reachable per-PID chain
(`mmpolicy/tests/std_caps.rs:264` — the method this slice must extend, §6).
`ab6869b` + `b30ae5b` (D4, verified) gave the patched `std` a
mapping-backed `GlobalAlloc`.

**D4 is load-bearing here**: a `std` thread's stack and TLS blocks are
allocated through the allocator, which is D4's `sys_mmap` path. If D4 had
not landed, **STOP and report** (§15 item 1).

### 1.2 D5a + UAL-7 — the clocks — must land first

The three clocks (**42** `clock_monotonic`, **43** `clock_realtime`, **44**
`clock_sleep`) are this slice's **timing substrate**:

- **`futex_wait`'s optional timeout is an absolute deadline in the
  monotonic epoch** — the same units and the same epoch as
  `clock_monotonic` (packet 35 §3.4's shared-base rule). The kernel's park
  loop reads **`clock::now_ns()`** (D5a's §4.2 base — `kernel/src/clock.rs`
  has only `now_ms()` today; `now_ns` is D5a's addition), never a second
  monotonic source.
- **`std`'s futex timeout is chunked** exactly like D5a's `thread::sleep`
  (packet 35 §6.4): a `Duration` beyond `MAX_SLEEP_NS` (60 s) is split into
  ≤ 60 s absolute-deadline pieces, each a fresh `clock_monotonic()` reading.
- The shared **seam** module `std/src/sys/reemplazo.rs` and the shared
  trampoline are **D5a's `0006` creations** (§8.3); this slice's patch
  re-points them, never redefines them.

**If D5a + UAL-7 has not landed, STOP and report** (§15 item 1). Its packet
is `docs/agent-briefs/35-std-d5a-ual7-clocks.md`; its ABI consequence is
that the live surface at this slice's start is **contiguous `0..=44`**
(**45 numbers**) — D-24's shape — and after this slice it is **contiguous
`0..=57`** (**58 numbers**), the shape §10 must produce.

### 1.3 UAL-6 — landed

**40**/`gfx_event_read` and **41**/`gfx_wait_event` are live
(`2e32c44`/`dc2a7b8`/`07cc21e` + `8d9ba23`). Two things carry over:

- **The bounded park loop is prior art**: `gfx_event.rs`'s
  `sys_wait_event` (`kernel/src/userland/gfx_event.rs:243-262`) loops
  *now → pump → deadline check → `power::idle_syscall()`* with a
  saturating absolute deadline. `futex_wait`'s park loop is that shape plus
  a wake flag and a thread switch (§5.4) — not a new invention.
- **The ABI doc's row-40/41 notes** document the kernel-side park honestly
  ("no other process is scheduled during this bounded kernel-side wait").
  This slice's rows must be equally honest about what a thread park does
  and does not schedule (§5.4).

### 1.4 What must **not** be assumed

- **Not** that D5b landed. It has not, and **D6 needs nothing from D5b**:
  - thread and TLS memory comes from **`mmap` (31)**, not from
    `mem_map_aligned` (51) — every allocation here is page-aligned by
    construction (stacks, TLS blocks) or heap-shaped (std's allocator), so
    51's sub-page-alignment service is irrelevant to S2;
  - `futex_wait`'s timeout comes from **42/44**, not from any D5b number;
  - nothing in S2 consumes `random_bytes` (45), the fs calls (46–49) or
    `proc_args` (50). HashMap's `RandomState` stays fail-loud (D3b's
    aborting backend) until D5b — that is recorded, not this slice's defect.
  State this in the commit message: **D6 was implemented without D5b.**
- **Not** that the kernel has a `Blocked`-state scheduler. It does not:
  `sched::block`/`sched::unblock` exist with **no callers**
  (`kernel/src/userland/sched.rs:461-484`), and `schedule` forces the old
  pid back to `Running` when nobody else is ready
  (`kernel/src/userland/sched.rs:536-543`). This slice does **not** wire
  the `Blocked` state (§3); it threads *inside* the process while the
  process-level park machinery stays exactly what D-22 ratified.
- **Not** that the tick can preempt a thread *inside a syscall*. It cannot:
  `pit::on_tick` returns early for a ring-0 frame
  (`kernel/src/pit.rs:65-68`) and a syscall frame *is* ring 0. The tick
  **counter** still advances (`kernel/src/idt.rs:398` calls `pit::tick()`
  before the gate) — the same fact packet 35's §4.3 depends on, and the
  fact that makes the futex park's bounded polls work.
- **Not** that the kernel uses GS for per-CPU data. **It does not** —
  see §4.1, which states what the code actually does today.
- **Not** that `std::thread`'s PAL surface is the old
  `(stack, Box<dyn FnOnce()>)` shape. The pinned nightly passes
  **`Box<ThreadInit>`** (`library/std/src/thread/lifecycle.rs` builds
  `ThreadInit { handle, rust_start }` and calls
  `imp::Thread::new(stack_size, init)`); the backend's entry trampoline
  must call **`init.init()`**, then the returned `rust_start`, then the
  TLS destructors (§8.4). §8.4 is built around this shape.
- **Not** that `"max-threads": 1` is a legal target field. It is not:
  `user/stdpal/probe-max-threads.sh` proved rustc rejects it as an
  *unknown field* and that **`singlethread`** is the only field that
  removes `target_has_threads` (the plan's §5.4). Do not add
  `max-threads` in this slice; the field this slice **removes** is
  `singlethread` (§8.1).

---

## 2. The syscall contract

All six numbers come from **D-15**'s canonical table
(`91-decisions-ledger.md`). The consumers named in the plan's §4 table
(`docs/std-port-plan.md:223-228`) are repeated here; **do not renumber, do
not reorder**.

| # | name | kernel signature | returns |
|---|---|---|---|
| **52** | `thread_create` | `thread_create(entry: u64, arg: u64, stack_top: u64, tls: u64) -> tid` | the new thread's tid (**> 0**), or a negative errno |
| **53** | `thread_join` | `thread_join(tid: u32, code_out: *mut i64) -> i64` | `0`, or a negative errno |
| **54** | `thread_exit` | `thread_exit(code: i64) -> !` | never returns to the calling thread |
| **55** | `tls_set` | `tls_set(base: u64) -> i64` | `0`, or a negative errno |
| **56** | `futex_wait` | `futex_wait(uaddr: *mut u32, expected: u32, timeout_ns: u64) -> i64` | `0` (woken or value changed), or a negative errno |
| **57** | `futex_wake` | `futex_wake(uaddr: *const u32, count: u32) -> i64` | the number of threads woken (**≥ 0**), or a negative errno |

### 2.1 `thread_create` (52)

- Creates one thread **inside the calling process**: same CR3, same VMA
  list, same mmap/heap budget, same fds, same IPC inbox; its **own**
  kernel stack (§5.2), its **own** user stack pointer (the caller provides
  `stack_top`), its **own** FS base (`tls`), its **own** FPU image, and its
  **own** tid.
- `entry` is the thread's first RIP — a **user virtual address inside the
  calling process's executable image** (validated against the process's
  VMA list like any other user pointer; a kernel-range entry is `EINVAL`).
- `arg` is passed to the thread in **`rdi`** on entry (SysV's first
  argument register), so a user trampoline reads its parameter without a
  second ABI.
- `stack_top` is the **top** (one-past-end) of the caller-allocated user
  stack. The caller allocates it (in the `std` backend, via the allocator
  → `mmap` 31). Validation: 16-byte aligned, at least **one page**
  (`4096` bytes) below `stack_top` must be inside a live
  `RegionKind::Stack`/anonymous mapping of the calling process (§5.3),
  and the whole range must be below `USER_END`. Failures are `EINVAL`
  (misaligned, too small) or `EFAULT` (unmapped).
- `tls` is the thread's **initial FS base** (§4). Validation: 16-byte
  aligned, non-zero, inside `[USER_BASE, USER_END)`
  (`kernel/src/memory.rs:389-391`). A value of **0 is refused with
  `EINVAL`** — a thread without a TLS base cannot run `thread_local!` and
  must not be created half-configured (§16, decision PD-5). The kernel
  writes the MSR **before the thread's first instruction runs** (§4.3).
- **The kernel never calls `load::load` or `elf::parse` on this path.** A
  thread is not a process: there is no ELF load, no new CR3, no argv
  block. This is the exact trap the D1b cross-review measured — a
  `thread_create → load → elf::parse` chain would measure like the spawn
  chain (8,760 B = 53.47 % of the 16 KiB stack before D1b's fix) and
  **STOP 6 fires** (§6). The enumeration pin in §6.3 turns any such call
  site red at host-test time.
- The new thread does **not run** at creation time. Like `NR_SPAWN`'s
  child ("starts `Ready` but nothing runs until this process calls
  `yield_now`"), the thread becomes runnable in its process's thread ring
  and first runs when the current thread parks, yields at a syscall, or
  the process is tick-preempted and resumed (§3, §5.4).
- Returns the **tid**, a process-local monotonically increasing identifier
  (§16, decision PD-4). A negative return is an errno.

### 2.2 `thread_join` (53)

- Blocks the **calling thread** until the thread named by `tid` exits, then
  writes the exiting thread's exit code through `code_out` and reaps the
  thread (its kernel stack is freed; its slot is closed).
- **Ownership is structural.** The tid is looked up **only in the calling
  process's own thread table** — a "foreign" tid (another process's) is
  not representable and is `EINVAL` before any other check.
- Error cases: `EINVAL` for an unknown tid, for an **already-reaped** tid
  (a thread can be joined exactly once — the `waitpid` model,
  `kernel/src/userland/spawn.rs:102-106`), and for **joining the calling
  thread itself** (a guaranteed deadlock; fail closed).
- Joining a thread that is still **running** parks the caller in the same
  park machinery as `futex_wait` (§5.4) — with **no timeout**: the join is
  woken by the target's exit. A single-threaded process that joins itself
  is refused by the self-join rule above; a process whose only other
  thread exited **before** the join returns immediately with the stored
  exit code (the exited-unreaped case), so join never waits on a thread
  that can never run again.
- `code_out` is validated as a writable 4-byte user location
  (`userptr::validate_write`, `kernel/src/userland/userptr.rs:263`); an
  invalid pointer is `EFAULT` **and the exit code stays stored** (the
  thread remains joinable — a failed reap attempt must not consume it).

### 2.3 `thread_exit` (54)

- Terminates the **calling thread**: its kernel stack is freed, its TCB is
  marked exited with `code`, and its join-waiter (if any) is made
  runnable. Control never returns to the calling thread.
- **The last live thread's exit is the process's exit.** If the exiting
  thread is the last live one, `thread_exit` takes the process-exit path —
  the same `EXIT_HOOK` / `sched::exit_current` shape as `NR_EXIT`
  (`kernel/src/userland/syscall.rs:219-231`,
  `kernel/src/userland/mod.rs:45-58`) — so the marker
  `syscall: exit(code) -> back to idle` and `USER_RETURN_OK` semantics are
  unchanged for a process that ends via its last thread.
- Teardown order is D-7's rule (every termination publishes `Exited`
  through one helper): thread teardown first drains the thread's own
  kernel stack (freed) and FS base (dropped with the TCB), then the
  process-level `publish_exited` path runs **only** in the last-thread
  case (§5.6).

### 2.4 `tls_set` (55)

- Sets the **calling thread's** FS base to `base` and writes it to
  `IA32_FS_BASE` immediately (§4.3), then records it in the thread's TCB
  so every later context switch restores the same value.
- Validation (all `EINVAL`): `base == 0`; `base % 16 != 0`; `base` outside
  `[USER_BASE, USER_END)` (§16, decision PD-5). A value that passes
  validation is written; **a rejected value leaves both the MSR and the
  TCB untouched** (fail closed — a half-updated TLS base is the exact
  corruption §4.5's mutation proves fatal).
- `tls_set` from the **process's main context** (the thread that ran
  `main`) is legal: it converts the main context into a TLS-carrying
  thread. Its base lands in the PCB-level TCB (§5.2), and the context
  switch honors it like any other thread's.

### 2.5 `futex_wait` (56)

- Atomically-ish wait on a user word: the kernel reads `*uaddr`
  (through `userptr` validation, 4 bytes) and, **if it differs from
  `expected`, returns `0` immediately** — the upstream contract is
  *"Returns directly if the futex doesn't hold the expected value"*
  (`sys/sync/futex/unix.rs:23-33` in the pinned tree; the PAL maps "return
  directly" to `true`). This is the fast path, and it is what makes the
  wake ordering race-free without a kernel-side lock held across the read.
- Otherwise the calling thread **parks** (§5.4) until: (a)
  `futex_wake` on the same address wakes it (returns `0`), (b) the
  optional timeout expires (returns **`-11` `EAGAIN`** — the timed-out
  marker; `EAGAIN` is already in the ABI's errno table,
  `docs/syscall-abi.md:273`), or (c) the process is killed (the park is
  abandoned with the process).
- `timeout_ns == 0` means **wait indefinitely** (Linux's NULL timespec).
  There is **no** upper cap on `timeout_ns` — unlike `clock_sleep`, the
  park does **not** hold the machine: the park loop switches to other
  runnable threads of the process (§5.4), and the §5.4 no-progress rule
  refuses the one case that would park forever (no other runnable thread
  and no timeout). The deadline is `clock::now_ns()`'s epoch — **42**'s
  base, saturated on add.
- Error cases: `EFAULT` — `uaddr` fails 4-byte read validation; `EINVAL` —
  the no-progress rule fires (§5.4); `EAGAIN` — the timeout expired.

### 2.6 `futex_wake` (57)

- Wakes up to `count` threads parked on `uaddr` **in the calling process**
  (futexes are per-address-space, exactly like Linux; the tid table is
  process-local so cross-process aliasing is structurally impossible).
  Returns the number actually woken (0 if nobody waited).
- `count == 0` is `EINVAL` (upstream's `futex_wake_all` passes `i32::MAX`;
  the PAL wrapper for wake-all uses `count = u32::MAX`, which the kernel
  clamps to "all waiters on this address").
- `uaddr` must pass 4-byte **read** validation (`EFAULT` otherwise) — the
  kernel never reads or writes the word on this path, but the address must
  be one the process could read, so a kernel pointer can never be used as
  a wake channel.

### 2.7 The errno set

Use the kernel's existing values (`kernel/src/userland/syscall.rs:50-55`,
plus `net.rs`'s `EAGAIN = -11` and `spawn.rs`'s `EBUSY = -16`):
`EINVAL` (-1), `EFAULT` (-2), `EAGAIN` (-11), `ENOMEM` (-12), `EPERM`
(-13), `ENOSYS` (-38). **Do not invent a new errno for this slice.**
`EAGAIN` is the only addition to the dispatch table's *uses* — it is
already defined, already mirrored (`userlib/src/lib.rs:118`), and already
documented (`docs/syscall-abi.md:273`); §10 adds it to rows 56's failure
column and nothing else. `EBUSY` stays frozen to `waitpid`'s meaning.

- `thread_create` — `EINVAL` (entry/tls/stack malformed), `EFAULT`
  (stack range unmapped), `EAGAIN` (thread table full, or the kernel-heap
  stack allocation failed), `ENOMEM` (the process's page/VMA budget
  refuses the caller's *own* stack allocation — the allocation happens in
  userland first, so the kernel itself returns `EAGAIN`/`EINVAL`, never
  `ENOMEM`, for thread state).
- `thread_join` — `EINVAL` (unknown/self/already-reaped tid), `EFAULT`
  (bad `code_out`).
- `thread_exit` — never returns; no errno.
- `tls_set` — `EINVAL` only.
- `futex_wait` — `EFAULT`, `EINVAL` (no-progress rule), `EAGAIN`
  (timeout).
- `futex_wake` — `EFAULT`, `EINVAL` (`count == 0`).
- All six — `ENOSYS` if dispatched on a kernel whose thread module is
  absent (the chain's `unwrap_or(ENOSYS)` tail; unreachable after this
  slice).

---

## 3. The threading model — **PROPOSED, not decided** (operator gate)

This choice changes the whole slice: the park loop, the tick's role, the
stack budget, and the review surface. Both options are laid out with their
real costs; **the packet recommends the cooperative model** and §16 puts
the choice to the operator as **PD-1**. The implementer must not start
before the choice is ratified — and if the operator picks the other
option, §3.3 states what changes.

### 3.1 Option A — **cooperative threads inside the process** (recommended)

Threads switch at **explicit points**: a thread parks in
`futex_wait`/`thread_join`, or exits, or the process-level tick preempts
the whole process. There is **no timer-driven thread switch**: the PIT
tick keeps doing exactly what it does today (process-level preemption
through `NEED_RESCHED` → `schedule`), and thread-level scheduling happens
**inside the parking syscall**, in the park loop (§5.4).

- **Mechanics.** `futex_wait`/`thread_join` park the calling thread the
  way `clock_sleep` parks the process (D-22): the syscall handler loops
  *check → switch-if-someone-else-can-run → `idle_syscall()`*. Each park
  iteration offers the CPU to the next runnable **thread of the same
  process** by returning that thread's saved frame through the existing
  `dispatch_resume` handshake (the same mechanism `NR_YIELD` already
  uses, `kernel/src/userland/syscall.rs:104`, `:237-250`). When the waker
  (or the join target's exit) marks the parked thread runnable, some later
  park/yield point hands the CPU back to it.
- **What runs during a park.** Only threads of the **same process**.
  Other processes are *not* scheduled by the park (the park is inside one
  process's syscall). The process-level scheduler is untouched: a tick
  preempts the whole multi-threaded process exactly as it preempts a
  single-threaded one today, and the PCB's `saved_context` simply holds
  *whichever* thread's frame was interrupted.
- **Costs.** No change to `pit.rs`, `idt.rs`, or the process scheduler's
  state machine (`sched.rs`). The new code is one new kernel module
  (§5.1) plus TCB plumbing. A CPU-bound spawned thread that never makes a
  syscall starves its siblings until it parks, yields, or the tick
  preempts the process — a real limitation, stated in the ABI doc (§10)
  and acceptable for `std`'s actual workloads (blocking I/O, joins,
  mutex-guarded sections are all syscall-parked shapes).
- **What it does NOT buy.** Parallelism — the kernel is single-core and
  stays so. Threads interleave, they never overlap. On this target (2C/2T
  Merom, APs never started) that is the hardware's shape, not the
  model's.

### 3.2 Option B — **preemptive threads** (timer-driven thread switch)

The tick would drive thread-level switches: `pit::on_tick` would need to
recognize "the current frame belongs to a multi-threaded process and a
thread quantum expired", latch a **thread-level** reschedule, and the
switch would run at the safe point.

- **Costs, concretely.** (1) `pit.rs`'s ring-0 gate
  (`kernel/src/pit.rs:65-68`) becomes conditional — the exact interrupt
  path whose first review of packet 35 proved unimplementable to touch
  naively (F1-3: a deadline scan placed in the tick hook never executes
  while a thread is inside a syscall, because a syscall frame *is* ring
  0). (2) Every thread needs its quantum accounted per-TCB, and the
  "no other runnable task" case needs the same fix D-22 documented as
  unwired (`schedule` forcing the old pid back to `Running`). (3) The
  stack budget grows: an IRQ can now land on **any** thread's kernel
  stack mid-syscall, so every thread chain must be measured with the IRQ
  entry term, and the §6 enumeration roughly doubles its row count.
  (4) The review surface widens from "one park loop" to "the interrupt
  path".
- **What it buys.** A CPU-bound thread no longer starves its siblings
  between syscalls. That is the whole delta.
- **Why not now.** The kernel is single-core, so preemption buys
  *responsiveness*, not throughput; `std`'s ring-3 consumers (the desktop,
  the GPUI-shaped API, the AI client) are syscall-shaped loops, not
  spin-heavy compute. The cooperative model keeps the interrupt path
  untouched — the property packet 35's failed review taught this repository
  to protect.

### 3.3 If the operator picks Option B

The §5 design is unchanged (TCBs, per-thread kernel stacks, FS-base
publication, the futex table); what changes is **where the switch
happens** and the gates: §6's enumeration gains IRQ-entry variants of
every thread chain, §12's mutation list gains a tick-driven
starvation-guard mutation, and §15 gains a STOP item for any change to
`pit.rs`/`idt.rs` that alters the ring-0 gate without a measured
per-PID-chain proof. Say so in the milestone report if it happens.

---

## 4. The FS-base MSR publication — the hard hardware constraint

### 4.1 What the kernel does today (verified against the tree, not assumed)

- **GS carries nothing.** The kernel does **not** use GS for per-CPU data:
  there is **no `swapgs` anywhere** in the kernel (grep across `kernel/`
  finds none), the interrupt path never touches GS, and the boot path sets
  the GS *selector* to the flat kernel data selector `0x10`
  (`kernel/src/entry.S:138`) with **GS.base = 0**. The task of keeping it
  zero belongs to `idt::clear_fs_gs`.
- **`clear_fs_gs` zeroes BOTH bases before every user entry.**
  `kernel/src/idt.rs:294-322` writes `0` to **`0xC000_0100` (FS.base)** and
  **`0xC000_0101` (GS.base)** with `wrmsr`, and it is called from exactly
  two sites: `schedule` before resuming a user context
  (`kernel/src/userland/sched.rs:563-568`, gated on
  `p.user_entry != 0`) and `enter_user` before a process's first `iretq`
  into ring 3 (`kernel/src/userland/sched.rs:1088`). Its doc comment says
  so: *"iretq does not restore FS/GS, so a kernel TLS value would
  otherwise leak into user code … the scheduler may zero them too if a
  future milestone uses FS for user TLS."* **This slice is that future
  milestone.**
- **Consequence.** FS is free to be the user TLS base, and the *only*
  thing standing in the way is the blanket zeroing above. The change is
  surgical: replace "write 0" with "write the thread's base", everywhere
  the kernel publishes a user context's FS base.

### 4.2 The hardware facts (Merom, family 6 model 15)

- **No `FSGSBASE` instructions.** `RDFSBASE`/`RDGSBASE`/`WRFSBASE`/
  `WRGSBASE` arrived with the Ivy Bridge/Haswell generation and require
  `CR4.FSGSBASE`; the Merom's CPUID leaf 7 does not report the feature and
  the repository's ISA contract is x86-64-v1 regardless (D-10). Ring 3
  therefore **cannot** read or write its own FS base, and ring 0 must not
  assume the instructions exist.
- **The only way to set FS.base is `wrmsr` to `IA32_FS_BASE`
  (`0xC000_0100`) from ring 0.** The MSRs are architectural in long mode —
  the kernel already writes both today (`kernel/src/idt.rs:302-322`),
  which is itself the existence proof under QEMU; real-hardware
  validation of that write is an operator-lane item (§12.3), as it is for
  every driver.
- **FS base is per-thread state, not per-process.** Every thread that owns
  a TLS block owns a different base. **A context switch that does not
  reload it corrupts every thread**: after a switch away and back, a
  stale base makes `thread_local!` reads land in another thread's block —
  silent data corruption, the worst failure shape this repository knows.
  This is why the restore path (§4.4) is a **must**, not an optimization.

### 4.3 The write path

One writer, one helper, next to the existing one:

```rust
// kernel/src/idt.rs — beside clear_fs_gs (which this slice RETIRES for the
// user-context sites; see §4.4).
/// Publish `value` as the current context's FS base (`IA32_FS_BASE`).
///
/// # Safety
/// Ring-0 only, as `clear_fs_gs`. `value` must have been validated by the
/// caller (`tls_set`/`thread_create`: 16-aligned, non-zero, inside the
/// user range) or be 0 (the "no TLS" value PID0 and kernel resumes use).
pub unsafe fn set_fs_base(value: u64) {
    // SAFETY: `wrmsr` is ring-0 only; single core, called with IF=0 from
    // the scheduler / thread paths, exactly like `clear_fs_gs`. ECX/EAX/EDX
    // are explicitly listed so the compiler cannot reuse stale values.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") 0xC000_0100u32, // IA32_FS_BASE
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nostack, preserves_flags)
        );
    }
}
```

- **Where in the creation path:** `thread_create` (52) validates `tls`
  (§2.1) and calls `set_fs_base(tls)` **before** the new thread can ever
  run — concretely, the value is stored in the new TCB at creation, and
  the first context switch *into* the thread performs the write (§4.4);
  if the creating thread parks immediately after creation and the switch
  happens inside the park loop, the write happens there. Either way the
  invariant is: **the MSR never carries a stale base when a user context
  runs.**
- **`tls_set` (55) writes immediately** — the calling thread is current,
  so the MSR is live: validate, `set_fs_base(base)`, then store into the
  TCB. The order matters and is the fail-closed order: a rejected value
  (§2.4) touches **neither** the MSR nor the TCB.
- **What happens if the write is not permitted or the MSR is
  unavailable: fail closed.** A `wrmsr` that faults (`#GP`) lands in the
  IDT's ring-0 fault path, which prints `FATAL:` and halts — the kernel
  **never** silently continues with a stale FS base. There is no fallback
  and no retry: on a CPU that cannot write `IA32_FS_BASE`, this design
  cannot be correct, and a loud halt is the honest behavior. (The probe
  question — "should the kernel pre-probe the MSR at boot?" — is §16
  PD-6; the recommendation is **no probe**: the first write is the probe,
  and it happens before any user TLS exists.)
- **The kernel itself never relies on FS.** Verified: no kernel code
  uses FS-relative addressing (no `swapgs`, no FS-based per-CPU area, the
  kernel's own TLS does not exist). If a future slice introduces one, it
  must first restore the *kernel's own* base at every ring-0 entry — a
  `swapgs`-shaped change with its own review. Out of scope here; recorded
  so nobody assumes the absence is accidental.

### 4.4 The restore path — every site, enumerated

The rule: **every site that resumes a user context writes that thread's
base; every site that resumes a kernel context writes 0.** The TCB (or the
PCB, for the main context) is the single source of truth — the kernel is
the only writer of the MSR, so no `rdmsr` is ever needed.

| Resume site | What it must write |
|---|---|
| `schedule` → user context (the old `clear_fs_gs` call, `sched.rs:563-568`) | the incoming thread's base from its TCB (0 when the thread owns none — today's behavior preserved) |
| `enter_user` → first entry (`sched.rs:1088`) | the entry context's base (0 for a non-TLS process — unchanged; the TCB's value for a `tls_set` main context) |
| the thread park loop's switch (§5.4) | the incoming thread's base from its TCB |
| `fault_proof_resume` → PID0 (ring 0, `sched.rs:799-829`) | **0** — a kernel resume must not inherit a user TLS base |
| `on_user_fault` → PID0 (`sched.rs:998-1036`) | **0** — same rule |
| `exit_current` → the hito-2 proofs → PID0 (`sched.rs:622-697`) | **0** whenever control returns to a kernel context (the proof paths' `install_context(s, 0)` calls gain the FS write) |

- `clear_fs_gs` **remains** for the GS half (its GS write is still correct
  and required) but its FS write is **replaced** by the per-context value
  at the user-context sites; the kernel-context sites keep writing 0 to
  both. The helper's name and doc comment must be updated to say what it
  now means, or it should be split (`clear_gs` + `set_fs_base`) — the
  implementer picks one shape and the review checks that **no user-context
  resume site still writes a hard 0 to FS**.
- **Thread exit** (54) drops the exiting thread's base with its TCB; the
  next switch writes the next context's base. There is no window where a
  dead thread's base survives: the only CPU state that matters is the MSR,
  and it is rewritten at every resume before user code runs.
- **Kill/fault teardown:** `on_user_fault` and `terminate` kill the whole
  process (threads included); the resume to PID0 writes 0. A
  half-torn-down thread can never be resumed because its TCB is marked
  exited and the picker skips exited threads.

### 4.5 Why the mutation proof matters

§12.4's mutation M4 makes `schedule` skip the FS write for TCB-carrying
threads; the two-thread ring-3 proof (§12.2) must go **red** because
thread A's `thread_local` value reads as thread B's after a park/wake
cycle. That mutation is **bounded** (the kernel keeps running; the test's
assertion fails; the lane exits 1) — it is the §12 discipline's shape, and
it is the only thing that proves the §4.4 table is complete rather than
plausible.

---

## 5. The kernel side

### 5.1 Where the code lives

- **One new module**: `kernel/src/userland/thread.rs`, holding the six
  `NR_THREAD_*` constants (52–57, mirrored in `userlib`), the TCB table,
  and the handlers. It is chained into `dispatch_inner` **as an inline
  block, not through the fallthrough chain** — `futex_wait`,
  `thread_join` and `thread_exit` can hand back a **different frame**
  (the park loop's thread switch), and the fallthrough chain's
  `Option<i64>` shape cannot express that. The `NR_YIELD` arm is the
  precedent (`kernel/src/userland/syscall.rs:104`):

  ```text
  // dispatch_inner's match gains, after the NR_YIELD arm's shape:
  n @ (NR_THREAD_CREATE | NR_THREAD_JOIN | NR_THREAD_EXIT
      | NR_TLS_SET | NR_FUTEX_WAIT | NR_FUTEX_WAKE) =>
      thread::dispatch_thread(n, frame),   // returns (i64, *mut Frame)
  ```

- The two `mod` lines go in `kernel/src/userland/mod.rs` (the D-28 lesson:
  `mod.rs` and `syscall.rs` are shared files — the implementer sequences
  this slice's edits the same way every recent slice has).
- `userlib/src/lib.rs` gains the six constants and the six wrappers (§7).
- `docs/syscall-abi.md` gains the six rows (§10).

### 5.2 Thread state and the per-thread kernel stack

- **The TCB table is a bounded static**, mirroring `CHILDREN`'s shape
  (`kernel/src/userland/spawn.rs:106`): a flat
  `[Tcb; MAX_THREADS]` array, `MAX_THREADS = MAX_PROCS * MAX_THREADS_PER_PROC`
  (both constants defined once in `thread.rs`), each entry:

  ```text
  struct Tcb {
      pid: u32,          // owning process; 0 = free slot
      tid: u32,          // process-local, monotonically increasing (PD-4)
      state: u8,         // Runnable / Parked / Exited / Reaped
      exit_code: i64,
      saved_frame: *mut Frame,
      kernel_stack_top: u64,
      fs_base: u64,      // §4; the single source of truth for the MSR
      fpu: FpuState,     // per-thread fxsave image (process.rs:35-37's type)
      futex_addr: u64,   // the parked address, when Parked
      deadline_ns: i64,  // the park deadline, or -1 for none
  }
  ```

- **Per-thread kernel stacks come from the kernel heap, not from a static
  array.** One 16 KiB stack per thread, `KERNEL_STACK_SIZE`
  (`kernel/src/userland/process.rs:46`), allocated with
  `alloc::alloc::alloc` at 16-byte alignment under the heap's IRQ-aware
  lock (`kernel/src/heap.rs`), freed with `dealloc` on reap and on process
  teardown. A null return is **`EAGAIN`**, never a panic — the D-25
  discipline (checked allocation, no growth of the heap, the feature fits
  the budget it was given).
- **The budget is compile-time tied to the heap**, D-25's shape:

  ```rust
  const _: () = assert!(
      (MAX_THREADS_PER_PROC * KERNEL_STACK_SIZE) as u64 <= crate::heap::HEAP_BYTES / 4
  );
  ```

  With `MAX_THREADS_PER_PROC = 4` (PD-2) that is 64 KiB worst-case per
  process against a 4 MiB quarter-share — trivially satisfied today, and
  the assert makes any future change re-derive it.
- **A thread's user stack and TLS block are *user* allocations** made by
  the caller (in `std`, via D4's allocator → `mmap` 31), charged against
  the process's existing caps: `MAX_LIVE_VMAS = 38`, `MAX_LIVE_PAGES =
  96` (D-19/D-1). The budget math a `std` program actually needs:
  loader + stack (**12** pages, `mmpolicy/tests/std_caps.rs:107`) +
  **4 threads × 16 pages** (the upstream `DEFAULT_MIN_STACK_SIZE` is
  **64 KiB**, `sys/thread/unsupported.rs:19` — 16 pages each) + one
  8-page runtime peak = **84 ≤ 96**. §6's `std_caps` extension pins this
  arithmetic; if a future default stack size breaks it, that is a new
  measurement, not a quiet cap bump.
- **PID0 and pre-thread processes have no TCB.** The main context's
  `fs_base` lives in the PCB (`Process` gains one field, `fs_base: u64`,
  default 0 — §4.4's table covers it); a process with zero spawned
  threads behaves exactly as today.

### 5.3 Validation surfaces

Every user pointer and address passes through the existing contract
(`docs/syscall-abi.md` §6, `kernel/src/userland/userptr.rs`):

- `thread_create`: `stack_top` (16-aligned; the page below it must be a
  live mapping — `userptr::validate_read(stack_top - 4096, 1)` is the
  cheap probe; the full range is the caller's contract, as with `mmap`),
  `entry` (read-validate 1 byte — it must be inside the image),
  `tls` (the §2.1 range check, not a `userptr` check).
- `thread_join`: `code_out` writable 4 bytes.
- `futex_wait`/`futex_wake`: `uaddr` readable 4 bytes.
- `tls_set`: the range check only.
- **No user pointer is ever dereferenced without passing through
  `userptr`** — the futex word is read through the validated mapping the
  same way `gfx_event_read` writes its record.

### 5.4 The park loop — the one new loop, and its no-progress rule

`futex_wait` and `thread_join` park with the same loop; `thread_exit` and
`futex_wake` never park. The loop, in one shape:

```text
park(tc, predicate, deadline_ns):
  loop {
      if predicate()                      -> return ok        // woken / target exited
      if value-changed (futex only)       -> return ok        // §2.5's fast path
      if deadline_ns >= 0 && now_ns() >= deadline_ns
                                          -> return EAGAIN
      next = pick_runnable_sibling(tc)    // another Runnable thread of this process
      if next is Some:
          save tc's frame; set tc Parked
          install next: TSS.RSP0 = next.kernel_stack_top,
                        fxrstor(next.fpu), set_fs_base(next.fs_base)   // §4.4
          return switch(next.saved_frame) // the dispatch_resume handshake
      if no sibling and deadline_ns < 0   -> return EINVAL    // the no-progress rule
      idle_syscall()                      // sti; hlt; cli — ≤ 10 ms, IF discipline as D-22
  }
```

- **The no-progress rule is the fail-closed heart.** A thread that waits
  forever with no timeout **and** no sibling that could ever wake it would
  park the machine permanently — the shell could never run to kill it,
  because the park loop never returns to PID0. The rule refuses exactly
  that shape with `EINVAL`: *an infinite futex wait or join is only legal
  when another runnable thread of the same process exists (or a sibling
  becomes runnable later — the loop re-checks every iteration; a sibling
  that parks itself re-enters the pick).* A join on a live sibling always
  has one (the target). A `futex_wait` from the only thread of a process
  with no timeout is a bug in the caller, and the kernel says so loudly
  instead of hanging.
- **The wake path.** `futex_wake` scans the TCB table for
  `Parked && pid == current && futex_addr == uaddr`, flips up to `count`
  of them to `Runnable` (their deadline cleared), and returns the count.
  `thread_exit` marks the exiting TCB `Exited`, stores the code, and
  makes its join-waker (a sibling parked with `futex_addr` = a reserved
  join marker on that tid) runnable. Both wake paths run in ring 0 with
  IF=0 — no locks beyond the module's own critical-section discipline
  (the scheduler's `IrqGuard` shape, `sched.rs:161-186`).
- **What the park does not do**: it does not mark any process `Blocked`
  (D-22's model, unchanged — `sched::block`/`unblock` stay uncalled), it
  does not switch processes, and it does not touch `pit.rs`/`idt.rs`.
  The ABI doc's row notes (§10) must state this as honestly as row 41's
  note does.

### 5.5 The futex table

There is **no separate futex table**: a parked TCB *is* the waiter record
(`futex_addr` + `deadline_ns` in the TCB, §5.2). The table's capacity is
therefore the thread count — bounded by construction, no dynamic memory,
no separate registry to leak. `futex_wake`'s scan is
`O(MAX_THREADS)` under IF=0; at `MAX_THREADS = 32` (PD-2) that is a
bounded, sub-microsecond scan. **Address identity is the user virtual
address** (all waiters share the process's CR3, so VA identity is sound);
a stale *value* is never compared on the wake path (wake is by address,
per §2.6).

### 5.6 Exit, join, and the last-thread rule

- `thread_exit(code)`: free nothing yet (the stack is freed at **reap**,
  so a not-yet-joined exited thread's stack is held — bounded by
  `MAX_THREADS_PER_PROC`, worst case 64 KiB per process); store the code;
  mark `Exited`; wake the joiner; if this was the **last live thread**,
  take the process-exit path (`syscall_hook`'s `NR_EXIT` shape,
  `kernel/src/userland/mod.rs:50-58`: print, `terminate`,
  `sched::exit_current`). The tombstone semantics are `spawn.rs`'s
  `CHILD_EXITED`/`CHILD_REAPED` pair (`kernel/src/userland/spawn.rs:102-106`)
  applied per-thread.
- `thread_join(tid)`: unknown/self/already-reaped → `EINVAL` (§2.2);
  exited-unreaped → reap now (free the stack, mark `Reaped`, write the
  code); running/parked → park until exit (§5.4).
- **Process teardown with live threads**: `publish_exited` /
  `terminate` / `on_user_fault` must free **every** TCB's kernel stack of
  the dying pid and mark them gone, *before* the process-level drain (the
  D-7 order — drain first, then publish). The heap frees are bounded
  (`MAX_THREADS_PER_PROC` iterations).
- **`USER_RETURN_OK` and the smoke chain are untouched**: a process that
  ends via its last thread's `thread_exit` produces the same marker
  sequence as one that ends via `NR_EXIT` (§12.3's regression item).

---

## 6. The kernel stack-budget measurement — the D1b lesson, applied

**This section is a hard-won lesson, and it is a gate, not advice.** D1b's
first fix claimed a stack figure its own cross-review demolished: a real
per-PID chain the proof had *never enumerated* —
`int 0x80 → dispatch_inner → spawn::dispatch_spawn (subq $3160) →
load::load (subq $3880) → elf::parse (792 B)` — measured **8,760 B =
53.47 %** of the 16 KiB per-PID stack, **3,845 B over** the repository's
own **4,915 B (30 %)** threshold. The guard now lives in
`mmpolicy/tests/std_caps.rs::worst_kernel_path_stack_budget_sums_every_reachable_per_pid_chain`
(`mmpolicy/tests/std_caps.rs:264-620`) and enumerates **every** reachable
per-PID chain. **This slice adds new chains; the guard must grow with
them, or STOP 6 (§15) fires on the first honest measurement.**

### 6.1 The method, exactly as the landed guard uses it

1. **Build the release kernel and disassemble it** (the guard's own
   comment, `mmpolicy/tests/std_caps.rs:274-282`):

   ```sh
   cargo build -p kernel --release --target x86_64-unknown-none
   objdump -d --demangle target/x86_64-unknown-none/release/kernel > kernel.dis
   ```

2. **Read each function's prologue frame**: the frame is the prologue's
   `push`es plus **`subq $N, %rsp`** — the `sub` is live across every
   nested call, so a chain sums the `sub`s of **all** frames on the path,
   not a max. A prologue without a `sub` contributes its pushes only.
3. **Enumerate every reachable per-PID chain by walking the call graph
   from the entries**, not by hand-picking. The entries are the three
   the landed guard names (`mmpolicy/tests/std_caps.rs:309-319`): the
   syscall entry (`isr_common + interrupt_dispatch + syscall_hook +
   dispatch_inner`), the IRQ entry (`isr_common + interrupt_dispatch`),
   and the exit entry (`isr_common + interrupt_dispatch + syscall_hook`).
   From each entry, walk every dispatch arm the D6 module adds.
4. **Upper-bound each chain**: per-level return addresses (**8 B per call
   beyond the one already inside the entry term**) plus the **≤ 15 B**
   `andq $-16` alignment slack (`mmpolicy/tests/std_caps.rs:321-341`) —
   the `row()` helper already implements this; new chains reuse it.
5. **Bind the ≤ 30 % rule to the TRUE worst row**: the guard's
   `WORST_PATH_BYTES` max-of-rows and the two compile-time asserts
   (`std_caps.rs:400-430`, `:595-607`) must include the new rows. A new
   chain that is not a row is an unenumerated chain — the exact defect
   the D1b review caught.
6. **Pin the enumeration by call-site counts**, so a new edge turns the
   suite red at host-test time (`std_caps.rs:510-563` is the pattern:
   `count(source, "call-site-string") == N` with a message that names the
   consequence). §6.3 names the counts this slice adds.

### 6.2 The chains D6 adds

The D6 module's handlers are **leaf-shaped by design** — none of them
calls `load`, `elf::parse`, or `mm::publish_process`'s initialize path —
so their chains are short. But "shaped by design" is exactly what the
measurement exists to check. The implementer must:

- **Measure the six new handlers' frames** from the disassembly
  (`sys_thread_create`'s TCB-table scan + frame synthesis; the park loop;
  the wake scan) and add one row per reachable chain:
  `SYSCALL_ENTRY + thread frame` for the create/set/wake arms, and the
  park loop's chain including its **switch tail** (the loop's `install
  next` path adds `set_tss_rsp0` + `fxrstor` + `set_fs_base` frames).
- **Measure the teardown chain**: process death now frees up to
  `MAX_THREADS_PER_PROC` heap stacks — the teardown rows
  (`TEARDOWN_EXIT/FAULT/KILL`, `std_caps.rs:359-378`) gain the thread
  teardown term. If the free loop pushes a row over the threshold, the
  teardown must move its loop body into static scratch the way D1b's
  Design A did for the loader — **report, do not inline a fix silently**
  (§15 item 8).
- **Close the flagged TLS/net unknown.** The landed guard flags it:
  *"a ring-3 TLS dispatch would need its own measurement before it can be
  called bounded"* (`std_caps.rs:616-619`). This slice **is** the ring-3
  TLS dispatch, so the flag becomes a row: measure the
  `tls_set`/`thread_create` chains and remove the flag paragraph's
  thread clause.

### 6.3 The enumeration pins this slice adds

Following the landed pattern (each count names its consequence):

```rust
let kernel_thread = include_str!("../../kernel/src/userland/thread.rs");
assert_eq!(count(kernel_thread, "load::load("), 0,
    "thread_create must never load an ELF (the D1b trap; §2.1)");
assert_eq!(count(kernel_thread, "elf::parse("), 0,
    "thread_create must never parse an ELF");
assert_eq!(count(kernel_thread, "publish_process("), 0,
    "thread paths must not re-initialize a per-PID mm");
assert_eq!(count(kernel_syscall, "thread::dispatch_thread("), 1,
    "the thread dispatch block is one call site; a second is an \
     unenumerated per-PID chain");
```

…plus the measured-frame asserts for every new row, exactly like
`std_caps.rs:566-607`'s block. **The guard must measure the true worst
chain, not a hand-picked subset** — after this slice,
`WORST_PATH_BYTES` is the max over the landed rows **and** the new rows,
and the 30 % compile-time assert covers it.

---

## 7. The `userlib` mirror

`userlib/src/lib.rs` mirrors every syscall number and provides the typed
wrappers (the established pattern: constants at the top block with the
other subsystem groups — the UAL-6 pair sits at `userlib/src/lib.rs:70-73`;
wrappers with doc comments near their subsystem's section). Add:

- the six `NR_*` constants, matching the kernel's values **exactly**:
  `NR_THREAD_CREATE = 52`, `NR_THREAD_JOIN = 53`, `NR_THREAD_EXIT = 54`,
  `NR_TLS_SET = 55`, `NR_FUTEX_WAIT = 56`, `NR_FUTEX_WAKE = 57`;
- the wrappers:

  | wrapper | signature | notes |
  |---|---|---|
  | `thread_create` | `(entry: u64, arg: u64, stack_top: u64, tls: u64) -> i64` | four args → `syscall4`; the fourth is **r10**, never rcx (the `arch::syscall4` doc, `userlib/src/lib.rs:792-799`) |
  | `thread_join` | `(tid: u32, code_out: &mut i64) -> i64` | `syscall3` with `code_out.as_mut_ptr() as u64` |
  | `thread_exit` | `(code: i64) -> !` | `syscall1` then the same defensive spin as `exit` (`userlib/src/lib.rs:149-159`) — a buggy kernel must not hand control back |
  | `tls_set` | `(base: u64) -> i64` | `syscall1` |
  | `futex_wait` | `(uaddr: *mut u32, expected: u32, timeout_ns: u64) -> i64` | `syscall3`; the raw-address form takes the pointer as an integer so fail-closed proofs need no invalid slice (the `write_raw`/`gfx_event_read_raw` precedent, `userlib/src/lib.rs:145-147`, `:615-617`) |
  | `futex_wake` | `(uaddr: *const u32, count: u32) -> i64` | `syscall2` |

**The mirror is a *contract*, not a convenience.** The ABI drift guard
(`xtask/src/abi.rs`) fails closed when the kernel's numbers, the mirror's
numbers and `docs/syscall-abi.md` disagree — all three move in the **same
change** (D-4). The guard derives the doc's name from the `userlib`
constant name, so the sides must use the same names.

---

## 8. The `std` side — S2's backends, the `singlethread` removal, and the seam

### 8.1 The `"singlethread": true` removal — the gated obligation

- **Where the flag lives**: `user/stdpal/targets/x86_64-reemplazo-user.json:19`
  (`"singlethread": true,`). **What it does**: removes the
  `target_has_threads` cfg from the target (`user/stdpal/probe-max-threads.sh`
  proved `singlethread` is the field that does it, and that the probe's
  hypothesis `max-threads` is not a legal field at all).
- **What depends on it today** (all four are the temporary staging the
  plan's R5 warns about, `docs/std-port-plan.md:794-818`):
  - upstream's `no_threads` backends for `sys/sync/{mutex,condvar,rwlock}`
    compile only because `target_has_threads` is absent — with threads
    "present", their `compile_error!`s fire (the plan's errors 3, 4, 6);
  - `sys/thread_local`'s dispatch routes a non-`target_thread_local`
    target to the `os` backend (`sys/thread_local/mod.rs:36-58`), whose
    first line imports `super::key::{Key, LazyKey, get, set}` — D3's
    `key/reemplazo` backend (patch `0003`) is what makes that arm
    compilable **once the flag is gone** (the plan's error 10);
  - `std::thread::sleep`'s `panic!("can't sleep")` shape is gone already
    (D5a's `0006`), so the thread backend this slice completes is the
    last piece.
- **What removes it**: this slice's patch (`0007`, §8.2) changes the
  target JSON (the one field, nothing else) **in the same change** that
  lands the S2 backends. Removing the flag without the backends would
  turn the `std` build red with errors 3, 4, 6 and 10; landing the
  backends without removing the flag would leave a `std` that pretends
  it has no threads — the exact permanent-single-threaded-`std` outcome
  R5 exists to prevent.
- **The gates that prove it is gone** (all three, machine-checkable):
  1. **A grep pin**: a host test asserts
     `user/stdpal/targets/x86_64-reemplazo-user.json` contains **no**
     `"singlethread"` key (a `#[test]` in `xtask` reading the file by
     relative path, the `abi.rs` include_str! pattern — the mutation
     M9 in §12.4 re-adds the key and must turn the suite red).
  2. **The cfg print**: `rustc +nightly-2026-11-20 -Zunstable-options
     --print cfg --target targets/x86_64-reemplazo-user.json` must
     contain `target_has_threads` (the probe's own baseline assertion,
     run by the implementer and quoted in the milestone report).
  3. **The runtime proof**: the two-thread ring-3 test (§12.2) —
     `std`-independent (it drives `userlib`'s wrappers directly), which is
     what makes it proof of the *kernel*, while the `thread-harness`
     (§8.5) proves the *`std` backends*.
- **`user/stdpal/README.md`'s rows that describe the flag as temporary**
  (`README.md:136`, `:138`, `:144`, `:351`, `:552`) must be updated in the
  same change — after this slice they are false. The §8.1 scope table
  authorises exactly those edits.

### 8.2 The patch series — `0007`

The series grows one patch per slice (`user/stdpal/PATCHING.md`); D5a's
packet reserved `0006` (its seven-file set, packet 35 §6.2). This slice's
patch is **`0007-std-threads-reemplazo-s2.patch`**, applied after `0006`
in C-locale lexical order, and it obeys the frozen-patch rule: **`0007`
may re-point the files `0005`/`0006` created** (`sys/alloc/reemplazo.rs`,
`sys/time/reemplazo.rs`, `sys/thread/reemplazo.rs`, and the seam
`sys/reemplazo.rs`), but **`0001`–`0006` are frozen** — never edited.

**`0007`'s upstream file set** (the boundary §15 item 5 enforces):

| # | Upstream file | What it holds |
|---|---|---|
| 1 | `library/std/src/sys/reemplazo.rs` | created by `0006`; `0007` **re-points it only if** §8.4 needs a change — expected: **none** (no new seam symbols) |
| 2 | `library/std/src/sys/thread/mod.rs` | **EDIT** — the `reemplazo` arm becomes the **full** thread backend (no more `unsupported` re-exports for `Thread`) |
| 3 | `library/std/src/sys/thread/reemplazo.rs` | **RE-POINTED/EXTENDED** (created by `0006` with `sleep` only) — gains `Thread`, `Thread::new`, `Thread::join`, the entry trampoline, `available_parallelism`, `yield_now` |
| 4 | `library/std/src/sys/sync/futex/mod.rs` | **EDIT** — the `reemplazo` arm selects `mod reemplazo; pub use reemplazo::*;` |
| 5 | `library/std/src/sys/sync/futex/reemplazo.rs` | **NEW** — `futex_wait`/`futex_wake`/`futex_wake_all` over 56/57 (§8.4) |
| 6 | `library/std/src/sys/sync/mutex/mod.rs` | **EDIT** — a `reemplazo` arm selecting the **existing** `mod futex` |
| 7 | `library/std/src/sys/sync/condvar/mod.rs` | **EDIT** — same shape |
| 8 | `library/std/src/sys/sync/rwlock/mod.rs` | **EDIT** — same shape |
| 9 | `library/std/src/sys/sync/once/mod.rs` | **EDIT** — same shape |
| 10 | `library/std/src/sys/sync/thread_parking/mod.rs` | **EDIT** — a `reemplazo` arm selecting the existing `mod futex` (`Parker` reused unchanged, the plan's §5.2 finding) |
| 11 | `user/stdpal/targets/x86_64-reemplazo-user.json` | **EDIT** — the `singlethread` line **removed** (§8.1) |
| 12 | `docs/std-port-plan.md` | **EDIT** — the S2 rows' stage column (§10) |

**The four sync primitives need zero new implementation code**: upstream's
own `sys/sync/{mutex,condvar,rwlock,once}/futex.rs` depend only on
`crate::sys::sync::futex::{futex_wait, futex_wake}` (verified against the
pinned tree — `sys/sync/mutex/futex.rs:1-3`), so selecting them for
`target_os = "reemplazo"` is the whole job. **Do not copy them into
`reemplazo.rs` files** — select the existing modules; a copied primitive
is a second implementation to maintain and a drift risk.

### 8.3 The seam (D-23) — one definition, depth ≥ 2, compile-probed

The seam rules are D-23's, restated for this slice's backends:

- The **one** seam is `library/std/src/sys/reemplazo.rs`, declared once in
  `sys/mod.rs` under `#[cfg(target_os = "reemplazo")]`; every backend
  reaches it through **`super::super::reemplazo::reemplazo_syscall`**.
  This slice adds **no** new seam symbol and **no** second seam: grep the
  patched tree for `int 0x80` and `reemplazo_syscall` — **one** definition,
  now **five** callers (alloc, time, thread, sync/futex, and any other).
- The seam's `reemplazo_syscall` is **`pub(crate) unsafe fn`**.
- **Every backend must be mounted at depth ≥ 2 in every harness** — a
  backend at the crate root is `E0433`; the seam is **never `include!`d**
  into the harness's crate root — that is `E0428`.

**The three negative claims were re-proved for this packet** (rustc
1.98.1, `--edition 2024`, probes under
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/d6-probes/`):

| Probe | Arrangement | Result |
|---|---|---|
| P1 | backend `#[path]`-mounted at the **crate root**, reaching `super::super::reemplazo::reemplazo_syscall` | **`error[E0433]`: too many leading `super` keywords within `crate::backend`** — *this `super` would go above the crate root*; rustc exit **1** |
| P2 | the harness defines `reemplazo_harness_syscall` at its crate root **and** `include!`s the PAL arm declaring the same extern into the same scope | **`error[E0428]`: the name `reemplazo_harness_syscall` is defined multiple times**; rustc exit **1** |
| P3 | the seam's `reemplazo_syscall` **private**, a sibling backend names it | **`error[E0603]`: function `reemplazo_syscall` is private**; rustc exit **1** |
| P4 (positive control) | the seam at `sys::reemplazo`, the backend at `sys::alloc::reemplazo`, reached via `super::super::reemplazo` | **compiles (rustc exit 0) and runs (exit 0)** |

The implementer repeats P1–P4 against the *patched* tree arrangement (the
thread/futex backends mounted the same way the clock harness mounts the
time backend) before writing code — §12.1's gate list includes them.

### 8.4 What the backends must provide

**`sys/thread/reemplazo.rs`** — the hermit shape
(`sys/thread/hermit.rs` is the template, verified against the pinned
tree):

- `pub const DEFAULT_MIN_STACK_SIZE: usize = 64 * 1024;` (the unsupported
  default, kept — the heap budget in §5.2 is derived from it).
- `pub struct Thread { tid: u32 }` (`unsafe impl Send/Sync`).
- `Thread::new(stack: usize, init: Box<ThreadInit>) -> io::Result<Thread>`:
  `Box::into_raw(init)` → `thread_create(thread_start as u64, data as
  u64, stack_top, tls_base)`; on failure **reconstruct the box and drop
  it** (hermit does exactly this) and return `io::Error::UNSUPPORTED_PLATFORM`-shaped
  error — never leak the closure, never run it on the caller's thread.
- The trampoline, `extern "C" fn thread_start(data: usize)`: reconstruct
  the box; `let rust_start = init.init(); rust_start();` then
  `crate::sys::thread_local::destructors::run();` then
  `crate::rt::thread_cleanup();` then `thread_exit(0)` via the seam.
  **The destructor call is the point of the whole S2 stage** — it is what
  makes `thread_local!` with destructors real (the plan's acceptance,
  `docs/std-port-plan.md:671-674`).
- `Thread::join(self)`: `thread_join(self.tid, &mut code)`; the PAL maps
  the errno to a panic-free failure the way hermit ignores join errors —
  **here, fail loud**: an errno from join aborts through
  `crate::process::abort()` (the D4/D3b abort shape), because a join
  failure means the runtime's bookkeeping is broken.
- `yield_now()`: `r#yield` (2) — unchanged semantics.
- `available_parallelism()`: `Ok(NonZero::new_unchecked(1))` — the
  kernel is single-core; a lie here (reporting 2) would make `std` size
  thread pools for parallelism it cannot have.
- `current_os_id()`/`set_name`: keep the `unsupported` behavior
  (`None` / no-op) by re-exporting them from `unsupported` exactly as
  D5a's arm does; do not fabricate ids.
- `sleep(dur)`: unchanged from D5a's backend (the chunked absolute
  deadlines) — `0007` extends the file `0006` created, it does not
  rewrite the sleep.

**`sys/sync/futex/reemplazo.rs`** — the hermit futex shape
(`sys/sync/futex/hermit.rs` is the template):

- `pub type Futex = Atomic<u32>; pub type Primitive = u32;
  pub type SmallFutex = Atomic<u32>; pub type SmallPrimitive = u32;`
- `futex_wait(futex: &Atomic<u32>, expected: u32, timeout: Option<Duration>) -> bool`:
  chunk the timeout exactly like D5a's `sleep` (§1.2): a fresh
  `clock_monotonic()` reading per ≤ 60 s piece, `timeout_ns = 0` meaning
  infinite; map the kernel's returns — `0` → `true`, `EAGAIN` → `false`
  (timed out), other errnos → **abort loudly**
  (`crate::process::abort()`).
- `futex_wake(futex: &Atomic<u32>) -> bool` → `futex_wake(addr, 1) > 0`;
  `futex_wake_all(futex: &Atomic<u32>)` → `futex_wake(addr, u32::MAX)`,
  ignoring the count (wake-all cannot fail short).

**`sys/thread_local`**: **no new file.** With `singlethread` removed, the
dispatch reaches the `os` backend, whose `super::key` import is served by
D3's `key/reemplazo` (patch `0003`). The destructor *registration* path
is the `os` backend's `Key`-with-dtor creation, which `0003` already
provides (`patches/0003-…:42-48`: `Key`/`LazyKey` with the dtor slot).
If the `os` backend needs one more symbol the key backend does not
export, **that is a STOP** (§15 item 5): extending `0003`'s file is
`0007`-legal, but the packet must know first — report the missing symbol
with its exact `E0603`/compile message.

### 8.5 The `thread-harness` — the std side's proof

`user/stdpal/thread-harness/` (new: `harness.rs` + `run.py`), a
**separate** harness from the alloc and clock harnesses — it proves the
thread/futex/TLS backends, not the allocator or the clocks. It follows
the D4 harness's architecture (`user/stdpal/alloc-harness/harness.rs`):
the PAL mounted with `#[path]` at **depth ≥ 2** (§8.3), the harness's own
`reemplazo_harness_syscall` defined **at the crate root, never
`include!`d** into the PAL's scope, and a **fake kernel** behind the
symbol. The fake kernel models:

- **`thread_create` (52)** — the fake runs the entry on a **real host
  thread** (std's `std::thread`, which the harness may use — it is a host
  crate), recording the tid, so `Thread::new`/`ThreadInit`/the trampoline
  plumbing is exercised end-to-end;
- **`thread_join` (53)** — a real join against the host-thread join,
  reaping **exactly once** (a second join is refused — the mutation M3
  witness);
- **`thread_exit` (54)** — ends the host thread, records the code;
- **`tls_set` (55)** — stores the base per fake thread and asserts the
  16-alignment/range contract (M8's witness);
- **`futex_wait`/`futex_wake` (56/57)** — a real host `AtomicU32` +
  condvar-shaped park modeling the kernel's contract: value-mismatch →
  immediate `0`; wake → `0`; timeout → `EAGAIN`; per-number syscall
  counters;
- **the chunking contract** from D5a's §9.3, inherited: every loop the
  harness drives is bounded by a per-call cap and a total wall-clock cap —
  a mutation that turns a bounded loop into a hang must go **red on the
  cap**, never hang the harness.

### 8.6 The `std` build's diagnostic count

The baseline after D5a is **0 diagnostics, exit 0**; it must **remain 0**
after `0007` (it cannot go down; it must not go up). Removing
`singlethread` is expected to surface **new** diagnostics if a backend is
incomplete — any new diagnostic is recorded verbatim and **STOP** (§15
item 2). This is the gate that makes §8.1's ordering self-enforcing.

### 8.7 The build substrate (do not re-derive these)

Inherited from packet 35 §6.6 verbatim: the preparer's git-checkout and
physical-path refusals; `user/stdpal/target/` stays **physical**;
`__CARGO_TESTS_ONLY_SRC_ROOT` (not `RUST_SRC_PATH`); `#![feature(restricted_std)]`
and **`ENTRY(main)`**; the pinned `nightly-2026-11-20` with the
preparer's fatal commit check; the std-linked ELF is **not
bit-reproducible across build roots** (size from page-rounded extents);
the ISA scan (`user/stdpal/scan_isa.py`, two-argument form) must stay
clean with only the forbidden-set zeros as the gate — the counts move as
the backend grows.

---

## 9. D-26's deferred C7.2 **shell** half — a required deliverable

**D-26** (operator, 2026-12-04) deferred packet 30's C7.2 **shell** half
out of D5a and bound it to **UAL-8 — this slice**: *"No slice may claim
'C7.2 is done' until both halves are converted; a reviewer that sees the
desktop's loop sleeping must still find the shell's loop spinning, and
must treat the shell half as open."* D5a converted the **desktop** only
(packet 35 §12 records the deferral); **the shell half is this slice's
required deliverable, not an optional extra.**

### 9.1 The conversion

- **The current shape**: `user/shell/src/main.rs:64-89` is a
  `read(0, …)` poll loop — on an empty line it counts a poll
  (`polls.saturating_add(1)`, `:83`), honours the `MAX_POLLS` safety
  valve (`:84-86`), and calls `sys::yield_now()` (`:87`) — the same shape
  the desktop had before D5a.
- **The converted shape**: replace the bare `yield_now()` idle step with
  the desktop's **absolute-deadline sleep** — a `clock_sleep` (44)
  deadline a few ticks ahead, so an idle shell halts in the kernel
  instead of spinning at ~100 Hz. Concretely, mirror the desktop's loop
  (`user/desktop/src/main.rs:142-165`): keep the **poll-count safety
  valve** (`MAX_POLLS`) exactly as it is — it is the boot-proof's
  deterministic-exit mechanism, and D5a's review (F2-2) established that
  the anti-spin bound passes before the change too, so the load-bearing
  proof is the **measured idle duty cycle**, not the poll count.
- **Why the shell can sleep where D5a could not touch it** (D-26's scope
  reason): the shell's `static mut BUF` (`user/shell/src/main.rs:32`) and
  its loader path are unchanged by this conversion — the shell is *not*
  loaded through the desktop's ring-3 loader path, and the sleep adds no
  static storage (the deadline is a stack local), so the ELF contract
  question D-26 raised does not block the loop change. **The conversion
  must not add a `.bss` static or a second writable `PT_LOAD`** — the
  reviewer checks with `readelf -lW`/`-SW` (§14 item 13), the same check
  the desktop's proof carries.
- **The shell exits after one command by design** (`user/shell/src/main.rs:10-13`
  — the smoke harness injects exactly one command), so the sleeping loop
  is exercised by the **boot chain's idle window**: between
  `USER_SHELL_OK` and the harness's injected keystroke the shell now
  sleeps instead of spinning — exactly the C7.2 duty-cycle goal.

### 9.2 The proof and the claim boundary

- The mutation proof is §12.4's **M7** (replace the shell's sleep with a
  bare `yield_now()` and the **idle poll-count bound must blow past its
  bound** — the ring-3 layer's mutation, the lesson of packet 35's
  F2-1: the mutation and the witness must live on the same layer).
- **The claim boundary, verbatim**: *"C7.2 is done"* may be claimed **only
  when both halves are converted** — the desktop half (D5a, landed) and
  this shell half (this slice). The milestone report and the commit
  message must say **both halves** or claim nothing.

---

## 10. The ABI change (`docs/syscall-abi.md`)

The document is one contract with the code, and the drift guard
(`xtask/src/abi.rs`) fails closed when the three sides disagree. One
change updates **all** of:

1. the **title**: `# Userland syscall ABI (live, numbers 0–57)` — the
   guard parses the en-dash range (`doc_title_range`,
   `xtask/src/abi.rs:667-693`); **the en dash is not optional**;
2. the **prose summary**: the paragraph containing **"live surface is
   the"** must state **"the 58 numbers `0..=57`"** — the guard checks the
   stated count against the table's row count and the range against the
   table's min/max (`xtask/src/abi.rs:1203-1286`, the three assertions at
   `:1271-1284`, the title check invoked at `:1285`). The start state is
   D-24's post-D5a shape (`0..=44`, 45 numbers — §1.2); the end state is
   **contiguous `0..=57`**;
3. the §4 table: **six new rows, 52–57**, with the exact names §2 uses,
   after row 44 (the table must be **strictly increasing in file
   order** — the UAL-6 rows 40/41 sit before D5a's 42/44, which sit
   before these);
4. the §3 dispatch chain: the new link — the **inline thread block** in
   `dispatch_inner` (§5.1), documented as *inline (like yield), not
   chained*, with the reason (the park loop's frame switch);
5. §4's "every number from 0 to N is listed; there are no gaps" sentence —
   it must match the new table;
6. the §5 errno table: no new values — `EAGAIN` (-11) is already listed
   (`docs/syscall-abi.md:273`); the note under the table keeps `EBUSY`
   frozen to `waitpid`;
7. the §7 `userlib` list: add the six wrappers (and no new decoding
   helpers);
8. **new §4 notes for rows 52–57**: the per-thread model (same CR3, own
   stack/FS base/FPU image), the **no-progress rule** (an infinite
   futex wait with no runnable sibling is `EINVAL`, never a permanent
   park), the futex fast path (value-mismatch → `0` immediately), the
   **cooperative park honesty statement** (a parked thread's siblings
   run; other processes do not, unless the tick preempts the process —
   the exact wording depends on §3's ratified choice), the **FS-base
   publication** (each user context's base is restored from its TCB at
   every switch; a kernel resume writes 0), and the tid semantics
   (process-local, monotonic, join-once);
9. §10's "What remains" table: the live-range row moves to `0..=57`.

**The plan's table** (`docs/std-port-plan.md:223-228`): the S2 rows'
stage column already reads **S2**; this slice's landing makes them
**live** — the §10 doc update is the machine-checked half, the plan's
rows are the human half. Row 56's consumer cell ("`Mutex`, `Condvar`,
`Parker`") is already correct (§8.2 lands all three plus `RwLock`/`Once`
through the shared futex modules — note the plan's row 56 cell omits
`RwLock`/`Once`; add them while touching the row, the same
half-stale-cell rule packet 35 §6.1 applied to row 44).

**Three stale pre-D-15 numbers in the plan are this slice's to fix
where they name S2** (found while writing this packet, reported because
silently fixing beyond scope is forbidden): `docs/std-port-plan.md:667`
("proposed as 50-55" → **52–57**) and the stage-to-syscall table's S2
row (`docs/std-port-plan.md:708`, "50-55" → **52–57**). The **S3** spots
(`:682` "56-58" and `:709`) are **not** this slice's — they belong to
D7/UAL-9's packet and are recorded here only so the operator knows they
are stale too.

---

## 11. Scope

### 11.1 Files this slice may touch

| Surface | Files |
|---|---|
| kernel | `kernel/src/userland/thread.rs` (**new**), `kernel/src/userland/syscall.rs` (the inline dispatch block + errno use), `kernel/src/userland/mod.rs` (the `mod` line), `kernel/src/userland/process.rs` (the PCB `fs_base` field), `kernel/src/idt.rs` (`set_fs_base`, the `clear_fs_gs` split), `kernel/src/userland/sched.rs` (the §4.4 resume-site changes), `kernel/src/userland/spawn.rs` (teardown gains thread-stack frees), `kernel/src/heap.rs` (nothing if the global allocator is used directly — touch only if the D-25 tie needs a public constant) |
| mirror | `userlib/src/lib.rs` |
| ABI docs | `docs/syscall-abi.md`, `docs/std-port-plan.md` (rows 52–57 + row 56's consumer cell) |
| `std` port | `user/stdpal/patches/0007-std-threads-reemplazo-s2.patch` (new), `user/stdpal/targets/x86_64-reemplazo-user.json` (the `singlethread` line removed), `user/stdpal/README.md` (the §8.1 rows), `user/stdpal/PATCHING.md` (the `0007` row), `user/stdpal/STD-BUILD-LOG.md`, the **new** `user/stdpal/thread-harness/`, the **existing** alloc/clock harnesses' mounts **if** the depth-≥2 arrangement requires re-pointing (§8.3), `user/stdpal/probe-max-threads.sh` (**unchanged** — its singlethread probe keeps working; if the removal breaks its baseline guard, that is a STOP, not an edit) |
| ring-3 proof | `user/net/src/events.rs` (+ `user/net/src/main.rs` wiring) — the two-thread proof; `user/shell/src/main.rs` (the §9 loop) |
| lanes | `xtask/src/main.rs` (marker wiring only), `xtask/src/desktop.rs` or the smoke-user assertions module (the new markers only) |
| budget | `mmpolicy/tests/std_caps.rs` (the §6 extension) |

### 11.2 Files this slice must **not** touch

- `kernel/src/pit.rs`, `kernel/src/idt.rs`'s interrupt-path gate logic,
  `kernel/src/interrupts.S`, `kernel/src/entry.S` — the cooperative
  model (§3) touches none of them; touching the tick's ring-0 gate is a
  scope change (§15 item 3).
- `mmpolicy/src/lib.rs` — D1/D1b's file; the budget extension lives in
  `mmpolicy/tests/std_caps.rs` (the guard's home), not in the policy.
- `kernel/src/git_store.rs`, `kernel/src/git_push.rs`, `git-pack/**` —
  the install-lane slice's.
- `user/stdpal/patches/0001`–`0006` (**frozen**; `0007` re-points the
  files they created, never edits them), `user/stdpal/prepare-sysroot.sh`,
  `user/stdpal/scan_isa.py`, `user/stdpal/targets/…`'s other fields.
- `user/stdpal/.cargo/config.toml` — load-bearing; **never** edit it.
- `user/desktop/src/main.rs` — the desktop half of C7.2 is **done**; do
  not touch it.
- `user/net/**` beyond `events.rs`/`main.rs`, `user/gpui/**`.
- `docs/agent-briefs/91-decisions-ledger.md`, `docs/roadmap.md`,
  `AGENTS.md`, `docs/agent-briefs/35-…` — the **operator's** (the packet's
  own file is the operator's too; the implementer never edits packets).

### 11.3 The shared tree

The live tree is a **shared, moving workspace** (D-28). This slice edits
`kernel/src/userland/mod.rs` and `kernel/src/userland/syscall.rs`, which
other in-flight slices also touch — **re-derive every anchor against the
live tree immediately before editing** (the packet's own §18 pass is the
implementer's first action). Never run a writing `cargo fmt` in the live
tree — `rustfmt --edition 2024 <file>` on your own files only. **Never
run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — the operator owns those exclusively.

---

## 12. The gates

### 12.1 Host-side (the slice author runs these and reports the exit codes)

| gate | expected |
|---|---|
| `cargo test -p mmpolicy` | 0 — **including the extended `std_caps` guard** (§6); report the count |
| `cargo test -p xtask` | 0 (report the count) |
| `cargo xtask check` | 0 |
| `cargo fmt --all -- --check` | 0 |
| `git diff --check` | 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | **101** — pre-existing, the untouched `user/hello` crate. Reproduce it on the parent and say so. **Do not fix it as a side effect.** |
| the `std` build (§8) | exit 0, **0 diagnostics** — with `singlethread` **removed** |
| the cfg print (§8.1 gate 2) | `target_has_threads` present; quoted in the report |
| the ISA scan + negative controls | clean (the forbidden-set zeros — §8.7) |
| the compile probes P1–P4 (§8.3) | P1/P2/P3 = the exact E0433/E0428/E0603, exit 1; P4 = exit 0 — **re-run against the patched arrangement** |
| the **thread harness** (`python3 thread-harness/run.py`) | exit 0, with its mutation proof (§12.4) |
| the alloc + clock harnesses | exit 0, 17/17 and their own proofs — the mounts may have moved (§8.2) |
| the readelf contract on `user/net` and `user/shell` ELFs | exactly one writable `PT_LOAD`, `memsz == filesz`, no non-empty `.bss` |

**The ring-3 host build needs H2's `RING3_RUSTFLAGS`** (`xtask/src/build.rs:7-12`)
exactly as packet 35 §9.1 specifies — never `-C target-cpu=native`.

### 12.2 The operator's lanes (the acceptance)

- `cargo xtask smoke-user` — the two-thread proof in the `user/net` chain:
  **`USER_THREAD_OK`** (spawn two threads over `userlib`'s wrappers: mmap'd
  stacks, `tls_set` bases, a futex handoff — worker writes a value,
  `futex_wake`s; main `futex_wait`s, reads, `thread_join`s, asserts the
  value and the exit code) and **`USER_FUTEX_OK`** (the timeout path: a
  `futex_wait` on a word nobody wakes returns `EAGAIN` after the
  requested timeout, measured ≥ requested, ≤ requested + one tick of
  slack ×2 for the 10 ms granularity). The pre-existing chain
  (`USER_CONSOLE_OK` … `USER_EVENT_OK` … `SHELL_OK`) is unchanged in
  marker count and order.
- `cargo xtask smoke` — the plain lane is untouched (no thread markers in
  the 27-marker chain; the shell's sleep changes no marker).
- `cargo xtask smoke-git` — the **multi-process regression** the UAL-8
  roadmap row names: the git proofs spawn and reap across the same
  scheduler the thread module now shares; green means the thread
  teardown did not disturb process death.
- `cargo xtask stdhello-test` — if the `std` link changed (it did), it
  must still link; the ISA scan baseline stays clean.
- `cargo xtask desktoptest` — untouched, still green (the desktop is not
  in this slice's scope; the lane guards against scheduler regressions).

### 12.3 Real-hardware note (the operator's exclusive list)

The FS-base MSR write and the thread park are QEMU-proven by the lanes
above; the **real ICH7/Merom** validation of `wrmsr IA32_FS_BASE` joins
the existing real-hardware list (`docs/agent-briefs/90-verification-matrix.md`)
— same status as the sky2/AHCI items. It is recorded, not blocking:
the MSR write is architectural in long mode and the kernel has written
both MSRs at every user entry since the scheduler landed.

### 12.4 The mutation proofs — each claim has a named, bounded mutation

Every mutation below must turn a **specific** suite red with the named
exit code, and the **control** (unmutated tree) must be green. A mutation
at the wrong layer proves nothing (packet 35's F2-1); a mutation that
hangs the kernel is not a proof (packet 35's ⛔ warning) — all of these
are bounded.

| # | mutation | layer | witness (what goes red) | expected |
|---|---|---|---|---|
| M1 | `thread_create` returns tid `0` on success | kernel | the harness + `user/net` proof treat tid ≤ 0 as failure (`thread_join(0)` → `EINVAL`) | harness exit 1; lane exit 1 |
| M2 | `thread_join` reaps **twice** (drop the `Reaped` transition) | kernel | the harness's join-once assertion (§8.5) | harness exit 1 |
| M3 | `futex_wait` ignores `expected` (always parks) | kernel | the harness's value-mismatch fast-path assertion (per-number counters + immediate return) | harness exit 1 |
| M4 | `schedule` skips the FS-base write for TCB threads | kernel | **§4.5**: thread A's `thread_local` value reads as B's after a park/wake cycle | `smoke-user` exit 1 (`USER_THREAD_OK` fails) |
| M5 | the park loop's deadline check inverted (`<` vs `>=`) | kernel | the harness's timeout assertion fires on the wrong side | harness exit 1 |
| M6 | the **no-progress rule removed** (§5.4) | kernel | the harness's single-thread-infinite-wait case asserts `EINVAL` | harness exit 1 (bounded — the fake kernel refuses, no hang) |
| M7 | the **shell's** sleep replaced by a bare `yield_now()` | **ring-3** | the idle poll-count bound (§9.2) — the shell's poll count blows past it | `smoke` exit 1 |
| M8 | `tls_set` accepts a misaligned base (drop the `% 16` check) | kernel | the harness's alignment refusal assertion | harness exit 1 |
| M9 | `"singlethread": true` re-added to the target JSON | target | the grep pin (§8.1 gate 1) | `cargo test -p xtask` exit 1 |
| M10 | the stack-budget guard's new rows dropped from `WORST_PATH_BYTES` | host test | the `std_caps` pin that ties the row count to the enumeration (§6.3) | `cargo test -p mmpolicy` exit 1 |

**Negative controls (the gates are non-vacuous):** the unmutated tree
passes every gate above (the control runs); the `E0433`/`E0428`/`E0603`
probes prove the *mount* rules have teeth; M4's control proves the FS
path is live rather than accidentally passing (a single-threaded process
never exercises it — the two-thread proof is the only witness, which is
why it is load-bearing).

---

## 13. The fail-closed matrix

Every error path of every syscall: its errno, its **non-marker
diagnostic** (a `FATAL:`/`PANIC:` token in the marker stream aborts the
lane — diagnostics here are plain `serial_println!` lines, rate-limited
where a failure could spam), and the state it leaves behind.

| # | path | errno | diagnostic | state left behind |
|---|---|---|---|---|
| 1 | `thread_create`: entry outside the image / kernel-range | `EINVAL` | none (caller's bug, user-visible via errno) | no TCB, no stack, no MSR change |
| 2 | `thread_create`: `stack_top` misaligned or < 1 page of backing | `EINVAL` | none | nothing allocated |
| 3 | `thread_create`: stack range unmapped (`userptr` refuses) | `EFAULT` | none | nothing allocated |
| 4 | `thread_create`: `tls` zero / misaligned / out of `[USER_BASE, USER_END)` | `EINVAL` | none | nothing allocated; **MSR untouched** |
| 5 | `thread_create`: thread table full (`MAX_THREADS_PER_PROC`) | `EAGAIN` | **once-per-boot**: `thread: per-process thread table exhausted (pid=N)` — first occurrence only | no allocation; the caller's stack mmap (already made, user-side) is the caller's to free |
| 6 | `thread_create`: kernel-heap stack allocation failed | `EAGAIN` | **once-per-boot**: `thread: kernel stack alloc failed (16 KiB)` | no TCB; the heap is unchanged (null return = no allocation) |
| 7 | `thread_join`: unknown tid (never created, or another process's) | `EINVAL` | none | unchanged |
| 8 | `thread_join`: joining self | `EINVAL` | **once-per-boot**: `thread: join(self) refused` | unchanged |
| 9 | `thread_join`: already-reaped tid | `EINVAL` | none | unchanged (reap-once holds) |
| 10 | `thread_join`: bad `code_out` | `EFAULT` | none | the exited thread stays joinable — **the exit code is not consumed** (§2.2) |
| 11 | `tls_set`: zero / misaligned / out-of-range base | `EINVAL` | none | **MSR and TCB both untouched** (§2.4) |
| 12 | `futex_wait`: `uaddr` fails 4-byte validation | `EFAULT` | none | unchanged |
| 13 | `futex_wait`: value ≠ expected | `0` | none | the fast path — this is *success*, not an error (§2.5) |
| 14 | `futex_wait`: timeout expired | `EAGAIN` | none | the TCB is `Runnable` again; deadline cleared |
| 15 | `futex_wait`: no sibling runnable + no timeout | `EINVAL` | **once-per-boot**: `thread: futex wait would park forever (no sibling)` | unchanged; the machine is **never** parked permanently (§5.4) |
| 16 | `futex_wake`: `count == 0` | `EINVAL` | none | unchanged |
| 17 | `futex_wake`: bad `uaddr` | `EFAULT` | none | unchanged; no waiter touched |
| 18 | `wrmsr IA32_FS_BASE` faults (`#GP`) | n/a (ring 0) | `FATAL: idt: FS.base MSR write faulted` → **halt** | the machine halts — fail closed, never a stale base (§4.3) |
| 19 | process death with live threads (exit/kill/fault) | n/a | one line: `thread: reaped N thread stack(s) for pid N` | every TCB stack freed, TCBs gone, **then** the process-level drain (D-7 order, §5.6) |
| 20 | last live thread exits | n/a | the normal `syscall: exit(code) -> back to idle` + `USER_RETURN_OK` markers | the process tombstone; the smoke chain unchanged (§5.6) |
| 21 | unknown thread syscall number (52–57 dispatched but module absent) | `ENOSYS` | none | unchanged — the chain's `unwrap_or(ENOSYS)` tail |

**Reporting discipline**: diagnostics 5, 6, 8, 15 are **once-per-boot**
(a `static` `AtomicBool` first-occurrence flag each — the UAL-6 pattern:
overflow and non-ASCII refusal print at most once per boot,
`docs/syscall-abi.md:253-255`). Diagnostics 19/20 are per-event but
bounded by process lifetime. **No diagnostic in this table contains
`FATAL:`/`PANIC:`** except 18, which *is* a halt and therefore the lane's
legitimate abort.

---

## 14. The reviewer's attack list

1. **The tid ownership is airtight.** A tid from process A can never name
   a thread of process B — check the lookup is scoped to the caller's own
   TCBs, and that a recycled *slot* cannot alias a stale tid (the
   monotonic-tid decision, PD-4).
2. **Join reaps exactly once**, and a failed `code_out` validation does
   not consume the exit code (§2.2, M2).
3. **The last-thread exit takes the process-exit path** and produces the
   unchanged marker sequence; a process whose threads all exit does not
   strand the shell (§5.6, §12.2's `smoke-git`).
4. **The FS-base publication is complete** — walk every resume site
   (§4.4's table) in the code, not in this packet; a site that still
   writes a hard 0 to FS for a TLS-carrying thread is a silent
   corruption bug (M4).
5. **The park loop cannot hang the machine** in any combination: no
   sibling + no timeout is refused (M6); a sibling that parks itself
   re-enters the pick; a deadline is honored within the 10 ms tick; the
   `idle_syscall()` IF discipline is exactly D-22's (the `sti` is
   preserved — a bare `spin_loop()` in its place is the forbidden
   mutation class).
6. **The futex fast path is real**: value-mismatch returns `0`
   immediately, without parking, and the wake ordering (read-then-park
   with the wake scan under the same IF=0 critical section) cannot lose
   a wake — argue the race explicitly; the harness's interleaving
   stress is the empirical half.
7. **The timeout arithmetic is in one epoch** (`clock::now_ns()`'s,
   saturated on add) and **chunked in the `std` backend** like D5a's
   sleep; a duration beyond 60 s is split, never refused.
8. **The thread stack is freed exactly once** (reap or teardown, never
   both), and a double-free is structurally impossible (the TCB state
   machine is the only freer; check `Exited`/`Reaped` transitions).
9. **The stack budget grew honestly** (§6): the new rows are measured
   from the disassembly, the true worst row is bound to the 30 % rule,
   the enumeration pins are added, and the flagged TLS clause is closed.
10. **`thread_create` never loads an ELF** (§6.3's zero-count pins) — the
    D1b trap.
11. **The `singlethread` removal is complete and gated** (§8.1): the grep
    pin, the cfg print, the 0-diagnostic build, and the README rows
    updated.
12. **There is exactly ONE seam** and it is `pub(crate)`; the five
    backends reach it through `super::super::reemplazo`; the harness
    mounts obey depth ≥ 2 and never `include!` the PAL arm into the
    crate root (P1–P4).
13. **The ELF contracts hold** — `user/net` and `user/shell`: exactly one
    writable `PT_LOAD`, `memsz == filesz`, no non-empty `.bss`
    (`readelf -lW`/`-SW`).
14. **The `userlib` mirror and the kernel agree**, and the ABI doc agrees
    with both (the drift guard green; inject a mismatch to see it fail).
15. **`EBUSY` was not touched**, `EAGAIN` was not renumbered, no new
    errno was invented (§2.7).
16. **The slice stayed in scope**: no number outside **52**–**57**, no
    `pit.rs`/`idt.rs` gate change, no `mmpolicy/src/lib.rs` change, no
    frozen patch edited, the desktop untouched.
17. **Both C7.2 halves are converted** before anyone claims C7.2 (§9).
18. **The diagnostics are non-marker and rate-limited** (§13) — grep the
    new `serial_println!` lines for `FATAL:`/`PANIC:` tokens; only 18's
    halt may carry one.

---

## 15. STOP-and-report

Stop and report — do not guess, do not expand the slice — if any of these
fires:

1. **D4 or D5a + UAL-7 has not landed** (§1.1, §1.2) — the clocks are the
   futex's time base and the seam's creator.
2. **The `std` build's diagnostic count goes up** after `0007` — record
   every diagnostic verbatim; a new diagnostic is not this slice's to
   fix (§8.6).
3. **The threading model cannot be implemented without touching
   `pit.rs`/`idt.rs`'s interrupt-path gate** — that is Option B's cost
   (§3.2), a scope change the operator must ratify first (§16 PD-1).
   Do **not** "improve" the park into a preemptive switch.
4. **A §4.4 resume site cannot be changed without touching
   `interrupts.S`/`entry.S`** — report the site and the reason; the FS
   work is Rust-side by design.
5. **The `std` backends cannot be completed within `0007`'s twelve-file
   set (§8.2)** — in particular, if `sys/thread_local`'s `os` backend
   needs a symbol D3's key backend does not export, report the exact
   missing-symbol message; extending patch `0003`'s *file* is `0007`-legal
   but is a decision, not a silent edit.
6. **The mount invariant (§8.3) cannot be satisfied** in the real tree
   and the thread harness — report with the compiler's message.
7. **A gate cannot fail** — if any §12.4 mutation passes its suite, the
   gate is vacuous; fix the gate, not the mutation. If a mutation must
   hang the kernel to be witnessed, it is the wrong mutation — find the
   bounded one.
8. **The stack-budget rows cannot be brought under the 30 % rule**
   without moving heavy state to static scratch beyond what §6.2 names —
   report the measurement before refactoring (the D1b lesson: a silent
   refactor is an unreviewed design change).
9. **An anchor in this packet does not resolve** against the live tree —
   the tree is shared and moving (§11.3); re-derive it, and if the
   *substance* changed (a file moved, a function vanished), **STOP** and
   report rather than improvising.
10. **Two sections of this packet contradict each other** as-implemented
    (the packet-35 F2-2 class of defect) — report the contradiction; do
    not pick a side silently.

---

## 16. Proposed decisions for the operator to ratify

The packet recommends; the operator disposes. **PD-1 is blocking** — the
implementer must not start until it is taken.

| # | Choice | **Recommended** | What changes under the alternative |
|---|---|---|---|
| **PD-1** | The threading model | **Option A — cooperative** (§3.1): thread switches at park/yield/exit points; the tick keeps its process-level role; `pit.rs`/`idt.rs` untouched | **Option B — preemptive threads** (§3.2): the tick drives thread switches; `pit.rs`'s ring-0 gate becomes conditional; every thread chain gains an IRQ-entry term in §6; §12.4 gains a starvation-guard mutation; the review surface widens to the interrupt path |
| **PD-2** | `MAX_THREADS_PER_PROC` | **4** (with `MAX_THREADS = MAX_PROCS × 4 = 32`); the page/VMA budget math in §5.2 closes at 84 ≤ 96 with 16-page std stacks | 2 halves the worst-case heap and page charge (76 ≤ 96, more slack) but two `Mutex`+`Condvar` consumers can exhaust it; 8 breaks the page-budget arithmetic (108 > 96) and needs a caps raise — a separate slice |
| **PD-3** | Per-thread kernel stacks from… | **the kernel heap**, checked (`alloc::alloc::alloc`), freed at reap/teardown, with the D-25 compile-time tie to `HEAP_BYTES` (§5.2) | a static `[KernelStack; MAX_THREADS]` array — 512 KiB of `.bss`, no allocator interaction, but the cost is paid even when no threads exist, and the D-25 tie becomes a static-size assert |
| **PD-4** | tid encoding | **process-local, monotonically increasing `u32`** (never reused within a process); TCB lookup scans the flat table by `(pid, tid)`; join-once enforced by the `Exited`→`Reaped` transition | slot-index tids (recyclable) — smaller numbers but a stale-tid aliasing hazard that needs a generation counter, i.e. the surface-handle machinery for no benefit |
| **PD-5** | `tls_set`/`thread_create` TLS validation | **non-zero, 16-byte aligned, inside `[USER_BASE, USER_END)`; `tls == 0` refused at thread_create** (a TLS-less thread cannot run `thread_local!`; fail closed) | allow `tls == 0` at `thread_create` (a raw thread without TLS) — weaker, and `std` never needs it; the alignment floor stays 16 either way |
| **PD-6** | The MSR-write failure posture | **no boot-time probe**; the first `wrmsr` is the probe, and a `#GP` there is a loud halt (§4.3, §13 row 18) | a once-per-boot read-write-read probe at `idt` init, latching a capability flag — adds a boot-order dependency for a fault the halt already diagnoses |
| **PD-7** | `futex_wait` timeout semantics | **`timeout_ns == 0` = infinite; no upper cap; the no-progress rule (§5.4) is the safety net; expired = `EAGAIN`** | a hard cap (D-22's `MAX_SLEEP_NS` shape) — simpler to bound but breaks `Condvar::wait` with no timeout, which `std` needs; the no-progress rule is the honest bound |
| **PD-8** | `available_parallelism()` | **`Ok(1)`** — the kernel is single-core; reporting the Core2's 2 hardware threads would be a lie the runtime sizes pools against | report the CPU count — inviting `std` to spawn worker pools it cannot run |

---

## 17. What remains after this slice

- **D5b** — the `std`-only remainder (**45**–**51**): `random_bytes`
  (which must wire up D3b's `sys/random/reemplazo`), `fs_seek`,
  `fs_truncate`, `fs_unlink`, `fs_rename`, `proc_args`,
  `mem_map_aligned` (the last of which retires D4's alignment
  restriction).
- **D7 + UAL-9** — the generalised spawn / wait-any / pipes
  (**58**–**60**), plus the argc/argv/envp startup contract that
  `std::rt`'s `lang_start` needs beyond the single registered image.
- **A ring-3 `std` lane** — the actual headline: a `std`-linked binary
  running in ring 3 (stdio is live, the clock is D5a's, threads/TLS/futex
  are this slice's; what is missing is D5b's capability set and the
  `rt` startup contract). This slice's two-thread proof is
  `userlib`-based by design; the `std`-side proof is the harness. The
  first lane that boots a `std` binary end-to-end is the milestone after
  D5b.
- **The UAL-10/GPUI prerequisite is cleared** — the roadmap's UAL-8 row
  names the FS-base work as "the GPUI prerequisite"; with per-thread
  bases published, the GPUI-shaped API's threading story has its
  substrate.
- **Real-hardware validation** — the FS-base MSR write and the thread
  park join `docs/agent-briefs/90-verification-matrix.md`'s list (§12.3).

---

## 18. Provenance of this packet

- **Base tree**: HEAD `d765aa3` (2026-12-04), branch `main`, dirty with
  other slices in flight. Every `file:line` above was read from the live
  tree during this packet's authoring pass; §11.3 makes re-derivation the
  implementer's mandatory first action.
- **Key sources read**: `kernel/src/userland/sched.rs` (the context
  switch, the `clear_fs_gs` sites, the park machinery's absence),
  `kernel/src/idt.rs:280-339` (the MSR writes),
  `kernel/src/entry.S` (the GDT/TSS, the flat GS selector),
  `kernel/src/userland/syscall.rs`, `kernel/src/userland/process.rs`,
  `kernel/src/userland/spawn.rs`, `kernel/src/heap.rs`,
  `kernel/src/userland/gfx_event.rs` (the park-loop prior art),
  `kernel/src/pit.rs`/`power.rs`/`clock.rs`/`memory.rs` (the anchors),
  `userlib/src/lib.rs`, `user/shell/src/main.rs`, `user/desktop/src/main.rs`,
  `mmpolicy/tests/std_caps.rs` (the D1b guard, in full),
  `xtask/src/abi.rs` (the guard's anchors), `docs/syscall-abi.md`,
  `docs/std-port-plan.md` (S2, R3, R5), `docs/roadmap.md` (the UAL-8 row),
  and the pinned upstream `std` tree at
  `user/stdpal/target/stdpal/rust-src/library/std/src/`
  (`sys/thread/{mod,unsupported,hermit}.rs`,
  `sys/sync/futex/{mod,unix,hermit}.rs`, `sys/sync/*/futex.rs`,
  `sys/sync/thread_parking/{mod,futex}.rs`, `sys/thread_local/{mod,os}.rs`,
  `thread/lifecycle.rs`).
- **Compile probes**: §8.3's P1–P4, run with rustc 1.98.1 (`--edition
  2024`) under `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/d6-probes/`,
  reproducing D-23's three negative claims **exactly** (E0433 /
  E0428 / E0603, each rustc exit 1) plus the positive depth-≥2 control
  (exit 0, runs clean). The prior packet's reviewer found the same three;
  they were re-run rather than copied.
- **No Docker/QEMU lane was run** by this packet's author; the operator
  owns those.
- **This packet is not yet implemented and not yet reviewed.** The
  slice's code author is **GLM-5.3-Flash**; the reviewer of record is
  **Kimi K3.1 Pro** (D-30); a review by a model that did not author the
  slice is required before the slice is trusted or described as verified
  (D-13).

## 19. Amendment — the operator settled the model (D-33) and confirmed the numbers (D-15)

**Added 2026-12-08 (docs-only; no gates run).** Two facts this packet's §3 and §2 must be read
against after this section's date:

- **D-33 — the threading model is PREEMPTIVE (Option B, §3.2), the operator's choice.** §3's heading
  ("**PROPOSED, not decided**"), its §3.1 "Option A — cooperative (recommended)" and the §14.2 note
  *"Do not 'improve' the park into a preemptive switch"* are **superseded**. Implement §3.2 plus §3.3:
  the timer tick drives thread switches; `pit.rs`'s ring-0 gate becomes conditional; every thread
  chain gains its IRQ-entry term (§6); §12.4's starvation-guard mutation applies; the review surface
  widens to the interrupt path. Where §3.1 and §5/§6 describe cooperative-only state (a park that
  never preempts), read them through §3.2's preemptive model.
- **D-15 — the syscall numbers are settled and this packet already matches them exactly** (verified
  against `91-decisions-ledger.md`): **52** `thread_create`, **53** `thread_join`, **54**
  `thread_exit`, **55** `tls_set`, **56** `futex_wait`, **57** `futex_wake`. No change to §2.






