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
