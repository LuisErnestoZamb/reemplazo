# Stage D5a + UAL-7 — the three clocks (42, 43, 44)

**Status:** ready to launch, **after the 2026-12-04 rewrite and the third
cross-review's fixes**. The first version of this packet was **cross-reviewed
and FAILED** — 4 F1, 4 F2, 7 F3
(`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-brief-35.md`);
§13 is that record. The rewrite was **FAILED again** — 1 F1, 3 F2, 6 F3
(`review-brief-35-r2.md`); §14 is that record. The **third** cross-review
landed **PASS-WITH-FIXES — F1 × 0, F2 × 2, F3 × 8**
(`review-brief-35-r3.md`): the **architecture holds** (both prior F1s are
genuinely closed, and the reviewer proved the §6 seam compiles and reproduced
§6.3's three negative claims exactly). What remained were **two F2s, both in
the gate/STOP prose rather than in the design**, and **eight F3s**, mostly
citation precision plus two operator-side documentation leftovers. **All ten
are closed in this revision; §15 is the record.**

**Author:** Kimi K3.1 Pro. **Reviewer:** MiniMax-M3.1-Flash (the third pass);
a model that did not author it.

**The slice's author and reviewer are not the packet's** (D-30, 2026-12-04):
the **code** is authored by **GLM-5.3-Flash**, and the **reviewer of record**
for a GLM-authored slice is **Kimi K3.1 Pro**. The line above names the
*packet document's* author and reviewer. This packet is **not yet
implemented** and **not yet re-reviewed**.

This is the first slice of the **`std` port's S1 stage** and, at the same
time, **UAL-7** (timers and frame pacing). The two are **the same work** —
see `30-ual6-8-input-timers-threads.md` and decision **D-15**
(`91-decisions-ledger.md`), which publishes **one** canonical table for the
whole reserved block **40–60**.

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
> **D4 → D5a + UAL-7 → UAL-6 → D6 + UAL-8 → D5b → D7/UAL-9.**
>
> **D-24 (operator, 2026-12-04): the first two steps swap.** UAL-6
> (**40**, **41**) is landing **before** this slice, because UAL-10's
> GPUI-shaped toolkit needs it and UAL-6 has no dependency on the clock.
> The two are independent, so the swap changes nothing about the work — but
> it changes the **ABI's shape** at the moment this slice lands, so it is
> recorded here (§7).

---

## 0. What this milestone is, and what it is not

**It is** three syscalls that give ring-3 code a real clock:

- a **monotonic** clock in **nanoseconds** since boot;
- a **wall-clock** read of the CMOS RTC;
- a **sleep** that does not burn CPU.

…landed in the kernel, mirrored in `userlib`, documented in
`docs/syscall-abi.md`, wired into the patched upstream `std` as a
`sys/time` **and** a `sys/thread` backend, and proved from **two
directions** in one change: the `std` side (`Instant::now`,
`SystemTime::now`, `thread::sleep`) against a host harness, and the ring-3
side (the desktop's frame-pacing loop stops polling).

**It is not** the rest of S1. `random_bytes` (**45**) is D5b. So are the
file operations, `proc_args` and `mem_map_aligned`. **Do not** implement
them here, and **do not** take their numbers.

**It is not** UAL-8 (threads/TLS, **52**–**57**) or D7/UAL-9 (spawn /
wait-any / pipes, **58**–**60**).

**It is not** a change to the live ABI's *existing* numbers: the live ABI
keeps every number it has and this slice adds **42**, **43**, **44**. The
block **40–60** is D-15's; take the number from that table, never invent
one.

---

## 1. Preconditions — what must land first

### 1.1 D1 and D1b — landed

`78e8196` ("feat(std): raise user mapping caps for real std workloads (D1)")
raised `MAX_LIVE_PAGES` to **96**, `MAX_PAGES_PER_MAPPING` to **96**,
`MAX_LIVE_VMAS` to **38** and `MAX_WINDOW_SPAN` to **4 MiB**.

`cd295cb` ("fix(mmpolicy): bound the surface band's cumulative span (D1b)")
closed D1's cross-review F2-1: the surface band's **cumulative** span is
now bounded by `MAX_SURFACE_SPAN_BYTES = 16 MiB` with a monotone high-water
mark, and `MAX_TABLE_FRAMES_PER_PROCESS` is re-derived to **11**.

**This slice touches neither.** The clock needs no new mapping and no new
cap.

### 1.2 D4 — the mapping-backed `GlobalAlloc` — landed

`ab6869b`. **D5a's `std` proof requires D4**: a `std`-linked program cannot
*run* without a real allocator. The **kernel**, **`userlib`** and
**ring-3 frame-pacing** parts do not depend on D4 — but **do not split the
slice** to get them landed early: the `std` proof is what makes the clock's
contract meaningful.

**If D4 has not landed, STOP and report.**

### 1.3 UAL-6 — landed (D-24)

**40** (`gfx_event_read`) and **41** (`gfx_wait_event`) are live before this
slice lands. That makes the post-D5a ABI **contiguous**: **45 numbers,
`0..=44`**. §7's doc update depends on that.

### 1.4 What must **not** be assumed

- **Not** that the live `time()` (number **3**) is a nanosecond clock. It is
  **milliseconds**: `kernel/src/userland/syscall.rs:252-256` returns
  `crate::clock::now_ms()`, and `kernel/src/clock.rs:23-25` computes
  `pit::ticks() * 1000 / pit::HZ`. `pit::HZ` is **100** (`kernel/src/pit.rs:14`),
  so the tick granularity is **10 ms**.
- **Not** that the CMOS RTC has sub-second resolution. It does not (§3.3).
- **Not** that `std::thread::sleep` routes through `std`'s **time** backend.
  It routes through **`sys/thread`**: `std/src/thread/functions.rs:292` →
  `std/src/sys/thread/mod.rs:129-135` (the `_` arm) → `sys/thread/unsupported.rs:44-46`,
  whose body is `panic!("can't sleep")`. **This is F1-1 of the failed
  review, and §6 is built around it.**
- **Not** that `std::time::Instant` has a sleep method. In the pinned
  nightly it has **none** (`grep -n "pub fn sleep\|pub fn sleep_until"
  std/src/time.rs` → no match). The absolute-deadline API is
  `std::thread::sleep_until` — **`#[unstable(feature = "thread_sleep_until",
  issue = "113752")]`** (`std/src/thread/functions.rs:393-396`) — so it is
  **not** reachable from a stable program.
- **Not** that the scheduler can park a blocked task. `sched::block` /
  `sched::unblock` exist with **no callers** (`kernel/src/userland/sched.rs:461-484`),
  and the scheduler **cannot** park one today: `schedule` forces the old
  pid back to `Running` when nobody else is ready
  (`kernel/src/userland/sched.rs:536-543`), and PID0 is never a `Ready`
  candidate (`sched.rs:332-349`, `:589-600`). This is F1-4 of the failed
  review, and §4.3 is built around it.
- **Not** that the PIT tick reaches the scheduler while a syscall is in
  flight. `pit::on_tick` returns early for a **ring-0** frame
  (`kernel/src/pit.rs:65-68`), and a syscall frame *is* ring 0. The tick
  **counter** still advances (`kernel/src/idt.rs:398` calls `pit::tick()`
  *before* `pit::on_tick`'s gate) — that is the fact §4.3 depends on. This
  is F1-3 of the failed review.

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
- The nanosecond part is **0** — see §3.3.

### 2.3 `clock_sleep` (44)

- The argument is an **absolute monotonic deadline in nanoseconds**, not a
  duration. `std`'s `thread::sleep(d)` computes `now + d` and calls this;
  `std::thread::sleep_until(deadline)` (**unstable**) calls it with the
  deadline directly. An absolute deadline does not accumulate drift over
  repeated sleeps.
- **A deadline already in the past returns `0` immediately** — it is not an
  error.
- A **negative** deadline is `EINVAL`.
- **A deadline more than `MAX_SLEEP_NS` (60 s) beyond the current reading is
  `EINVAL`.** See §2.5 — this bound is the slice's protection against a
  ring-3 process parking the whole kernel for hours.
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
- `clock_sleep` — `EINVAL` for a negative deadline or a deadline beyond the
  cap.

### 2.5 `MAX_SLEEP_NS` — why the sleep needs a bound

§4.3 parks the **whole kernel** in the syscall. A ring-3 process that asks
for a deadline 292 years away would therefore park the machine for 292
years — a **one-instruction denial of service**, and the process cannot even
be killed while it sleeps.

**Decision: `MAX_SLEEP_NS = 60_000_000_000` (60 s).** A deadline further
than 60 s ahead is refused with `EINVAL`.

The **`std` side must not turn this into a refused sleep**: upstream's
`thread::sleep(d)` promises to sleep *at least* `d`, so the backend
**chunks** a long duration into ≤ 60 s pieces and loops (§6.4). A
one-hour sleep is therefore 60 chunks, each an absolute deadline — no
drift, no refusal.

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
| **Read the PIT's live counter** (ports `0x40`/`0x41`) | The PIT is programmed in **mode 3** (the SAFETY comment at `kernel/src/pit.rs:29-30`), whose counter is reloaded each period and decrements by **2** per input clock. Reconstructing sub-tick time from a reloading, ×2-decaying counter is racy and fiddly — the opposite of this repository's fail-closed discipline. |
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
(the function spans `kernel/src/rtc.rs:48-86`; `rtc::to_epoch` is called at
`:82`), and it handles the CMOS
update-in-progress handshake (`kernel/src/rtc.rs:49-58`, bounded by
`UIP_SPINS = 1_000_000` at `:43`). **Reuse it** — do not read the CMOS
ports a second way.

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
returns ≥ `T`". This is the invariant the `std` PAL depends on, and it must
be **stated in the kernel's doc comment** so a future reader cannot re-base
one of them.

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

**`clock_sleep` returns the incoming frame** — it does **not** hand back
another process's frame. §4.3 explains why, and why the scheduler's shape
cannot be used here.

### 4.2 The monotonic base lives in **one** place

**One** place owns the monotonic base. The natural home is
`kernel/src/clock.rs` (which already owns `now_ms()`), beside it:

```rust
/// Whole **nanoseconds** since boot — the same PIT tick base as
/// [`now_ms`], at nanosecond resolution. `clock_monotonic` (42) and
/// `clock_sleep` (44) both use it, so a sleep deadline and a monotonic
/// reading are in the same units and the same epoch.
///
/// The base is **signed** (`i64`), not `u64`: the syscall's return value is
/// an `i64`, and a negative return is an errno (§2.1). A `u64` base would
/// wrap **negative** at the `i64` boundary (292 years), after which both of
/// §2.1's promises ("always ≥ 0", "never goes backwards") would be false and
/// the value would be read as an errno.
pub fn now_ns() -> i64 {
    // saturating, so the value never wraps into the past
    (pit::ticks().saturating_mul(10_000_000)).min(i64::MAX as u64) as i64
}
```

Use **`saturating_mul`**: a `u64` of nanoseconds is ~584 years and the
`i64` boundary is ~292 years, but `saturating` costs nothing and makes the
overflow behaviour explicit instead of wrapping to a time in the past.

**Do not** add a second monotonic base in `kernel/src/userland/`. **Do not**
change `pit::HZ`, and **do not** change the tick's atomic ordering
(`Relaxed` is sufficient for a counter that only ever increases — see
§4.5).

### 4.3 The parking design — the kernel-side bounded wait

> **D-22 (operator, 2026-12-04).** `clock_sleep` parks the **current**
> context **inside the syscall** and returns the **incoming** frame. It
> does **not** mark the task `Blocked`, does **not** switch to another
> process, and touches **no** scheduler code.

The shape, in one loop:

```text
1. if deadline_ns < 0                       -> EINVAL
2. if (deadline_ns as u64) > now_ns().saturating_add(MAX_SLEEP_NS)
                                             -> EINVAL       (§2.5)
   (the cast is exact — step 1 already refused a negative deadline, and
    `now_ns()` is signed, so the comparison is in one domain)
3. loop {
       if now_ns() >= deadline_ns           -> return 0
       idle_syscall()                       // sti; hlt; cli — ≤ 10 ms
   }
```

**Why this and not the scheduler.** The failed review established two
facts, both verified against the live tree:

- `pit::on_tick` **ignores a ring-0 frame** (`kernel/src/pit.rs:65-68`), and
  a syscall frame *is* ring 0 — so a deadline scan placed in
  `sched::on_tick` would **never fire** while the sleeper is inside the
  syscall. (F1-3.)
- `schedule` **forces the old pid back to `Running`** when nobody else is
  ready (`kernel/src/userland/sched.rs:536-543`), and PID0 is never a
  `Ready` candidate — so "hand back the next runnable process's frame" has
  **no** next runnable process, and a `Blocked` task is resumed
  immediately. (F1-4.)

Wiring the scheduler's `Blocked` state properly needs a waiter registry, a
tick-side wakeup above the ring-0 gate, and a fix for the "no other
runnable task" case. That is a **large, IRQ-context** change and it belongs
to **UAL-8** (threads), which needs a real blocking primitive anyway.

**What the design buys, stated honestly:**

- The CPU is **halted** between polls (`power::idle_syscall` is
  `sti; hlt; cli`), so the waiting process does **not** burn a core. This
  is the same mechanism `sys_yield` already uses
  (`kernel/src/userland/syscall.rs:237-250`), with the same safety
  argument: the `int 0x80` path runs in ring 0 with IF=0 and no live
  scheduler borrow, and IRQ0's handler does not reschedule a ring-0 frame.
- The deadline is honoured: the loop exits only when the reading is **≥**
  the deadline, so the sleep **never returns early**.
- The **tick counter advances while the process waits** —
  `kernel/src/idt.rs:398` calls `pit::tick()` **before** `pit::on_tick`'s
  ring-0 check — so the deadline really does move forward.
- **No other process runs during the sleep.** The sleep is a kernel-side
  park, not a scheduler handoff. On this target there is at most one
  ring-3 process in the lanes, so the difference is invisible today; it is
  recorded because it is a real limitation.
- The sleep is **bounded** by `MAX_SLEEP_NS` (§2.5), so it cannot park the
  machine indefinitely.

> **Do not "improve" the wait into a scheduler block** without solving
> both facts above first. That is the exact trap the failed review
> identified, and §11's STOP item 3 fires if you try.

### 4.4 The sleep must not burn CPU

The repository's constraint is explicit: the idle guest must not sit in a
100 % CPU busy-loop (fan noise). A sleeping task must therefore **halt**,
not spin:

- The CPU is halted by `idle_syscall()` for the whole wait, waking on the
  next IRQ0 tick (≤ 10 ms). It is **not** a `spin_loop()`.
- The loop **re-reads the clock after every wake**, so the deadline is
  honoured exactly; it never spins on a stale reading.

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
wrapper (`userlib/src/lib.rs:161-181` shows the `r#yield` / `yield_now` /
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

## 6. The `std` side — a `sys/time` backend **and** a `sys/thread` backend

### 6.1 Why two backends, not one

**F1-1 of the failed review.** `std::thread::sleep` does **not** route
through `std`'s time backend. Upstream:

```text
std/src/thread/functions.rs:292   pub fn sleep(dur: Duration) { imp::sleep(dur) }
std/src/sys/thread/mod.rs:129-135  the `_` arm → mod unsupported; pub use unsupported::{…, sleep, …}
std/src/sys/thread/unsupported.rs:44-46   pub fn sleep(_dur: Duration) { panic!("can't sleep"); }
```

and `std/src/sys/time/mod.rs` exports only `Instant`, `SystemTime` and
`UNIX_EPOCH` — **no sleep at all**. The plan says the same
(`docs/std-port-plan.md:136` lists `sys/thread`'s `sleep` as a *separate*
required backend; `:215` names `thread::sleep` as syscall 44's consumer).

**The plan's row 44 is half-stale, and this slice must fix it.** The row's
consumer cell names **two** consumers; the second is an `Instant`-based
sleep method that **does not exist** in the pinned nightly (§1.4 — there is
no such method on `std::time::Instant` at all), so the cell advertises a
consumer that cannot exist. §8.1 therefore authorises **two** edits to
`docs/std-port-plan.md`: the §4 table's **stage column** for row 44 (set to
**D5a**), and row 44's **consumer cell**, which must be reduced to
**`thread::sleep`** alone — the non-existent second consumer is **deleted**,
not reworded. Do not "inherit" the stale cell by citing the plan as
evidence: after this slice, the plan's row 44 and §6.1 must agree.

So a slice that patched only `sys/time` would leave `thread::sleep` as
`panic!("can't sleep")` — and the §9.1 host gate (which compiles and links)
**would not see it**. The slice's headline `std` claim would be false while
every gate was green.

### 6.2 The upstream file list — seven files, one seam

**Six** files are created or edited by this slice (rows 1–6); the **seventh**
is D4's alloc backend, re-pointed at the shared seam.

| # | Upstream file | What it holds |
|---|---|---|
| 1 | `library/std/src/sys/reemplazo.rs` | **NEW** — the **one** syscall seam (§6.3) |
| 2 | `library/std/src/sys/mod.rs` | **EDIT** — `#[cfg(target_os = "reemplazo")] mod reemplazo;` (declares the seam **once**) |
| 3 | `library/std/src/sys/time/mod.rs` | **EDIT** — the `target_os = "reemplazo"` arm → `mod reemplazo; use reemplazo as imp;` — the backend is a **child** of `std::sys::time`, so it is named **without** `super` |
| 4 | `library/std/src/sys/time/reemplazo.rs` | **NEW** — `Instant`, `SystemTime`, `UNIX_EPOCH` |
| 5 | `library/std/src/sys/thread/mod.rs` | **EDIT** — the `target_os = "reemplazo"` arm → `mod reemplazo; pub use reemplazo::sleep;` (the same child-module shape as row 3) |
| 6 | `library/std/src/sys/thread/reemplazo.rs` | **NEW** — `sleep(dur)` |

**plus one edit to D4's file:**

| 7 | `library/std/src/sys/alloc/reemplazo.rs` | **EDIT** — D4's private seam is replaced by a call into the shared seam (F1-2, §6.3) |

**`cfg_select!` selects the FIRST matching arm.** The new arms must be
placed **before** the `_` fallback arm in files 3 and 5. The
`target_os = "reemplazo"` arm in `sys/alloc/mod.rs` (D4's `0001`) sits
**after** the `any(target_family = "unix", …)` arm and works, because this
target's family is **not** `unix` — the `std` build has **0 diagnostics**,
which proves the `reemplazo` arm is the one selected.

**The patch number is `0006`**, because D4's `0005` takes that number
(`user/stdpal/PATCHING.md`: the series is applied in **C-locale lexical
order**, and `0005` deliberately layers on the S0 body `0001` introduced).
`0006` may edit `sys/alloc/reemplazo.rs` — the **patch files** `0001`–`0005`
are frozen, but the *series* is allowed to re-point the file `0005`
introduced, exactly as `0005` re-pointed the file `0001` introduced.

**`0006`'s upstream file set is exactly rows 1–7 of the table above**: it
**creates** rows 1, 4 and 6, **edits** rows 2, 3 and 5, and **re-points**
row 7. No patch in `0001`–`0005` touches `sys/mod.rs`, `sys/time/mod.rs` or
`sys/thread/mod.rs` — `0006` is the patch that introduces those three
edits, and §11 item 5 is scoped to the same seven-file boundary.

### 6.3 The seam — one definition, and how every backend reaches it

**F1-2 of the failed review.** D4's seam is
`unsafe fn reemplazo_syscall(nr: u64, a1: u64, a2: u64) -> i64` in
`library/std/src/sys/alloc/reemplazo.rs` (`patches/0005-…:52-71`), and it
is **private** — a sibling module cannot name it (`E0603`; the reviewer
reproduced it with `rustc`). The failed packet's instruction ("use the
existing seam; do not add a second seam") therefore could not compile, and
its STOP conditions did not cover the blocker it actually had.

**Decision (D-23): one shared seam module, `library/std/src/sys/reemplazo.rs`.**

- It holds **exactly one** copy of the `int 0x80` trampoline and of the
  `reemplazo_harness_syscall` extern declaration — the same body D4's
  `0005` introduced, lifted out of the alloc backend.
- It is declared **once**, in `library/std/src/sys/mod.rs`, under
  `#[cfg(target_os = "reemplazo")]`.
- **`reemplazo_syscall` is `pub(crate) unsafe fn`.** A *private* one is
  `E0603` — the failure D-23 exists to remove — and the reviewer reproduced
  it with `rustc`.
- **Every** backend reaches it through the **same relative path**:
  `super::super::reemplazo::reemplazo_syscall` — from
  `std::sys::alloc::reemplazo`, `std::sys::time::reemplazo` and
  `std::sys::thread::reemplazo`, `super::super` is `std::sys` in all three
  cases.
- D4's alloc backend loses its private copy and calls the shared one. Its
  **behaviour** does not change: same numbers, same arguments, same
  abort-on-failed-release path.

**Two different modules — do not confuse them.** The **seam** is
`std::sys::reemplazo`, one level **above** `std::sys::time` and
`std::sys::thread`; the **backends** are `std::sys::time::reemplazo` and
`std::sys::thread::reemplazo`, **children** of their own `sys` submodule.
The backends reach the seam *upwards* through `super::super::reemplazo::…`;
their own `sys` submodule reaches each backend by declaring it as a child
(`mod reemplazo;`). Writing `use super::reemplazo as imp;` inside
`sys/time/mod.rs` binds `imp` to the **seam** — which has no `Instant` — and
`E0432`s; the same inversion hits `sys/thread/mod.rs` with `sleep`. The
shape upstream uses (and the repository's own `0001` patch uses) is:

```rust
// library/std/src/sys/time/mod.rs
target_os = "reemplazo" => {
    mod reemplazo;              // the backend, a CHILD of std::sys::time
    use reemplazo as imp;
}
```

**The mount rule.** Two rules, and they are **not** the same rule:

1. **The seam is its own module.** The harness's `reemplazo_harness_syscall`
   **definition** stays at the harness's **crate root**, and the seam is
   **never `include!`d** into that scope — a same-scope `include!` of the
   PAL's `unsafe extern "C" { fn reemplazo_harness_syscall }` is the
   `E0428` case. Mounting with `#[path]` is **not** that case: the D4
   harness already mounts the PAL in a submodule and keeps its definition at
   the crate root (`user/stdpal/alloc-harness/harness.rs:25-26` mounts
   `mod pal`; `:321` defines the symbol at the crate root), so there is **no
   `E0428` today**.
2. **Every backend must be mounted at depth ≥ 2.** The backends reach the
   seam through `super::super::reemplazo`, so a backend mounted at the
   **crate root** is `E0433` (*"this `super` would go above the crate
   root"*). The D4 harness's current crate-root mount therefore has to
   become, e.g.

   ```rust
   mod sys {
       #[path = ".../sys/reemplazo.rs"] pub mod reemplazo;   // the seam
       pub mod alloc {
           #[path = ".../sys/alloc/reemplazo.rs"] mod reemplazo;  // the backend
       }
   }
   ```

   — which is exactly the arrangement the invariant below already requires.
   (The reviewer compiled and ran that arrangement as a probe: it builds and
   the backend's `super::super::reemplazo::reemplazo_syscall` resolves to
   the seam.)

**The invariant the mount must satisfy — state it, then satisfy it:**

> In the **real** tree and in **every** harness, the path
> `super::super::reemplazo` from inside a mounted backend resolves to the
> **same** seam module — the one that holds the single `int 0x80`
> trampoline.

The author must find the `#[path]` arrangement that satisfies it and prove
it (the D4 alloc harness **and** the new clock harness
`user/stdpal/clock-harness/` must both compile and pass). **The invariant,
not the spelling, is the contract.**

**`reemplazo_harness` stays as it is.** The `std` build declares but does
not set the cfg, via
`RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)"`; the harness sets it and
declares `cfg(test)`. Do **not** silence `unexpected_cfgs` with
`#[allow(unexpected_cfgs)]` inside the generated file (that makes the lint
blind for every future cfg in `std`), and **do not** edit
`user/stdpal/.cargo/config.toml`.

### 6.4 What the backends must provide

**`sys/time/reemplazo.rs`** — the `Instant` / `SystemTime` / `UNIX_EPOCH`
surface, mirroring **`std/src/sys/time/unsupported.rs`'s exact API**.

**Copy `unsupported.rs` verbatim and replace the three bodies** — the
template's exact shape is `library/std/src/sys/time/unsupported.rs:1-49`,
and it is the template's **derives** that matter as much as its items:

- `#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]` on
  **both** `Instant` and `SystemTime`
  (`library/std/src/sys/time/unsupported.rs:3` and `:6`; the public wrappers
  derive the same set — `library/std/src/time.rs:153` and `:246`). The
  backend **must** implement all of them: `std::time` requires them, so a
  backend written without the derive line **does not compile** — and §6.5
  / §11 item 2 turn any new diagnostic into a **STOP**, so the omission
  would halt the slice on a diagnostic the packet itself caused.
- `Instant(Duration)`, `SystemTime(Duration)`, `UNIX_EPOCH`,
  `checked_sub_instant`, `checked_add_duration`, `checked_sub_duration`,
  `SystemTime::MAX/MIN`, `sub_time`.

Only the three bodies change:

- `Instant::now()` → `clock_monotonic` (42) → `Duration::from_nanos(ns)`.
- `SystemTime::now()` → `clock_realtime` (43) → `Duration::from_nanos(epoch_ns)`.
- `UNIX_EPOCH` → `SystemTime(Duration::from_secs(0))`.

**`sys/thread/reemplazo.rs`** — `sleep(dur: Duration)`:

- **chunk first**: split `dur` into pieces of at most `MAX_SLEEP_NS` (60 s);
- for each piece: compute `deadline = clock_monotonic() + piece` via the
  seam, and call `clock_sleep` (44) with that **absolute** deadline;
- repeat until the whole duration has elapsed — **the loop is spelled out
  below**, because "until the duration has elapsed" has two possible
  implementations and only one of them terminates.

**The chunk loop is duration-consuming, and it terminates without the
clock.** The loop is spelled out here so that the host harness cannot hang
on it and so that "repeat until the whole duration has elapsed" has exactly
one implementation:

```text
remaining = dur
loop {
    if remaining == ZERO          -> break            // no syscall (below)
    piece    = min(remaining, MAX_SLEEP_NS)           // 60 s
    base     = clock_monotonic()                      // a FRESH reading, every chunk
    deadline = base + piece                           // absolute, in the monotonic epoch
    clock_sleep(deadline)                             // 44
    remaining = remaining - piece                     // <- the loop's termination
}
```

- The loop decrements `remaining`; it does **not** re-read the clock to
  decide whether it is finished. **Termination therefore does not depend on
  the clock advancing** — a clock-driven loop would hang in a harness whose
  fake `clock_sleep` does not move the fake clock, and that is exactly the
  ambiguity this section removes.
- `base` is a **fresh** reading **per chunk**. The backend's reading
  precedes the kernel's own (`now_kernel ≥ now_backend`), so
  `deadline − now_kernel ≤ MAX_SLEEP_NS` and §4.3's `>` test at step 2
  never fires. A single `start` reading reused across chunks would break
  that bound after an oversleep.
- `base + piece` is a **checked** add; on overflow, **abort loudly**
  (below). The total slept is **at least** `dur`, because the kernel's
  contract is "never return before the deadline" and the sum of the pieces
  is exactly `dur`.

**The chunking comes first on purpose.** If the backend computed
`deadline = now + dur` for the *whole* duration first, the kernel would
**refuse** it with `EINVAL` whenever `dur > 60 s` (§2.3) — exactly what
§2.5, §10 item 3 and §9.3's mutation 2 forbid. Each chunk's deadline is
therefore never more than `MAX_SLEEP_NS` ahead of the kernel's own reading,
so no chunk is ever refused, and the loop still sleeps for *at least* `dur`.

- `dur == 0` → **no syscall at all** (upstream's `sleep(ZERO)` must not
  park the kernel).

**Both backends fail loudly.** A clock call has no error channel upstream
(`Instant::now()` cannot return an error), so a negative errno must
**abort loudly** through `crate::process::abort()` — the same shape D3b's
random backend uses. A silent `0` would make a broken clock look like
1970. (`crate::process::abort()` is what D4's alloc backend already calls;
the harness already provides a `process` shim.)

**The `Duration` type.** `std::time::Duration` **is**
`core::time::Duration` (`std/src/time.rs:35`: `pub use core::time::Duration;`).
The backends must therefore write **`use core::time::Duration;`**, not
`use crate::time::Duration;` — `crate::time` does not exist in the host
harness, and `core::time::Duration` is the *same type*, so the real build
is unaffected.

**`sys/thread/mod.rs`'s arm exports `sleep` from the new backend and keeps
the rest from `unsupported`** — exactly the `hermit` /
`solid_asp3` shape upstream uses:

```rust
target_os = "reemplazo" => {
    mod reemplazo;              // the backend, a CHILD of std::sys::thread
    pub use reemplazo::sleep;
    #[expect(dead_code)]
    mod unsupported;
    pub use unsupported::{DEFAULT_MIN_STACK_SIZE, Thread, available_parallelism, current_os_id, set_name, yield_now};
}
```

Upstream's **generic** `sleep_until`
(`std/src/sys/thread/mod.rs:154-169`, excluded for a list of operating
systems at `:138-153` that does **not** include `target_os = "reemplazo"`)
is compiled for this target and loops on `sleep(delay)`, so it works
unchanged — **except** at the zero-delay boundary: the generic loop is
`while let Some(delay) = deadline.checked_duration_since(Instant::now())`,
and a `delay` of exactly **zero** means this slice's `dur == 0` →
**no syscall at all** rule (§6.4) applies, so the loop re-reads
`Instant::now()` and **busy-spins** until the next 10 ms tick instead of
issuing a syscall. That is a short busy-spin at the boundary, and it is a
**documented edge, not a defect**: the API is **unstable** to call
(`std::thread::sleep_until`, `feature = "thread_sleep_until"`), so no
stable program can reach it. The stable path is `std::thread::sleep`, and
that one has **no** such edge (`sleep(ZERO)` returns immediately, with no
syscall and no spin).

### 6.5 The `std` build's diagnostic count

The `std` build's baseline is **0 diagnostics, exit 0** (D4's result), and
the diagnostic count is the progress metric — it must **remain 0**. It
cannot go down (it is already at the floor); it must not go **up**.
Adding the two backends and the shared seam should not *create* a
diagnostic; if it does, record it verbatim and **STOP** (§11 item 2).

### 6.6 The build substrate (do not re-derive these)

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
  form) must stay clean. D4's baseline is
  `ISA_SCAN_OK instructions=5211 unique_mnemonics=87 sse3_ssse3=0
  sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=9
  forbidden_target_features=0 cfg_target_features=4`.
  **The counts move as the backend grows** — this slice adds code, so
  `instructions` and `unique_mnemonics` will change. **Only the
  forbidden-set zeros are the gate.**

---

## 7. The ABI change (`docs/syscall-abi.md`)

The document is **one contract with the code**, and the ABI drift guard
(`xtask/src/abi.rs`) fails closed when the three sides disagree. One change
must update **all** of:

1. the **title**: `# Userland syscall ABI (live, numbers 0–44)` — the guard
   parses the optional `numbers MIN–MAX` range and checks it against the
   table's bounds. **The en dash is not optional**
   (`doc_title_range`, `xtask/src/abi.rs:667-693` — the en-dash split and
   its panic are at `:683-685`);
2. the **prose summary**: the paragraph containing **"live surface is the"**
   must state **"the 45 numbers `0..=44`"** — the guard checks the stated
   count against the table's **row count** and the stated range against the
   table's min/max (the three assertions are
   `xtask/src/abi.rs:1271-1284`; the title check is invoked at `:1285` —
   both inside the test `syscall_abi_doc_summary_line_matches_the_table`,
   `xtask/src/abi.rs:1202-1286`). Because UAL-6 has landed
   (§1.3), the range is **contiguous** — 45 rows, min 0, max 44;
3. the §4 table: three new rows, **42**, **43** and **44**, with the exact
   names `clock_monotonic`, `clock_realtime` and `clock_sleep`. The guard
   derives the docs name from the `userlib` constant name, so the two sides
   must use the **same** name. The rows go **after** the row for **41**
   (UAL-6) — the table's numbers must be **strictly increasing in file
   order**;
4. the §3 dispatch chain: add the three links;
5. §4's "every number from 0 to N is listed; there are no gaps" sentence —
   it must match the new table;
6. §5's errno table: the new failures are `EINVAL`, already listed;
7. §7's `userlib` list: add the three wrappers;
8. a **new §4 note** for rows 42–44: the **10 ms** resolution, the
   **zero** fractional second of `clock_realtime`, the **absolute**
   deadline of `clock_sleep`, the **60 s** cap, and the fact that the sleep
   is a **kernel-side park** (no other process runs during it);
9. §10's "What remains" table: the live range row.

---

## 8. Scope

### 8.1 Files this slice may touch

| Surface | Files |
|---|---|
| kernel | `kernel/src/userland/syscall.rs`, `kernel/src/clock.rs` |
| mirror | `userlib/src/lib.rs` |
| ABI docs | `docs/syscall-abi.md` |
| `std` port | `user/stdpal/patches/0006-std-*-reemplazo-s1.patch` (new), `user/stdpal/README.md`, `user/stdpal/PATCHING.md`, `user/stdpal/STD-BUILD-LOG.md`, the **committed** host harness (§6.3's invariant; the D4 alloc harness's mount **must** change because D4's seam moved), the **new clock harness** `user/stdpal/clock-harness/` (new directory: `harness.rs` + `run.py`, a **separate** harness — not an extension of the D4 one — because it proves the **time/thread** backends, not the allocator), optionally `user/stdpal/examples/std-linked.rs` |
| ring-3 proof | `user/desktop/src/main.rs` (+ its own files if you split them) |
| lanes | `xtask/src/main.rs` (the `desktoptest`/`smoke-user` marker wiring **only**), `xtask/src/desktop.rs` (the new assertions **only**) |
| plan tables | `docs/std-port-plan.md` (the §4 table's **stage column** for row 44 — set it to **D5a** — **and** row 44's **consumer cell**, which must be reduced to `thread::sleep` alone; its second, `Instant`-based consumer names an API that does not exist in the pinned nightly, §1.4, and must be **deleted** — §6.1), `docs/agent-briefs/20-std-port-s1.md`, `docs/agent-briefs/30-ual6-8-input-timers-threads.md` |

### 8.2 Files this slice must **not** touch

- `kernel/src/userland/sched.rs`, `kernel/src/userland/process.rs`,
  `kernel/src/pit.rs`, `kernel/src/idt.rs` — the parking design touches
  **none** of them (§4.3), and touching them is a scope change.
- `kernel/src/memory.rs`, `kernel/src/userland/mm.rs`, `mmpolicy/**` — D1's.
- `kernel/src/git_store.rs`, `kernel/src/git_push.rs`, `git-pack/**` — the
  install-lane slice's.
- `user/stdpal/patches/0001`–`0005` (the **files** are frozen; `0006` may
  re-point the file `0005` introduced), `user/stdpal/prepare-sysroot.sh`,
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

The live tree is a **shared, moving workspace**. Leave every other
agent's files alone. Never run a **writing** `cargo fmt` in the live tree —
use `rustfmt --edition 2024 <file>` on your own files only.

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
| the ISA scan + its five negative controls | clean (the forbidden-set zeros — §6.6) |
| the **D4 alloc harness** (`python3 alloc-harness/run.py`) | exit 0, **17/17 tests**, **0 survivors** — its mount changed, so its evidence must be regenerated |
| the **new clock harness** (`python3 clock-harness/run.py` from `user/stdpal/`) | exit 0, with its own mutation proof (§9.3) |

**The ring-3 host build needs explicit `RUSTFLAGS`:**

```sh
CARGO_TARGET_DIR="$TMP/opencode/target-d5a" \
RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static --cfg curve25519_dalek_backend=\"serial\" -C code-model=large" \
cargo build --manifest-path user/desktop/Cargo.toml --release --target x86_64-unknown-none
```

The `RUSTFLAGS` are **not optional** — the bare form fails at link with
dozens of `relocation R_X86_64_32S out of range` errors. Use **H2's**
`RING3_RUSTFLAGS` verbatim (`xtask/src/build.rs:7-12`): the root config's
**three** target rustflags plus `-C code-model=large`. `RUSTFLAGS`
**replaces** the config's list, so the `--cfg` must be restated or the
effective rustflags differ from the repository's — H2's host test
(`ring3_rustflags_merge_the_root_target_config`, `xtask/src/build.rs:1277-1327`
— the `#[test]` attribute through the closing brace) pins that equivalence.

**Never** use `-C target-cpu=native`; the baseline is x86-64-v1
(SSSE3 ceiling).

### 9.2 The operator's lanes (the acceptance)

- `cargo xtask desktoptest` — the frame-pacing gate: the sleep-not-early
  assertion, the anti-spin bound, and the unchanged interactive checks.

#### The anti-spin bound — defined

> The **anti-spin bound** is a **poll-rate** bound on the desktop's ring-3
> loop. The loop must report its **poll count** and the **elapsed
> milliseconds** for the idle window (it already measures `sys::time()`), and
> the lane asserts
>
> ```text
> polls ≤ 2 * ceil(elapsed_ms / 10) + 8
> ```
>
> where 10 ms is the PIT tick (`pit::HZ = 100`, `kernel/src/pit.rs:14`). A
> busy-spin implementation polls on the order of 10⁶ times per second and
> fails by four orders of magnitude.

**What this bound does *not* prove — say this out loud.** It does **not**
prove that the sleep happened: the **pre-slice** loop already polled at
≈100 Hz (the `yield_now` path, `user/desktop/src/main.rs:162`), so the
bound **passes before the change too**. It is an **anti-spin** guard, not
evidence of the sleep. The **load-bearing** assertion is §10 item 1's
**measured sleep-not-early delta** — the elapsed time must be **≥** the
requested duration — and §10 item 2's mutation proves the anti-spin guard
is live by replacing the **desktop's** `clock_sleep(deadline)` call with a
tight `clock_monotonic()` polling loop and watching the bound fail.

**The witness and the mutation must live on the same layer.** The bound
measures the **ring-3** loop's iteration count, so the mutation that makes
it fail must be **in the ring-3 loop**. A **kernel-side** spin is the
**wrong witness** for this bound, for two independent reasons:

1. While the kernel spins, the ring-3 process is *inside* the syscall, so it
   makes **fewer** ring-3 calls, not more. The desktop's poll count is
   unchanged (or lower) over the same elapsed window, so the bound still
   **passes**. A kernel-side spin cannot produce the claimed observable.
2. The `int 0x80` path runs with **IF=0**
   (`kernel/src/userland/syscall.rs:237-250`), and `idle_syscall()` is
   `sti; hlt; cli` (`kernel/src/power.rs:68-75`) — the `sti` is what lets
   IRQ0 fire. A bare `spin_loop()` in its place leaves **IF=0**, so
   **IRQ0 never fires**, so `crate::pit::tick()` (`kernel/src/idt.rs:398`)
   never runs, so `pit::ticks()` — and therefore `now_ns()` — is **frozen**.
   §4.3's exit condition (`now_ns() >= deadline_ns`) can then never become
   true and the kernel spins **forever** in ring 0 at 100 % CPU with
   interrupts disabled. The operator's lane times out; it does not "watch
   the bound fail".

> **⛔ FORBIDDEN — the kernel-side spin mutation hangs the machine.**
> Never write a bare `spin_loop()` where `idle_syscall()` belongs inside
> `clock_sleep`. Even a `sti; spin_loop()` form is the **wrong witness**
> (point 1 above): it does not change the ring-3 poll count, and it burns a
> core, which is the thing this slice exists to stop. §10 item 2 states the
> mutation that is actually legal.

Do not describe the anti-spin bound as "proof that the sleep works"; it is
a guard against a regression to a busy-loop.
- `cargo xtask smoke-user` — the ring-3 chain still passes with the sleep in
  place.
- `cargo xtask smoke` — the plain lane is untouched.
- `cargo xtask stdhello-test` — if the `std` link changed, it must still
  link.

### 9.3 The clock harness's mutation proofs — mandatory

The harness is what makes the `std` side's claims real. It must prove, by
**mutation**, that each of these turns the suite **red** for the intended
reason:

1. **`sleep` computes a *relative* deadline** instead of an absolute one →
   the harness's absolute-deadline assertion fails;
2. **`sleep` drops the chunking** (a 120 s duration becomes one 120 s
   deadline) → the harness's cap assertion fails;
3. **`Instant::now()` fabricates `0`** on a negative errno instead of
   aborting → the harness's fail-loud assertion fails;
4. **the syscall numbers are swapped** (42 ↔ 43) → the harness fails;
5. **`sleep(ZERO)` issues a syscall** → the harness's no-syscall assertion
   fails.

**The fake-clock contract — state it, then hold it.** The harness's fake
kernel must model the real kernel's contract exactly enough that mutations
1–5 are **non-vacuous**. The contract is:

- the fake kernel keeps a **fake monotonic clock**, in **nanoseconds**,
  starting at a fixed non-zero value;
- `clock_monotonic` (**42**) returns the fake clock's **current** value;
- `clock_realtime` (**43**) returns a fixed epoch value, independent of the
  fake monotonic clock;
- `clock_sleep(deadline)` (**44**) **advances the fake monotonic clock to
  `deadline`** and returns `0` — that is the kernel's real promise ("never
  return before the deadline", §2.3);
- `clock_sleep(deadline)` with `deadline` beyond
  `fake_now + MAX_SLEEP_NS` returns **`-EINVAL`** and does **not** advance
  the clock — this is what makes mutation 2 observable;
- `clock_sleep` with a **negative** deadline returns **`-EINVAL`**;
- the fake kernel **counts** every syscall it receives, per number — this is
  what makes mutation 5 observable.

**Why the contract matters, and why the harness cannot hang.** §6.4's chunk
loop is **duration-consuming** (it decrements a remainder; it does not
re-read the clock to decide whether it is finished), so the backend's loop
terminates **even if** the fake clock never advances. The harness must
still assert the **total fake elapsed time** ≥ the requested duration
after a `sleep`, and the fake clock advancing to the deadline is what makes
that assertion meaningful. The harness must also bound every loop it
drives (a per-deadline call cap, and a total wall-clock cap on the run) —
a mutation that turns the loop into a clock-driven one must make the suite
go **red on the cap**, never hang.

**Each mutation has a named witness.** State the witness next to each
mutation, so a reviewer can tell a *failing-for-the-right-reason* run from
a *failing-for-another-reason* run:

| # | mutation | witness |
|---|---|---|
| 1 | relative deadline | the fake kernel's recorded deadline ≠ the expected absolute deadline |
| 2 | chunking dropped | the fake kernel returns `-EINVAL` for the over-cap deadline |
| 3 | fabricated `0` | the harness's "the program aborted" assertion |
| 4 | 42 ↔ 43 swapped | the fake kernel's per-number dispatch (42 must be monotonic, 43 must be epoch) |
| 5 | `sleep(ZERO)` issues a syscall | the fake kernel's per-number syscall counter |

---

## 10. The reviewer's attack list

1. **The sleep returns no earlier than the deadline.** Measure it; do not
   reason about it.
2. **The sleep does not burn CPU.** The anti-spin bound (§9.2) must fail
   loudly if the sleep is replaced by a spin. **The mutation is on the
   ring-3 side** — the bound measures the ring-3 poll count, so the mutation
   must be in the ring-3 loop. Replace the desktop's `clock_sleep(deadline)`
   call with a tight `clock_monotonic()` polling loop (no sleep at all) and
   the desktop's poll count must blow past the bound — by four orders of
   magnitude, exactly as §9.2 predicts.
   **A kernel-side spin mutation is forbidden** — it is the wrong layer
   (the ring-3 process is *inside* the syscall while the kernel spins, so it
   polls *less*, not more) and the bare form **hangs the kernel**: the
   `int 0x80` path runs with IF=0, so without `idle_syscall()`'s `sti`
   IRQ0 never fires, `pit::ticks()`/`now_ns()` freeze, and §4.3's exit
   condition can never become true — an infinite ring-0 spin with
   interrupts disabled. See §9.2's warning.
   **If a kernel-side mutation is wanted**, take the **bounded** one:
   make `clock_sleep` **return `0` immediately** instead of waiting for the
   deadline (keep `idle_syscall()` and its `sti` exactly as they are). That
   mutation returns at once — it cannot hang the machine — and it is
   witnessed by **§10 item 1's sleep-not-early delta** (the elapsed time
   comes back far below the requested duration).
3. **The sleep is bounded.** A deadline beyond `MAX_SLEEP_NS` must be
   refused with `EINVAL`, and the `std` backend must **chunk** rather than
   refuse a long sleep.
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
10. **There is exactly ONE seam.** Grep the patched tree for
    `int 0x80` and for `reemplazo_syscall`: there must be **one**
    definition, in `std/src/sys/reemplazo.rs`, and **three** callers. The
    D4 alloc backend must still work — the D4 harness must pass 17/17.
11. **The mount invariant holds** in the real tree **and** in **both**
    harnesses (§6.3): `super::super::reemplazo` resolves to the same seam
    module in each. No `E0428`, no `E0603`.
12. **`thread::sleep` really reaches `clock_sleep`.** Trace it: upstream's
    `std/src/thread/functions.rs:292` → the `reemplazo` arm of
    `sys/thread/mod.rs` → `sys/thread/reemplazo.rs` → syscall 44. The
    `sys/time` backend alone is **not** enough.
13. **`Instant::now` / `SystemTime::now` really reach 42 / 43.** Trace
    them through `std/src/time.rs`.
14. **The ISA scan is clean** and the negative controls still fail.
15. **The desktop's ELF contract still holds** — exactly one writable
    `PT_LOAD`, `memsz == filesz`, no non-empty `.bss` (check with
    `readelf -lW` / `readelf -SW` on the built ELF). A sleep deadline kept
    in a **static mut** would break this.
16. **The slice stayed in scope** — no number outside **42**/**43**/**44**,
    and `"singlethread": true` is still there.

---

## 11. STOP-and-report

Stop and report — do not guess, do not expand the slice — if any of these
fires:

1. **D4 has not landed** (§1.2).
2. The `std` build's diagnostic count goes **up** after the patch — record it
   verbatim; a new diagnostic is not this slice's to fix.
3. **The wait cannot be made bounded without touching the scheduler's
   `Blocked` state** — report it. That is a scope change, not a detail
   (§4.3). Do **not** "improve" the wait into a scheduler block.
4. The monotonic base cannot be derived from `pit::ticks()` without changing
   `pit::HZ` or the tick's atomic ordering — report it rather than changing
   the interrupt path (§3.1, §4.5).
5. **The seam cannot be shared** without editing an upstream file **outside
   the seven files in §6.2 (rows 1–7)** — report it. Within that set the
   series may **create** rows 1, 4 and 6 (`sys/reemplazo.rs`,
   `sys/time/reemplazo.rs`, `sys/thread/reemplazo.rs`), **re-point** row 7
   (`sys/alloc/reemplazo.rs`, which patch `0006` may re-point exactly as
   `0005` re-pointed what `0001` introduced), and **edit** rows 2, 3 and 5
   (`sys/mod.rs`, `sys/time/mod.rs`, `sys/thread/mod.rs`) — **nothing else**.
   (Those three edits are **required** by §6.2's design: the seam is
   declared once in `sys/mod.rs`, and the two backends are mounted as
   **children** of their own `sys` submodule. §11 item 10 uses the same
   seven-file boundary.)
6. **The mount invariant (§6.3) cannot be satisfied** in both harnesses —
   report it with the compiler's message.
7. The RTC read cannot be reused from `kernel/src/rtc.rs` — report it rather
   than adding a second CMOS reader.
8. The kernel's `Process` struct or the `VmaSet` copy grows enough to
   threaten the 16 KiB per-PID kernel stack (D1 measured `VmaSet` at **1256
   bytes**) — report the new size. (This slice should not touch either.)
9. The desktop's ELF contract cannot be preserved with the sleep in place
   (a second writable `PT_LOAD` or a non-empty `.bss` appears) — report it.
10. The `std` backend cannot be made to fail loudly without changing
    upstream `std` outside the **seven** files in §6.2 (rows 1–7: the six
    this slice creates or edits, plus D4's alloc backend, which patch
    `0006` may re-point) — report it.

---

## 12. What remains after this slice

- **D5b** — the `std`-only remainder (**45**–**51**): `random_bytes` (which
  must **wire up** D3b's `sys/random/reemplazo`, which currently fails
  loudly for want of an entropy syscall), `fs_seek`, `fs_truncate`,
  `fs_unlink`, `fs_rename`, `proc_args`, and `mem_map_aligned` — the last
  of which must **retire D4's alignment restriction** (D4's allocator
  refuses alignments above 4 KiB because the live `mmap`/`munmap` cannot
  trim a sub-range).
- **D6 + UAL-8** — threads, TLS base publication and the futex (**52**–
  **57**), including the removal of `"singlethread": true`. **UAL-8 also
  owns the real blocking primitive** that this slice's kernel-side park
  (§4.3) deliberately does not use.
- **D7 + UAL-9** — the generalised spawn / wait-any / pipes (**58**–**60**).
- **C7.2's ring-3 *shell* half is deferred** (**D-26**, operator, 2026-12-04).
  Packet 30's C7.2 says "the desktop **and the shell's** ring-3 loops use the
  sleep instead of spinning". This slice converts the **desktop** only.
  `user/shell/src/main.rs:64-89` has the same shape, but its `static mut
  BUF` lives in `.bss` and the shell is **not** loaded through the
  desktop's ring-3 loader path — so its ELF contract is a separate question
  and it is **not** in §8.1's scope. The deferral is recorded here **and** in
  the ledger (**D-26**); it is **not** a silent narrowing. The shell's half
  belongs to **UAL-8** — the first slice that gives the ring-3 world a
  blocking primitive the shell can wait on.
- A **ring-3 `std` lane** — no lane runs a `std`-linked binary in ring 3
  yet. D5a plus UAL-8 are what make one possible.

---

## 13. The failed review's record — how each finding is closed

**Report:** `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-brief-35.md`
(660 lines). **Reviewer:** MiniMax-M3.1-Flash. **Verdict: FAIL — F1 × 4,
F2 × 4, F3 × 7.** The failures were **architectural**, not factual: the
packet's facts were exact, but the slice could not have been implemented as
written.

| # | Finding | Closed by |
|---|---|---|
| **F1-1** | `thread::sleep` never reaches `clock_sleep`: upstream routes it through `sys/thread`, whose `_` arm panics `"can't sleep"`. | §6.1 states the routing with the verbatim upstream lines; §6.2's file list adds `sys/thread/mod.rs` + `sys/thread/reemplazo.rs`; §6.4 gives the `sleep` contract; §10's attack items 12–13 make the trace a review gate. |
| **F1-2** | `reemplazo_syscall` is module-private (`E0603`); the packet's "use the existing seam" branch cannot compile, and its STOP conditions did not cover the blocker. | §6.3 (**D-23**): one shared seam module `std/src/sys/reemplazo.rs`, declared once, reached by all three backends through `super::super::reemplazo`; §6.2 allows `0006` to re-point D4's alloc backend; §11 item 5 is the new STOP condition. |
| **F1-3** | The wake-up cannot fire: the only live tick→scheduler path is gated by `pit::on_tick`'s ring-0 check. | §4.3's design **does not use the tick hook at all**: the wait loop re-reads the clock itself, and §4.3 states the fact that the tick **counter** advances (`idt.rs:398`) while the park is in progress. §8.2 forbids touching `pit.rs` / `idt.rs` / `sched.rs`. |
| **F1-4** | The scheduler cannot park a blocked task: `schedule` un-blocks it and PID0 is never a `Ready` candidate. | §4.3 (**D-22**): the kernel-side park, no scheduler change, no process switch, stated honestly; §11 item 3 makes "improving" it into a scheduler block a STOP. |
| **F2-1** | `Process`'s deadline field lives in `process.rs`, outside the allowlist. | **Dissolved**: the design has **no per-process deadline field** — the deadline is a local in the syscall. §8.2 forbids touching `process.rs`. |
| **F2-2** | The iteration-count bound passes **before** the change too (the old loop is already paced at ~100 Hz), so it does not prove what it claimed. | §12's deferral note and §9.2: the bound is labelled an **anti-spin** check, and the load-bearing assertion is the **measured** sleep-not-early delta. §4.3 states the duty-cycle claim's scope honestly. **The first rewrite labelled the bound without defining it — §14's F2-3 supplies the definition.** |
| **F2-3** | `std::time::Instant` has **no** sleep method in the pinned nightly (neither a `sleep` nor a `sleep_until`). | §1.4 states the fact (the absolute-deadline API is the **unstable** `std::thread::sleep_until`); §6.4 keeps the stable `thread::sleep` path as the one that matters. |
| **F2-4** | The packet silently halved packet 30's C7.2 without recording the deferral. | §12 records the deferral explicitly, with the reason and the scope boundary; the ledger record is **D-26** (§14's F2-2). |
| **F3-1** | The ISA baseline was stale (D3b's 4906/86, not D4's 5211/87). | §6.6 carries D4's numbers **and** says the counts move as the backend grows; only the forbidden-set zeros are the gate. |
| **F3-2** | The `rtc.rs` line citations were wrong. | §3.2 now cites `:48-86` for `now_epoch` (with `rtc::to_epoch` called at `:82`), `:49-58` for the UIP wait, and `UIP_SPINS` at `:43`. **The first rewrite cited `:79-84`, the century loop — §14's F3-1 corrects it.** |
| **F3-3** | The ABI doc's **title** and **prose** were not mentioned. | §7 items 1–2 spell out the en-dash title, the "live surface is the" paragraph, and the guard's checks. |
| **F3-4** | "the diagnostic count must go **down**" was vacuous at a baseline of 0. | §6.5: it must **remain 0**. |
| **F3-5** | §1.2 overclaimed that the `std` proof runs "against the live syscalls". | §0 says the `std` side is proved **against a host harness** and the ring-3 side against the lanes; §6.3/§9.1 make the harness the `std`-side gate. |
| **F3-6** | The attack list missed the outer gate. | §10's list no longer has a tick-hook item at all (the design does not use one); §4.3 states the ring-0 gate as the reason the design avoids it. |
| **F3-7** | After the slice the ABI would be non-contiguous, and no guard notices. | **Dissolved by D-24**: UAL-6 (40/41) lands **first**, so the post-D5a ABI is **contiguous** — 45 numbers, `0..=44`. §1.3 and §7 items 1–3 state it. |

---

## 14. The second review's record — the rewrite's own defects

**Report:** `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-brief-35-r2.md`.
**Reviewer:** MiniMax-M3.1-Flash. **Verdict: FAIL — F1 × 1, F2 × 3, F3 × 6.**
The rewrite closed **13** of the first review's **15** findings; the two it
only half-closed are **F2-2** and **F2-4** below. The second review then
found **one** defect in the rewrite that would have made the slice
**unimplementable** (the backends named the wrong module) and five more
that would have made it imprecise.

| # | Finding | Closed by |
|---|---|---|
| **F1-1** | Both patched-`std` backend arms named the **shared seam** (`use super::reemplazo as imp;` / `pub use super::reemplazo::sleep;`), so `super` = `std::sys` and neither compiles (`E0432`: no `Instant` / no `sleep` in `sys::reemplazo`); both also omitted `mod reemplazo;`, so the two "NEW" backend files would never be compiled at all. | §6.2's rows 3 and 5 now say `mod reemplazo; use reemplazo as imp;` / `mod reemplazo; pub use reemplazo::sleep;` — the **child-module** shape upstream and the repository's own `0001` patch use; §6.3 adds a "**Two different modules — do not confuse them**" paragraph with the upstream snippet. |
| **F2-1** | §6.3's mount rule named the wrong failure mode (`E0428`) and omitted the real one (`E0433` — the backend must be mounted at depth ≥ 2 for `super::super::reemplazo`). | §6.3 now states **two** rules: the seam is never `include!`d into the harness's crate root (and the D4 harness already mounts in a submodule, so there is **no** `E0428` today), and **every** backend must be mounted at depth ≥ 2 or it is `E0433` — with the `mod sys { … }` arrangement the reviewer compiled as a probe. |
| **F2-2** | §12 claimed the C7.2 deferral was "recorded here **and in the ledger**"; no such ledger line existed. | **D-26** (operator, 2026-12-04) now records the deferral, with the reason and the scope boundary; §12 points at it. |
| **F2-3** | The required "anti-spin bound" was **defined nowhere**, and §10 item 2 cited a non-existent "§11 of UAL-7". | §9.2 now **defines** the bound (`polls ≤ 2 * ceil(elapsed_ms / 10) + 8`), states exactly what it does **not** prove (it passes before the change too — the pre-slice loop already polled at ≈100 Hz), and names §10 item 1's measured sleep-not-early delta as the load-bearing assertion; §10 item 2's citation is fixed and its mutation is spelled out. |
| **F3-1** | Three wrong `file:line` citations: `syscall.rs:244-248` (that range is `sys_yield`'s closing braces), `rtc.rs:79-84` (that is the century-candidate loop inside `now_epoch`), `userlib.rs:161-175` (`time()` is at `:177-181`). | §1.4 cites `kernel/src/userland/syscall.rs:252-256`; §3.2 cites `kernel/src/rtc.rs:48-86` with `rtc::to_epoch` called at `:82`; §5 cites `userlib/src/lib.rs:161-181`. |
| **F3-2** | §6.2's header said "five files" over a seven-row table, and §11 item 10 bounded the scope by "the six files in §6.2" — silently excluding row 7 (D4's alloc backend), which §11 item 5 explicitly permits. | §6.2's header says "**seven** files, one seam" and spells out which six this slice owns; §11 item 10 now says "the **seven** files in §6.2 (rows 1–7)". |
| **F3-3** | `now_ns() -> u64` cannot satisfy §2.1's "always ≥ 0 / never goes backwards": a `u64` saturates at 584 years, the `i64` boundary is 292, and the cast then wraps **negative** — which §2.4 calls "a bug, not an errno". | §4.2's base is now **signed** (`pub fn now_ns() -> i64`), with the reason stated; §4.3's guard compares in one domain after the negative check. |
| **F3-4** | §6.3 never stated the seam's **visibility** — which is the exact defect D-23 exists to remove (`E0603` on a private `unsafe fn`). | §6.3 states it: "`reemplazo_syscall` is `pub(crate) unsafe fn`. A *private* one is `E0603`." |
| **F3-5** | §8.1 named no path for the **new clock harness**, so the scope was not self-contained. | §8.1's `std port` row names `user/stdpal/clock-harness/` (new: `harness.rs` + `run.py`, a **separate** harness — it proves the time/thread backends, not the allocator); §6.3 and §9.1 name the same path. |
| **F3-6** | §6.4's bullet order implied computing `now + dur` **before** chunking — which the kernel would refuse with `EINVAL` for any `dur > 60 s`. | §6.4 now chunks **first**, with the reasoning ("each chunk's deadline is therefore never more than `MAX_SLEEP_NS` ahead of the kernel's own reading") and the `dur == 0` no-syscall rule. |

---

## 15. The third review's record — the gate/STOP prose and the citation drift

**Report:** `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-brief-35-r3.md`
(375 lines). **Reviewer:** MiniMax-M3.1-Flash. **Verdict: PASS-WITH-FIXES —
F1 × 0, F2 × 2, F3 × 8.**

**There is no F1.** The reviewer *proved* the architecture rather than
inferring it: the §6 seam compiles in the prescribed arrangement (exit 0),
the inverted form reproduces as `E0432`, the crate-root mount reproduces as
`E0433` with the exact wording the packet quotes, the same-scope `include!`
reproduces as `E0428`, a private seam reproduces as `E0603`, `cfg_select!` is
first-match, and the target has **no** `target_family` at all. **Do not
churn the architecture** — the two remaining defects are in the **gate and
STOP prose**, not in the design.

| # | Finding | Closed by |
|---|---|---|
| **F2-1** | §10 item 2's mandated mutation was **kernel-side** (`idle_syscall()` → a spin) while §9.2's bound measures the **ring-3** poll count — so it could not produce the claimed observable. Worse, taken literally it **hangs the kernel**: the `int 0x80` path runs with IF=0, so without `idle_syscall()`'s `sti` IRQ0 never fires, `pit::ticks()`/`now_ns()` freeze, and §4.3's exit condition can never become true — an infinite ring-0 spin with interrupts disabled. | §9.2 now states the **two** reasons a kernel-side spin is the wrong witness and carries a **⛔ forbidden** warning; §10 item 2's mutation is moved to the **ring-3** layer (replace the desktop's `clock_sleep(deadline)` call with a tight `clock_monotonic()` polling loop), and a **bounded** kernel-side mutation is offered instead (make `clock_sleep` return `0` immediately, keeping `idle_syscall()` and its `sti` — witnessed by §10 item 1's sleep-not-early delta). The packet's gates are runnable as written. |
| **F2-2** | §11 item 5's STOP condition **fired on the packet's own design**: §6.2 rows 2/3/5 require editing `sys/mod.rs`, `sys/time/mod.rs` and `sys/thread/mod.rs` — no patch in `0001`–`0005` touches any of them — while item 5 permitted only `sys/alloc/reemplazo.rs`. Item 10 already said "the seven files in §6.2", so the two STOP items contradicted each other. | §11 item 5 is now scoped to "an upstream file **outside the seven files in §6.2 (rows 1–7)**" and names exactly what is permitted inside that set (**create** rows 1/4/6, **re-point** row 7, **edit** rows 2/3/5). §6.2 now states `0006`'s upstream file set explicitly, and item 5 and item 10 use the same boundary. |
| **F3-1** | `build.rs:1155-1201` cited the wrong test (it holds two unrelated ring-3 gate tests) — wrong from the packet's base commit, not drift. | §9.1 cites `ring3_rustflags_merge_the_root_target_config`, `xtask/src/build.rs:1277-1327`, by name and by range. |
| **F3-2** | `abi.rs:1179-1261` does not contain the three assertions it names; they are at `:1271-1284` (the title check is invoked at `:1285`). | §7 item 2 now cites `xtask/src/abi.rs:1271-1284` and names the enclosing test `syscall_abi_doc_summary_line_matches_the_table` (`:1202-1286`). §7 item 1's title-parser citation is now `doc_title_range`, `xtask/src/abi.rs:667-693`. |
| **F3-3** | §6.4's "exact API" list omitted the **derives** `std::time` requires — a backend written to the list alone **does not compile**, and §6.5 / §11 item 2 turn any new diagnostic into a **STOP**, so the packet would halt the slice on a diagnostic it caused. | §6.4 now says "copy `unsupported.rs` verbatim and replace the three bodies" and spells the derive line out (`library/std/src/sys/time/unsupported.rs:3` and `:6`; the public wrappers at `library/std/src/time.rs:153` and `:246`). |
| **F3-4** | `docs/std-port-plan.md:215` still names a non-existent `Instant`-based sleep as syscall 44's second consumer, while the packet cited that very line as evidence — and §8.1 authorised only the plan's **stage column**. | §6.1 flags the row as half-stale; §8.1 now authorises **both** the row-44 **stage column** (→ **D5a**) and the row-44 **consumer cell** (reduced to `thread::sleep` alone; the non-existent second consumer is **deleted**). |
| **F3-5** | §9.3 did not specify the harness's **fake-clock model**, and §6.4's "repeat until the whole duration has elapsed" had **two** implementations — clock-driven or duration-consuming — which together can hang the new harness. | §6.4 now spells the chunk loop out and mandates the **duration-consuming** form (the loop decrements a remainder; it does not re-read the clock to decide whether it is finished), with a **fresh** `clock_monotonic()` reading **per chunk**. §9.3 now states the fake-clock contract (advance to the deadline, `-EINVAL` beyond `now + MAX_SLEEP_NS`, `-EINVAL` for a negative deadline, a per-number syscall counter) and gives each mutation a **named witness** in a table. |
| **F3-6** | The roadmap's UAL-7 row did not carry **D-26**'s deferred **shell** half of C7.2, so a roadmap-only reader would not learn that C7.2 is still half-open. | **Operator-side**: `docs/roadmap.md`'s UAL-7 row now records the deferral and points at D-26 and UAL-8. |
| **F3-7** | The ledger's D-23 mount paragraph still carried r2's **rejected** `E0428` wording, so the ledger and the packet stated **different** mount rules for the same invariant. | **Operator-side**: `docs/agent-briefs/91-decisions-ledger.md`'s D-23 paragraph now states the packet's **two-rule** form (never `include!`d into the harness's crate root — that is the `E0428` case; every backend mounted at **depth ≥ 2** — that is `E0433`) and the seam's **`pub(crate)`** visibility. |
| **F3-8** | §6.4's "works unchanged" for upstream's generic `sleep_until` was not exact at the **zero-delay** boundary: the generic loop re-reads `Instant::now()` and busy-spins until the next tick when the remaining delay is exactly zero, because this slice's `dur == 0` rule issues **no syscall**. | §6.4 now qualifies it: unchanged **except** at the zero-delay boundary, which is a short busy-spin; the API is **unstable**, so it is a documented edge, not a defect — and the stable path (`thread::sleep`) has no such edge. |
