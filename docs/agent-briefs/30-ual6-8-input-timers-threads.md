# Stage C — UAL-6, UAL-7, UAL-8: input, timers, threads

**Status:** not started. Three roadmap rows, three slices, three reviews.

These are the prerequisites for a real GPUI-shaped application: an event
queue, a clock that can sleep, and threads with real TLS.

**Syscall numbers (settled — D-15, `docs/agent-briefs/91-decisions-ledger.md`).**
The live ABI is **40 numbers, `0..=39`**; the next free number is **40**. One
reserved block, **40–60**, is published in D-15 with a single canonical table,
and each stage below takes its numbers from it:

| Stage | Numbers | Names |
|---|---|---|
| **UAL-6** | **40**, **41** | `gfx_event_read`, `gfx_wait_event` |
| **UAL-7** | **42**, **43**, **44** | `clock_monotonic`, `clock_realtime`, `clock_sleep` |
| **UAL-8** | **52**, **53**, **54**, **55** (+ **56**, **57**) | `thread_create`, `thread_join`, `thread_exit`, `tls_set` (+ `futex_wait`, `futex_wake`) |

**UAL-7's and UAL-8's numbers are the same numbers the `std` port's plan
already proposed** — the two tracks must never allocate the same syscall
twice. The `std` plan's block therefore shifted by **+2** (40–58 → 42–60),
which is the same kind of move the repository has already made twice.

**Read this before scheduling anything: UAL-7 and UAL-8 are NOT separate work
from the `std` port's D5 and D6 — they are the SAME work.** The numbers are
identical because the work is identical:

| This brief | The `std` port's brief | Same syscall numbers |
|---|---|---|
| **UAL-7** (timers and frame pacing) | **D5** (clocks, entropy, fs seek/truncate/unlink/rename, argv/envp, aligned mapping) | **42**, **43**, **44** (`clock_monotonic`, `clock_realtime`, `clock_sleep`) |
| **UAL-8** (threads and TLS) | **D6** (S2: threads, TLS base publication, futex) | **52**, **53**, **54**, **55**, **56**, **57** |

**Do not implement either pair twice.** One slice implements each set of
numbers, in the kernel, the `userlib` mirror, `docs/syscall-abi.md` and the
`std` plan's table **in the same change** (the ABI drift guard
`xtask/src/abi.rs` fails closed when those three disagree). The `std`-side
gate and the UAL-side gate then assert the **same** behaviour from the two
directions:

- **UAL-7 + D5** land as **one** slice: the three clocks land in the kernel
  and the `userlib` mirror together, and the `std` port's `Instant::now`,
  `SystemTime::now` and `thread::sleep` are proved against them. The
  ring-3 frame-pacing gate (the loop sleeps instead of busy-polling) is the
  **same** slice's userland proof, not a second implementation.
- **UAL-8 + D6** land as **one** slice: `thread_create`/`thread_join`/
  `thread_exit`/`tls_set`/`futex_wait`/`futex_wake` land together, the
  scheduler publishes each thread's FS base instead of zeroing it, and the
  `std` port's two-thread `Mutex`/`Condvar` test and the GPUI prerequisite
  are the **same** slice's proofs.

**The two obligations that ride on these slices and must not be lost:**

1. **UAL-8 removes the `"singlethread": true` diagnostic workaround** from
   `user/stdpal/targets/x86_64-reemplazo-user.json` — it is a workaround
   that cleared four `no_threads` errors, **not** thread support. It must go
   in the same slice that lands the real threads, or the `std` build keeps
   pretending it is single-threaded.
2. **UAL-6 is the only part of this brief with no `std`-port twin.** It is
   pure GUI input (numbers **40**, **41**) and it is the prerequisite for
   UAL-10's click-driven UI — and it is also what lets the GPUI packet's
   `Window::poll_event` swap its **body** (a polled `key_read()`) for the
   real queue, without changing its signature.

**The order is settled:** **UAL-7 + D5** → **UAL-6** → **UAL-8 + D6** →
then **D7** (the `std` port's generalised spawn / wait-any / pipes, numbers
**58–60**) and **UAL-9**.

## UAL-6 — unified ring-3 input

