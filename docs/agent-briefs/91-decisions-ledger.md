# The decisions ledger — settled, do not relitigate

Each entry is a decision that was argued and closed. An agent that finds
itself about to reopen one should read the reasoning, and if the decision
genuinely must change, **say so explicitly** rather than quietly doing it.

---

## D-1 — The compositor is ours and stays ours

`kernel/src/gfx/` is a **native compositor written for this project**. It is
kept and extended, **never replaced**. GPUI support is a separate two-track
project: the API is GPUI-*shaped*, but the backend is our compositor.

**Why:** the target GPU is an Intel GMA950 (GL 2.1, no Vulkan). Upstream
`wgpu` requires GL 3.3+, so full upstream GPUI cannot run on the target
hardware at all. Fighting that with a software rasteriser would cost more
than the whole project.

---

## D-2 — `std` is upstream `std`, patched — never reimplemented

The port lives in `user/stdpal/patches/` and in `sys/*/reemplazo` modules
inside a patched `rust-src`. The repository does **not** contain a
reimplementation of the standard library.

**Why:** the user asked for the real official `std` ported to userland. There
is no `std::sys::pal` for a new OS upstream — but the pinned nightly *does*
have one, falling through to its `unsupported` PAL, so the port adds a
`target_os = "reemplazo"` arm rather than inventing a module.

---

## D-3 — The per-process user-page budget is the binding constraint for `std`

Not RAM. The loader's page-rounded `PT_LOAD` extents **plus** the 16 KiB stack
are charged against the same 64 pages before the heap gets anything.

**Measured:** the current core-only ring-3 ELF charges 5 loader pages + 4
stack pages = 9 of 64. A trivial host `std` program maps 76 pages of text+data
— the loader charge alone crosses the cap.

**Consequence:** the cap raise (stage D1) must precede the allocator (D4).

---

## D-4 — The syscall ABI is three representations or it is broken

The kernel dispatch constants, the `userlib` mirror, and the §4 table in
`docs/syscall-abi.md` must agree on every number and name. `xtask/src/abi.rs`
fails closed when they do not.

**Why it is strict:** the guard was hardened twice after review findings —
first because constants not spelled exactly `pub const NR_` were silently
skipped, then because a **block comment** between `const` and the name (or an
attribute on the same line) could hide a real number. A hidden number is
exactly the failure the guard exists to prevent.

**How to extend it:** add the number to all three in the same change, and
update the prose summary's count **and** range. The guard checks the stated
*minimum* as well as the maximum and the count.

---

## D-5 — The surface registry stays in `kernel/src/userland/gfx_surface.rs`

It is **not** moved into `kernel/src/gfx/`.

**Why:** the registry is a userland-subsystem service; `kernel/src/gfx/` is the
kernel-mode compositor and does not know about user handles. Moving it would
invert the dependency and duplicate the ownership rules that the cross-review
of `bf6e7a3` validated.

---

## D-6 — Surface frames are owned by the registry, never by `mm`

Process death **clears** the surface PTEs and invalidates them but **never
frees** the frames. The registry is the sole freer, and it frees exactly once
— on `unmap`, or on the lazy dead-owner prune after `Exited`.

**Why:** two owners of one frame is how a double-free happens. `mm` never
calls `memory::free` on a surface frame; the anonymous drain is structurally
blind to surfaces because `drain_next` selects on `is_anonymous()` and
`insert_fixed` refuses `RegionKind::Surface` outright.

---

## D-7 — Every termination path publishes `Exited` through one helper

The helper drains first (`mm::teardown_pid`), then publishes. A host-side
guard (`xtask/src/exit_guard.rs`, stage A1) fails closed if a second
publication site appears anywhere in `kernel/src/userland/`.

**Why:** the surface registry's lazy prune keys on `process_is_live`. A
tombstone published without a drain would let the prune free frames whose
mappings are still live.

---

## D-8 — The browser subsystem is omitted

It was removed by explicit user request. The HTTP/TLS stack stays, because
the AI client, the git transport and the network installer share it.

**Why:** the browser was not on the path to a usable AI client, an editor and
a real GUI. The four former browser markers are gone from the smoke chain and
the other proofs are unchanged.

---

## D-9 — Debian stays the default boot on the real MacBook

The reference boot chain is **GRUB i386-pc → kernel** (the MacBook2,1 has
32-bit Apple EFI in BIOS-emulation mode). `x86_64-unknown-uefi` is the wrong
path *for that machine*.

- `sudo grub-reboot reemplazo && sudo reboot` boots our OS once; Debian stays
  the default.
- A native boot is a **one-way trip**: no keyboard (USB/UHCI), no serial, no
  network. Someone must be at the machine.
- **Nothing writes to the Debian install** — no wipe marker, no partition
  changes, no bootloader writes — without an explicit, separate confirmation
  from the user.

**Do not** replace the BIOS boot path with an x86-64 UEFI bootloader or an
ESP. PORT-6 and PORT-7 are additive and own that.

---

## D-10 — The ISA ceiling is SSSE3; the baseline is x86-64-v1

Never `-C target-cpu=native` and never host-feature detection. The build host
is a modern Mac; the target is a 2007 Core2 Duo (Merom, family 6 model 15).
Native code would emit SSE4+/AVX and die with SIGILL on the target.

`user/stdpal`'s target spec pins `cpu = "x86-64"` and explicitly disables
SSE3, SSSE3, SSE4.x, POPCNT and AVX, keeping the repo's stricter v1 contract
(the target *supports* SSSE3; the contract is v1).

---

## D-11 — The kernel never builds or tests for the host

It is `x86_64-unknown-none` only, and it is excluded from `default-members`.
`cargo xtask check` is the gate: fmt + clippy for the host crates **and** the
kernel target, host tests, and the kernel release cross-build.

**Why:** a host build of a `no_std` kernel proves nothing about the target and
invites `std` leakage.

---

## D-12 — Kernel-side policy that must be host-testable goes into `mmpolicy`

`mmpolicy` is `#![no_std]`, `#![forbid(unsafe_code)]`, no dependencies, and
its tests run on the host in `cargo xtask check`. The allocator policy, the
VMA list, the surface page budgets and (from stage A1) the surface **handle**
ABI all live there.

**Why:** the kernel is never host-tested, so a policy that lives only in the
kernel cannot be regression-tested. `mmpolicy` is the extraction mechanism.

---

## D-13 — Cross-model review is required, and the reviewer is recorded

Every slice must be reviewed by a model that did not author it before it is
described as **verified** — in a commit message, in `docs/roadmap.md`, or in a
milestone report. The reviewer is named.

**The assignment:** Kimi K3.1 Pro writes code. GLM-5.3-Flash and
MiniMax-M3.1-Flash do research, analysis, audits, review reports and
documentation, and code only when the Kimi provider is degraded. A failed
Kimi attempt is **retried**, never silently replaced by an unreviewed change.

## D-14 — Laguna XS 2.1 is the last fallback in the routing chain

**Decided by the operator on 2026-12-03.**

