# Stage D1 — raise the page caps, sized from the real `std` ELF

**Status:** ready to launch **after D2, D3 and D3b have landed** (the numbers
below come from a build that has them) **and after D3b's ISA-scanner fix has
landed** (D1 sizes a cap from that artifact, so the scanner that certifies it
must be the trustworthy one). **Independent of UAL-5's B2** — it touches no
syscall number and no file that B2 touches.

> **Operator amendment — D-19 (2026-12-03).** D1 **landed** as `78e8196`
> and its cross-review returned **PASS-WITH-FIXES** (0 F1, **2 F2**, 4 F3).
> Two things changed relative to the text below:
>
> 1. **The `MAX_LIVE_VMAS` raise (16 → 38) is ratified** — it was outside
>    this packet's scope (see §2's "Do not lower any other bound" rule,
>    which this packet wrote too narrowly), but the raise itself is
>    justified and **fits the kernel's stack budget**. D-19 records the
>    ratification; the two sentences below that say the VMA limit is
>    "not changed by D1" are **superseded** by it. The rest of §2's rules
>    stand unchanged.
> 2. **The `MAX_TABLE_FRAMES_PER_PROCESS` derivation in D1 is wrong** — it
>    rested on a false premise about the surface band's *span*. That is a
>    **separate slice** (`36-d1-f2-surface-band-bound.md`), not a change to
>    this packet's page caps.
>
> The reviewer also **corrected one number** in D1's own report: the loader
> charges **5** parent table frames (root + 1 PDPT + 1 PD + 2 PTs), not the
> "~7" this repository recorded in `81df906` — a 1 GiB delta is **one** PDPT,
> so the ELF and the ring-3 stack share `PDPT[0]` and differ at `PD[0]` vs
> `PD[511]`.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

## The goal, in one line

Make a ring-3 binary linked against the **real** patched `std` **loadable**,
by raising `mmpolicy`'s page caps to a number measured from that binary's
actual page-rounded `PT_LOAD` extents.

## 0. Preconditions

- **D2, D3 and D3b must have landed.** D1's numbers are measured from the
  real ELF, and the real ELF only exists once the patched `std` compiles
  **and** links. If the `std` build is still red, D1 must **STOP and report
  that** — do not guess the numbers.
- **D3b's ISA-scanner fix must have landed.** The original
  `user/stdpal/scan_isa.py` lacked the repository's `FORBIDDEN_OTHER` set and
  **passed an empty disassembly**. D1's ISA evidence must come from the
  **fixed, two-argument** scanner — the disassembly **and** the
  `rustc --print cfg` output for this target. If the scanner is still
  one-argument, or the cfg gate is missing, **STOP and report that**; the
  artifact's cleanliness is the premise of the measurement.
- **D1 must precede D4** (the allocator): the allocator needs the raised
  cap to exist. D1 is *sized* from the ELF, so it comes after D3b; D4 comes
  after D1.
- **The ABI is untouched by this slice** — no new syscall number, no
  `userlib` change, no `docs/syscall-abi.md` change.

## 1. The measurement (the operator's, in a scratch tree)

The operator built the patched `std` (D2 + D3 + D3b applied to a copy of the
pinned `rust-src`) and linked a **real `std`-linked binary** against it — a
fixture that uses `format!`, `String`, `Vec` and `HashMap`:

```
EXIT=0
-rwxr-xr-x  1 luiszambrano  staff  65608  stdfixture

  vaddr=0x008000001000 memsz=    18660 filesz=    18660 flags=5 pages=5   (R+X)
  vaddr=0x0080000058f0 memsz=     3212 filesz=     3212 flags=4 pages=1   (R)
  vaddr=0x008000006580 memsz=     6376 filesz=       80 flags=6 pages=2   (RW)
  segment pages (sum) = 8
  span = 7 pages
  file size = 65608 bytes = 17 pages
```

And the ISA scan: **no** SSE4+/AVX instructions.

