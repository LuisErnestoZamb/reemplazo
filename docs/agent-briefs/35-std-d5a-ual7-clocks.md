# Stage D5a + UAL-7 — the three clocks (42, 43, 44)

**Status:** not started. One slice, two roadmap rows, one review.

This is the first slice of the **`std` port's S1 stage** and, at the same
time, **UAL-7** (timers and frame pacing). The two are **the same work** —
see `30-ual6-8-input-timers-threads.md` §"Read this before scheduling
anything" and decision **D-15** (`91-decisions-ledger.md`), which publishes
**one** canonical table for the whole reserved block **40–60**.

> **Read this first: D5 is SPLIT.** The `std` plan's stage **S1** is ten
> numbers (**42–51**). Ten syscalls across four surfaces is not one
> reviewable slice, so decision **D-18** splits it:
>
> | Slice | Numbers | Names | Consumers |
> |---|---|---|---|
> | **D5a + UAL-7** (this packet) | **42**, **43**, **44** | `clock_monotonic`, `clock_realtime`, `clock_sleep` | `std` **and** UAL-7 (frame pacing) |
> | **D5b** (not this packet) | **45**–**51** | `random_bytes`, `fs_seek`, `fs_truncate`, `fs_unlink`, `fs_rename`, `proc_args`, `mem_map_aligned` | `std` only |
>
> **D5b is not on the `std`-runtime critical path**: a `std`-linked binary
> needs stdio, a clock, `std::rt` and the TLS-destructor path to *run* —
> stdio is already live (`NR_WRITE`/`NR_READ`), the clock is **this slice**,
> and `std::rt`'s TLS destructors need **UAL-8**. D5b adds *capability*
> (`HashMap`'s `RandomState`, file operations, `env::args`, alignments above
> 4 KiB), not runnability.
>
> **The order is settled by D-18:**
> **D4 → D5a + UAL-7 → UAL-6 → D6 + UAL-8 → D5b → D7 + UAL-9.**

---

## 0. What this milestone is, and what it is not

**It is** three syscalls that give ring-3 code a real clock:

- a **monotonic** clock in **nanoseconds** since boot;
- a **wall-clock** read of the CMOS RTC;
- a **sleep** that does not burn CPU.