The routing chain is **Kimi K3.1 Pro → MiniMax-M3.1-Flash → GLM-5.3-Flash →
Laguna XS 2.1** (`nvidia/poolside/laguna-xs-2.1`). Laguna takes the slot only
when **both** Kimi and GLM have actually failed — provider saturation
(HTTP 429), router timeouts ("max_wait_ms limit reached", "Timed out waiting
for response headers").

**Why:** the failures observed in this project have been **infrastructural**,
not correctness signals — four agents died on router queue limits, and one
died *after* leaving complete, correct work. A fourth model keeps the
pipeline moving without weakening the review discipline.

**What does not change:** the **cross-model review requirement** (D-13). A
Laguna-authored slice still needs a review by a model that did not author it,
and the author and the reviewer are recorded in the milestone report either
way. Laguna is a **fallback, not a replacement**: a slice is only attempted
with the next model when the previous one actually failed.

The chain is also mirrored in `AGENTS.md`'s *Model routing and review policy*,
which is where a new agent reads it first.

---

## D-15 — One reserved syscall block, 40–60, published as a single table

**Decided by the operator on 2026-12-03.**

The live ABI is **40 numbers, `0..=39`**; the next free number is **40**. The
`std` port's plan (`docs/std-port-plan.md`) proposes a block of **19** numbers
for the `std` PAL's needs, and UAL-6 (the unified ring-3 input service) needs
**two** more for `gfx_event_read` / `gfx_wait_event`. The two proposals
collided on **40** and **41**.

**The decision: one reserved block, 40–60, with one canonical table.**

| # | syscall | owner |
|---|---|---|
| 40 | `gfx_event_read` | UAL-6 |
| 41 | `gfx_wait_event` | UAL-6 |
| 42 | `clock_monotonic` | UAL-7 + `std` S1 |
| 43 | `clock_realtime` | UAL-7 + `std` S1 |
| 44 | `clock_sleep` | UAL-7 + `std` S1 |
| 45 | `random_bytes` | `std` S1 |
| 46 | `fs_seek` | `std` S1 |
| 47 | `fs_truncate` | `std` S1 |
| 48 | `fs_unlink` | `std` S1 |
| 49 | `fs_rename` | `std` S1 |
| 50 | `proc_args` | `std` S1 |
| 51 | `mem_map_aligned` | `std` S1 |
| 52 | `thread_create` | UAL-8 + `std` S2 |
| 53 | `thread_join` | UAL-8 + `std` S2 |
| 54 | `thread_exit` | UAL-8 + `std` S2 |
| 55 | `tls_set` | UAL-8 + `std` S2 |
| 56 | `futex_wait` | `std` S2 |
| 57 | `futex_wake` | `std` S2 |
| 58 | `spawn_path` | `std` S3 |
| 59 | `wait_any` | `std` S3 |
| 60 | `pipe_create` | `std` S3 |

**What this preserves.** The `std` plan's **internal order is unchanged** —
its proposed block simply shifts by **+2** (40–58 → 42–60), which is exactly
the move the repository has already made twice (33–55 → 37–55 → 40–58) each
time a live slice took the lower numbers. UAL-7's `clock_sleep` and UAL-8's
`thread_create` / `thread_join` / `tls_set` were **already** in that block;
they are now the *same* numbers, not a second copy, so the two tracks never
allocate the same syscall twice.

**Why a single table.** Every prior renumbering was a **chase**: a proposal
moved when a live slice landed, and the references (`random_bytes` = 43 in
the D3b patch, the README, the build log and three briefs; `mem_map_aligned`
= 49 in the plan and in D4's packet) had to be re-derived each time. One
published table, owned in one place, ends the chase: a future slice takes its
number from the table instead of inventing a block.

**What does not change.** The **live** numbers `0..=39` keep their values —
this decision moves **proposed** numbers only, exactly as the earlier
renumberings did. The ABI **guard** (`xtask/src/abi.rs`) reads only the
*live* numbers, so no guard change is implied; a slice that lands one of
these numbers must add it to `kernel/src/userland/syscall.rs`,
`userlib/src/lib.rs` and `docs/syscall-abi.md` **together**, and the guard
then pins the three.

**Still to be done by the operator:** publish the table in one canonical
place and re-derive the stale references (`random_bytes` 43 → **45**,
`mem_map_aligned` 49 → **51**, and the `std` plan's block 40–58 → **42–60**)
in one pass. Those files were being edited by other agents when this decision
was taken, so the renumbering was deliberately **deferred** rather than
applied piecemeal.

**The renumbering has since landed** (operator, commit `b1d098b`):
`docs/std-port-plan.md`'s table and its prose rows, brief 20's D5/D6/D7 rows
and its "the plan" section, brief 30's stage table, and the roadmap's UAL-3
row all carry the new numbers, and brief 20 states the live/`proposed`
split explicitly (live `0..=39`, next free **40**, proposed **42–60** with
UAL-6's **40**/**41** in front). The `std` plan's §6.3 was also corrected:
the earlier "use a free list, not a bump allocator" advice is **superseded**
(the kernel never reuses addresses, so one `mmap` per allocation *is* the
shape, and the real consequence is the **cumulative** window), and the plan
now records that `MAX_USER_PAGES = 128` does **not** bind, because `sys_mmap`
maps through `prepare_current_leaf` + `write_entry_phys` and so bypasses
`memory::map_user_page`/`record_page`.

## D-16 — A routing exception is recorded, not silently applied

**Decided by the operator on 2026-12-03.**

D-14 (the model-routing chain) routes **code** to Kimi K3.1 Pro and limits
**two** concurrent Kimi agents, because provider saturation has been this
repository's dominant blocker. D-13 (the cross-model review) requires every
slice to be reviewed by a model that did not author it.

On 2026-12-03 both Kimi slots were occupied (by D1 and by the B2b F3s slice)
when **B3's F1** had to be fixed: a cross-model review had found that B3's
step-3 `< 100 ms` hang guard was **structurally incapable of failing** (the
`time()` syscall is PIT-tick-derived and the user process runs with IF=0, so
no IRQ0 can be delivered inside a present and the delta is always 0). B3 was
therefore **not verified**, and B4 — the next slice on the window track — was
blocked behind it.

**The exception:** the operator (MiniMax-M3.1-Flash) authored the fix
(`1a11e59`) as a **removal** of the inert assertion plus a comment — it adds
no new mechanism and no new ISA surface — and had it reviewed by
**GLM-5.3-Flash**, a model that did not author it. The deviation is recorded
in the **commit message** itself, and the slice is **not** called verified
until that review lands.

**The rule this establishes.** When the Kimi concurrency cap blocks a
**verification-critical** fix and the change is a *surgical removal* or a
*comment*, the operator may author it and have a **different** model review
it — provided the deviation is recorded in the commit message and in the
ledger. **Additive** work (new mechanisms, new syscalls, new subsystems)
still goes to Kimi first; a non-Kimi author is only acceptable for a change
that adds no behaviour. The cross-model review requirement (D-13) is never
waived: the reviewer must still be a model that did not author the change,
and the slice is still **not verified** until the review lands.

## D-17 — UAL-10's ten open choices are taken, as the packet recommends

**Decided by the operator on 2026-12-03**, from §16 of
`docs/agent-briefs/31-ual10-gpui-shaped-api.md` (the GPUI-shaped ring-3 API
packet; author MiniMax-M3.1-Flash, the documentation lane).

**All ten recommendations are taken.** They are settled; do not relitigate
them, and the packet's reviewer must record which were taken.

| # | Choice | **Taken** |
|---|---|---|
| O1 | the default client size | **no default** — the caller always passes one. A default is a policy the compositor, not the toolkit, should own, and the proof's 200 × 150 is a **test** geometry. |
| O2 | the font's cell | **8 × 8 with a `scale` of 1..=2**, clamped. The kernel's text mirror already supports a 2× scale (`kernel/src/gfx/font.rs:129-141`), so the client can match it at no extra `.rodata` cost; above 2× the bitmap turns to mush on a GMA950 panel. |
| O3 | `Window::draw`'s parameter | **`&dyn Element`**, with a closure sugar on top. The trait is what makes the **retained** tree possible; a closure-only API is immediate-mode by construction and would contradict §4. |
| O4 | where the entity's storage lives in the desktop | a **stack `RefCell` in `main`**. The desktop's ELF contract (`validate_user_elf`) rejects a second writable `PT_LOAD` and any non-empty `.bss`, and a zero-initialised static is exactly the `.bss` case. A stack local in a `-> !` `main` has the same lifetime with no ELF consequence. |
| O5 | whether the API exposes `Window::set_title` | **no.** There is no live `gfx_window_set_title`; inventing one would take a number from D-15's block, and the block is fully allocated. A title change is a UAL-6-era feature. |
| O6 | where G2's proof lives | **`user/net/src/gpui.rs`.** `user/net` already carries the surface and window proofs and already owns the `smoke-user` marker chain, so G2 adds one module and one marker with **no new ISO, no new GRUB module and no new lane**. |
| O7 | where the `xtask` font guard lives | **`xtask`**, as a dev-dependency on `font8x8`. `user/gpui`'s own test cannot reach `font8x8` without adding the **registry dependency** the milestone exists to avoid. |
| O8 | how the host gate is wired | **already H2's job** (`docs/agent-briefs/33-ual5-host-gate-ring3-builds.md`) — wire the ring-3 crates into `check()`. UAL-10 contributes the **one-line addition of `user/gpui`** to H2's pinned list and to its test, and **must not** refactor `xtask/src/build.rs`. |
| O9 | G3's PPM assertions | **four separate checks.** `wmtest::assert_pixels` takes a list and reports the **first** failure with its coordinates; four entries give four named failure modes, and the four pixels prove four distinct things (origin, coordinate mapping, glyph background, glyph foreground). |
| O10 | whether the migration continues past G5 | **stop at G5.** A click-driven UI needs the event queue (UAL-6) **and** a mouse in the `desktoptest` lane's device set; neither exists. Pulling UAL-6's numbers into UAL-10 would break the D-15 allocation and the milestone boundary. |

**One correction to O7's wording, made by the operator against the tree.**
The packet says "`xtask` already depends on the crate transitively via
`kernel`". `xtask/Cargo.toml` has **no** dependency on `kernel` — the kernel is
cross-**built**, never linked as a library. The claim that matters is
narrower and **true**: `font8x8 0.3.1` is already in the root `Cargo.lock`
(via `kernel/Cargo.toml:18`), so a dev-dependency on it from `xtask` adds **no
new crate** and **no new download** — only one dev-dependency line. The
**decision is unchanged**; only the justification is restated.

**What is not an operator choice** (settled, do not relitigate): the live ABI
stays **40 numbers `0..=39`**; the D-15 block stays **40–60** with one
canonical table; the spatial partition (`80c5fde`) stands; the "no address
reuse" rule stands; the fail-closed discipline stands; the cross-model review
rule stands.

---

## D-18 — D5 is split into **D5a** (the clocks) and **D5b** (the `std`-only remainder)

**Decided by the operator on 2026-12-03.**

The `std` port's stage **S1** is **ten** numbers — **42–51** under D-15 — and
brief `20-std-port-s1.md` calls that whole set **D5**. Brief
`30-ual6-8-input-timers-threads.md` merges **D5** with **UAL-7** and orders
the work **D5 + UAL-7 → UAL-6 → D6 + UAL-8 → D7 → UAL-9**.

Ten syscalls across four surfaces (kernel, `userlib` mirror, `docs/syscall-abi.md`,
the plan's table) plus the patched `std` is not one reviewable slice: a
single F2 in any one of the ten sinks the whole thing, and a reviewer must
attack ten contracts at once.

**The decision: D5 is split.**

| Slice | Numbers | Names | Consumers |
|---|---|---|---|
| **D5a + UAL-7** | **42**, **43**, **44** | `clock_monotonic`, `clock_realtime`, `clock_sleep` | `std` **and** UAL-7 |
| **D5b** | **45**–**51** | `random_bytes`, `fs_seek`, `fs_truncate`, `fs_unlink`, `fs_rename`, `proc_args`, `mem_map_aligned` | `std` only |

**The order becomes:**
**D4 → D5a + UAL-7 → UAL-6 → D6 + UAL-8 → D5b → D7 + UAL-9.**

**Why this order, and why D5b moved after UAL-8.**

1. **42–44 are the only D5 numbers with a second, independent consumer.**
   UAL-7's frame pacing is a *separate* obligation from the `std` PAL's
   `Instant`/`SystemTime`/`sleep`, and the two prove the same contract from
   two directions. They deserve their own slice and their own proof.
2. **D5b is not on the `std`-runtime critical path.** A `std`-linked binary
   needs stdio, a clock, `std::rt` and the TLS-destructor path to *run*:
   stdio is already live (`NR_WRITE`/`NR_READ`), the clock is **D5a**, and
   `std::rt`'s TLS destructors need **UAL-8**. D5b adds *capability*
   (`HashMap`'s `RandomState`, file operations, `env::args`, alignments above
   4 KiB) — not runnability. So moving D5b after UAL-8 delays no
   runnability.
3. **The GUI path is the stated headline.** UAL-6 (the input queue) is the
   prerequisite for click-driven UI and for the GPUI packet's
   `Window::poll_event` to swap its **body** without changing its signature.
   D5b has no GUI consumer at all, so putting it ahead of UAL-6 would spend
   seven syscalls of review on nothing the GUI needs.
4. **`mem_map_aligned` (51) belongs with D5b.** D4's allocator **refuses**
   alignments above 4 KiB (the live `mmap`/`munmap` cannot trim a sub-range,
   and an over-allocated mapping's base cannot be recovered from
   `(ptr, layout)`). Splitting lets D5b introduce the syscall **and** retire
   D4's restriction in the same slice — a cleaner story than D4 shipping a
   restriction that a later slice lifts.
5. **D5b must also wire up D3b.** `sys/random/reemplazo` (D3b) currently
   **fails loudly** for want of an entropy syscall; `random_bytes` (**45**) is
   what makes it work, and that obligation belongs to D5b.

**What is unchanged.** The live ABI stays **40 numbers `0..=39`**; the D-15
block stays **40–60** with one canonical table; each number still lands in
the kernel, the `userlib` mirror and `docs/syscall-abi.md` **in the same
change** (the ABI drift guard `xtask/src/abi.rs` fails closed when those
three disagree). Nothing is implemented twice: UAL-7 and D5a are the **same**
three clocks, and UAL-8 and D6 are the **same** six thread/TLS/futex
numbers.

**The packet:** `docs/agent-briefs/35-std-d5a-ual7-clocks.md`. It also
settles the clock's **resolution** — the **PIT tick** (`pit::HZ` = 100, so
**10 ms**) is the time base, with no PIT-counter read, no `rdtsc`
calibration and no `HZ` change in this slice, and the realtime clock's
fractional part is **zero** because the CMOS RTC has no sub-second field.
Those three refusals are recorded there so a later slice does not relitigate
them silently.

---

## D-19 — The `MAX_LIVE_VMAS` raise (16 → 38) is ratified as a scoped amendment to brief 26

**Decided by the operator on 2026-12-03**, after D1's cross-review
(`78e8196`, MiniMax-M3.1-Flash, PASS-WITH-FIXES) returned finding **F2-2**:
the raise **contradicts** the packet that authorised it.

**The conflict, stated exactly.** Brief `26-std-d1-page-cap-raise.md` says
three times that the VMA limit is not D1's to move: the constants table
(`:109` — *"not changed by D1"*), the rules list (`:170-171` — *"The 16-VMA
limit … all stay. D1 raises the **page** cap only"*), and the reviewer's own
checklist (`:224`). D1 raised `MAX_LIVE_VMAS` from **16** to **38**. That is a
**scope overrun**, and the review is right to flag it.

**The decision: ratify the raise, and fix the packet's silence.** The raise
is **not** reverted; the packet is amended, because:

1. **The measurement supports it.** D1's host allocation-call probe measured
   a **peak of 8 concurrent runtime VMAs** over **128 allocation cycles**
   (771 calls, 24,036 requested bytes), and that peak **includes** hashbrown's
   *allocate-the-replacement-before-releasing-the-old* transient. Adding the
   **4** loader/stack VMAs and the **2** surface VMAs gives a measured
   requirement of **14** concurrently live VMAs. The cap of **38** is that
   measurement plus a **named** 4× headroom allowance for richer chat/editor
   temporaries — the same shape as the page cap's own headroom reasoning,
   which the reviewer re-derived and found conservative.
2. **It fits the kernel's stack budget.** `VmaSet` embeds
   `regions: [Region; MAX_LIVE_VMAS]`; `Region` is **32 bytes**, so the
   raise adds **704 bytes** to a struct the kernel copies **by value** onto
   the 16 KiB per-PID kernel stack. The reviewer's own conservative
   worst-path figure (`sys_munmap`, **4,328 B = 26.4 %** of 16,384 B) already
   accounts for the raised array — **73.6 % margin remains**. Reverting to 16
   would buy margin that nothing needs, at the cost of a cap that could
   refuse a legitimate `std` workload.
3. **The cap's *purpose* is preserved.** `MAX_LIVE_VMAS` is a **runaway
   bound**: the 39th concurrently live VMA still returns `ENOMEM` loudly. The
   packet's own rule (*"Keep the runaway bound"*) holds.
4. **Reverting would be churn with a real cost.** D1 is landed, gate-green
   and cross-reviewed except for the two F2s. Splitting the constant out now
   means re-measuring, re-deriving and re-reviewing a slice whose *actual*
   defect (F2-1, the surface-band derivation) lives somewhere else entirely.
   The right move is to fix the real defect and record the paperwork.

**What this decision does *not* do.** It does not ratify D1's
`MAX_TABLE_FRAMES_PER_PROCESS = 5` derivation — that is **F2-1**, it rests on
a false premise about the surface band's *span*, and it is fixed by a
**separate slice** (`36-d1-f2-surface-band-bound.md`). It does not ratify the
commit message's stack-margin arithmetic (**F3-1**: it omitted the arrays
sized by `MAX_PAGES_PER_MAPPING`; the real worst path is **4,328 B = 26.4 %**,
not the claimed 7.67 %). It does not waive the cross-model review rule.

**What changed in the repository.** Brief 26 carries an **operator amendment**
at its head (D-19) that states the ratification, and its two now-false
sentences (`:109` and `:170-171`) are marked superseded. The constant in
`mmpolicy/src/lib.rs:77` stays **38**.

**The general lesson, recorded because it will recur:** a packet's silence
about a constant is **not** permission to move it, and an implementation that
moves it anyway is **not** thereby right — but when the measurement supports
the value and the reviewer independently confirms the budget, the correct
repair is to **ratify explicitly and fix the packet**, not to revert a
sound change for a paperwork defect.

---

## D-20 — GLM-5.3-Flash is the **first** code fallback when Kimi does not respond

**Decided by the operator on 2026-12-03** ("if Kimi don't respond, then use
GLM").

D-14 fixed the **last** fallback (Laguna XS 2.1). It did not say what happens
in the **middle** of the chain for **code**, and the two rules had drifted
apart: `AGENTS.md` says MiniMax and GLM are both usable "for coding only when
the Kimi provider is degraded", while D-14's chain lists MiniMax **before**
GLM for every kind of work.

**The decision.**

1. **Code** (and **docs** that carry code, e.g. a brief that transcribes an
   API): when the Kimi provider is **degraded** — HTTP 429, "Service
   temporarily overloaded", "router policy class \"default\" queue
   `max_wait_ms` limit reached", or a **stall** — the next author is
   **GLM-5.3-Flash** (`nvidia/z-ai/glm-5.3-flash`). It is **not** MiniMax.
   MiniMax-M3.1-Flash is the **review-side** model: it is the natural
   reviewer for a GLM-authored slice, and it remains the primary model for
   **research, analysis, audits and review reports**.
2. **A failed attempt is retried, never silently replaced.** The rule from
   `AGENTS.md` is unchanged in substance: the replacement must be **recorded**
   (author and reviewer in the milestone report and in the ledger), and the
   slice still needs a **cross-model review**. A Kimi attempt that dies
   mid-write leaves an **untrusted draft** — the successor judges it against
   the packet rather than inheriting it.
3. **The cross-model review requirement is unchanged.** A GLM-authored slice
   needs a reviewer that is **not** GLM. A GLM-authored **packet** (the GPUI
   amendment) needs a **fresh** review by a model that did not author it,
   before the slice it gates starts.
4. **Laguna XS 2.1** (D-14) remains the **last** fallback, taken only when
   **both** Kimi and GLM have actually failed.
5. **The Kimi concurrency cap of two** is unchanged, and it is a cap on
   **Kimi** agents specifically: a GLM agent does not consume a Kimi slot.

**Why:** the observed failures are **infrastructural** (saturation), not
correctness signals, and one of them died *after* leaving complete, correct
work. The pipeline should keep moving without weakening the review
discipline; a model change is a **routing** event, recorded, never a silent
quality waiver.

**What changed in the repository:** `AGENTS.md`'s *Model routing and review
policy* now says **GLM-5.3-Flash** is the first code fallback and names
MiniMax as the review-side default, mirroring this decision.

---

## D-21 — The surface band's **cumulative** span is bounded at 16 MiB, by a monotone high-water mark

**Decided by the operator on 2026-12-03**, as the repair for D1's cross-review
F2-1. Packet: `docs/agent-briefs/36-d1-f2-surface-band-bound.md`. Landed as
`cd295cb` ("fix(mmpolicy): bound the surface band's cumulative span").

**The defect D1's review found:** `MAX_TABLE_FRAMES_PER_PROCESS = 5` rested on
a false premise — the source claimed "each range is at most 4 MiB", but the
surface band is bounded by `stack_base` (~1 GiB). `mm.surface_next` only ever
**advanced** and `release_surface` never rewound the band, so **three**
full-screen map/unmap cycles exhausted the table-frame inventory and wedged
the process **permanently**.

**The decision:**

1. **`MAX_SURFACE_SPAN_BYTES = 16 MiB` (4,096 pages)** — the smallest bound
   that admits **four** full-screen (1,000-page) surface lifetimes. This is
   a **cumulative** bound, not a per-mapping one.
2. The bound is enforced by a **monotone high-water mark** on the `VmaSet`:
   `insert_surface` refuses with `Errno::NoMemory`; **`release_surface` must
   not rewind it**.
3. **One source of truth:** `VmaSet::surface_next` owns the high-water mark.
   The duplicate `ProcessMm.surface_next` is **deleted** and the kernel's
   copy is reconciled into it.
4. Only **PT** frames are new — no PD/PDPT accounting is added.
5. `MAX_TABLE_FRAMES_PER_PROCESS` is re-derived to **11** PT frames
   (44 KiB per process) by a host test that enumerates **all 512** page
   alignments.

**Why it matters:** the inventory is a **finite** resource and the release
path is **not** symmetric with the allocate path. Any band that can be
released and re-allocated must be bounded **cumulatively**, or a long-lived
process wedges itself. The pins live in `xtask/src/abi.rs`'s final
`#[cfg(test)] mod`; seven mutation proofs must all be red in a scratch copy.

---

## D-22 — `clock_sleep` parks the **current** context inside the syscall; the scheduler is not touched

**Decided by the operator on 2026-12-04**, as the repair for the first
cross-review of packet 35 (F1-3 and F1-4 — the wake-up could never fire and
the scheduler could never park a blocked task). Packet:
`docs/agent-briefs/35-std-d5a-ual7-clocks.md` §4.3.

**The two facts that force the design** (both verified against the live
tree, and neither an opinion):

- `pit::on_tick` **returns early for a ring-0 frame**
  (`kernel/src/pit.rs:65-68`), and a syscall frame *is* ring 0 — so a
  deadline scan placed in the scheduler's tick hook would **never execute**
  while the sleeper is inside the syscall. The tick **counter** still
  advances (`kernel/src/idt.rs:398` calls `pit::tick()` *before* `on_tick`'s
  gate), which is what makes a self-polling wait work.
- `schedule` **forces the old pid back to `Running`** when nobody else is
  ready (`kernel/src/userland/sched.rs:536-543`), and PID0 is never a
  `Ready` candidate — so handing back "the next runnable process's frame"
  has **no** next runnable process, and a `Blocked` task is resumed
  immediately. `sched::block` / `sched::unblock` exist with **no callers**.

**The decision:**

1. `clock_sleep` loops `power::idle_syscall()` → re-read the monotonic
   clock → until the deadline, then **returns the incoming frame**.
2. The task is **not** marked `Blocked`, **no** other process is scheduled
   during the wait, and **no** scheduler code is touched. This is stated
   **honestly** in the packet and the ABI doc — it is a kernel-side park, not
   a scheduler handoff.
3. The wait is **bounded**: `MAX_SLEEP_NS = 60 s`. A deadline further ahead
   is `EINVAL`. Without the bound, one instruction would park the machine
   for 292 years and the process could not even be killed while asleep. The
   `std` backend **chunks** a long `thread::sleep` into ≤ 60 s absolute
   deadlines, so a long sleep is never refused.
4. The CPU is **halted** between polls (`sti; hlt; cli`), so the wait does
   **not** burn a core — the repository's fan-noise constraint.
5. Wiring the scheduler's `Blocked` state properly needs a waiter registry,
   a tick-side wakeup above the ring-0 gate, and a fix for the "no other
   runnable task" case. That is **UAL-8's** job, not the clock's.

**Why it matters:** the repository's fail-closed discipline means a reviewer
must be able to tell a *working* design from a *plausible-sounding* one. The
first review of packet 35 showed that a packet which assumed a tick-driven
wakeup was **unimplementable**, and no amount of prose would have caught it
without reading `pit.rs` and `sched.rs`.

---

## D-23 — The patched `std` has exactly **one** syscall seam, in a shared module

**Decided by the operator on 2026-12-04**, as the repair for the first
cross-review of packet 35 (F1-2 — D4's seam is module-private, so a sibling
backend gets `E0603` and the packet's "use the existing seam" branch cannot
compile).

**The decision:**

1. A **new** upstream module `library/std/src/sys/reemplazo.rs` holds the
   **single** copy of the `int 0x80` trampoline and of the
   `reemplazo_harness_syscall` extern declaration.
2. It is declared **once**, in `library/std/src/sys/mod.rs`, under
   `#[cfg(target_os = "reemplazo")]`.
3. **Every** backend reaches it through the **same relative path** —
   `super::super::reemplazo::reemplazo_syscall` — which resolves to the same
   module from `std::sys::alloc::reemplazo`, `std::sys::time::reemplazo` and
   `std::sys::thread::reemplazo`.
4. D4's alloc backend loses its private copy and calls the shared one; its
   **behaviour** does not change.
5. The patch series may **re-point** the file a previous patch created
   (`0006` re-points `sys/alloc/reemplazo.rs`, which `0005` created), but the
   frozen patch **files** `0001`–`0005` are not edited.

**The invariant the mount must satisfy** (stated, then proved): in the real
tree **and** in **every** host harness, `super::super::reemplazo` resolves to
the **same** seam module. Two rules, and they are **not** the same rule.
**The seam is never `include!`d** into the harness's crate-root scope — a
same-scope `include!` of the PAL's `unsafe extern "C" { fn
reemplazo_harness_syscall }` is the **`E0428`** case; `#[path]` module
mounting is **not** that case (the D4 alloc harness already mounts the PAL
in a submodule and keeps its own definition at the crate root, so there is
no `E0428` today). And because every backend reaches the seam through
`super::super::reemplazo`, **every backend must be mounted at depth ≥ 2** —
a backend mounted at the **crate root** is **`E0433`** (*"this `super` would
go above the crate root"*). The seam's `reemplazo_syscall` is **`pub(crate)
unsafe fn`**: a *private* one is **`E0603`** — the failure D-23 exists to
remove — so every backend can name the one seam.

**Why it matters:** a patched `std` accumulates backends, and a seam that
lives inside one of them is a seam the next backend cannot reach. One
shared module is the only shape that survives the third backend.

---

## D-24 — UAL-6 lands **before** D5a; the ABI is contiguous `0..=44` after D5a

**Decided by the operator on 2026-12-04.**

D-18's order was **D4 → D5a + UAL-7 → UAL-6 → D6 + UAL-8 → D5b →
D7/UAL-9**. UAL-6 (**40** `gfx_event_read`, **41** `gfx_wait_event`) has
**no** dependency on the clock, and the GUI path is the stated headline
deliverable — so the first two steps **swap**.

**The decision:**

1. The order becomes **D4 → UAL-6 → D5a + UAL-7 → D6 + UAL-8 → D5b →
   D7/UAL-9**.
2. Because **40** and **41** land first, the post-D5a ABI is **contiguous**:
   **45 numbers, `0..=44`**. The ABI doc's title range, its "live surface is
   the …" prose and its §4 table must all reflect that, and the drift guard
   (`xtask/src/abi.rs`) enforces the **three-way** agreement (kernel ↔
   `userlib` ↔ doc).
3. The swap changes **no** design decision and **no** contract: UAL-6 and
   the clock are independent.

**Why it matters:** the ABI doc's title and prose are **machine-checked**
(`xtask/src/abi.rs` parses both), so the shape of the ABI at the moment a
slice lands is a **contract**, not a cosmetic detail. Recording the order
flip keeps the next slice's doc update from being wrong.

---

## D-25 — The git push path must fit the kernel heap it runs in; the heap does not grow to accommodate it

**Decided by the operator on 2026-12-04**, as the repair for the install-lane
cross-review's **F2-2** and **F2-3**.

**The facts.** The push path's peak is **two** pack-sized copies — the
`request` buffer (which holds the command pkt-lines, the flush and the pack)
and the HTTP envelope `wire` buffer — not three: the pack is written **into**
`request` (`kernel/src/git_push.rs:171-178`). The request buffer currently
reserves the **whole** `REQUEST_CAP` (8 MiB + 1 KiB) up front, so a
2,100,572-byte pack holds **8 MiB** of reservation. The binding limit is the
kernel's **fixed 16 MiB heap** (`kernel/src/heap.rs:44`), so at the 8 MiB cap
the path needs ≈16.78 MiB and the cap is **unreachable**: the boundary symptom
is an OOM panic, not the intended refusal.

**The decision.**

1. **Do not grow the heap to accommodate the feature.** The 16 MiB heap is a
   deliberate, documented choice; a feature must fit the budget it was given.
2. **Remove the second copy.** The POST **head** is built separately (a
   static buffer, `net::http::HEAD_CAP` = 8 KiB) and sent, then the body is
   sent — two writes on one TCP connection, **one** pack-sized allocation. If
   `net::http` has no head-only builder, **add one**; do **not** hand-roll the
   HTTP format outside `net::http`.
3. **Do not reserve the whole cap for a small pack.** The request buffer's
   capacity must be close to what it uses, and every growth must be a
   **checked** `try_reserve_exact` so an OOM is a clean error, never a panic.
4. **The cap must be reachable and derived.** `PUSH_PACK_CAP` must be tied to
   `HEAP_BYTES` by a compile-time assertion, so the two cannot drift and the
   cap's boundary case produces the **intended refusal**, not an OOM panic.
5. **One shared constant, imported by both sides** (D-12: host-testable
   kernel-side policy belongs in `mmpolicy`). The host test must compare the
   push mock's capture ceiling against that **shared** constant — not against
   a hardcoded literal, which is what made the guard vacuous: raising the
   kernel's cap to 16 MiB left the suite green because the test compared
   8 MiB against 8 MiB.
6. **The stale comment must be corrected.** "Three pack-sized copies … ≈24 MiB
   … ≈0.8 %" is wrong twice over (there are two, and 2 × 8 MiB is 16 MiB).

**Why it matters:** a cap that cannot be reached is not a safety limit, it is
a decoration — and the failure it produces (an OOM panic inside the kernel)
is *worse* than the one it was meant to prevent. A budget that is not derived
from the allocator that serves it will drift the first time either changes.

## D-26 — C7.2's ring-3 **shell** half is deferred out of D5a

**Decided by the operator on 2026-12-04**, as the repair for packet 35's
cross-review **F2-2** (the packet claimed a deferral was "recorded here and in
the ledger"; it was recorded in neither).

**The deferral.** Packet 30's **C7.2** says "the desktop **and the shell's**"
ring-3 loops use the sleep instead of spinning. **D5a converts the desktop
only.** `user/shell/src/main.rs:64-89` has the same shape, but its
`static mut BUF` lives in `.bss` and the shell is **not** loaded through the
desktop's ring-3 loader path — so its ELF contract is a separate question, and
it is outside D5a's scope (`docs/agent-briefs/35-std-d5a-ual7-clocks.md` §8.1).

**Why it is not a silent narrowing.** The deferral is recorded here, in
packet 35's §12, and it is a **scope boundary with a reason**, not a dropped
requirement. The shell's half belongs to the slice that owns the shell's
ring-3 loader path — **UAL-8** (threads, TLS and the real blocking
primitive), because UAL-8 is the first slice that gives the ring-3 world a
blocking primitive the shell can wait on.

**What it binds.** No slice may claim "C7.2 is done" until **both** halves
are converted; a reviewer that sees the desktop's loop sleeping must still
find the shell's loop spinning, and must treat the shell half as **open**.

## D-27 — A surface can be released **before** it is mapped

**Decided by the operator on 2026-12-04**, as the repair for a substrate gap
that **G1's author found by trying to implement the GPUI packet** — and that
**neither of the packet's two cross-review passes had caught**.

**The gap.** `gfx_surface_create` (**33**) allocates the physical frames and
**publishes** the registry slot (`used = true`, `mapped = false`,
`kernel/src/userland/gfx_surface.rs:296-316`). `gfx_surface_unmap` (**36**)
refuses with `EINVAL` when the slot is not mapped (`:548-550`). So a surface
that was created and **never** mapped is a **live, owned** surface that
consumes a slot, its frames, the per-process page budget and the global page
budget — and there is **no** operation that can release it. The only thing
that ever frees it is its owner's death (`prune_dead` → `retire`, `:192-198`).

The repository already knows: **B3's ring-3 proof works around it**
(`user/net/src/window.rs:126-140` — *"Refuse it while never mapped; only then
map it as cleanup, which makes the existing unmap operation able to release
the slot"*). That workaround maps a surface **solely** so that the existing
unmap can release it.

**Why the GPUI packet cannot work around it.** The GPUI packet's §11
fail-closed matrix requires that, when `gfx_surface_map` **refuses**, the
toolkit's `Window::open` returns `Err(Refused(errno))` with the surface
**"unmapped and destroyed"**. But the refusal *is* the map failure — so the
surface can **never** be mapped afterwards, and B3's workaround is
**unavailable in exactly the case that needs it**. The alternatives are worse:
leaking the slot until the process exits, or a **new** syscall. The packet's
contract is therefore **not implementable** against the live ABI, and G1's
author stopped rather than inventing a workaround.

**The decision.** **`gfx_surface_unmap` (36) releases the surface whether or
not it was mapped.** Concretely, in `sys_unmap`, the `!entry.mapped` branch
**retires the slot** (freeing its frames, advancing the generation, clearing
the handle) and returns **0**, instead of returning `EINVAL`.

**Why this and not the alternatives.**

- **Not `gfx_surface_map` retiring on failure.** That would make a map
  failure **destructive**, destroying the surface's retry-after-a-transient-
  failure path for no gain.
- **Not a new syscall.** D-15's block is **40–60** and is fully allocated;
  this needs no number.
- **Not "the toolkit leaks it".** A leak is a fail-closed violation, and the
  surface registry's budget (`MAX_SURFACES` = 4) would be exhausted by
  repeated refusals.

**Why it preserves every existing contract.**

- A **stale** handle (already retired) still returns **`EINVAL`** — the slot
  is `!used`, so `find` fails before the new branch is reached. B3's
  duplicate-unmap proof (`user/net/src/surface.rs:79-82`) is **unchanged**.
- A **mapped** surface is unaffected: the PTEs are cleared and the VMA
  dropped by `mm::unmap_surface` **first**, and only then is the slot
  retired — so the frames are freed **exactly once** and the registry stays
  the **sole** freer (UAL-4b's rule, `docs/agent-briefs/30-…`).
- The handle is invalidated by the generation bump, so a stale use **after**
  the release fails closed (`EINVAL`).
- **No new errno.** 36's ABI row keeps `EINVAL` and `EPERM`; only the
  **condition** under which it fires narrows (from "not mapped" to "not a
  live, owned handle").

**What it binds.** The GPUI packet's §11 cleanup contract becomes
**implementable**, and G1 may proceed. The amendment lands **before** G1, as
its own commit, with a machine-checkable pin; the ABI doc's row 36 and its
§7 prose must state the never-mapped case.

## D-28 — the nested `user/gpui` workspace is excluded from the root, and two concurrent slices' shared files are split by the operator

**Decided by the operator on 2026-12-04**, as the repair for two **STOPs**
that fired together: the G1 author (Kimi) and the UAL-6 review-fix author
(Kimi) both stopped with their work complete and uncommitted, because a
concurrent slice had made the repository's **mandatory** check red.

### 1. The root workspace excludes `user/gpui`

**The fact.** `user/gpui` is a **standalone workspace root** — exactly like
`user/net` and `user/desktop` — because the ring-3 crates build on their own
`Cargo.lock` for the `x86_64-unknown-none` target. G1 needs `xtask` to
dev-depend on it **by path** (the packet's §3.6 font guard compares the
embedded 1024 bytes against the real `font8x8` crate). Cargo **refuses** a
path dependency that points into a nested workspace root:

```
error: multiple workspace roots found in the same workspace:
  …/user/gpui
  …
```

**The decision.** The root `Cargo.toml` gains
`exclude = ["user/gpui"]`. That is cargo's documented remedy, and the G1
author verified it in a scratch manifest probe before the operator applied it
(the probe exited 0). The nested workspace stays **standalone**; the root
workspace simply stops claiming it. The root `Cargo.lock` then carries the
`user-gpui` and `font8x8` entries for `xtask`'s dev-dependency — which is
correct, because the **root** lockfile is what resolves a path dependency.

**What it binds.** `user/gpui` is **never** a member of the root workspace;
it stays a standalone workspace root, exactly like the other ring-3 crates.
Its own `Cargo.lock` continues to exist for its standalone builds.

### 2. The operator's deviation, recorded

The one-line `Cargo.toml` change was applied by the **operator**, not by an
author agent, because it blocked the **mandatory** check (`cargo xtask check`)
for **every** agent, not just the one that needed it. It is the D-16 shape
(the operator acts when the work is verification-critical), extended to a
build-configuration line rather than a removal or a comment. It is **carried
in the G1 slice's commit**, authored and cross-reviewed as part of that
slice, and the deviation is recorded **in that commit's body** and here.

### 3. Two concurrent slices' shared files are split by the operator

**The fact.** Three slices needed the same two files at the same time:

| File | D-27 (the surface amendment) | UAL-6's review fixes | G1 (the font guard) |
|---|---|---|---|
| `xtask/src/main.rs` | `mod surface_release_pins;` | `mod ual6_pins;` | `mod gpui_font_guard;` |
| `docs/syscall-abi.md` | the row-36 table row + the §7 `gfx_surface_unmap` prose | the §8 event-service prose | — |

A path-limited commit takes the **whole** working-tree file, so whichever
slice committed first would have **swept** the other slices' hunks into its
commit — which the shared-tree rules forbid.

**The decision.** The operator performed the split, **while every agent was
stopped**, by removing **only** the other slices' hunks from the shared files
and **saving** them for their owners:

- the D-27 hunks were extracted as a patch
  (`…/T/opencode/d27-abi.patch`) and reverse-applied, and the two foreign
  `mod` lines were removed from `xtask/src/main.rs`;
- the UAL-6 agent was relaunched with a clean tree and committed its **seven**
  files, each showing **only** its own change;
- the D-27/G1 agent is relaunched **after** that, restores its own hunks, and
  commits them as its own.

**Why the operator and not the agents.** Both agents were stopped with their
work complete; neither could commit without contaminating another slice, and
neither could proceed because the mandatory check was red. The split was
**deterministic** (the three ABI hunks and the three `mod` lines are
separable), it touched **no** logic, and **every removed hunk was restored by
its own owner in its own commit**.

**What it binds.** A slice's commit contains **only** that slice's changes to
a shared file. No commit may carry another slice's hunk. If two slices need
the same file again, the same protocol applies — and the **cheaper** remedy
is to sequence them rather than to split, because the split costs the
operator a manual patch surgery.

### 4. The protocol this replaces

**Never** let two agents edit the same file concurrently when both will need
to commit it. Sequence them: the first slice commits, the second slice
re-reads the file and commits its own delta on top. If a slice is already
blocked with its work done, the operator's split is the fallback — never a
contaminated commit.

## D-29 — B2d's panel clear is **below the band only**, and the glyph-scale rule becomes a **thin call** into `mmpolicy`

**Decided by the operator on 2026-12-04**, from the cross-review of packet
`34-ual5-b2c-f3-followups.md` (MiniMax-M3.1-Flash, **PASS-WITH-FIXES, 0 F1 /
4 F2 / 7 F3**; report at `…/T/opencode/review-brief-34.md`). The packet is
**not implementation-ready**; it must be rewritten before an implementer runs
it. Two of the reviewer's open choices are settled here.

### 1. The clear's scope: **below the band**, never the whole panel

**The fact.** B2c's spatial partition gives the mirrored VGA text console
ownership of the **top** half-open band and the compositor ownership of every
row below it. At the `wm` lane's exit the **mirror is off**
(`kernel/src/gfx/wm.rs:244`), so `fb::console_band_rows()` is `None` — it is
**mirror-gated** (`kernel/src/fb.rs:343-345`).

**The choice.** A **whole-panel** clear would make `wmtest`'s assertion 8
vacuous: the assertion proves that the **text mirror took the band over**
(`xtask/src/wmtest.rs:738-750` — `pixel(0,0) != DESKTOP_RUN` **and**
`pixel(72,72) != TITLE_ACTIVE`), and after a whole-panel clear `pixel(0,0)` is
`0x000000`, so the check passes **whether or not the console ever repainted**.

**The decision.** The handoff clear covers **only the rows the console does
not own**:

- the band is computed from **`mmpolicy::console_band_rows(width, height,
  rows)`** with `rows` from **`vga::dims()`** — **not** from the mirror-gated
  `fb::console_band_rows()`, which is `None` at that moment;
- the cleared rectangle is `fill_rect(0, band, width, height - band, rgb)`;
- the band keeps the WM's pixels until the console repaints them (it does, on
  the first print after `enable_mirror`: `vga.rs:399` → `fb::maybe_repaint` →
  `repaint_all`), so **assertion 8 keeps its teeth**;
- the **unknown-band** case (`rows == 0`, no console) clears **nothing** and
  prints **one** diagnostic — the conservative handoff, never a guess.

**Why this closes the defect.** The defect is the WM's final frame surviving
**below** the band — the reviewer's pixel audit of the operator's own baseline
(`…/T/opencode/lane-b2f2-target/wmtest/09-returned-shell.ppm`) found
**512 000 of 512 000** non-black pixels in rows 400–799, carrying the WM's
palette. Clearing exactly those rows removes the defect and leaves the
console's own band — and the lane's proof — intact.

**What it binds.** B2d clears **below the band only**. A whole-panel clear is
**not** permitted without a separate, recorded lane strengthening (the
reviewer's option (b)) and a new operator decision.

### 2. The glyph-scale rule: a **thin call**, not a duplicate formula and not a
runtime check

**The fact.** The glyph scale is currently **duplicated** between
`kernel/src/fb.rs:268` and `mmpolicy` (`mmpolicy/src/lib.rs`'s
`text_scale`), and the packet's proposed fix — keep the duplicate, add a
runtime assertion — leaves the **drift** possible (the reviewer mutated
`fb.rs:268` and **both** `cargo xtask check` and `cargo test -p mmpolicy`
stayed green). The runtime check would also add a **`None`** source, and
`kernel/src/gfx/compositor.rs:867`'s `unwrap_or(0)` would then flush **into
the console's band**.

**The decision.** `kernel/src/fb.rs` calls **`mmpolicy::text_scale(width,
height)`** directly — one line, **no** duplicated formula, **no** runtime
comparison, **no** `None` introduced. `mmpolicy` is **unchanged** by this
slice, and **no new host test** is needed: the drift is closed
**structurally**, not by an assertion.

**What it binds.** B2d touches **three kernel files** and **no** `mmpolicy`
file. `mmpolicy/tests/` is **not** in B2d's touch list.

### 3. The rewrite is a prerequisite, not a nicety

**The fact.** The packet's F3-1 acceptance premise is **false** — the nine
`wmtest` PPM frames are **not** all captured before the exit; frame
`09-returned-shell.ppm` is captured **after** `wm::boot_proof` returns
(`xtask/src/wmtest.rs:739`, after `wait_escape`) — and there is **no
committed PPM baseline** in the repository at all. §8's commit contract would
therefore force a **false claim**.

**The decision.** Packet 34 is **rewritten** before implementation, with the
review's eight-item list applied: the PPM expectation is restated (frames
01–08 byte-identical, frame 09 **changes** — predicted SHA `b2e2d8d7…` — and
its assertions still pass; the commit contract says "no committed baseline
exists — use the operator's evidence"), the runtime comparison becomes the
thin call, the ownership premises are corrected, the `smoke-user` count is
corrected to **39 entries / 37 `_OK` markers**, the clear's placement covers
**every path that could have flushed the panel** (the `SceneMismatch` and
`ReadbackMismatch` early returns included), and the commit contract gains the
author, the reviewer (pending) and the explicit "no Docker/QEMU lane was
run" statement.

## D-30 — the code/review roles are **swapped**: GLM writes the code, Kimi reviews

**Decided by the operator on 2026-12-04**, at the user's explicit direction
("let's do a switch for coming tasks, everything that is done by kimi go to
GLM and vice versa"), confirmed as **"GLM codes, Kimi reviews"**.

### The new routing

| Role | Model | ID |
|---|---|---|
| **Code author** | **GLM-5.3-Flash** | `nvidia/z-ai/glm-5.3-flash` |
| **Reviewer of record** (for a GLM-authored slice) | **Kimi K3.1 Pro** | `nvidia/moonshotai/kimi-k3.1-pro` |
| **Second review model**, plus research, analysis, audits and documentation (including code-bearing briefs) | **MiniMax-M3.1-Flash** | `nvidia/minimaxai/minimax-m3.1-flash` |
| **Last fallback**, for code *and* review | **Laguna XS 2.1** | `nvidia/poolside/laguna-xs-2.1` |

**Fallback order for code:** GLM -> Laguna. **Fallback order for reviews:** Kimi
-> MiniMax -> Laguna. Kimi is **no longer** in the code-authoring chain.

**Concurrency.** At most **two Kimi** agents at a time (unchanged). GLM and
MiniMax have no cap.

### Why

**The provider reality.** Kimi's provider was **saturated** on 2026-12-04: the
UAL-6 slice failed **three** consecutive times (a router `max_wait_ms` stall,
then "Service temporarily overloaded", then "Service temporarily overloaded"),
the G1 resume failed with **HTTP 429 "Too Many Requests"** on its first
attempt, and the D1b F1 fix failed with "Service temporarily overloaded".
Meanwhile GLM completed the UAL-6 slice cleanly. The swap is therefore both a
**routing decision** and a **capacity decision**: the model that is actually
healthy is the one that writes the code.

**The cross-model requirement is unchanged and still satisfiable.** A
GLM-authored slice is reviewed by **Kimi** -- a different model. The rule that
a slice is not "verified" until a model other than its author has reviewed it
is untouched. The only thing that changed is **which** different model.

### What it binds

- Every **new** slice's code is authored by **GLM-5.3-Flash**; the commit
  message records the author.
- Every **new** slice's cross-review is performed by **Kimi K3.1 Pro** (with
  **MiniMax-M3.1-Flash** as the second review model and Laguna as the last
  fallback).
- A **failure** is still **retried, never silently replaced**: the successor
  judges the interrupted attempt's **untrusted draft** against the packet
  rather than inheriting it, and the author/reviewer change is recorded in the
  milestone report.
- **In-flight slices keep their original author.** A slice already authored
  by Kimi (D1, D4, D1b, H2, H2b, UAL-6, the install-lane fix) is reviewed by
  **MiniMax** -- the model that is healthy and that has already reviewed most
  of them -- and a slice already authored by GLM (the GPUI packet, the B2d
  packet rewrite) is reviewed by **Kimi**.
- `AGENTS.md`'s *Model routing and review policy* section is rewritten to
  match, so the durable instructions and this ledger agree.

## D-31 — the review fallback chain includes **GLM**; the author is never the reviewer

**Decided by the operator on 2026-12-04**, at the user's direction ("if the
Kimi fails, use GLM"), extending **D-30**.

### The chains

| Role | Order |
|---|---|
| **Code author** | **GLM-5.3-Flash -> Laguna XS 2.1** (unchanged by D-30) |
| **Cross-review** | **Kimi K3.1 Pro -> GLM-5.3-Flash -> MiniMax-M3.1-Flash -> Laguna XS 2.1** |

**The invariant that does not move:** a model **never** reviews its own work
(D-13). So when a **GLM-authored** slice's Kimi review fails, **GLM is
ineligible** and the review falls through to **MiniMax-M3.1-Flash**; GLM may
review a slice authored by Kimi, MiniMax or Laguna — and that is exactly the
case for the **install-lane fix slice**, whose two commits were authored by
**Kimi K3.1 Pro** (`3bdb765`) and **MiniMax-M3.1-Flash** (`4a1e653`), so its
reviewer may be **GLM** or Laguna but not Kimi and not MiniMax.

**Why.** Kimi's provider is saturated, so a review that waits for Kimi can
stall a slice for minutes with nothing to show. GLM is healthy and is now the
**code** author, so it is also the most productive **review** fallback for
slices it did not write.

**What it binds.** The **author** and the **reviewer** of every slice are
recorded in the milestone report; a failed attempt is still **retried, never
silently replaced**; and the chain step that actually ran is the one recorded.

**The reporting rule (operator, same turn).** Whenever an agent fails with a
provider error — HTTP **429 "Too Many Requests"**, **"Service temporarily
overloaded"**, a router **`max_wait_ms`** stall, or an **"OpenAI Chat stream
ended without finish_reason"** — the operator must **say which model failed**,
by name and with its exact ID, in the same turn the failure is observed. A
silent retry hides the only signal that tells the operator whether to keep
waiting, to switch models, or to reduce concurrency. The failure, the model,
and the fallback actually taken are all recorded in the milestone report.

**The failures observed on 2026-12-04, by model:**

| Model | ID | Failure |
|---|---|---|
| **Kimi K3.1 Pro** | `nvidia/moonshotai/kimi-k3.1-pro` | HTTP **429 "Too Many Requests"** (the G1 resume), **"Service temporarily overloaded"** (the UAL-6 slice ×2, the D1b F1 fix), a router **`max_wait_ms`** stall |
| **GLM-5.3-Flash** | `nvidia/z-ai/glm-5.3-flash` | **"OpenAI Chat stream ended without finish_reason"** (the D6 + UAL-8 packet — the **first** attempt) |
| **MiniMax-M3.1-Flash** | `nvidia/minimaxai/minimax-m3.1-flash` | **"OpenAI Chat stream ended without finish_reason"** (the H2 review-fix packet — the first attempt; and the install-lane review — the first attempt) |

All three were **retried on the same model** (the rule), and the two
MiniMax/GLM retries are in flight. Kimi recovered and is serving the **UAL-6
fixes review** and the **G1 review** now.

---

## D-32 — OpenRouter is the fleet's **backup provider**, under a minimum-budget whitelist

**Decided by the operator on 2026-12-04** ("backup the fleet" + minimum
budget: free and cheap only), extending **D-30/D-31** with **provider**
diversity.

### Why

Every routing decision so far assumed a single provider (`nvidia`). The
failures recorded in D-30/D-31 were **provider saturation** (HTTP 429s,
`max_wait_ms` stalls, streams ending early) — the fleet stalled because there
was one road. OpenRouter hosts the **same** models the roster uses (Nemotron
Ultra/Lightning/Super-VL, MiniMax-M3.1-Flash, Mistral Large 4) with **visible
pricing** and free (`:free`) tiers, so it is a natural fallback that changes
no roster role.

### The decision

1. **The roster does not change.** The *model fleet* section of `AGENTS.md`
   stays binding: NVIDIA routes are primary for every role.
2. **OpenRouter is a fallback only** — used when the NVIDIA route for a role
   actually failed (the D-31 failure classes) or the operator asks for it —
   and only within a **minimum-budget whitelist**: `:free` routes first, paid
   routes with **output ≤ $0.50 / 1M tokens**.
3. **Whitelisted routes** (role → route → in→out $/M):
   - orchestrator → `openrouter/nvidia/nemotron-3-ultra-550b-a55b:free`
     (0; paid alternative 0.50→2.15)
   - smoke/CI log triage → `openrouter/nvidia/nemotron-3.5-lightning:free`
     (0; paid 0.06→0.16)
   - visual QA → `openrouter/nvidia/nemotron-3.5-super-vl:free`
     (0; paid 0.15→0.47)
   - research/audits/docs/second review →
     `openrouter/minimax/minimax-m3.1-flash` (0.075→0.30)
   - triage alternates → `openrouter/deepseek/deepseek-v4.1-flash-1017`
     (→0.20), `openrouter/openai/gpt-oss-120b` (→0.187),
     `openrouter/qwen/qwen3.8-flash` (→0.47), and the free Google open models
     `openrouter/google/gemma-4-26b-a4b-it:free` and
     `openrouter/google/gemma-4-31b-it:free`, with paid backups
     `gemma-4-26b-a4b-it` (→0.30) and `gemma-4-31b-it` (→0.40) — added on the
     operator's question the same day; both paid versions fit the whitelist,
     so they need no exception
   - safety-gate backup → `openrouter/meta-llama/llama-guard-4-12b`
     (0.18→0.18, a purpose-built guard; paid — never a free route for a gate)
4. **Budget exceptions — binding fleet roles only, recorded here:** brief
   critic → `openrouter/mistralai/mistral-large-4-0` (→2.10, the same model
   the roster uses; report-only, so output volume is tiny); code author →
   `openrouter/z-ai/glm-5.3-flashx` (→1.25, same family), only when both GLM
   and Laguna on NVIDIA are unavailable.
5. **Forbidden by budget:** Kimi via OpenRouter
   (`openrouter/moonshotai/kimi-k3`, →16.00 output) and all Claude / GPT /
   Gemini premium models.
6. **`:free` caveat:** free routes are rate-limited and queued — acceptable
   for triage, visual QA and light orchestration, never the only path when a
   gate's timing depends on it. The hard gates themselves (`cargo xtask
   check`, the smoke lanes) are deterministic and model-independent.
7. **Prerequisite:** the OpenRouter credential must be configured
   (`OPENROUTER_API_KEY` / provider settings). A missing credential is
   reported **by name** under D-31's reporting rule and never retried
   silently.

**What it changes in the repository:** the `model-fleet` skill gains a
*Level 2 — OpenRouter fallback* section carrying this whitelist, and its
review-chain text is synchronized with D-31. The `AGENTS.md` roster is
untouched.

---

## D-33 — PD-1 ratified: the D6 + UAL-8 threading model is **preemptive** (operator, 2026-12-04)

**Decision.** Packet `41-std-d6-ual8-threads-tls-futex.md`'s blocking choice
**PD-1** was put to the operator and answered the same day: the kernel adopts
**Option B — preemptive**, i.e. PIT-tick time-slicing of ring-3 threads the way
PID0 is already preempted.

**Why the operator chose it.** Cooperative (Option A) starves CPU-bound ring-3
threads until they block, which is visible in `std::thread` semantics; the
kernel already has the ring-3 preemption machinery for PID0, so Option B
reuses a proven path rather than inventing one.

**What it obliges the implementer to do (all before the slice is "verified"):**

1. Safe ring-3 stack switching at IRQ time for **per-thread** kernel stacks —
   D1b's 16 KiB per-PID stack budget applies per *thread*, so the release-derived
   stack-budget gate must enumerate per-thread chains too.
2. Every `static mut` the kernel touches between threads is audited for the
   IRQ-time swap (the `LoadedScratch`, `SOCKS`, the console, the compositor's
   surface registry at minimum).
3. `Blocked`-state coexistence: the cooperative `Blocked` path (UAL-6's
   `gfx_wait_event`, D-22's `clock_sleep`) must compose with preemption — a
   preempted-and-blocked thread is rescheduled only by the wake, not by a tick.
4. The `singlethread: true` removal (packet 41 §2) and D-26's shell half of
   C7.2 land in the same slice.
5. The fail-closed matrix (packet 41 §13) gains one row per thread: an
   IRQ-time preemption of a thread inside `idle_syscall` must resume it, not
   lose the frame.

---

## D-34 — the exceptional OpenCode Go route (operator, 2026-12-04)

**Decision.** When the code-author chain is exhausted — NVIDIA
`nvidia/z-ai/glm-5.3-flash` saturated (HTTP 429), **Laguna XS 2.1** declined
the work, and **OpenRouter** is out of credits (its request ceiling blocks
kernel-sized contexts) — the code author may fall back to
**`opencode-go/glm-5.3-flash`** (in 0.15 / out 0.5 $/M, the session's own
provider).

**This route is EXCEPTIONAL by the operator's explicit instruction** — used
only to keep progress moving when every other option is exhausted, never as a
first choice and never in parallel with the NVIDIA route. The
author/reviewer/verdict of every slice that uses it is recorded in the
milestone report and the ledger, under the same D-31 reporting rule
(a model never reviews its own work, so a slice authored on OpenCode Go GLM
still needs Kimi or MiniMax as reviewer).

**Update of the code chain (D-14/D-20 → D-32 → D-34):**
`nvidia/z-ai/glm-5.3-flash` → `nvidia/poolside/laguna-xs-2.1` →
`openrouter/z-ai/glm-5.3-flashx` (small contexts only) →
**`opencode-go/glm-5.3-flash` (exceptional)**. The review chain
(Kimi → GLM → MiniMax → Laguna) is unchanged; a GLM-authored slice whose
Kimi review falls through skips GLM (ineligible) to MiniMax.

---

## D-35 — the real-GitHub test is staged out-of-tree (operator, 2026-12-04)

**Decision.** The operator provided **real credentials and a real target
repository** for the deferred real-git test (`GIT_LSREMOTE_OK`/`GIT_FETCH_OK`
over the kernel's own stack are already proven against GitHub; the remaining
gap is **push** to a real remote with authentication). The credentials and the
repository name are held **outside the repository** (a scratch path with
`0600` permissions) and are a **secret boundary**: they must never appear in
any file, log, commit message, test, lane script or documentation of this
project — not even as a placeholder that names them. The test agent receives
them by the out-of-tree path only, runs the test, and **deletes** the staged
key afterwards.

**Plan.** When the current remediation/review blockers clear, the operator
launches a dedicated agent for the real-git test: the kernel pushes to the
operator's real remote over its own stack (sky2 → DHCP → DNS → TCP/TLS →
`git-pack`), with the acceptance gate being the remote's own
`git-receive-pack` report plus a host-side re-verification, and no credential
or repository name in the tree. **The physical install over Debian stays
blocked** (D-1) until separately confirmed.

---

## D-36 — the free `opencode` routes admitted; the free OpenCode Go routes are privacy-blocked (operator, 2026-12-04)

**Decision.** At the operator's direction, **`opencode/deepseek-v4.1-flash-free`**
is admitted to the fleet for whatever is most useful and as a fallback —
measured, not assumed:

- The `opencode` provider exposes **12 routes, all free (in 0 / out 0)**:
  `deepseek-v4.1-flash-free`, `mimo-v2.6-flash-free` (already proven
  tool-capable in this session), `nemotron-3.5-lightning-free` (log-triage
  role), `nemotron-3.5-super-vl-free` (visual-QA role), `seaglass-alpha-free`,
  `tidepool-alpha-free`, `tinsel-alpha-free`, `flint-40b-free`,
  `hy4-flash-free`, `subq-savant-1.4-free` (beta), `iceman-free`,
  `big-pickle`.
- The **two free OpenCode Go routes are BLOCKED by policy**: both
  `opencode-go/beam-contributor` and `opencode-go/iceman-contributor-free`
  refused dispatch with *"Every provider serving this model trains on request
  data"* — they require the operator to enable the privacy toggle
  ("Allow paid endpoints that train on request data") in the OpenCode console.
  Not recommended for this project; only the operator may enable it.
- **Probe evidence:** `opencode/deepseek-v4.1-flash-free` was dispatched on a
  read-only tool-use probe and completed correctly (read tool, correct
  self-identification).

**Placement.** `deepseek-v4.1-flash-free` (variants low/high/max) is the
fallback for documentation and code-bearing briefs where the D-30 documentation
model is saturated (it died with HTTP 429 three times on the packets below),
and for code only after the D-14/D-20/D-32/D-34 chain is exhausted. The
review invariant is unchanged: a model never reviews its own work, so a
deepseek-authored slice still needs a reviewer from the D-31 chain.
**Free-route caveat:** free routes are rate-limited and queued — acceptable
for docs, probes and light work; never the only path for a timing-critical
gate. The hard gates (`cargo xtask check`, the smoke lanes) remain
deterministic and model-independent.

**First assignments:** the completion of
`docs/agent-briefs/42-xtask-host-gate-review-fixes.md` (H2's review-fix
packet) and the B2d packet correction pass
(`docs/agent-briefs/34-ual5-b2c-f3-followups.md`) — both killed repeatedly by
provider saturation — move to deepseek-free.
