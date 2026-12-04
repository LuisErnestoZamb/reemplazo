# Stage UAL-6 — a ring-3 input event service (`gfx_event_read` 40, `gfx_wait_event` 41)

**Status:** implemented and reviewed **PASS-WITH-FIXES**; the scoped review
fixes are applied and require a fresh cross-model review before the slice is
called verified. F3-6 lands with this slice: `perform_marker_action` now
reads the monitor's reply and diagnoses a rejected `sendkey` immediately
(`send_key_via_monitor`, pinned by
`marker_action_reads_the_monitor_reply_and_reports_a_rejection`).
**This is the prerequisite for UAL-10's GPUI-shaped toolkit** (the
GPUI packet's `Window::poll_event` keeps its signature; only its **body**
changes).

**Author:** Kimi K3.1 Pro. **Reviewer of record:** MiniMax-M3.1-Flash.
**Process rule:** publish the packet before the first code commit and re-derive
its gate numbers against the tree the slice lands on.

**Goal:** a ring-3 process can read keyboard and mouse events from the
kernel, without stealing them from the kernel's own shell, and can **wait**
for one without burning a core.

**Why this is one slice and not three.** The three sub-slices below share
one wire format, one ownership rule and one queue. Splitting them across
three briefs would mean three reviews of the same vocabulary, and the
vocabulary is where the bugs live. They land as **three commits in one
slice** (see §10), so a reviewer can read them in order and the bisect
point is meaningful.

---

## 0. The context, in one paragraph

Today the keyboard and mouse decoders have **exactly one consumer**: the
kernel's own shell (`kernel/src/shell.rs` polls `keyboard::next_char()`) or
the kernel's window manager (`kernel/src/gfx/wm.rs` polls
`keyboard::next_event()` and `mouse::next_event()`). A ring-3 process
cannot read input at all: syscall **30** (`key_read`) exists and returns one
raw key code, but it is **not** a queue — it polls the decoder directly, it
carries **no mouse events**, and it is the shell's own vocabulary.

The existing pieces this slice builds on, all already in the tree:

| Piece | Where | What it already gives us |
|---|---|---|
| `EventQueue` | `kernel/src/gfx/input.rs` | a bounded FIFO (cap **64**), `push` **refuses** when full and counts the refusal, `pop`, `dropped()` |
| `Event` | `kernel/src/gfx/input.rs` | `Event::Key(Key)` \| `Event::Mouse(MouseEvent)` |
| `Key` | `kernel/src/keyboard.rs:165` | `Char(char)`, `Esc`, `Enter`, `Backspace`, `Tab`, `Delete`, `Up`…`PageDown` |
| `MouseEvent` | `kernel/src/mouse.rs:81` | `dx: i16`, `dy: i16`, `buttons: MouseButtons`, `overflow: bool` |
| the console's ownership token | `kernel/src/userland/console.rs:99` (`claim_or_check`) | a first-use claim; a second consumer gets **`EPERM`** |
| `encode_key` | `kernel/src/userland/console.rs:277` | the **wire vocabulary** for a key: `1..=0x7F` ASCII / control, `0x80..=0x87` extended |
| `now_ms` | `kernel/src/clock.rs:23` | whole milliseconds since boot, from the **PIT tick** — a real resolution of **10 ms** (`pit::HZ == 100`) |
| `idle_syscall` | `kernel/src/power.rs:68` | `sti; hlt; cli` — a bounded sleep of at most one tick, from the `int 0x80` path, with IF restored to 0 |

**The one number this slice adds to the reserved block.** D-15 published one
reserved block, **40–60**, with a canonical table. UAL-6 takes **40** and
**41**:

| # | Name | Args (SysV order) | Success | Failure |
|---|---|---|---|---|
| **40** | `gfx_event_read` | `buf: *mut u8, len: u64` | **16** (one record) | `0` when nothing is waiting; `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| **41** | `gfx_wait_event` | `buf: *mut u8, len: u64, timeout_ms: u64` | **16** (one record) | `0` on timeout; `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |

