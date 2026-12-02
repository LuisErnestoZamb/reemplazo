# Stage C — UAL-6, UAL-7, UAL-8: input, timers, threads

**Status:** not started. Three roadmap rows, three slices, three reviews.

These are the prerequisites for a real GPUI-shaped application: an event
queue, a clock that can sleep, and threads with real TLS.

## UAL-6 — unified ring-3 input

**Goal:** a kernel-owned event service. Today the polled keyboard/mouse
decoders have exactly one consumer (the kernel's own shell/editor); a ring-3
application cannot read input without stealing it.

**Sub-slices:**

| # | What lands | Gate |
|---|---|---|
| C6.1 | The event service in the kernel: a bounded ring of events (key press/release, mouse move/button), one producer (the existing decoders) and one consumer. The kernel's own consumers become the first subscriber. | The existing `smoke` chain is unchanged; the kernel shell still reads every key exactly once. |
| C6.2 | `gfx_event_read` / `gfx_wait_event` as new syscalls (37+). `read` is non-blocking and returns "nothing yet"; `wait` blocks the caller until an event arrives (or a timeout expires). | A ring-3 process reads a key the kernel typed through the QEMU monitor; a spurious handle or a bad buffer fails closed with `EFAULT`/`EINVAL`. |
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
| C7.1 | `clock_monotonic` (nanoseconds since boot) and `clock_sleep` (sleep until a monotonic deadline) as new syscalls. | `Instant::now` / `Instant::elapsed` / `thread::sleep` work in a ring-3 test; the ABI guard passes. |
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
| C8.1 | `thread_create` / `thread_join` / `thread_exit` as new syscalls (47–49 in the plan). A thread is a scheduled ring-3 context with its own kernel stack (16 KiB, canaried) inside the same address space. | Two ring-3 threads run and join; a stack overflow is caught, not corrupting the kernel. |
| C8.2 | **FS-base publication.** The scheduler must publish each thread's FS base instead of zeroing it (`kernel/src/userland/sched.rs:552` today). | `thread_local!` resolves to a different value per thread. |
| C8.3 | `tls_set` (50) and the futex pair (51–52), so `Mutex`/`Condvar`/`Parker` work. | A ring-3 test with a contended `Mutex` and a `Condvar` completes. |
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
- Do not touch the 27-marker boot chain or the 35-marker `smoke-user` chain
  except by **adding** markers in the documented positions.
- A cross-model review by a model that did not author each slice is required
  before it is described as verified.

## Verification

`cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask`, plus
the operator's lanes: `smoke`, `smoke-user`, `desktoptest`, `smoke-git`
(the multi-process regression), `wmtest`, `smoke-production`.