> **The ISA scan must go through the *fixed* scanner.** D3b's cross-review
> found the original `user/stdpal/scan_isa.py` untrustworthy: it lacked the
> repository's `FORBIDDEN_OTHER` set and it **passed an empty disassembly**
> (`ISA_SCAN_OK instructions=0`). The fixed scanner takes **two** arguments —
> the `llvm-objdump` disassembly **and** the file produced by
> `rustc -Zunstable-options --print cfg --target targets/x86_64-reemplazo-user.json -C target-cpu=x86-64` —
> and fails closed on an empty disassembly, on any post-v1 mnemonic, and on
> any target feature outside the baseline allowlist. **D1 must not launch
> until that fix has landed**: the whole point of D1 is to size a cap from
> this artifact, and an artifact that a broken scanner called clean is not a
> measurement.
>
> The nine `tzcnt` sites the review flagged are **not** post-v1 instructions:
> the bytes are `F3 0F BC`, LLVM's deliberate `rep bsf` lowering of
> `llvm.cttz` without BMI, which is x86-64-v1-legal and executes as BSF on
> the Merom. The fixed scanner accepts that alias **only** under the
> mandatory target-feature gate, which proves the target has no BMI/LZCNT.
> D1 must quote the **new** `ISA_SCAN_OK` line, including
> `rep_bsf_bsr_aliases=N` and `cfg_target_features=K`.

> **The measurement is a *floor*, not a ceiling.** The fixture is a small
> program; a real application will pull in more of `std`. The numbers here
> are the **minimum** a `std` binary needs, and D1's cap must be sized with
> **headroom** over them — the point of the cap is to bound a *runaway*,
> not to be exactly the size of the smallest legal program.

**D1's author must re-measure** on the repository's own tree, with the
repository's own patches applied, and report **both** the operator's number
and its own. If they differ materially, say why (a different fixture, a
different linker script, a different `opt-level`, …).

### Two facts the author must know about the measurement path

- The fixture needs `#![feature(restricted_std)]` — the upstream gate for a
  standard library built for a platform it does not know. Without it, the
  link fails with `error[E0658]: use of unstable library feature
  restricted_std`.