---

## 1. What lands

### UAL-6a — the service and `gfx_event_read` (**40**)

A kernel-owned, **bounded** event queue for ring 3, plus the non-blocking
read syscall.

### UAL-6b — `gfx_wait_event` (**41**)

The blocking wait: the same queue, plus a bounded wait with a deadline.

---

## 2. The service

### 2.1 Where it lives

A **new** module `kernel/src/userland/gfx_event.rs`, parallel to
`gfx_surface.rs` and `gfx_window.rs`. It owns:

- a `static` `EventQueue` (the existing type from `kernel/src/gfx/input.rs`),
- the pump that fills it,
- the `dispatch_gfx_event(nr, args)` hook.

It is **not** a second compositor and it does not touch `kernel/src/gfx/`
beyond *using* `input::Event` / `input::EventQueue` (both are `pub`).

### 2.2 The pump

The service **pumps** the decoders itself, because the kernel's own
consumers are not rewired by this slice (see §2.4):

```text
pump():
    mouse::poll();                    // the PS/2 AUX byte queue, exactly as wm.rs does it
    for _ in 0..INPUT_POLLS_PER_PASS: // bounded: at most 16 per source, like wm.rs
        if let Some(m) = mouse::next_event() { push(Event::Mouse(m)) }
        if let Some(k) = keyboard::next_event() { push(Event::Key(k)) }
        else { break }
```

`INPUT_POLLS_PER_PASS` is **16** — the same bound the WM uses
(`kernel/src/gfx/wm.rs:285`). A pump pass is **bounded work**: it never spins.

The pump is called from **inside** the two syscalls, **before** the queue is
popped. It is never called from an IRQ handler.

### 2.3 Overflow: **refuse**, never overwrite

`EventQueue::push` already **refuses** when the queue is full and counts the
refusal in `dropped()`. That is the policy this slice adopts, unchanged:

- a **full queue refuses the new event**; an older, unobserved event is
  never silently overwritten;
- the refusal is **counted**;
- the refusal is **loud, once per boot**: one serial line
  `gfx: event queue overflow (dropped events refused, dropped=N)` — **not** one
  line per attempt. `N` is the service's running combined refusal count (queue
  overflow plus non-ASCII), read through its `dropped()` accessor. (This is
  B2d's F3-3 lesson: an unbounded diagnostic is a log-spam vector on a
  120 GB / 2.9 GB target.)

The same one-line-per-boot rule applies to the **non-ASCII key** case
(§3.2).

### 2.4 Ownership: **exclusive**, and the kernel's own consumers are **not** rewired

This is the slice's most important decision, so it is spelled out.

**The keyboard decoder is shared** between the console's `key_read` (30), the
kernel shell and this service. Two consumers of one decoder steal from each
other — the brief's first risk ("type one key with the monitor and count the
echoes — it must be exactly one").

This slice uses the codebase's **existing** answer to that problem, the
**console's single-owner token** (`claim_or_check`,
`kernel/src/userland/console.rs:99`): the service's syscalls call
`claim_or_check()` exactly as `key_read` does, so:

- the **first** ring-3 consumer claims the console's input ownership;
- a **second** process gets **`EPERM`** — it never steals;
- when the owner exits, `console::release_pid(pid)` must also **clear the
  queue**, so the next owner never inherits stale events. (The service
  exposes `release_pid(pid)`; `console::release_pid` calls it.)

**Why the kernel's own consumers are not rewired.** The plan in brief 30
said "the kernel's own consumers become the first subscriber", i.e. a
**fan-out** bus where the shell, the WM and the ring-3 app each get their own
copy. That is a bigger change than it looks, and it is **not** needed for
this slice:

- the kernel shell is **not running** while a ring-3 process runs — the
  shell's `enter_user` does not return (`kernel/src/userland/sched.rs`), so
  it is not polling;
