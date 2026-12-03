# Stage E — PORT-1: the x86-64 architecture boundary

**Status:** not started. One slice has landed (the neutral `BootInfo` and the
boot-owned range reservation); the remainder is below.

**E5 is already shipped and is struck from this stage.** The "local
production profile" was delivered by **PORT-0**, not by PORT-1 — the
`production` boot profile runs with no GitHub, no mocks, no disks and no
slirp, and the guest stops cleanly (`cargo xtask smoke-production` is
green). PORT-1's boundary work is **E1–E4**. Do not re-implement E5 here,
and do not count it as PORT-1 work in the roadmap.

**Goal:** the kernel's x86-64 specifics (entry, paging, exceptions, context
switch, the syscall gate) become a **replaceable boundary** with one
implementation, so a second architecture (AArch64, stage F in the roadmap's
PORT-7) is an addition rather than a rewrite.

This stage does **not** change the reference target: the MacBook2,1 boots
32-bit Apple EFI in BIOS-emulation mode through **GRUB i386-pc → kernel**. The
x86-64 UEFI port (PORT-6) and the AArch64 port (PORT-7) are additive and must
not replace or weaken the reference BIOS build and its tests.

## Why it matters for the userland track

The userland work (stages B, C, D) is blocked on nothing architectural — it is
blocked on page budgets and syscall numbers. PORT-1 is about the *kernel's*
portability debt, and it is the reason the other portability rows exist. It
can run in parallel with the userland track, but it must not destabilise it.

## The sub-slices

| # | What lands | Gate |
|---|---|---|
| **E1** | Isolate the **entry** path: the Multiboot2 parse, the boot-info handoff, and the early page-table construction behind an interface that does not mention x86-64 registers. | The ISO still boots; `cargo xtask smoke` is unchanged at 27 markers. |
| **E2** | Isolate **paging**: the frame allocator's interface, the page-table API, and the identity-map requirements. | `cargo xtask check` green; the memory diagnostics unchanged; `mmpolicy` unaffected. |
| **E3** | Isolate **exceptions**: the IDT, the fault classification, and the user-fault path (`on_user_fault`) behind an interface that names "fault" rather than "#PF". | `smoke-user` still reaches `USER_FAULT_OK`; the fault proof is unchanged. |
| **E4** | Isolate **context switching** and the **syscall gate**: the `iretq`-based return path and the `int 0x80` entry behind an interface. | `smoke-user` unchanged; `SYSCALL_OK` and `USER_FAULT_OK` still print. |
| **E5** | ~~The **local production profile** end to end~~ — **struck: already shipped by PORT-0.** `cargo xtask smoke-production` is green (no GitHub, no mocks, no disks, no slirp; the guest stops cleanly). | *(closed by PORT-0 — not PORT-1 work)* |

## The rules that make this stage safe

- **The reference target stays primary.** Every lane listed in
  `90-verification-matrix.md` must stay green, unchanged, after each
  sub-slice. A portability change that breaks the reference build is not
  portable, it is broken.
- **Never build with `-C target-cpu=native`.** The ISA ceiling is SSSE3 and
  the baseline is x86-64-v1 — this matters *more* in this stage, because a
  host-feature leak here would only show up on the real 2007 Core2.
- **The kernel is never built or tested for the host.** It is
  `x86_64-unknown-none` only. `cargo xtask check` is the gate.
- **`boot.img`/`core.img` are GRUB i386-pc.** Do not introduce an x86-64 UEFI
  bootloader or an ESP in this stage; PORT-6 owns that.
- **A portability change is one milestone per commit**, and the commit message
  records what was actually verified.

## The risks, with their falsifiers

| Risk | How it would show up | Falsifier |
|---|---|---|
| The abstraction leaks x86-64 details back in | a second architecture would still need x86-64 | point at the new interface: does it mention CR3, IDT, `iretq` or `int 0x80`? |
| A "portable" change regresses the reference build | a lane goes red | run the whole matrix in `90-verification-matrix.md` |
| The host-feature leak | SIGILL on the real target | check the ISA of the built kernel: no SSE4+, no AVX, no POPCNT |
| The boot profile stops leaving the guest stopped | a QEMU process survives the lane | `ps` after the lane; the lane must reap it on every exit path |

## Files likely to change

`kernel/src/{entry.S,memory.rs,interrupt.rs,idt.rs,scheduler.rs}` and the
`xtask` production profile. **Confirm the exact list with the operator before
editing.**

## Verification

`cargo xtask check` plus the full matrix in `90-verification-matrix.md`. The
matrix is the point of this stage: portability is proved by *not* breaking the
reference, not by a new test.