- The fixture needs the `.cargo/config.toml`'s `[unstable] json-target-spec =
  true` (the CLI `-Zjson-target-spec` alone does **not** reach Cargo's
  `build-std` unit graph for a JSON target) and the `-C target-cpu=x86-64`
  rustflags.

## 2. What D1 changes

**Only `mmpolicy`.** The caps live in `mmpolicy/src/lib.rs` and are
consumed by the kernel's allocator.

Current values (verify them in the tree — do not trust this list):

| constant | current | what it bounds |
|---|---|---|
| `MAX_LIVE_PAGES` | 64 | live pages per process (256 KiB at 4 KiB), across all of its **non-surface** mappings |
| `MAX_PAGES_PER_MAPPING` | 64 | pages in one mapping; `MAX_MAPPING_BYTES` (derived) = 64 × 4096 = **256 KiB** of *requested* bytes in one anonymous mapping |
| `MAX_LIVE_VMAS` | 16 | live mappings per process — **not** changed by D1 *(superseded by D-19: D1 raised it to 38 and the operator ratified that raise; see the amendment at the top)* |
| `MAX_WINDOW_SPAN` | 1 MiB | the **address window** above the `brk` range that an allocation may occupy — an *address-space* bound, **not** a byte cap, and **not** changed by D1 |

**Two constants that look alike and are not.** `MAX_MAPPING_BYTES` (256 KiB)
is the *byte* ceiling on one mapping request; `MAX_WINDOW_SPAN` (1 MiB) is
how far above `brk` an allocation's *address* may reach. D1 touches the
**page** caps; if a change to either of the other two is proposed, it needs
its own justification in the report.

**The surface budgets are separate and stay untouched:** `MAX_LIVE_SURFACES`
(2), `MAX_SURFACE_PAGES_PER_MAPPING` (1000) and
`MAX_SURFACE_PAGES_PER_PROCESS` (1024) are charged by
`VmaSet::insert_surface` and **do not** consume `MAX_LIVE_PAGES`. D1 must
not move them.

The kernel's loader charges the **core-only** ELF **5 loader pages + 4 stack
pages** today (the ring-3 stack is `USER_STACK_SIZE` = **16 KiB = 4 pages**,
not 64 — "4 stack pages of the 64-page cap" is how the earlier ledger phrased
it), and a trivial **host** `std` program maps **76 pages** — so loader +
stack alone (9 target pages, but 80 against the host's own mapping shape) is
**over** the current 64-page cap when the program is a host `std` binary.
The operator's own `std`-linked measurement for *this* target is **8
`PT_LOAD` pages** — much smaller than the host's 76 because the target build
has no libc and no dynamic loader — but the **stack** and the **runtime**
pages still have to fit, and the *host* number is the shape a future
`std` program will have if it links a real libc-backed `std`.

### The accounting D1 must produce

The commit message must record, **exactly**:

1. The measured page-rounded `PT_LOAD` extents of the real `std` ELF
   (per segment and the total).
2. The loader's charge: how many pages the loader maps for that ELF
   (text + rodata + data + bss, page-rounded **per segment**, and the
   **total**, including the stack and any alignment slack).
3. The **new** `MAX_LIVE_PAGES` and the **new** `MAX_PAGES_PER_MAPPING`, and
   the **arithmetic** that produced them from (1) and (2).
4. The **headroom** factor and its justification (the disk is a 5400 rpm
   SATA and the RAM is 2.9 GB — the cap is a runaway bound, not a memory
   budget; but a cap so tight that a real `std` program cannot start is
   useless).
5. The **runaway bound** that is preserved: the cap must still make a
   runaway allocation **fail loudly** (`ENOMEM`), not succeed.

### The rules for the numbers

- **Page-rounded per segment, not per file.** A `PT_LOAD` whose `memsz` is
  18 660 bytes occupies **5** pages (18 660 → 5 × 4096 = 20 480), not 4.55.
  Two segments in the same page must be charged **once** (the loader maps
  the page range, not the segment), so the **span** and the **sum** are both
  reported, and the cap is set against the **worse** of the two.
- **The stack counts.** The ring-3 stack is `USER_STACK_SIZE` = **16 KiB =
  4 pages** (`kernel/src/memory.rs:387`), and the loader maps it as zeroed
  RW pages. A `std` program that recurses (`format!` on a deeply nested
  type, a `Drop` chain) needs more stack than a trivial program, but the cap
  is about *pages*, and the stack is charged against it — so D1 must say
  whether the stack stays at 16 KiB or grows, and if it grows, by how much
  and why. (Growing `USER_STACK_SIZE` is a **kernel** change and therefore
  **outside this slice**: if D1's measurement shows the stack must grow, D1
  says so and stops — that is a follow-up slice.)
- **Do not lower any other bound.** The 16-VMA limit, the per-mapping limit's
  *purpose* (bounding one mapping), the 1 MiB `MAX_WINDOW_SPAN` address
  window's role as an *address-space* bound, and the "no address reuse" rule
  all stay. D1 raises the **page** cap only, and only as far as the
  measurement justifies.
  *(Amended by D-19: D1 also raised the VMA cap 16 → 38, and the operator
  ratified it — the VMA cap was **raised**, not lowered, so the rule's
  direction holds; but it was a scope overrun this packet did not authorise,
  and D-19 makes the authorisation explicit rather than retrospective.)*
- **Keep the runaway bound.** Whatever the new cap is, it must be a number
  that a runaway loop hits. If the author raises it to something unbounded
  ("just make it big enough"), the slice has failed.

## 3. The `mmpolicy` invariants (they must survive)

`mmpolicy` is `#![no_std]`, `#![forbid(unsafe_code)]`, and has **zero**
dependencies. D1 changes **constants**, so the crate's shape must not move:
no new dependency, no `unsafe`, no `std`.