- the `wm` builtin is not running while a ring-3 process runs either;
- the ring-3 program and the shell therefore **cannot** race for the
  decoder, and two ring-3 programs **are** separated by the ownership token.

So the fan-out is **deferred**, not rejected. The service is **additive**:
`kernel/src/shell.rs`, `kernel/src/gfx/wm.rs`, `kernel/src/keyboard.rs` and
`kernel/src/mouse.rs` are **not touched** by this slice, and the `wmtest`
lane's nine byte-exact PPM frames cannot move. Rewiring the shell and the
WM onto a fan-out bus is a **separate slice** with its own review (it
touches the most safety-critical code in the repository and its regression
nets are byte-exact).

### 2.5 The dispatch chain

`dispatch_inner` (`kernel/src/userland/syscall.rs:101`) gets one more link,
**after** `gfx_window::dispatch_gfx_window`:

```text
→ gfx_surface::dispatch_gfx_surface (33 … 36)
→ gfx_window::dispatch_gfx_window   (37 … 39)
→ gfx_event::dispatch_gfx_event     (40, 41)      ← new
→ ENOSYS (-38)
```

---

## 3. The wire format

### 3.1 One record, 16 bytes, little-endian

```text
offset  size  field      meaning
  0      1    kind       1 = key, 2 = mouse
  1      1    flags      bit 0 = mouse overflow; bit 1 = mouse button-state change;
                       0 for a key
  2      2    reserved   always 0
  4      4    a          key: the key code (§3.2);  mouse: dx (i32, LE)
  8      4    b          key: 0;                  mouse: dy (i32, LE)
 12      4    c          key: 0;                  mouse: buttons (u32, LE)
```

The record is **fixed-size**: the kernel writes exactly **16** bytes and
returns **16**. There is no variable-length encoding and no partial write.

`dy` keeps the kernel's convention: **positive Y is down**
(`kernel/src/mouse.rs:79`). `buttons` is the `MouseButtons` bitmask:
bit 0 left, bit 1 right, bit 2 middle (`kernel/src/mouse.rs:60-76`).

### 3.2 The key code is **the `key_read` vocabulary**, unchanged

The `a` field of a key record carries **exactly** the code
`encode_key` (`kernel/src/userland/console.rs:277`) produces for
`key_read` (30):

| Code | Meaning |
|---|---|
| `0x01..=0x7F` | the ASCII byte (`0x0D` Enter, `0x08` Backspace, `0x09` Tab, `0x1B` Esc, `0x7F` Delete) |
| `0x80..=0x87` | Up, Down, Left, Right, Home, End, PageUp, PageDown (`KEY_EXT_BASE = 0x80`) |

**One vocabulary, one decoder.** The GPUI packet's `classify(i64) -> Option<KeyEvent>`
was written against exactly this vocabulary, so it keeps working unchanged.

A **non-ASCII** `Key::Char` is **not delivered** — the same rule
`encode_key` already applies ("non-ASCII input is dropped, never mangled") —
and the drop is **counted** and reported **once per boot** with the same
one-line rule as §2.3.

### 3.3 The `userlib` mirror

`userlib/src/lib.rs` gains:

- `pub const NR_GFX_EVENT_READ: u64 = 40;`
- `pub const NR_GFX_WAIT_EVENT: u64 = 41;`
- `pub const EVENT_RECORD_LEN: usize = 16;`
- `pub fn gfx_event_read(buf: &mut [u8]) -> i64`
- `pub fn gfx_wait_event(buf: &mut [u8], timeout_ms: u64) -> i64`
- a **decoder**, `EventRecord` (a plain `#[repr(C)]` struct with
  `kind`, `flags`, `a`, `b`, `c`), plus `EventRecord::from_bytes(&[u8]) ->
  Option<EventRecord>` that refuses a slice shorter than 16 bytes.

The decoder is **not** a syscall wrapper — it is the same shape as the
existing `stat_size` / `dirent_name` helpers. `userlib` stays `no_std`,
zero-dependency, `#![deny(unsafe_code)]`, and its only `unsafe` stays the
one `int 0x80` wrapper in `arch`.

