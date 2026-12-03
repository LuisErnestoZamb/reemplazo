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