The **host-testable** property is what makes this slice reviewable: the
policy's arithmetic must be provable **on the host**, with no VM lane. The
author must add or extend a host test that pins the new numbers **and** the
arithmetic that derives them (e.g. a test that takes a set of
`(offset, memsz)` pairs and asserts the computed page charge).

## 4. The gate

- `cargo test -p mmpolicy` → **0**, with the new/extended tests **present**
  and **non-vacuous** (they must fail if a constant is changed — say how
  you checked that).
- `cargo xtask check` → **0**.
- `cargo test -p xtask` → **0**.
- `cargo clippy --workspace --all-targets -- -D warnings` → **101,
  pre-existing** (`user/hello`: `no_std` unwinding / duplicate `panic_impl`;
  reproduced identically on the parent — **not** this slice's finding; do
  **not** fix it as a side effect).
- `cargo fmt --all -- --check` → **0**.
- `git diff --check` → **0**.

**The operator owns the Docker/QEMU lanes** — the author runs **none**. The
operator's `smoke-user` lane is the proof that the raised cap does not break
the existing ring-3 loader.

## 5. The reviewer's attack list

1. **The measurement must be reproducible.** The reviewer re-runs the
   author's measurement command from a clean scratch tree and must get the
   **same** page counts. Report the command verbatim.
2. **The arithmetic.** Check the page rounding per segment, the overlap
   (two segments in one page charged once), the stack, and the alignment
   slack. Recompute the new cap from the measurement and confirm it is
   **at least** the measurement plus the stated headroom.
3. **The cap must not be a round number chosen by feel.** Every number must
   trace to the measurement or to a stated headroom factor. "1024 because it
   is a nice number" is a finding.
4. **The runaway bound must survive.** Construct a case that exceeds the
   new cap and confirm it fails **loudly** (`ENOMEM` or the policy's
   refusal) rather than succeeding. A cap that no allocation can reach is a
   finding.
5. **No other bound moved.** Diff `mmpolicy/src/lib.rs` and confirm only the
   named constants changed, and that the 16-VMA limit, the per-mapping
   limit's *purpose* and the "no address reuse" rule are intact.
6. **The `mmpolicy` invariants survive**: `#![no_std]`,
   `#![forbid(unsafe_code)]`, zero dependencies, and the crate still
   compiles for the **host** (it is host-tested) **and** for
   `x86_64-unknown-none`.
7. **The ISA ceiling**: the kernel cross-build must not emit SSE4+/AVX
   (the kernel is `x86_64-unknown-none` and the target's ceiling is SSSE3).
   The `std`-linked ELF must additionally pass the **fixed, two-argument**
   `scan_isa.py` — the disassembly **and** the `rustc --print cfg` output
   for this target — and the report must quote the resulting `ISA_SCAN_OK`
   line with `forbidden_target_features=0`. A one-argument scan, or a scan
   that did not run the cfg gate, is **not** evidence.
8. **The existing tests must not have been weakened.** Diff
   `mmpolicy/tests/policy.rs`: the new tests may be **added**; an existing
   assertion may only be **tightened**, never relaxed.
9. **The honesty of the headroom claim.** If the author says "the cap is
   generous", show the arithmetic. If the author says "a real application
   will fit", say which application and how many pages it needs.

## 6. What the operator wants in the report

1. The **measurement command**, verbatim, and its output.
2. The **arithmetic** from the measurement to the new constants, with the
   headroom stated and justified.
3. The **diff** of `mmpolicy/src/lib.rs` (constants only) and of
   `mmpolicy/tests/policy.rs`.
4. The proof that the **runaway bound** still bites.
5. Every gate's exit code.
6. What you could **not** verify (the VM lanes are the operator's).