---

## 4. The two syscalls

### 4.1 `gfx_event_read(buf, len)` — **40**, non-blocking

```text
1. perm = claim_or_check();          if perm != 0        -> EPERM
2. if len < EVENT_RECORD_LEN         -> EINVAL            (16 is the minimum)
3. if len > userptr::MAX_IO_LEN      -> EINVAL            (64 KiB cap)
4. validate_write(buf, 16)           -> EFAULT            (the real VMA proof)
5. pump()
6. match queue.pop():
       Some(event) -> encode into a 16-byte stack buffer, copy into the user
                     buffer, return 16
       None        -> return 0                            (nothing is waiting)
```

Step 4 validates **16** bytes, not `len`: the kernel writes exactly 16, so
the proof must cover exactly what it writes.

### 4.2 `gfx_wait_event(buf, len, timeout_ms)` — **41**, bounded wait

```text
1..4. exactly as gfx_event_read
5. if timeout_ms > MAX_WAIT_MS       -> EINVAL            (60_000)
6. deadline = now_ms().saturating_add(timeout_ms)
7. loop {
       pump()
       if let Some(event) = queue.pop() { copy it; return 16 }
       if now_ms() >= deadline        { return 0 }        (timed out)
       unsafe { idle_syscall() }      (sleep to the next PIT tick, ≤ 10 ms)
   }
```

- `timeout_ms == 0` means **do not wait**: the loop runs once, pops if
  possible, and otherwise returns `0`. `gfx_wait_event(buf, len, 0)` is
  therefore equivalent to `gfx_event_read(buf, len)`.
- `timeout_ms > 60_000` is **`EINVAL`** — the wait is **bounded**, never
  "forever".
- The real resolution is the **PIT tick**, **10 ms**. A `timeout_ms` below
  10 therefore returns after the next tick. The ABI doc must say so.
- `idle_syscall()` is `power.rs`'s existing `sti; hlt; cli`: the CPU is
  **halted** until the next IRQ0, so a waiting process does **not** burn a
  core. This is the same mechanism `sys_yield` already uses
  (`kernel/src/userland/syscall.rs:239`) when no peer was runnable.

### 4.3 The blocking wait does **not** use the scheduler's `Blocked` state