**Goal:** a kernel-owned event service. Today the polled keyboard/mouse
decoders have exactly one consumer (the kernel's own shell/editor); a ring-3
application cannot read input without stealing it.

**Sub-slices:**

| # | What lands | Gate |
|---|---|---|
| C6.1 | The event service in the kernel: a bounded ring of events (key press/release, mouse move/button), one producer (the existing decoders) and one consumer. The kernel's own consumers become the first subscriber. | The existing `smoke` chain is unchanged; the kernel shell still reads every key exactly once. |
| C6.2 | `gfx_event_read` (**40**) / `gfx_wait_event` (**41**) as new syscalls. `read` is non-blocking and returns "nothing yet"; `wait` blocks the caller until an event arrives (or a timeout expires). | A ring-3 process reads a key the kernel typed through the QEMU monitor; a spurious handle or a bad buffer fails closed with `EFAULT`/`EINVAL`. |
| C6.3 | The `desktoptest` lane drives a **click + key** assertion through the queue. | `desktoptest` asserts an input event reached the ring-3 side. |

**Risks:**

- *Two consumers steal events from each other.* The kernel shell and the
  ring-3 app must not race. Falsifier: type one key with the monitor and count
  the echoes — it must be exactly one.
- *A blocking wait pins the CPU.* Falsifier: measure the idle duty cycle; a
  blocked process must not burn a core.
- *The event ring overflows.* It must be bounded and it must fail closed (drop
  the oldest, or refuse — decide and document).

## UAL-7 — timers and frame pacing

**Goal:** the ring-3 loop paces itself instead of busy-polling.

The kernel-side busy-wait is already fixed (86.13 % → 19.88 % measured under
QEMU on the real target). What remains is the ring-3 half: a user program that
wants to redraw at 30 Hz needs a **sleep**, not a spin.

**Sub-slices:**

| # | What lands | Gate |
|---|---|---|
| C7.1 | `clock_monotonic` (**42**), `clock_realtime` (**43**) and `clock_sleep` (**44**) as new syscalls. | `Instant::now` / `Instant::elapsed` / `thread::sleep` work in a ring-3 test; the ABI guard passes. |
| C7.2 | The desktop and the shell's ring-3 loops use the sleep instead of spinning. | The guest's idle duty cycle does not regress; `desktoptest` still passes. |

**Risks:**

- *The PIT is 100 Hz, so the real resolution is 10 ms, not 1 ms*
  (`kernel/src/clock.rs:23-25`, `kernel/src/pit.rs:14`). A `std` program that
  assumes 1 ms resolution will be wrong. Falsifier: measure a sleep of 1 ms.
- *A sleep that overshoots wildly.* Falsifier: measure the wake-up latency.
- *The ring-3 loop still busy-polls somewhere else.* Falsifier: the idle duty
  cycle.

## UAL-8 — threads and TLS

**Goal:** `thread::spawn` and a truthful `thread_local!`. This is the GPUI
prerequisite: a real UI toolkit wants a worker thread and per-thread state.

**Sub-slices:**

| # | What lands | Gate |
|---|---|---|
| C8.1 | `thread_create` (**52**) / `thread_join` (**53**) / `thread_exit` (**54**) as new syscalls (the `std` plan's proposed 50–52, shifted by +2 under D-15). A thread is a scheduled ring-3 context with its own kernel stack (16 KiB, canaried) inside the same address space. | Two ring-3 threads run and join; a stack overflow is caught, not corrupting the kernel. |
| C8.2 | **FS-base publication.** The scheduler must publish each thread's FS base instead of zeroing it (`kernel/src/userland/sched.rs:552` today). | `thread_local!` resolves to a different value per thread. |
| C8.3 | `tls_set` (**55**) and the futex pair (**56**–**57**), so `Mutex`/`Condvar`/`Parker` work. | A ring-3 test with a contended `Mutex` and a `Condvar` completes. |
| C8.4 | **Remove `singlethread` from the target JSON** — the temporary S1 mutation from stage A2, gated on this row (stage A2 records the gate). | The `std` build still reports no new diagnostic, and the thread diagnostics are gone *for the right reason*. |

**Risks:**

- *A thread shares the address space, so the anonymous-page budget is shared
  too.* Falsifier: two threads each allocating must not exceed 64 pages
  between them.
- *The 16 KiB kernel stack is small.* A deep call chain could overflow it.
  Falsifier: a deliberate deep-recursion test must trap cleanly.
- *The scheduler's FS-base handling is the "stop clearing FS/GS" work the
  roadmap row names.* Falsifier: a `thread_local!` in two threads must return
  different values.

## Rules

- Every new syscall number lands in the kernel, the `userlib` mirror and
  `docs/syscall-abi.md` §4 **in the same change**, or the ABI drift guard
  fails.
- The per-process page budget (64 pages today, raised in stage D1) is shared
  by all the threads of that process.
- Do not touch the 27-marker boot chain or the 36-marker `smoke-user` chain
  except by **adding** markers in the documented positions.
- A cross-model review by a model that did not author each slice is required
  before it is described as verified.

## Verification

`cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask`, plus
the operator's lanes: `smoke`, `smoke-user`, `desktoptest`, `smoke-git`
(the multi-process regression), `wmtest`, `smoke-production`.