…landed in the kernel, mirrored in `userlib`, documented in
`docs/syscall-abi.md`, wired into the patched upstream `std` as a
`sys/time/reemplazo` backend, and proved from **two directions** in one
change: the `std` side (`Instant::now`, `SystemTime::now`, `thread::sleep`)
and the ring-3 side (the desktop's frame-pacing loop stops busy-polling).

**It is not** the rest of S1. `random_bytes` (**45**) is D5b. So are the
file operations, `proc_args` and `mem_map_aligned`. **Do not** implement
them here, and **do not** take their numbers.

**It is not** UAL-6 (`gfx_event_read`/`gfx_wait_event`, numbers **40**/**41**)
and **not** UAL-8 (threads/TLS, **52**–**57**). Those are the next slices.

**It is not** a change to the live ABI's *existing* numbers: the live ABI
stays **40 numbers, `0..=39`**; this slice adds **42**, **43**, **44** and
leaves **40**/**41** for UAL-6. The block **40–60** is D-15's; take the
number from that table, never invent one.

---

## 1. Preconditions — what must land first

### 1.1 D1 — landed

`78e8196` ("feat(std): raise user mapping caps for real std workloads (D1)")
raised `MAX_LIVE_PAGES` to **96**, `MAX_PAGES_PER_MAPPING` to **96**,
`MAX_LIVE_VMAS` to **38** and `MAX_WINDOW_SPAN` to **4 MiB**, and derived
`MAX_TABLE_FRAMES_PER_PROCESS` from a host-testable `mmpolicy` predicate.
`size_of::<VmaSet>()` is **1256 bytes**.

### 1.2 D4 — the mapping-backed `GlobalAlloc`

**D5a's `std` proof requires D4.** A `std`-linked program cannot *run*
without a real allocator, so the `std`-side gate of this slice ("the patched
`std` builds, links and its `Instant`/`SystemTime`/`sleep` behave against
the live syscalls") is only meaningful once D4 has landed. The **kernel**,
**`userlib`** and **ring-3 frame-pacing** parts do not depend on D4 — but
**do not split the slice** to get them landed early: the `std` proof is what
makes the clock's contract meaningful, and a slice whose headline claim is
unproved is not reviewable.

**If D4 has not landed, STOP and report.** Do not pick the `std` proof's
shape around a stub allocator.

### 1.3 What must **not** be assumed

- **Not** that the live `time()` (number **3**) is a nanosecond clock. It is
  **milliseconds**: `kernel/src/userland/syscall.rs:244-248` returns
  `crate::clock::now_ms()`, and `kernel/src/clock.rs:23-25` computes
  `pit::ticks() * 1000 / pit::HZ`. `pit::HZ` is **100** (`kernel/src/pit.rs:14`),
  so the tick granularity is **10 ms**.
- **Not** that the CMOS RTC has sub-second resolution. It does not (see §3.3).
- **Not** that `sched::block`/`sched::unblock` are wired. They exist with
  **no callers** — `kernel/src/userland/sched.rs:461-484`, documented as
  *"Cooperative block/unblock (**reserved for wait/sleep syscalls**)"*.
  This slice is their first caller.
- **Not** that `sys_yield` is a sleep. `userlib/src/lib.rs:155-163` says it
  plainly: *"If no peer is runnable, the kernel may idle until the next PIT
  tick (≤10 ms) instead of returning immediately."* A `yield` in a loop is a
  **poll**, not a sleep — that distinction is the whole point of this slice.

---

## 2. The syscall contract

All three numbers come from **D-15**'s canonical table
(`91-decisions-ledger.md`):

| # | name | kernel signature | returns |
|---|---|---|---|
| **42** | `clock_monotonic` | `clock_monotonic() -> i64` | nanoseconds since boot, monotonic, **≥ 0** |
| **43** | `clock_realtime` | `clock_realtime() -> i64` | Unix epoch **nanoseconds**, or a negative errno |
| **44** | `clock_sleep` | `clock_sleep(deadline_ns: i64) -> i64` | `0`, or a negative errno |

### 2.1 `clock_monotonic` (42)

- **Nanoseconds since boot.** Monotonic: never decreases, never goes
  backwards across a wrap, and is unaffected by the RTC or by wall-clock
  changes.
- The value is **always ≥ 0**. A negative return is an errno, and errno **0**
  is never a valid clock value.
- Resolution is **10 ms** — see §3.1. That is a **documented limitation**, not
  a defect: the returned value is exact at tick boundaries and monotonic in
  between.

### 2.2 `clock_realtime` (43)

- Unix epoch **nanoseconds** in one `i64`. Epoch seconds × 10⁹ fits `i64`
  until the year **2262**; the arithmetic **must be checked** (`checked_mul`
  / `checked_add`) and a broken RTC that reports a wild epoch must fail
  closed with a negative errno, **never** a wrapped value and **never** a
  silent zero.
- If the RTC is unavailable, return a negative errno. **Never** return `0`
  (that is 1970-01-01, and "the clock is broken" must not look like a date).
- The nanosecond part is **0** — see §3.3. The contract says "Unix epoch
  seconds plus nanoseconds"; the sum is what is returned, and today the
  fractional part is always zero.

### 2.3 `clock_sleep` (44)

- The argument is an **absolute monotonic deadline in nanoseconds**, not a
  duration. `std`'s `thread::sleep(d)` computes `Instant::now() + d` and
  calls this; `Instant::sleep_until(t)` calls it with `t` directly. An
  absolute deadline does not accumulate drift over repeated sleeps.
- **A deadline already in the past returns `0` immediately** — it is not an
  error. `Instant::sleep_until(past)` must be a no-op.
- A **negative** deadline is `EINVAL`.
- The call **must not return before the deadline** (it may return later —
  oversleep is permitted and expected at a 10 ms granularity). A sleep that
  returns early is a contract violation, and the `std` side must prove it
  does not.
- The call **must not burn CPU while waiting**. See §4.3.

### 2.4 The errno set

Use the kernel's existing values (`kernel/src/userland/syscall.rs:50-55`):
`EINVAL` (-1), `EFAULT` (-2), `ENOMEM` (-12), `EPERM` (-13), `ENOSYS` (-38).
**Do not invent a new errno** for this slice: `docs/syscall-abi.md` and the
`userlib` mirror list them, and the ABI drift guard
(`xtask/src/abi.rs`) compares the kernel and the mirror.

- `clock_monotonic` — **cannot fail** (it is derived from a monotonic
  counter). If it ever can, that is a bug, not an errno.
- `clock_realtime` — `EINVAL` when the RTC is unavailable or the epoch
  overflows `i64`.
- `clock_sleep` — `EINVAL` for a negative deadline.

---

## 3. The clock design — the three decisions this slice makes

### 3.1 Resolution: the **PIT tick** is the time base (10 ms)

The kernel's existing monotonic source is `pit::ticks()`
(`kernel/src/pit.rs:44-46`), a counter incremented by the **IRQ0** handler
(`kernel/src/pit.rs:39-41`). `pit::HZ` is **100**, so one tick is **10 ms**.

**Decision: `clock_monotonic` returns `pit::ticks() * 10_000_000`.** No new
hardware access, no calibration, no new failure mode. The value is exact at
tick boundaries and monotonic in between.

**Why not a finer clock.** Three refinements were considered and rejected
for *this* slice; each is a separate piece of hardware-dependent work with
its own failure modes:

| Refinement | Why not now |
|---|---|
| **Read the PIT's live counter** (ports `0x40`/`0x41`) | The PIT is programmed in **mode 3** (`kernel/src/pit.rs:30`), whose counter is reloaded each period and decrements by **2** per input clock. Reconstructing sub-tick time from a reloading, ×2-decaying counter is racy and fiddly — the opposite of this repository's fail-closed discipline. |
| **`rdtsc`** | The TSC is already used in the kernel, but only as an **entropy** source (`kernel/src/entropy.rs:59,85,123-129`) — never as a clock. To be a clock it needs a **frequency calibration** against the PIT, a 64×64→128 multiply/divide in `no_std` (a runtime call), and a documented story about what happens if the calibration is wrong. The TSC's *invariance* on the target is not something this repository may assume silently. |
| **Raise `pit::HZ`** | 100 → 1000 Hz would give 1 ms ticks, but it multiplies the interrupt rate by ten on a 2.16 GHz Core2 and changes the timing assumptions of the **whole** network stack (`kernel/src/clock.rs` documents smoltcp's 10 ms delayed-ACK tolerance). That is a wide blast radius for a clock slice. |

**The consequence, stated plainly:** `Instant::elapsed()` has **10 ms**
granularity and `thread::sleep(Duration::from_millis(1))` sleeps about
**10 ms**. `std` permits both (a sleep may oversleep; `Instant` has no
resolution guarantee). **Record this in the `std` PAL's docs** so nobody
later mistakes it for a bug. If frame pacing later proves to need better
than 10 ms, that is a **new, separate** slice with its own measurement — not
a quiet change to this one.

### 3.2 `clock_realtime`: read the CMOS, compose the epoch

`kernel/src/rtc.rs` already provides `now_epoch() -> Option<u64>`
(`kernel/src/rtc.rs:81-83` → `rtc::to_epoch`), and it handles the CMOS
update-in-progress handshake (`kernel/src/rtc.rs:63-82`). **Reuse it** — do
not read the CMOS ports a second way.

- Return `epoch_seconds * 1_000_000_000` as `i64`, with **checked**
  arithmetic. On overflow or an unavailable RTC: `EINVAL`.
- The nanosecond part is **0** (see §3.3).

### 3.3 The realtime clock's fractional part is **zero** — and that is honest

The CMOS RTC's standard register layout has **no sub-second field**. The
kernel's `rtc::now_epoch()` therefore yields **whole seconds**. The
alternative — composing the epoch with the monotonic clock's remainder —
requires knowing the sub-second offset of the epoch, which the RTC does not
provide; inventing one would produce a clock that is *almost* right and
silently wrong.

**Decision: `clock_realtime` returns whole-second precision.** The
nanoseconds field of the returned value is always **0**. `std`'s
`SystemTime::now()` therefore has **1-second** resolution — which `std`
permits (`SystemTime` documents no resolution guarantee) — and
`UNIX_EPOCH` arithmetic works exactly.

### 3.4 One time base, two readings

`clock_monotonic` and `clock_sleep` **share** the monotonic base. A
`clock_sleep` deadline is in the **same** units and the **same** epoch as
`clock_monotonic` — a deadline of `T` means "when `clock_monotonic()`
returns ≥ `T`". This is the invariant the `std` PAL's `Instant::sleep_until`
depends on, and it must be **stated in the kernel's doc comment** so a
future reader cannot re-base one of them.

---

## 4. The kernel side

### 4.1 Where the numbers live

`kernel/src/userland/syscall.rs:36-48` holds the "Stable syscall numbers
(mirrored in `userlib`)" block. Add:

```rust
/// `clock_monotonic() -> i64` (nanoseconds since boot, monotonic)
pub const NR_CLOCK_MONOTONIC: u64 = 42;
/// `clock_realtime() -> i64` (Unix epoch nanoseconds)
pub const NR_CLOCK_REALTIME: u64 = 43;
/// `clock_sleep(deadline_ns: i64) -> i64` (sleep until a monotonic deadline)
pub const NR_CLOCK_SLEEP: u64 = 44;
```

and the matching arms in `dispatch_inner` (the `match nr` at
`kernel/src/userland/syscall.rs:101`).

**`clock_sleep` is the one arm that cannot return the incoming frame** — it
must hand back the **next runnable process's** frame, exactly like the
`NR_YIELD` arm (`kernel/src/userland/syscall.rs:104` returns
`(0, sys_yield(ptr))`). The dispatch already has the machinery: `dispatch`
and `dispatch_resume` (`:75-93`) both route through `dispatch_inner`, and
the `int 0x80` hook installs the returned frame. Follow the `NR_YIELD` arm's
shape.

### 4.2 The sleep deadline lives in the scheduler's `Process`

`sched::block(pid)` and `sched::unblock(pid)`
(`kernel/src/userland/sched.rs:461-484`) set and clear `State::Blocked`.
They carry **no deadline**. This slice adds one:

- a **deadline field** on the scheduler's `Process` (nanoseconds, monotonic),
  plus the API the syscall needs — e.g. `sleep_until(pid, deadline_ns) ->
  bool` that records the deadline **and** blocks in one atomic step, and
  `wake_expired(now_ns) -> usize` that unblocks every expired sleeper.
- **Fail closed:** `sleep_until` must refuse (`false`) if the process is not
  `Running`/`Ready`, exactly as `block` does, and it must **not** leave a
  stale deadline behind on a refused call.

### 4.3 The wake-up: the **tick hook** unblocks expired sleepers

`kernel/src/pit.rs:59` is the scheduler seam for IRQ0, and
`kernel/src/userland/sched.rs:861` (`sched::on_tick`) is its implementation.

**The deadline scan must be a separate pass**, *before* the preemption
logic — and it must run **even when the current pid is 0 or the scheduler is
not active**, because a sleeper can be blocked while PID0 is the current
task. `on_tick` today returns early when `pid == 0 || !SCHED_ACTIVE`
(`kernel/src/userland/sched.rs:866-868`); a deadline scan placed after that
early return would **never fire** in exactly the case it exists for. This is
the single most likely way to get this slice wrong — a sleep that never
wakes, and a lane that times out instead of failing.

`wake_expired` compares each blocked process's deadline against the current
monotonic reading and unblocks the expired ones. At a 10 ms tick, a sleeper
wakes **within one tick** of its deadline — i.e. it oversleeps by **< 10 ms**,
which the contract permits.

### 4.4 The sleep must not burn CPU

The repository's constraint is explicit: the idle guest must not sit in a
100 % CPU busy-loop (fan noise). A sleeping task must therefore **block**,
not spin:

- The task calls `sleep_until` → it is marked `Blocked` → the scheduler
  picks the next runnable task.
- With no other runnable task, the kernel idles via the existing path
  (`idle_syscall` → `sti` + `hlt`), waking on the next IRQ0 tick
  (≤ 10 ms). The CPU is halted for essentially the whole sleep.

**This is the whole point of the slice**, and it is why `clock_sleep` is a
kernel syscall and not a userland `clock_monotonic` + `yield` loop.

### 4.5 `clock_monotonic` must not be fooled by the tick's own race

`pit::ticks()` is an `AtomicU64` incremented with `Ordering::Relaxed`
(`kernel/src/pit.rs:39-41`). `Relaxed` is sufficient for a monotonic
counter that only ever increases: the value read is some value the counter
held, and it never goes backwards. **Do not** "fix" the ordering as part of
this slice — it is not needed for monotonicity, and changing it touches the
interrupt path for every other subsystem. If you believe it is wrong, report
it; do not change it here.

---

## 5. The `userlib` mirror

`userlib/src/lib.rs` mirrors every syscall number and provides the typed
wrapper (`userlib/src/lib.rs:161-175` shows the `r#yield` / `yield_now` /
`time` pattern). Add:

- the three `NR_*` constants, matching the kernel's values **exactly**;
- `clock_monotonic_ns() -> i64`, `clock_realtime_ns() -> i64`,
  `clock_sleep_until(deadline_ns: i64) -> i64`.

**The mirror is a *contract*, not a convenience.** The ABI drift guard
(`xtask/src/abi.rs`) fails closed when the kernel's numbers, the mirror's
numbers and `docs/syscall-abi.md` disagree — so all three must move in the
**same change**.

Name the wrappers for what they are: `time()` is **milliseconds** and stays
that way (other code uses it); the new ones say **ns** in their names.
Do not change `time()`'s unit — that would silently break every caller
(`user/desktop/src/http.rs:70`, `user/desktop/src/main.rs:140` and others).

---

## 6. The `std` side — a `sys/time/reemplazo` backend

The plan's inventory (`docs/std-port-plan.md:137`) records the gap:

> `sys/time` | `sys/time/mod.rs:1-43` | `unsupported` (`:39-42`) | `Instant`,
> `SystemTime`, `UNIX_EPOCH`

So this slice creates the backend the plan asks for, following the shape of
the three that already landed:

| backend | landed by | patch |
|---|---|---|
| `sys/io/error/reemplazo` | D2 | `user/stdpal/patches/0002-…` |
| `sys/thread_local/key/reemplazo` | D3 | `0003-…` |
| `sys/random/reemplazo` | D3b | `0004-…` |
| `sys/alloc/reemplazo` | D4 | `0005-…` |
| **`sys/time/reemplazo`** | **D5a (this slice)** | **`0006-…`** |

The patch number is **0006** because D4's `0005` takes that number. If D4
has not landed, this is a STOP (§1.2).

### 6.1 The `reemplazo_syscall` seam

The PAL's syscall seam is `reemplazo_syscall` (introduced by D4's packet,
`28-std-d4-mapping-allocator.md` §5.4). The time backend must reach the
kernel **through the same seam** — not by inventing a second one, and not by
calling the `userlib` crate (the patched `std` cannot depend on a workspace
crate; it is built for `x86_64-unknown-none` from a patched `rust-src`).

The seam's shape must extend to carry a **number plus up to two `u64`
arguments** — `clock_sleep` takes one. If D4's seam only carries "no
arguments", widen it; if it already carries arguments, use them. **Do not
add a second seam.**

**The seam's mount rule** (from D4's packet, and it still holds): the
`reemplazo_syscall` definition must live **outside** the mounted namespace
— in a **submodule** or via `#[path]` with the definition elsewhere. A
same-scope `include!` is **E0428**: the PAL's
`unsafe extern "C" { fn reemplazo_harness_syscall }` collides with the
harness's own definition.

### 6.2 What the backend must provide

- `Instant::now()` → `clock_monotonic` (42).
- `SystemTime::now()` → `clock_realtime` (43).
- `thread::sleep(d)` → `clock_sleep(Instant::now() + d)` (44).
- `UNIX_EPOCH` → the epoch origin, as `std` defines it.

**Fail closed:** if a clock call returns a negative errno, the backend must
**not** fabricate a value. `Instant::now()`'s upstream contract has no
error channel, so the honest behaviour is to **abort loudly** (the same
shape D3b's random backend uses when there is no entropy syscall: *"must
fail **loudly**"*, `20-std-port-s1.md`). A silent `0` would make a broken
clock look like 1970.

### 6.3 The `std` build's diagnostic count

The `std` build's baseline is **0 diagnostics, exit 0** (D3b's result), and
**the diagnostic count is the progress metric — it must go down, never
sideways or up.** Adding `sys/time/reemplazo` should not *create* a
diagnostic; if it does, record it verbatim and **STOP** (D4's STOP item 8).

### 6.4 The build substrate (do not re-derive these)

- `user/stdpal/prepare-sysroot.sh` refuses to run **outside a git checkout**
  and refuses a destination whose *physical* parent is outside the repo. A
  scratch copy must be **`git init`-ed as its own repo**.
- `user/stdpal/target/` must stay **physical** — **never** symlink it.
- **`RUST_SRC_PATH` is not honored** by the pinned Cargo's `build-std`. The
  working override is **`__CARGO_TESTS_ONLY_SRC_ROOT`**.
- The `std` build needs `#![feature(restricted_std)]` and **`ENTRY(main)`**
  in its linker script (with `ENTRY(_start)` the linker GC'd nearly
  everything and emitted "cannot find entry symbol _start").
- The pinned toolchain is `nightly-2026-11-20`; the preparer's rustc/cargo
  commits are pinned in `user/stdpal/prepare-sysroot.sh:9-15` and the
  preparer is **fatal** if they differ.
- The **`std`-linked ELF is not bit-reproducible across build roots** (three
  roots → three SHA-256s; only a 26-character crate-disambiguator differs).
  Size from the **page-rounded extents, never a hash**.
- The `std` build's ISA scan (`user/stdpal/scan_isa.py`, the **two-argument**
  form) must stay clean: the baseline is
  `ISA_SCAN_OK instructions=4906 unique_mnemonics=86 sse3_ssse3=0
  sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=9
  forbidden_target_features=0 cfg_target_features=4`.

---

## 7. UAL-7's ring-3 proof — the frame-pacing gate

UAL-7's promise is *"timers and frame pacing"*. Its proof is the **same**
slice's userland work, not a second implementation
(`30-ual6-8-input-timers-threads.md`).

### 7.1 The target: the desktop's idle loop

`user/desktop/src/main.rs:145-164` is the loop to convert:

```rust
let key = sys::key_read();
if key == sys::KEY_NONE {
    idle_polls = idle_polls.saturating_add(1);
    let _ = sys::yield_now();
    continue;
}
```

That is a **poll**: it spins on the key port and yields between attempts. It
is exactly what `clock_sleep` exists to replace. After this slice, the idle
path **sleeps until a monotonic deadline** instead.

**Constraint:** the desktop app is a **standalone workspace**
(`user/desktop/Cargo.toml`) with its own `Cargo.lock` and its own
`user.ld`/`start.S` link args in `build.rs`. It also has the **strict ring-3
ELF contract**: `validate_user_elf` rejects a **second writable `PT_LOAD`**
and any non-empty **`.bss`**. A sleep call adds **no** static mutable
state — keep the deadline in a **stack local**.

### 7.2 The proof must be **quantitative**, not a vibe

"it sleeps now" is not a proof. The gate must **measure**:

1. **The sleep does not return early.** The app reads `clock_monotonic`
   before and after a sleep and the lane asserts the delta is **≥** the
   requested duration. This is the `std`-side contract of `thread::sleep`
   as well, and it is checkable from the host.
2. **The loop is not busy-polling.** The app counts its iterations over a
   **fixed wall-clock window** and prints the count. A busy-poll loop
   iterates in the **hundreds of thousands**; a sleeping loop iterates at
   most ~**100** per second (one per 10 ms tick). The lane asserts the
   count is **within a bound** — e.g. ≤ 200 iterations for a 1-second
   window. That number is a **bound**, not a tautology: the assertion fails
   loudly if the sleep is replaced by a spin.
3. **The frame-pacing behaviour is preserved.** The interactive checks
   (`desktoptest`'s tab switching, editor save/read-back, terminal echo)
   must still pass **with** the sleep in place. A sleep that is too long
   would make the app feel dead; a sleep that is too short would not be a
   sleep. The lane's existing interactive proof covers the first.

**The iteration-count bound is the strongest of the three** and must be in
the lane, not only in the app's own output.

### 7.3 Where the app's proof lives

D-17/O6 settled that the GPUI-shaped ring-3 proof lives in
`user/net/src/gpui.rs`. **This is not that proof.** UAL-7's frame-pacing
proof belongs to the **desktop**, whose loop is the thing being fixed. Do
not create `user/gpui` in this slice — it is G1's deliverable
(`31-ual10-gpui-shaped-api.md` §9), and H2 owns adding it to the host gate.

---

## 8. Scope

### 8.1 Files this slice may touch

| Surface | Files |
|---|---|
| kernel | `kernel/src/userland/syscall.rs`, `kernel/src/userland/sched.rs`, `kernel/src/clock.rs` (or a new `kernel/src/userland/clock.rs` — your call, but **one** place owns the monotonic base) |
| mirror | `userlib/src/lib.rs` |
| ABI docs | `docs/syscall-abi.md` |
| `std` port | `user/stdpal/patches/0006-std-time-reemplazo-s1.patch` (new), `user/stdpal/README.md`, `user/stdpal/PATCHING.md`, `user/stdpal/STD-BUILD-LOG.md`, the committed host harness (path and form are yours, per D4's §5.4), optionally `user/stdpal/examples/std-linked.rs` |
| ring-3 proof | `user/desktop/src/main.rs` (+ its own files if you split them) |
| lanes | `xtask/src/main.rs` (the `desktoptest`/`smoke-user` marker wiring **only**), `xtask/src/desktop.rs` (the new assertions **only**) |
| plan tables | `docs/std-port-plan.md` (the §4 table's stage column), `docs/agent-briefs/20-std-port-s1.md`, `docs/agent-briefs/30-ual6-8-input-timers-threads.md` |

### 8.2 Files this slice must **not** touch

- `kernel/src/memory.rs`, `kernel/src/userland/mm.rs`, `mmpolicy/**` — D1's.
- `kernel/src/git_store.rs`, `kernel/src/git_push.rs`, `git-pack/**` — the
  install-lane slice's.
- `user/stdpal/patches/0001`–`0005`, `user/stdpal/prepare-sysroot.sh`,
  `user/stdpal/scan_isa.py`, `user/stdpal/tests/test_scan_isa.py`,
  `user/stdpal/targets/x86_64-reemplazo-user.json` — the substrate's.
- `user/stdpal/.cargo/config.toml` — load-bearing; **never** edit it.
- `user/net/**`, `user/gpui/**` (does not exist yet), `userlib/**` other
  than `userlib/src/lib.rs`.
- `docs/agent-briefs/91-decisions-ledger.md`, `docs/roadmap.md`,
  `AGENTS.md` — the **operator's**.
- `user/stdpal/targets/x86_64-reemplazo-user.json`'s `"singlethread": true`
  — that is **UAL-8's** obligation, **not** this slice's. Removing it here
  would make the `std` build pretend it has threads it does not.

### 8.3 The shared tree

The live tree is a **shared, moving workspace**. Other agents are landing
in `kernel/src/git_store.rs`, `kernel/src/git_push.rs`,
`git-pack/src/write.rs`, `xtask/src/main.rs`, `mmpolicy/tests/policy.rs`
and `docs/agent-briefs/31-ual10-gpui-shaped-api.md`. **Leave them alone.**
Never run a **writing** `cargo fmt` in the live tree — use
`rustfmt --edition 2024 <file>` on your own files only.

**Never run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — the operator owns those exclusively.

---

## 9. The gates

### 9.1 Host-side (the slice author runs these and reports the exit codes)

| gate | expected |
|---|---|
| `cargo test -p mmpolicy` | 0 (report the count) |
| `cargo test -p xtask` | 0 (report the count) |
| `cargo xtask check` | 0 |
| `cargo fmt --all -- --check` | 0 |
| `git diff --check` | 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | **101** — pre-existing, the untouched `user/hello` crate's host-test `no_std` unwinding / duplicate `panic_impl`. Reproduce it on the parent and say so. **Do not fix it as a side effect.** |
| the `std` build (§6) | exit 0, **0 diagnostics** |
| the ISA scan + its five negative controls | clean (the baseline in §6.4) |
| the host harness (§6.1) | exit 0, with the harness's own mutation proof |

**The ring-3 host build needs explicit `RUSTFLAGS`:**

```sh
CARGO_TARGET_DIR="$TMP/opencode/target-d5a" \
RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large" \
cargo build --manifest-path user/desktop/Cargo.toml --release --target x86_64-unknown-none
```

The `RUSTFLAGS` are **not optional** — the bare form fails at link with
dozens of `relocation R_X86_64_32S out of range` errors (the code model is
deliberately scoped to the xtask cargo invocation at
`xtask/src/build.rs:219-222`). **Prove both** forms and report both exit
codes. **Never** use `-C target-cpu=native`; the baseline is x86-64-v1
(SSSE3 ceiling).

### 9.2 The operator's lanes (the acceptance)

- `cargo xtask desktoptest` — the frame-pacing gate: the iteration-count
  bound, the sleep-not-early assertion, and the unchanged interactive
  checks.
- `cargo xtask smoke-user` — the ring-3 chain still passes with the sleep in
  place.
- `cargo xtask smoke` — the plain lane is untouched.
- `cargo xtask stdhello-test` — if D4 changed the `std` link, it must still
  link.

---

## 10. The reviewer's attack list

1. **The wake-up can actually fire.** Prove the deadline scan runs even when
   the current pid is **0** and even when `SCHED_ACTIVE` is **false**
   (§4.3). A sleep that never wakes is the worst outcome of this slice and
   it is *silent* — the lane would time out, not fail.
2. **The sleep returns no earlier than the deadline.** Measure it; do not
   reason about it.
3. **The sleep does not burn CPU.** The iteration-count bound (§7.2) must
   fail loudly if the sleep is replaced by a spin. Try the mutation.
4. **The time base is shared.** `clock_sleep`'s deadline and
   `clock_monotonic`'s reading must be in the same units and the same
   epoch. Check the constants, not the prose.
5. **`clock_realtime` fails closed.** An unavailable RTC and an epoch that
   overflows `i64` must both produce a negative errno, **never** a wrapped
   value and **never** `0`.
6. **The monotonic clock is monotonic.** It must never decrease, including
   across the `Relaxed` tick increment and a tick that lands between the
   read and the use.
7. **The `userlib` mirror and the kernel agree**, and
   `docs/syscall-abi.md` agrees with both — the ABI drift guard
   (`xtask/src/abi.rs`) must be **green**, and the guard must actually
   **catch** a mismatch (inject one).
8. **`time()`'s unit did not change.** Any caller that assumed milliseconds
   and now gets nanoseconds (or vice versa) is a silent corruption.
9. **The `std` backend fails loudly**, and the `std` build's diagnostic
   count did not go **up**.
10. **The seam was not duplicated** and the mount rule was honoured (no
    E0428).
11. **The ISA scan is clean** and the negative controls still fail.
12. **The desktop's ELF contract still holds** — exactly one writable
    `PT_LOAD`, `memsz == filesz`, no non-empty `.bss` (check with
    `readelf -lW` / `readelf -SW` on the built ELF). A sleep deadline kept
    in a **static mut** would break this.
13. **The slice stayed in scope** — no number outside **42**/**43**/**44**,
    and `"singlethread": true` is still there.

---

## 11. STOP-and-report

Stop and report — do not guess, do not expand the slice — if any of these
fires:

1. **D4 has not landed** (§1.2).
2. The `std` build's diagnostic count goes **up** after the patch — record it
   verbatim; a new diagnostic is not this slice's to fix.
3. The `reemplazo_syscall` seam cannot be widened to carry a syscall number
   and an argument **without** a repository-file change outside §8.1 —
   report it. **Do not** silence `unexpected_cfgs` with
   `#[allow(unexpected_cfgs)]` inside the generated file (that makes the lint
   blind for every future cfg in `std`), and **do not** edit
   `user/stdpal/.cargo/config.toml`.
4. The monotonic base cannot be derived from `pit::ticks()` without changing
   `pit::HZ` or the tick's atomic ordering — report it rather than changing
   the interrupt path (§3.1, §4.5).
5. The scheduler cannot carry a per-process sleep deadline without
   restructuring `Process` beyond a field and two functions — report it.
6. The RTC read cannot be reused from `kernel/src/rtc.rs` — report it rather
   than adding a second CMOS reader.
7. A `clock_sleep` that cannot avoid burning CPU without a **blocked** task
   state — report it. Do not fall back to a userland `yield` loop and call
   it a sleep.
8. The kernel's `Process` struct or the `VmaSet` copy grows enough to
   threaten the 16 KiB per-PID kernel stack (D1 measured `VmaSet` at **1256
   bytes**, 7.7 % of the stack) — report the new size.
9. The desktop's ELF contract cannot be preserved with the sleep in place
   (a second writable `PT_LOAD` or a non-empty `.bss` appears) — report it.
10. The `std` backend cannot be made to fail loudly without changing
    upstream `std` outside the one new module — report it.

---

## 12. What remains after this slice

- **D5b** — the `std`-only remainder (**45**–**51**): `random_bytes` (which
  must **wire up** D3b's `sys/random/reemplazo`, which currently fails
  loudly for want of an entropy syscall), `fs_seek`, `fs_truncate`,
  `fs_unlink`, `fs_rename`, `proc_args`, and `mem_map_aligned` — the last
  of which must **retire D4's alignment restriction** (D4's allocator
  refuses alignments above 4 KiB because the live `mmap`/`munmap` cannot
  trim a sub-range).
- **UAL-6** — the unified ring-3 input service (**40**, **41**), the
  prerequisite for click-driven UI and for the GPUI packet's
  `Window::poll_event` to swap its **body** without changing its signature.
- **D6 + UAL-8** — threads, TLS base publication and the futex (**52**–
  **57**), including the removal of `"singlethread": true`.
- **D7 + UAL-9** — the generalised spawn / wait-any / pipes (**58**–**60**).
- A **ring-3 `std` lane** — no lane runs a `std`-linked binary in ring 3
  yet. D5a plus UAL-8 are what make one possible.