The scheduler has a `State::Blocked` (`kernel/src/userland/process.rs:66`)
and `block`/`unblock` (`kernel/src/userland/sched.rs:462`/`:474`) with **no
callers** and **no wakeup source**. Wiring them would need a waiter
registry, a tick-side wakeup, a deferred user-buffer copy (the copy cannot
happen in IRQ context, because `userptr` validates against the **current**
process's published VMA list), and a fix for the "no other runnable process"
case in `schedule()`. That is a **large, IRQ-context** change.

This slice therefore uses the **bounded kernel-side wait** of §4.2, which is
already proven by `sys_yield`. The consequences are stated honestly:

- the waiting process stays in ring 0, polling once per PIT tick with the
  CPU **halted** between polls — the duty cycle is ≈ 0 %;
- **no other process is scheduled during the wait.** `pit::on_tick`
  deliberately ignores a **ring-0** frame (`kernel/src/pit.rs:66-68`), and a
  syscall frame *is* ring 0, so the preemption path does not fire while the
  process waits. A second runnable process waits for the first to finish.
  This is the same limitation `sys_yield`'s no-peer fallback already has
  (`kernel/src/userland/syscall.rs:229-242`), and it is **not** a busy-wait:
  the CPU is halted, not spinning;
- the tick **counter** still advances while the process waits —
  `idt.rs:398` calls `pit::tick()` **before** `pit::on_tick`'s ring-0 check
  — so the deadline in §4.2 really does move forward;
- the scheduler's real `Blocked` state stays **unwired**. It belongs to
  **UAL-8** (threads), which needs a real blocking primitive anyway.

> **This is the same trap brief 35's review fell into.** That review's F1-3
> and F1-4 found that the scheduler's `Blocked` state cannot be used as a
> parking primitive today: the PIT tick never reaches the scheduler for a
> ring-0 frame, and `schedule()` forces the old pid back to `Running` when
> nobody else is ready (`kernel/src/userland/sched.rs:536-543`). This slice
> therefore **does not** use it. Do not "improve" the wait into a scheduler
> block without solving both of those first.

### 4.4 The record of what is *not* proved

The **`EPERM`** path (a second consumer) cannot be exercised from a
single-process lane — the same known gap B3's foreign-handle `EPERM` has.
Record it; do **not** fake it. The kernel-side behaviour is structurally
shared with `key_read`'s already-implemented `claim_or_check()`.

---

## 5. The ring-3 proof

### 5.1 Where it lives

`user/net/src/events.rs` — a **new** module in the existing ring-3 test
crate, exactly as `user/net/src/surface.rs` (UAL-4b) and
`user/net/src/window.rs` (UAL-5) are. `user/net/src/main.rs` calls
`events::prove();` **after** `net_proof()` and **before** `sys::exit(0)`.

The markers therefore land **between `USER_NET_OK` and `USER_RETURN_OK`** —
deliberately **not** between `USER_WINDOW_OK` and `USER_NET_OK`, which is
the insertion point the GPUI packet reserves for `USER_GPUI_OK`. The two
slices must not fight over the same slot.

### 5.2 The proof, in order

```text
1. gfx_event_read into a 16-byte buffer, on an empty queue       -> 0
2. gfx_event_read with len = 15                                  -> EINVAL
3. gfx_event_read with a deliberately bad pointer                -> EFAULT
4. gfx_wait_event with len = 15                                  -> EINVAL
5. gfx_wait_event with a deliberately bad pointer                -> EFAULT
6. gfx_wait_event with timeout_ms = 0, on an empty queue         -> 0
7. gfx_wait_event with timeout_ms = 100, on an empty queue       -> 0,
       and the elapsed time measured with sys::time() is >= 100 ms
       and < 2000 ms            (the wait really waited, and it did not hang)
8. print "USER_EVENT_WAITING"
9. gfx_wait_event with timeout_ms = 5000, on the real queue      -> 16
10. decode the record: kind == 1 (key), a == 0x61 ('a')
11. print "USER_EVENT_OK"
```

Step 7's upper bound is the anti-hang guard: a wait that never returns
would blow the lane's timeout anyway, but a **loud** ring-3 `FATAL:` is
better than a lane timeout.

### 5.3 The host has to type the key

Step 9 needs a real key. The host injects it through **QEMU's HMP
monitor**, exactly as the plain `smoke` lane does for `KEYBOARD_OK`
(`xtask/src/main.rs:2317`, `type_echo_command`): `sendkey a`.

**The `smoke-user` lane has no way to act mid-run today.** `drive_vm_with_forbidden`
(`xtask/src/main.rs:2127`) has a single keyboard phase that fires *after*
the boot markers. This slice adds a **mid-marker action**:

```text
enum MarkerAction { SendKey(&'static str) }     // "a", "ret", "esc", ...
```

- `drive_vm_with_forbidden` and `boot_assert` gain one parameter,
  `actions: &[(usize, MarkerAction)]`, where the `usize` is the **index in
  the marker list** at which the action fires;
- every **other** lane's call site passes `&[]` — no other lane's markers,
  timeouts or behaviour change;
- `smoke_user`'s action list is `&[(index_of("USER_EVENT_WAITING"),
  MarkerAction::SendKey("a"))]`;
- the action fires **immediately after** the marker at that index is
  observed, before the next marker is awaited;
- an action that fails (the monitor is unreachable, the write fails) is
  **loud**: it prints the error and **fails the lane**. It is never a
  silent skip.
- the action **reads the monitor's reply** after writing the command
  (F3-6): a `sendkey` QEMU **rejects** — any output between the command and
  the monitor's next `(qemu)` prompt — is reported immediately with the
  rejection text and **fails the lane**, instead of surfacing seconds later
  as a lane timeout with no cause. On success the reply is empty and the
  action stays silent.

The marker list for `smoke-user` gains **two** entries, in this order:
`USER_EVENT_WAITING` then `USER_EVENT_OK`, between `USER_NET_OK` and
`USER_RETURN_OK`. Re-derived from the landed `xtask/src/main.rs` list, the chain
goes from **37 entries / 36 `_OK` markers** to **39 entries / 37 `_OK`
markers**. The two non-`_OK` entries are B2b's
`gfx: ring-3 compositor installed` install line and UAL-6's
`USER_EVENT_WAITING`.

**The action index must be computed, not hard-coded**: derive it from the
marker list (`markers.iter().position(|m| *m == "USER_EVENT_WAITING")`)
and fail loudly if it is absent. A hard-coded index that drifts when a
marker is inserted would fire the key at the wrong moment — the proof would
then pass or fail for the wrong reason.

### 5.4 The `smoke-user` chain must otherwise be unchanged

- the plain `smoke` chain: **27** markers, unchanged;
- `smoke-user`: **39 entries / 37 `_OK` markers**, the **two** new entries in
  the documented position, and **exactly one** `gfx: window intersects the
  console band` immediately before `USER_WINDOW_OK` (B2b's invariant);
- **zero** `gfx: ring-3 compositor` lines in the plain `smoke` lane
  (B2b's neutrality invariant);
- the `wmtest` lane's nine PPM frames: **byte-identical**.

---

## 6. Files you may touch, and no others

- `kernel/src/userland/gfx_event.rs` — **new**
- `kernel/src/userland/mod.rs` — the module declaration
- `kernel/src/userland/syscall.rs` — the dispatch-chain link
- `kernel/src/userland/console.rs` — **only** to expose `claim_or_check` to
  the service and to call the service's `release_pid` from `release_pid`
- `userlib/src/lib.rs` — the mirror and the decoder
- `user/net/src/events.rs` — **new**
- `user/net/src/main.rs` — the call site
- `xtask/src/main.rs` — the mid-marker action (§5.3) and the two marker
  entries
- `docs/syscall-abi.md` — the ABI (§7)

**Not** `kernel/src/gfx/**`, **not** `kernel/src/keyboard.rs`, **not**
`kernel/src/mouse.rs`, **not** `kernel/src/shell.rs`, **not**
`kernel/src/userland/sched.rs`, **not** `kernel/src/userland/mm.rs`, **not**
`mmpolicy/**`, **not** `xtask/src/build.rs`, **not** `xtask/src/abi.rs`,
**not** `user/**` other than `user/net/src/events.rs` and
`user/net/src/main.rs`, **not** `docs/**` other than
`docs/syscall-abi.md`.

If something outside this list must change, **stop and report it** rather
than editing it.

---

## 7. The ABI change (`docs/syscall-abi.md`)

The document is **one contract with the code**, and the ABI drift guard
(`xtask/src/abi.rs`) fails closed when the three sides disagree. One change
must update **all** of:

1. the **title**: `# Userland syscall ABI (live, numbers 0–41)` — the
   guard parses the optional `numbers MIN–MAX` range and checks it against
   the table's bounds;
2. the **prose summary**: "the **42** numbers `0..=41`" — the guard checks
   the stated count against the table's **row count** and the stated range
   against the table's min/max;
3. the §4 table: two new rows, **40** and **41**, with the exact names
   `gfx_event_read` and `gfx_wait_event` (the guard derives the docs name
   from the `userlib` constant name);
4. the §3 dispatch chain: add the `gfx_event::dispatch_gfx_event (40, 41)`
   link;
5. §4's "every number from 0 to 39 is listed; there are no gaps" sentence —
   it must match the new table;
6. §5's errno table: the new failures are `EINVAL`, `EFAULT` and `EPERM`,
   all already in the table;
7. §7's `userlib` list: add the two wrappers and the decoder;
8. a **new §4 note** for rows 40–41: the 16-byte record's layout, the key
   vocabulary, the ownership rule, the overflow policy, and the wait's
   **10 ms** real resolution and its **60 s** cap;
9. §10's "What remains" table: the live range row.

**Where the rows go depends on what landed first.** D-18 settled the order
**D4 → D5a + UAL-7 → UAL-6 → D6 + UAL-8 → D5b → D7/UAL-9**, so by the time
this slice runs, **42**, **43** and **44** are already live and the §4
table's rows for **40** and **41** go **between** the row for **39** and the
row for **42**. The guard requires the table's numbers to be **strictly
increasing in file order**, so this is mandatory, not cosmetic.

---

## 8. The acceptance gate

| # | Gate | Expected |
|---|---|---|
| 1 | `cargo xtask check` | **0** |
| 2 | `cargo test -p mmpolicy` | **0** (report the count) |
| 3 | `cargo test -p xtask` | **0** (report the count) |
| 4 | `cargo fmt --all -- --check` | **0** |
| 5 | `git diff --check` | **0** |
| 6 | `cargo clippy --workspace --all-targets -- -D warnings` | **101, pre-existing** (`user/hello`) — do not fix it |
| 7 | the **ABI drift guard** | green — the kernel, `userlib` and the doc agree on **42** numbers `0..=41` |
| 8 | the **plain `smoke`** chain | **27** markers, unchanged; **zero** `gfx: ring-3 compositor` lines |
| 9 | the **`smoke-user`** chain | **39 entries / 37 `_OK` markers** (37 entries / 36 `_OK` markers before UAL-6); `USER_EVENT_WAITING` then `USER_EVENT_OK` between `USER_NET_OK` and `USER_RETURN_OK`; exactly **one** `gfx: window intersects the console band` |
| 10 | the **`wmtest`** PPM frames | **nine**, byte-identical (SHA-256) |
| 11 | the **overflow** mutation | in a scratch copy, fill the queue and show the **refusal** (the old event survives, the count rises, and **one** line per boot is printed) |
| 12 | the **timeout** mutation — **CLOSED by the operator's QEMU lane** | in an isolated `ce336ce` clone, computing the deadline as *now* made `cargo xtask smoke-user` exit **1** with `FATAL: unet: event wait timeout/elapsed`, and `USER_EVENT_WAITING` was never printed; the unmutated control exited **0** with the full 39-entry chain. Evidence: `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/lane-logs-ual6-timeout/` (`smoke-user-mutated.log`, `smoke-user-control.log`) |

**F2-1 closure record.** MiniMax-M3.1-Flash found gate 12's original host-model
evidence unauditable. The operator's real-guest mutation/control pair above is
the replacement evidence; the author and reviewer ran no Docker/QEMU lane.

**Do NOT run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`). The operator owns those exclusively; the
operator runs gates 8–10 after the slice lands and reports the result.

---

## 9. The reviewer's attack list

1. Is the **ownership** rule actually airtight? Can two processes both
   read events? Can a process that does **not** own the console pump the
   decoder and steal a key from the owner? Is the queue really cleared when
   the owner exits?
2. Does the service's pump **race** the kernel shell or the `wm` builtin in
   any reachable schedule? Is the claim "the shell is not running while a
   ring-3 process runs" **true in the code**, not just in the prose?
3. Is the **overflow** policy fail-closed and **bounded**? One line per
   boot, or one per attempt? Is an older event ever overwritten?
4. Is the 16-byte record's layout **exactly** what the doc says, in the
   same order, with the same endianness? Is the reserved field really zero?
   Is `dy`'s sign convention the kernel's?
5. Does the key code vocabulary **match `encode_key`** byte for byte? Is
   the extended-key base the same `0x80`? Is a non-ASCII character
   dropped, counted and reported — or silently mangled?
6. Is `gfx_event_read` **non-blocking**? Does it ever wait? Does it ever
   return a **partial** record?
7. Is `gfx_wait_event`'s deadline **absolute**? Can a long wait extend
   itself? Is the cap enforced? Is `timeout_ms == 0` really "do not wait"?
8. Does the wait **burn a core**? Is `idle_syscall` used correctly (IF
   restored to 0, no nested interrupt, no `sti` from an IRQ context)? Is
   the wait bounded by the PIT tick?
9. Does the wait's `loop` have a **termination proof**? Can it spin
   forever if the clock does not advance? What if `now_ms()` saturates?
10. Are the **fail-closed** paths real: a bad pointer → `EFAULT`, a short
    buffer → `EINVAL`, a foreign consumer → `EPERM`? Is `validate_write`
    called with the **exact** length the kernel writes (16), not `len`?
11. Does the new dispatch link change the **order** of the existing
    chain? Could a number that used to fall through to `ENOSYS` now be
    claimed by accident?
12. Is the ABI doc's **title range**, **prose count** and **row order**
    exactly what the guard checks? Does the row for 40 land **between** 39
    and 42?
13. Is `userlib`'s decoder **total** — does it refuse a short slice, a
    wrong `kind`, and a malformed `flags`? Can it ever read out of bounds?
14. Is the ring-3 proof **non-vacuous**? Could it pass while the feature is
    broken? Is the `elapsed >= 100 ms` assertion really able to fail? Is
    the HMP action's index **derived** rather than hard-coded? What happens
    if the action fires at the wrong moment?
15. Does the slice touch anything it was told not to touch? Is the
    `wmtest` PPM set really unchanged? Is the plain lane's neutrality
    really unchanged?
16. Are the **mutations** non-vacuous — does each one turn the suite
    **red** for the intended reason?
17. Does anything in this slice break the **ISA ceiling** (x86-64-v1, no
    SSE4.1/SSE4.2/POPCNT/AVX)? Run the repository's ISA scanner.

---

## 10. The commit

**Three** conventional commits, in this order, each with an explicit path
list:

```text
feat(userland): the ring-3 event service and gfx_event_read (UAL-6a)
feat(userland): the bounded gfx_wait_event (UAL-6b)
feat(userlib,xtask): the event wire format, the mirror and the lane action
```

Do **not** use `git add -A`. Do **not** commit without explicit paths
(`git commit -F <msg> -- <paths>`). Do **not** push. Git identity:
`Luis Zambrano <luisezamb@gmail.com>`, GPG key `CB1299043CCBC609` (verify
with `git log -1 --show-signature`).

Each commit's body records what was actually verified, with the exit codes.

---

## 11. The report

Report: the three commit SHAs; the final dispatch chain; the record layout
as implemented; the ownership rule as implemented; the overflow policy as
implemented; the wait's mechanism and its measured resolution; the ring-3
proof's output; every gate's exit code; the two mutations' failing output;
whether anything outside §6 was touched (it must not have been); and
anything you could **not** verify.

---

## 12. STOP conditions

Stop and report — do **not** guess — if any of these is true:

1. The ownership token cannot be reused for the event service without
   changing the console's existing semantics (in particular: if making
   `claim_or_check` visible to the service would let a **non-owner** pump
   the decoder, stop).
2. The ring-3 stack (16 KiB, `kernel/src/memory.rs`) cannot hold the proof's
   buffers — size it before writing the proof, and stop if it does not fit.
3. The wait cannot be made bounded without touching the scheduler's
   `Blocked` state — stop and report (that is a scope change, not a detail).
4. The ABI drift guard refuses the new numbers for any reason other than a
   typo in the doc — stop and report the guard's message.
5. `cargo xtask check` is red for a reason **outside** §6's files — stop
   and report; do not fix another agent's file.
6. The proof would need a **second** ring-3 process (for the `EPERM`
   path) — stop and report; the `EPERM` gap is recorded in §4.4, not
   solved here.
