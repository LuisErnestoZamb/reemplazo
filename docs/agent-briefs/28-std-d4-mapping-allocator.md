# Stage D4 — the mapping-backed `GlobalAlloc` for the `reemplazo` PAL

**Status:** ready to launch **after D1 has landed** (D4's arithmetic is stated
against the *current* caps; the post-D1 caps must be **re-read from the tree**,
never copied from this packet or from memory). **Independent of UAL-5's B2** —
it adds no syscall number and touches no file that B2 touches.

**Packet author:** MiniMax-M3.1-Flash (the documentation lane — the routing
rule assigns research, audits, reviews and documentation to MiniMax/GLM).
**Slice author:** Kimi K3.1 Pro. **Reviewer of this packet:** GLM-5.3-Flash,
a model that did not author it — **round 1: PASS-WITH-FIXES: no F1, two F2,
six F3**; **round 2 (re-review, after the fixes): PASS-WITH-FIXES — no F1,
one new F2, two new F3**. The round-2 verdict closed **both** original F2s
(the `reemplazo_syscall` seam and the page-rounded length convention) and
found **one** new F2 (§5.4's mandated `rustc --test` line needed
`--check-cfg=cfg(test)`) and two new F3s — all three are now applied below.
D-13, `docs/agent-briefs/91-decisions-ledger.md:168`. The cross-model review
is mandatory before the slice is called verified, and the **slice** still
needs a review by a model that did not author *it*.

**Operator owns:** the Docker/QEMU lanes, the commit, the push, and the
roadmap/ledger updates.

## 0. Preconditions, and the STOP-and-report list

- **D1 must have landed.** D1 raises the page caps (`MAX_LIVE_PAGES`,
  `MAX_PAGES_PER_MAPPING`) from the measured `std` ELF
  (`docs/agent-briefs/26-std-d1-page-cap-raise.md` §2's constants table —
  `:76-81` at HEAD `f117668`; `:105-110` in the working tree). D4's accounting
  (§4) is stated against the **current** values and must be recomputed against
  the **post-D1** ones.
- **D2, D3 and D3b must have landed.** The `std` library must already compile
  and link (D3b's baseline: **0** diagnostics, exit **0** —
  `user/stdpal/README.md`'s "Diagnostic gate" section, `:645-649` at HEAD
  `f117668`). D4's link acceptance is measured against
  that baseline.
- **The ABI is untouched by this slice** — no new syscall number, no
  `userlib` change, no `docs/syscall-abi.md` change.

**STOP and report — do not guess, do not expand the slice:**

1. **D1 has not landed.** The caps are the whole accounting; do not pick
   numbers.
2. **D2/D3/D3b have not landed**, or the `std` build is still red. The link
   acceptance cannot be stated against a red baseline.
3. **The tree's `mmap`/`munmap` contract differs from §1.2** — e.g. `munmap`
   accepts a partial length, or `mmap` returns a non-page-aligned base, or the
   high-water mark moves back on release. **The entire design in §3 rests on
   that contract.** Report the difference; do not adapt to it.
4. **`prepare-sysroot.sh` does not apply a sorted loop over `patches/*.patch`.**
   D3b established that the loop picks a new patch up by itself
   (`docs/agent-briefs/25-std-d3b-random-backend.md:186-194`); D4 must not
   edit the script.
5. **The pinned toolchain's rustc or cargo commit differs** from
   `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2` / `f93c676e3e7ab1aee08dc95d869700f6b99a1a20`
   (`user/stdpal/prepare-sysroot.sh:9-15`). The preparer is fatal on this, and
   every upstream anchor in §1.1 is commit-specific.
6. **The acceptance fixture needs an alignment above 4096.** That is a
   `mem_map_aligned` prerequisite (§3, Option 3), not a D4 decision. Report it
   and stop.
7. **D1 did not raise the kernel's own inventory** (`MAX_USER_PAGES`,
   `MAX_USER_TABLES`, `kernel/src/memory.rs:392-394`). Then the **kernel's**
   bound, not `mmpolicy`'s, is the binding one, and the plan's §6.3 point 1
   (`docs/std-port-plan.md:461-465` at HEAD `f117668`; `:470-474` in the
   working tree) is unmet. Report it.

   **The operator's derivation — check this in one step, it should hold.**
   Those two constants live in `memory::UserPageTable` and are filled by
   `map_user_page` (`kernel/src/memory.rs:554`), whose **only** callers are
   the **loader** — the ELF's page-rounded `PT_LOAD` extents
   (`kernel/src/userland/load.rs:105`) and the 4-page user stack
   (`:135`). The `sys_mmap` path that D4's allocator actually uses maps
   through `prepare_current_leaf` + `write_entry_phys`
   (`kernel/src/userland/mm.rs:941-959`) and therefore **bypasses
   `memory::map_user_page` and `record_page` entirely** — the loader's
   `PCB.frames` never records an `mmap` frame. So the kernel's inventories
   bound **only** the loader's charge: the measured `std`-linked ELF's **8**
   `PT_LOAD` pages plus the **4** stack pages = **12** pages against
   `MAX_USER_PAGES = 128`, and about **7** table frames against
   `MAX_USER_TABLES = 64` (root + PDPT + PD + PT for the ELF, plus a second
   PDPT/PD/PT for the stack — `USER_BASE` and `USER_END` differ by 1 GiB, so
   they land in **different PDPT entries**: PDPT index 0 vs 1). Both are far
   below their caps, so after D1 the **binding** bound is `mmpolicy`'s, and
   item 7 does **not** fire. **Confirm it in the tree** (a grep for
   `map_user_page(` is enough — it must show exactly the two `load.rs` call
   sites) and say so in your report; if it does **not** hold, item 7 fires
   and you must stop and report.
8. **The `std` build's diagnostic count goes up** after the patch. A new
   diagnostic is not D4's to fix; record it verbatim and report it.
9. **The `std`-linked binary turns out to be runnable in ring 3 and the
   allocator breaks it.** Report the exact failure. D4 is a host-proved
   allocator plus a link proof (§2); it is not a runtime stage.
10. **The seam cannot be built without a repository-file change** — e.g.
    `RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)"` does **not** reach the
    `build-std` units, so the `std` build's "0 warnings" gate fails on the
    `#[cfg(reemplazo_harness)]` attribute itself (§1.2, obligation 2; §5.2).
    Report it. Do **not** silence the `unexpected_cfgs` lint with
    `#[allow(unexpected_cfgs)]` inside the generated file (that would make the
    lint blind for every future cfg in `std`), and do **not** edit
    `user/stdpal/.cargo/config.toml` — the fix, if `RUSTFLAGS` does not work,
    is the operator's call.

## The goal, in one line

Replace the S0 always-null allocator stub in the patched `std` with a **real**
mapping-backed allocator that serves `alloc`, `alloc_zeroed`, `dealloc` and
`realloc` over the kernel's **live** `mmap`/`munmap` pair, and make every page
it charges **provably** bounded.

## The observable acceptance criterion

The patched `std` still **builds and links** (exit **0**, zero diagnostics),
**and** a committed host harness compiles the **exact generated**
`library/std/src/sys/alloc/reemplazo.rs` against a fake kernel that enforces
the live `mmap`/`munmap` rules, and proves: every allocation is a **distinct**
mapping whose `mmap` request length is **one fixed pure function of the
layout** — the **page-rounded** length `page_round(layout.size())` pinned in
§4.3 — and whose base **satisfies** `layout.align()`; every `dealloc`
releases **exactly** that mapping, at that same rounded length; the live-page
charge, the VMA count and the cumulative address consumption never exceed the
tree's caps; and an over-budget allocation fails **loudly** (kernel `ENOMEM`
→ PAL null → `AllocError` → abort), never silently.

> **The length convention is pinned, and only one convention is legal.** The
> mapping length is the **page-rounded** size, and the allocation's contract is
> the rounded one. The **exact-size** reading (`mmap(layout.size())`) is
> **forbidden** in D4: under it the recorded `requested_len` is not a function
> of the page count, the `realloc` R2 in-place path becomes unsound (§4.4), and
> a legal `Vec::shrink_to_fit` would `dealloc` with a length the kernel never
> recorded → `EINVAL` → a fatal abort. The "alignment is **exactly** the
> layout's" phrasing is also wrong as written: `mmap` takes no alignment
> parameter at all, and for `align ≤ 4096` the page-aligned base **satisfies**
> (it does not equal) `layout.align()`.

**What D4 is not.** It is **not** a ring-3 runtime proof of `std`: `std` still
needs stdio, a clock, `std::rt`, and the TLS destructor path (UAL-8), none of
which exist. Whether a `std`-linked binary can be *executed* in ring 3 at all
is **to be measured**, and it is not part of this slice's gate.

## 1. The facts (measured, anchored)

**How to read the anchors.** Every `file:line` anchor below was re-derived
against **HEAD `f117668`** (the tree this packet was written against; it was
first written against `8cf4ae5` and re-verified after that commit — the
`user/stdpal/**` documents moved, the code did not). The
**code** anchors — `kernel/src/**`, `mmpolicy/**`, `userlib/**`,
`user/stdhello/**`, and the pinned upstream `library/` — are committed and
stable. The **ledger** anchors — `docs/agent-briefs/00-current-state.md`,
`docs/agent-briefs/README.md`, `docs/agent-briefs/91-decisions-ledger.md`,
`docs/roadmap.md` — are **living documents the operator is editing
concurrently**, so their line numbers move under this packet. **The author
must re-verify every `file:line` anchor at implementation time** (a ±5-line
drift is expected as the tree moves); when a ledger anchor has moved, cite the
**named row or heading** instead of a line. The same re-read applies to the
**constants** after D1 lands (§4.1).

> **How a moving anchor is written here.** A line number is always given as
> **`file:line` at HEAD `f117668`**; where the operator's **uncommitted**
> edits have already moved it, the **working-tree** position follows in
> parentheses (`…:222` at HEAD; `:334` in the working tree). If the two
> positions agree, only one is printed. **Read the line in the tree you are
> working in**, and prefer the **named row or heading** whenever the two
> disagree on content — not on position.

> **One cited decision is not committed yet.** **D-15** ("One reserved syscall
> block, 40–60") lives in the operator's **working-tree** ledger — at HEAD
> `f117668` the ledger ends at **D-14** (`docs/agent-briefs/91-decisions-ledger.md`
> is 200 lines). Its working-tree anchors are `:204-268` (the canonical table
> at `:216-238`). The packet cites it because it is the operator's **settled**
> decision, but the author must re-read it from the tree (and check that it has
> landed) before repeating the number **51** anywhere.

### 1.1 The upstream `std` contract

Pinned toolchain: `nightly-2026-11-20`, rustc `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`,
cargo `f93c676e3e7ab1aee08dc95d869700f6b99a1a20`
(`user/stdpal/prepare-sysroot.sh:9-15`); the `library/` tree lives under
`~/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/`.

| fact | anchor |
|---|---|
| `sys/alloc/mod.rs` is `#![forbid(unsafe_op_in_unsafe_fn)]`; the lint level is inherited by the `reemplazo` child module | `library/std/src/sys/alloc/mod.rs:1` |
| the module **must** export `alloc`, `dealloc`, `realloc` (`pub use imp::{alloc, dealloc, realloc};`) | `library/std/src/sys/alloc/mod.rs:113` |
| the module **must** export `alloc_zeroed` (our target falls into the `_` arm: `pub use imp::alloc_zeroed;`) | `library/std/src/sys/alloc/mod.rs:115-127` |
| `realloc_fallback` (alloc-new + copy-min + dealloc-old) exists in the parent module and is reachable as `super::realloc_fallback` from the child | `library/std/src/sys/alloc/mod.rs:49-64` |
| `System::alloc_impl`: zero size → `layout.dangling_ptr()`; otherwise `imp::alloc` / `imp::alloc_zeroed`; **null → `AllocError`** | `library/std/src/alloc.rs:164-174` |
| `imp::realloc(ptr, old_layout, new_size)` is only called on the **same-alignment** path | `library/std/src/alloc.rs:196-208`, `:294`, `:501` |
| `imp::dealloc(ptr, layout)` is called with the **original** layout | `library/std/src/alloc.rs:244`, `:487` |
| `System::shrink` with `new_size == 0` **deallocates** instead of calling `imp::realloc` — so upstream never forwards a zero `new_size` to the PAL | `library/std/src/alloc.rs:282-287` |
| `GlobalAlloc::alloc`: null means failure; a **zero-size** layout is UB | `library/core/src/alloc/global.rs:189-223` |
| `GlobalAlloc::dealloc`: the caller passes the **same** layout used for `alloc` | `library/core/src/alloc/global.rs:238` (the contract at `:233-234`) |
| `GlobalAlloc::realloc`: on success ownership transfers and the old pointer is invalid; on **null** the old block is untouched and still owned by the caller; the new block is the old layout with `size → new_size` | `library/core/src/alloc/global.rs:273-331` |
| `GlobalAlloc::realloc`'s contract requires `new_size > 0` — a zero `new_size` is **out of contract**, so the PAL's own behaviour there is defensive, not specified | `library/core/src/alloc/global.rs:301` |
| `GlobalAlloc::alloc_zeroed`'s default impl allocates then zeroes `size` bytes | `library/core/src/alloc/global.rs:261-271` |
| **"It's undefined behavior if global allocators unwind"** — a `panic!` out of a `GlobalAlloc` method is UB, so a fatal allocator refusal must be a **non-unwinding** abort | `library/core/src/alloc/global.rs:158-160` |
| a failed infallible allocation reaches `handle_alloc_error` → `__rust_alloc_error_handler` → the default `__rdl_alloc_error_handler` → a **nounwind** panic → **abort** | `library/alloc/src/alloc.rs:669-689` (the handler at `:698-703`) |

The S0 stub D4 replaces is 32 lines, all-null
(`user/stdpal/patches/0001-std-alloc-reemplazo-s0.patch:20-52`).

### 1.2 The live kernel contract

`mmap` and `munmap` are **live syscalls 31 and 32**, not proposals:

| fact | anchor |
|---|---|
| `NR_MMAP = 31`, `NR_MUNMAP = 32`, dispatched at `kernel/src/userland/syscall.rs:106-107` | `kernel/src/userland/syscall.rs:46,48` |
| the `userlib` mirror: `NR_MMAP`/`NR_MUNMAP`, `mmap(len)`, `munmap(ptr, len)` | `userlib/src/lib.rs:55-56,459-474` |
| `sys_mmap(len)`: one bounded anonymous, private, **zero-filled**, user-RW mapping per call; returns `start as i64` (a **positive** value) | `kernel/src/userland/mm.rs:472-473,624` |
| `sys_mmap` failures: `EPERM` (pid 0), `EFAULT`, `EINVAL` (bad length), `ENOMEM` (page budget, VMA cap, window, frame/table exhaustion) | `kernel/src/userland/mm.rs:476-488,504-507,528-533,560-563` |
| the frames are allocated with `memory::alloc_zeroed()` — the returned pages are **zero** | `kernel/src/userland/mm.rs:528` |
| `sys_munmap(address, len)`: must name **one whole mapping** — its exact base and the length originally requested for it; a duplicate, partial or wrong-length unmap is refused | `kernel/src/userland/mm.rs:628-629,653-659` |
| `UnmapRequest::new`: the length is checked **first** (zero or over-long → `EINVAL`), then the address must be page-aligned (`EINVAL`) | `mmpolicy/src/lib.rs:552-569` |
| `VmaSet::find_release` matches on `base`, `requested_len` **and** `mapped_len`; any mismatch is `Errno::Invalid` (`EINVAL`) | `mmpolicy/src/lib.rs:1213-1221` |
| `mapping_len`: a zero length is `EINVAL`; a length above `MAX_MAPPING_BYTES` is `EINVAL` (**not** `ENOMEM`) and is checked **before** rounding; the length is then rounded **up** to a page multiple | `mmpolicy/src/lib.rs:480-502` (the fn at `:494-502`) |
| `MappingRequest::new` carries the requested length, the rounded length and the page count | `mmpolicy/src/lib.rs:504-540` |
| `VmaSet::plan`: a free VMA slot is required (`ENOMEM`), the live-page budget must not be exceeded (`ENOMEM`), the mapping must fit the window (`ENOMEM`); the planned address is always the **high-water mark** | `mmpolicy/src/lib.rs:1108-1149` |
| `VmaSet::reserve` **reuses a freed VMA slot** and advances the high-water mark to the end of the new mapping | `mmpolicy/src/lib.rs:1151-1205` |
| `VmaSet::release` clears the slot and shrinks the live-page count; **the high-water mark does not move** — a freed range stays permanently unusable | `mmpolicy/src/lib.rs:1239-1262` (the doc at `:1241-1243`) |
| the window: `MAX_WINDOW_SPAN` (1 MiB) above the `brk` range, capped by the stack base and the end of the user region | `mmpolicy/src/lib.rs:439,616-648` |
| the loader's stack: `USER_STACK_SIZE` = 16 KiB = 4 pages | `kernel/src/memory.rs:387`, `kernel/src/userland/load.rs:123-130` |
| the kernel's own inventories: `MAX_USER_TABLES` = 64, `MAX_USER_PAGES` = 128 (data pages per process) | `kernel/src/memory.rs:389-394` |
| the errno numbers the PAL will see: `EINVAL` = `-1`, `EFAULT` = `-2`, `ENOMEM` = `-12`, `EPERM` = `-13` | `kernel/src/userland/syscall.rs:51-54`; `mmpolicy`'s `Errno` at `mmpolicy/src/lib.rs:447-459` |
| the live ring-3 ABI is `0..=39`; the next free number is **40** | `docs/agent-briefs/00-current-state.md`'s "The live ABI" bullet (`:222` at HEAD `f117668`; `:334` in the working tree) |

**The syscall path the PAL must use — and the seam that makes it testable.**
The patched `std` **cannot** depend on the repository's `userlib` crate, so the
PAL issues the trap itself: `int 0x80` with `rax` = the number and
`rdi`/`rsi` = the arguments, result in `rax` as an `i64`
(`userlib/src/lib.rs:724-751`). D2, D3 and D3b needed **no** syscall;
**D4 is the first `std` PAL module that must make one.**

> **A hard-coded `int 0x80` makes D4's harness unimplementable.** On the macOS
> host, `int 0x80` is not the fake kernel — it is a fault (or a host syscall).
> A PAL written only in that shape cannot be *executed* by §5.4's harness, so
> the harness would either have to compile a **copy** of the module (which
> §5.4, item 1 forbids) or would be vacuous (which §5.4, item 7 calls a
> finding). D4 must
> therefore route **both** traps through **one named, cfg-gated seam inside
> `library/std/src/sys/alloc/reemplazo.rs`**.

**The seam's contract — all four of these are fixed by this packet:**

| item | the contract |
|---|---|
| **name** | `reemplazo_syscall` |
| **shape** | `unsafe fn reemplazo_syscall(nr: u64, a1: u64, a2: u64) -> i64` — `nr` is the syscall number, `a1`/`a2` the arguments, the result is the kernel's **raw** `i64` (negative = errno, exactly as `userlib`'s `raw` returns it; the errno→`ErrorKind` mapping is D2's business, not the allocator's) |
| **the cfg** | `reemplazo_harness` — **`not(reemplazo_harness)`** selects the raw-asm arm, **`reemplazo_harness`** selects the harness arm |
| **the harness's substitution** | the harness arm calls an `unsafe extern "C"` symbol named **`reemplazo_harness_syscall`**, which the **harness crate** defines with `#[unsafe(no_mangle)] pub extern "C" fn reemplazo_harness_syscall(nr: u64, a1: u64, a2: u64) -> i64` (on an edition-2021 toolchain the attribute is spelled `#[no_mangle]`). The fake kernel lives in the harness, behind that symbol; the PAL never learns the fake's shape. |

The two arms, in the shape the author must write them:

```rust
/// The one syscall seam: `nr` = the number, `a1`/`a2` = the arguments, the
/// result is the kernel's raw `i64` (negative = errno).
#[cfg(not(reemplazo_harness))]
#[inline(always)]
unsafe fn reemplazo_syscall(nr: u64, a1: u64, a2: u64) -> i64 {
    let ret: i64;
    // SAFETY: `int 0x80` is the ABI's entry gate; the kernel validates every
    // argument and never trusts a user buffer. `nostack`: the instruction
    // itself does not touch our stack.
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") nr as i64 => ret,
            in("rdi") a1,
            in("rsi") a2,
            options(nostack),
        );
    }
    ret
}

/// The harness arm: the fake kernel is bound by the harness at link time.
#[cfg(reemplazo_harness)]
#[inline(always)]
unsafe fn reemplazo_syscall(nr: u64, a1: u64, a2: u64) -> i64 {
    // SAFETY: the harness defines `reemplazo_harness_syscall` and links it
    // into this binary; it is the fake kernel's entry point.
    unsafe { reemplazo_harness_syscall(nr, a1, a2) }
}

#[cfg(reemplazo_harness)]
unsafe extern "C" {
    /// The host harness's fake kernel. Never present in the `std` build.
    fn reemplazo_harness_syscall(nr: u64, a1: u64, a2: u64) -> i64;
}
```

**Four obligations that come with the seam:**

1. **The `std` build compiles the raw-asm arm only.** `reemplazo_harness` is
   **never** defined in the `std` build, so upstream's visible behaviour is
   unchanged and the `std`-linked binary contains no reference to
   `reemplazo_harness_syscall`. The report must show that (the symbol must be
   absent from the linked artifact).
2. **`--check-cfg` is mandatory, in *both* builds.** An undeclared `cfg` name
   trips the `unexpected_cfgs` lint, which is **warn**-by-default — so the
   `std` build's "0 warnings" gate (§5.2) would fail on the `#[cfg(...)]`
   attribute itself. Both builds must therefore pass
   `--check-cfg=cfg(reemplazo_harness)`:
   - the `std` build: `RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)"` in the
     §5.2 command (an environment variable, so **no** repository file changes);
   - the harness: the same flag on the `rustc --test` line (§5.4).
3. **The harness compiles the *exact generated file*, with the seam's cfg on.**
   The harness must `include!` (or `#[path]`-mount) the generated
   `library/std/src/sys/alloc/reemplazo.rs` itself — **not a copy, not a
   paraphrase** — with `--cfg reemplazo_harness`.

   > **The mount must be in a submodule** (the cross-review's F3-A,
   > GLM-5.3-Flash, 2026-12-03, reproduced on the pinned nightly
   > `6905905bb`): a **same-scope** `include!` is **E0428** — the PAL's
   > `unsafe extern "C" { fn reemplazo_harness_syscall }` declaration and
   > the harness's own `#[no_mangle] pub extern "C" fn
   > reemplazo_harness_syscall` then collide on one name in one namespace.
   > The fix is to mount the generated file **inside a submodule** (e.g. via
   > `#[path = "…/reemplazo.rs"] mod pal;`) and to keep the harness's
   > **definition outside that module's namespace**, so the PAL's `extern`
   > declaration resolves to the harness's symbol. A `#[path]`-mount works
   > for the same reason. Either shape is acceptable; the **same-scope**
   > `include!` is not.

   Because the generated module
   currently imports `crate::alloc::Layout` and `crate::ptr` (the S0 stub,
   `user/stdpal/patches/0001-std-alloc-reemplazo-s0.patch:28-29`), the `0005`
   patch **must switch those two imports to `core::alloc::Layout` and
   `core::ptr`** (equivalent inside `std`: `std::alloc::Layout` *is*
   `core::alloc::Layout`). That is the only import change D4 may make, and it
   is what makes the exact file compilable standalone on the host.
4. **The seam must be the *only* place the PAL talks to the kernel.** Every
   `mmap`/`munmap` in `reemplazo.rs` goes through `reemplazo_syscall(31, …)`
   / `reemplazo_syscall(32, …)`. A second, direct `asm!` anywhere in the file
   is a finding: it would bypass the harness's fake and crash the host run.

### 1.3 The repository's existing precedent

`user/stdhello` already proves a `core`+`alloc` `GlobalAlloc` over the same
`mmap`/`munmap` pair, in ring 3: one mapping per allocation, the mapping base
is the returned pointer, the mapped length is the **page-rounded** size
(`user/stdhello/src/main.rs:94-103`), `align > PAGE_SIZE` is refused with null,
and a failed `munmap` is **fatal** (`user/stdhello/src/main.rs:56-103`,
`:88-90`). **D4 is
the `std` analogue of that allocator, not a new invention** — and it inherits
its alignment limitation (`user/stdhello/src/main.rs:95`) **and its rounded
length convention**, which is the convention D4 pins (§4.3).

## 2. What D4 changes, and what it must not touch

### 2.1 The files D4 may touch

| file | what |
|---|---|
| `user/stdpal/patches/0005-std-alloc-reemplazo-s1.patch` | **new** — the patch that replaces the S0 stub's bodies in `library/std/src/sys/alloc/reemplazo.rs`, adds the `reemplazo_syscall` seam (§1.2), and switches the module's two imports to `core::alloc::Layout` / `core::ptr` so the **exact** generated file compiles standalone on the host |
| `user/stdpal/README.md` | the patch-series table row + a new D4 section |
| `user/stdpal/PATCHING.md` | the patch-series table row (`user/stdpal/PATCHING.md:7-12` ends at `0004`) |
| `user/stdpal/STD-BUILD-LOG.md` | a `## D4: …` section with the BEFORE/AFTER pattern and the difference table (the file already carries the pattern) |
| `user/stdpal/examples/std-linked.rs` | **optional** — only if the link fixture must exercise a new allocation shape. It must not change the default `core,alloc` fixture |
| a **committed** host harness for the allocator (path and form are the author's choice; §5.4) | the proof that the arithmetic is right |

**No build-configuration file changes are needed.** The `--check-cfg` flag that
the seam requires (§1.2, obligation 2) is passed as `RUSTFLAGS` on the §5.2
command line and as a flag on the §5.4 `rustc --test` line, so
`user/stdpal/.cargo/config.toml` is **not** in D4's file list and must not be
edited.

The patch number is **`0005`**: the series is `0001` (alloc, S0) → `0002`
(io-error, D2) → `0003` (thread-local, D3) → `0004` (random, D3b), and the
numbering is landing order (`user/stdpal/PATCHING.md:4-12`).

The patch touches **only** `library/std/src/sys/alloc/`. The dispatch arm is
already in place from `0001`
(`user/stdpal/patches/0001-std-alloc-reemplazo-s0.patch:4-15`), so
`library/std/src/sys/alloc/mod.rs` needs **no** new hunk.

### 2.2 The files D4 must not touch

- `kernel/**` — no kernel change. The live `mmap`/`munmap` are sufficient for
  the default shape (§3, Option 1).
- `mmpolicy/**` — D1's file. D4 moves **no** cap.
- `userlib/**`, `docs/syscall-abi.md` — no ABI change.
- `user/stdpal/patches/0001-…` through `0004-…` — the earlier patches are
  immutable; `0005` is a separate patch in the series.
- `user/stdpal/prepare-sysroot.sh` — the sorted loop picks `0005` up by itself.
- `user/stdpal/scan_isa.py` and `user/stdpal/tests/test_scan_isa.py` — the
  scanner is the **gate** (§5.3), not the subject. Reference it; do not edit
  it.
- `user/stdpal/targets/x86_64-reemplazo-user.json` — the `"singlethread": true`
  field is removed in **S2/D6**, not D4
  (`user/stdpal/targets/x86_64-reemplazo-user.json:19`; the obligation is the
  **UAL-8** row of `docs/roadmap.md`, which names this field as the thing S2
  must remove).
- `docs/roadmap.md`, `docs/agent-briefs/00-current-state.md`,
  `docs/agent-briefs/README.md` — the **operator** updates the ledger and the
  index.

## 3. The alignment problem

### 3.1 The facts that decide it

- `mmap` returns a **page-aligned** address: the base is the high-water mark,
  which starts at the page-aligned `brk` end and advances by whole pages
  (`mmpolicy/src/lib.rs:642-647`, `:1126-1143`, `:1202`).
- A page-aligned address satisfies **every** `align` that is a power of two
  **≤ 4096** (4096 is a multiple of each of them).
- `munmap` can release **only** a whole mapping: the exact base **and** the
  length originally requested (`mmpolicy/src/lib.rs:1213-1221`;
  `kernel/src/userland/mm.rs:653-656`). **A sub-range can never be released.**
- `dealloc(ptr, layout)` receives only the pointer and the layout. The
  **length** is recoverable — `mapping_len` is a pure function of the requested
  length (`mmpolicy/src/lib.rs:494-502`) — but the **base** is recoverable
  **only if the returned pointer *is* the mapping base**.

**Therefore: an over-allocated mapping's base is not recoverable from
`(ptr, layout)`, and the "over-allocate, then trim" shape is not implementable
against the live `munmap`.** The plan's §4.2 note
(`docs/std-port-plan.md:226-230` at HEAD `f117668`; `:235-239` in the working
tree) and risk R4 (`:750-767` at HEAD; `:759-776` in the working tree) already
lean toward `mem_map_aligned`; this packet states the reason precisely.

### 3.2 The options

| option | shape | serves `align ≤ 4096` | serves `align > 4096` | cost | verdict |
|---|---|---|---|---|---|
| **1 — "the base is the pointer"** | `alloc` → `mmap(page_round(size))`, return the base; `dealloc` → `munmap(ptr, page_round(size))` | yes | **no** — null | one mapping per allocation; no address reuse; no trimming | **the default** |
| **2 — over-allocate + a static side table** | map `size + align - 1` (page-rounded), return the first `align`-aligned address inside, keep `(base, len)` in a **fixed-capacity static table**; `dealloc` looks the pointer up and unmaps the **whole** mapping | yes | yes | up to `align/4096 - 1` extra pages per allocation, charged to the window **forever** (the high-water mark never moves back); plus a bounded table whose capacity is a second runaway bound | permitted only under §3.3's conditions |
| **3 — land `mem_map_aligned` first** | a new syscall whose returned pointer **is** the mapping base and whose recorded requested length is exactly what the caller asked | yes | yes | a **new syscall number**: kernel handler + `userlib` mirror + a row in `docs/syscall-abi.md`, **in the same change** (D-4, `docs/agent-briefs/91-decisions-ledger.md:48`); the number is **51** under **D-15**'s reserved block 40–60 (the operator's working-tree ledger, `docs/agent-briefs/91-decisions-ledger.md:204-268`) — the plan's §4.2 table row already reads **51** in the working tree (`docs/std-port-plan.md:222`; it read **49** at `:213` in HEAD `f117668`) | **the recommended long-term shape, but a separate slice — out of scope for D4** |
| **4 — a PAL-side aligned arena** | one big mapping carved into `align`-aligned blocks, with a PAL free-list | yes | only with a side table or a fixed minimum alignment | reintroduces address reuse and PAL-side free-list state that the kernel's VMA list is supposed to own; does **not** remove the base-recovery problem | **rejected** for D4 |

### 3.3 The decision rule

1. **Default: Option 1.** One mapping per allocation; the mapping base is the
   returned pointer; every `align ≤ 4096` served by construction; `align >
   4096` **refused with null**. The refusal must be **documented in the
   upstream doc comment**, in `user/stdpal/README.md`, in
   `user/stdpal/STD-BUILD-LOG.md`, and in the report — with the exact reason
   (the live `munmap` cannot trim or unmap a sub-range, so an over-allocated
   mapping's base is not recoverable from the pointer).
2. **The length convention is pinned: the page-rounded length (Option 1).**
   `alloc` maps exactly `page_round(layout.size())` bytes — the `stdhello`
   shape (`user/stdhello/src/main.rs:94-103`) — and `dealloc` unmaps **the
   same value**, recomputed from the layout `dealloc` received. Under this
   convention the length the kernel records as `requested_len` **is** the
   rounded length, so the release path matches `base + requested_len +
   mapped_len` exactly (`mmpolicy/src/lib.rs`'s `find_release`, `:1213-1221`).
   The **exact-size** alternative (`mmap(layout.size())`) is **forbidden** in
   D4: it makes the recorded `requested_len` a function of the byte count
   rather than of the page count, which breaks the R2 in-place `realloc` path
   (§4.4) and would turn a legal `Vec::shrink_to_fit` into a fatal `EINVAL`.
   The upstream doc comment, `user/stdpal/README.md` and
   `user/stdpal/STD-BUILD-LOG.md` must all state the rounded convention and
   the reason. (Option 2's side table carries the **whole** over-allocated
   mapping's length, which is also page-rounded; Option 1's rule is what the
   stateless recomputation relies on.)
3. **Option 2 is permitted only if** the author (a) states it, (b) implements
   the fixed-capacity **static** side table (it cannot be allocated — that
   would recurse), (c) proves the table's capacity bound in the harness, and
   (d) proves the **whole** over-allocated mapping is released **exactly once**
   per allocation. If the side table is used, its capacity is the **primary**
   runaway bound and must be reported.
4. **Option 3 is out of scope.** D4 **must not** invent the syscall. If the
   operator wants full alignment coverage in D4, the operator sequences a
   **separate** slice that lands `mem_map_aligned` in the kernel, the
   `userlib` mirror and `docs/syscall-abi.md` in one change, and D4 follows it.
5. **Option 4 is rejected** for D4.

**The capability hole must be stated honestly.** A report that claims
"arbitrary alignment" without the `≤ 4096` qualifier is a finding. The
alignment coverage table (`align → served / refused`) is a required report item
(§7.9).

## 4. The accounting, and the runaway bound

### 4.1 The five bounds (re-read them from the tree; these are today's values)

| bound | current | what it bounds | failure errno | anchor |
|---|---|---|---|---|
| `MAX_MAPPING_BYTES` (from `MAX_PAGES_PER_MAPPING` × `PAGE_SIZE`) | 64 × 4096 = **256 KiB** | the **requested** bytes of one mapping, checked **before** rounding | **`EINVAL`**, not `ENOMEM` | `mmpolicy/src/lib.rs:77,84,494-502` |
| `MAX_LIVE_PAGES` | **64** | live pages per process: loader `PT_LOAD` extents + the 16 KiB stack (4 pages) + every anonymous mapping | `ENOMEM` | `mmpolicy/src/lib.rs:81,995-998,1119-1125` |
| `MAX_LIVE_VMAS` | **16** | live VMAs per process, **shared** by the loader's segments, the stack and the anonymous mappings; a freed slot **is** reused | `ENOMEM` | `mmpolicy/src/lib.rs:74,1116-1118,1189-1194`; the test `region_slots_are_reused_after_release` (`mmpolicy/tests/policy.rs:170`) |
| `MAX_WINDOW_SPAN` | **1 MiB** = 256 pages | the **address window**; because the high-water mark **never moves back**, this bounds the **cumulative** bytes ever mapped, not the live ones | `ENOMEM` | `mmpolicy/src/lib.rs:439,642-647,1241-1262`; the test `released_addresses_are_never_reused` (`mmpolicy/tests/policy.rs:268`) |
| the kernel's own `MAX_USER_PAGES` / `MAX_USER_TABLES` | 128 / 64 | data pages and page-table frames per process — **the kernel's** inventory, which must move with `mmpolicy` | `ENOMEM` | `kernel/src/memory.rs:389-394,501-506` |

**The live-page budget is not the only bound, and is probably not the binding
one** (a hypothesis — **to be measured**, see R-D4-1). The **cumulative**
address consumption (the 1 MiB window with a never-moving high-water mark)
grows with **every mapping ever made**, while the live-page count falls back
when a mapping is freed. A program that allocates and frees a one-page block
in a loop can exhaust the window with the live-page count near zero. **D4 must
measure which bound bites first and report it.**

### 4.2 What D4 must produce, exactly

1. **The page charge per allocation class**: `size → pages`, for `size = 1`,
   `4095`, `4096`, `4097`, and the per-mapping cap. The rounding is **up**
   (`mmpolicy/src/lib.rs:494-502`), so a 1-byte allocation costs a whole page.
2. **The peak live pages** of the acceptance fixture, including `realloc`'s
   peak (map-new-then-unmap-old holds **two** mappings at once) and the
   loader's charge (D1's measurement: 8 page-rounded `PT_LOAD` pages for the
   `std` ELF, `docs/agent-briefs/26-std-d1-page-cap-raise.md` §1's ELF dump —
   `:33-43` at HEAD `f117668` (the sum at `:40`); `:42-52` in the working tree
   (the sum at `:49`) — plus the
   4-page stack).
3. **The peak live VMAs**, minus the loader/stack VMAs — the loader inserts one
   VMA **per `PT_LOAD` segment** plus one for the stack
   (`kernel/src/userland/mm.rs:192,211-216`), so the `std` ELF's 3 segments
   plus the stack take 4 of the 16 slots and at most **12** anonymous
   mappings may be live at once.
4. **The cumulative address consumption** of the fixture, and the number of
   allocate/free cycles the window survives.
5. **The runaway bound that bites**: the exact sequence — the loop count, the
   kernel's errno (`ENOMEM` `-12` for the page/VMA/window bounds; **`EINVAL`
   `-1` for the per-mapping byte cap**), the PAL's null, and the abort.
   **A `EINVAL` from an over-cap request is not an `ENOMEM`; say which one
   you hit.** Both become null → `AllocError` → abort
   (`library/alloc/src/alloc.rs:669`).
6. **The loudness proof**: the abort must be **observable** in the output. A
   silent success, a hang, or a swallowed errno is a finding.

### 4.3 The release rule

- **The length convention is fixed here: the page-rounded length.** `alloc`
  maps exactly `page_round(layout.size())` bytes — the `stdhello` shape
  (`user/stdhello/src/main.rs:94-103`) — and `dealloc` unmaps **the same
  value**, recomputed from the layout `dealloc` received. The kernel records
  the **requested** length; under this convention the requested length **is**
  the rounded length, so the kernel's release path matches
  `base + requested_len + mapped_len` **exactly**
  (`mmpolicy/src/lib.rs`'s `find_release`, `:1213-1221`). The **exact-size**
  reading is **forbidden** (§3.3, item 2).
- `dealloc` must unmap **exactly** the mapping it created: same base, **same
  requested length**. The length must be computed by the **same pure function**
  in `alloc` and in `dealloc` — recomputation is stateless and cannot drift;
  a cached length would need state that cannot itself be allocated.
- A **failed** `munmap` is **fatal**, not ignored: it means the accounting is
  already wrong. The precedent is `user/stdhello`'s
  `fail("dealloc-munmap", 5)` (`user/stdhello/src/main.rs:88-90`).
- A **double** `dealloc` is likewise fatal (`munmap` of an already-released
  mapping → `EINVAL`).
- `realloc` must leave the old block **untouched and still valid** when it
  returns null (`library/core/src/alloc/global.rs:288-290`).

**"Fatal" means a non-unwinding abort — never `panic!`.** Upstream's
contract is explicit: *"It's undefined behavior if global allocators unwind"*
(`library/core/src/alloc/global.rs:158-160`). So the PAL's fatal paths — a
failed `munmap`, a double `dealloc`, an arithmetic overflow in the length
function — must terminate through a **non-unwinding** abort:
`core::intrinsics::abort()`, or `crate::process::abort()` (which is the
`std`-level spelling and is what upstream's own failure chain reaches:
`handle_alloc_error` → `__rust_alloc_error_handler` →
`__rdl_alloc_error_handler` → a **nounwind** panic → abort,
`library/alloc/src/alloc.rs:669-689,698-703`). A `panic!` out of a
`GlobalAlloc` method is **undefined behaviour** on the target and, worse, on
the **host harness** (where the default panic strategy is *unwind*) it would
unwind out of `alloc` instead of halting — turning a loud failure into a
silently-continued run. The harness must pin this: the refusal path must
**not unwind** (the test asserts the process aborts, or the harness catches a
`SIGABRT`/`SIGILL` — it must never catch an unwinding panic as "the expected
failure"). The PAL must also **never allocate** on these paths (no `Vec`, no
formatting, no `Box`), because an allocation inside the allocator is
re-entrancy.

### 4.4 The `realloc` shape

The author must **choose one** and **justify** it in the report:

- **R1 — map-new, copy-min, unmap-old.** The straightforward shape (it is
  also upstream's `super::realloc_fallback`,
  `library/std/src/sys/alloc/mod.rs:49-64`). Cost: **two** mappings live at
  once, and the old one is not released until the copy is done.
- **R2 — R1 plus an in-place fast path**, permitted **only** when the new
  page count **equals** the old page count (`mapping_len(new) == mapping_len(old)`)
  and the new size is not larger. **R2's in-place fast path is sound *only*
  under the rounded convention pinned in §4.3**: the condition compares *page
  counts*, so it is only equivalent to comparing *lengths* when the recorded
  `requested_len` is a function of the page count alone. Under the rounded
  convention, an 8000-byte allocation maps 8192 bytes and records
  `requested_len = 8192`; an in-place shrink to 5000 bytes keeps
  `page_round(5000) == 8192`, so the later `dealloc(new_layout)` unmaps 8192
  and the kernel's `find_release` matches exactly. Under any convention where
  the recorded `requested_len` is **not** a function of the page count alone
  (the forbidden exact-size reading), the same in-place shrink is permitted by
  R2's stated condition but the later `dealloc` computes `munmap(ptr, 5000)` →
  `find_release` mismatch → `EINVAL` → a leaked mapping and a fatal abort on
  a perfectly legal `Vec::shrink_to_fit` sequence. **So: under a non-rounded
  convention, no in-place path is permitted at all.** **The trap:** if the
  implementation returns the same pointer for a shrink whose page count
  differs, then `dealloc` with the **new** layout computes a **different**
  length → `munmap` with the wrong length → `EINVAL` → a leaked mapping and a
  wrong live-page count. This is the single easiest defect in the slice; the
  harness must cover it.

## 5. The gate

### 5.1 The host gates (the author runs all of these)

| command | expected |
|---|---|
| `cargo test -p mmpolicy` | **0** (unchanged — a regression gate) |
| `cargo test -p xtask` | **0** |
| `cargo xtask check` | **0** |
| `cargo clippy --workspace --all-targets -- -D warnings` | **101, pre-existing** — the untouched `user/hello` crate (a host-test `no_std` unwinding / duplicate `panic_impl` problem); reproduced identically on the parent; **not** this slice's finding; do **not** fix it as a side effect (`docs/agent-briefs/00-current-state.md`'s "Environment facts that are easy to get wrong" section — the clippy bullet at `:396-400` in the working tree) |
| `cargo fmt --all -- --check` | **0** |
| `git diff --check` | **0** |

### 5.2 The `std` build and the link acceptance

From `user/stdpal/`:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d4-after-target \
  RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)" \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --target targets/x86_64-reemplazo-user.json
```

→ exit **0**, an **empty** diagnostic list (D3b's baseline: 0 diagnostics, 0
warnings — `user/stdpal/README.md`'s "Diagnostic gate" section, `:645-649` at
HEAD `f117668`). The count must not go **up**.

**The `RUSTFLAGS` is not optional.** Without
`--check-cfg=cfg(reemplazo_harness)`, the seam's `#[cfg(reemplazo_harness)]`
attributes (§1.2) trip the `unexpected_cfgs` lint, which is **warn**-by-
default — and a warning is a diagnostic, so the "0 diagnostics, 0 warnings"
gate would fail on the `#[cfg]` attribute itself. With the flag, the cfg is
*declared* but *not set*, so the `std` build compiles the **raw-asm arm only**
and the harness symbol is absent from the artifact.

The opt-in real `std`-linked example must still link:

```sh
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d4-std-linked-target \
  RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)" \
  cargo +nightly-2026-11-20 rustc --release --example std-linked \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    -- -C "link-arg=-T$PWD/examples/std-linked.ld"
```

→ exit **0** (the command from `user/stdpal/STD-BUILD-LOG.md` §D3b's
"Reproduce the clean build and link" block — `:459-470` at HEAD `f117668`).

### 5.3 The ISA ceiling and the patch identity

- The ISA scan of the linked artifact must report **no** SSE4+/AVX
  instructions. Use `user/stdpal/scan_isa.py` **as the gate**; do not modify
  it. The target's ceiling is SSSE3 and the baseline is x86-64-v1
  (`docs/agent-briefs/91-decisions-ledger.md:132`).
- The patch identity quadruple must be **`0 / 0 / 1 / 0`**:
  `git apply --check 0005-…` against the pristine tree → **0**; `git apply
  0005-…` → **0**; `git apply --check 0005-…` again ("not still applicable") →
  **1**; `git apply --reverse --check 0005-…` → **0**
  (`user/stdpal/PATCHING.md:43-52`).
- The preparer must stay **idempotent** (two runs → an identical tree hash) and
  the **installed toolchain** must be **untouched** (hash the installed
  `library/` before and after — the D3b precedent,
  `user/stdpal/STD-BUILD-LOG.md:625-638` at HEAD `f117668`).

### 5.4 The allocator host harness (the real gate)

The allocator's arithmetic is the deliverable, so it must be **provable on the
host**. The D3/D3b harnesses were host-only and **not committed**
(`user/stdpal/STD-BUILD-LOG.md`'s D3b harness paragraph — `:640-644` at HEAD
`f117668`); **D4 commits its harness**, because
an uncommitted proof is not a regression gate.

The harness's contract:

1. It compiles the **exact generated**
   `library/std/src/sys/alloc/reemplazo.rs` — **not a copy**. The D3b
   precedent is `rustc --test -D warnings` with an explicit
   `x86_64-apple-darwin` host target
   (`user/stdpal/STD-BUILD-LOG.md`, `:640-644` and `:311-321` at HEAD
   `f117668`).
2. **It executes the module through the seam, not through the raw trap.** The
   harness compiles the exact file with **`--cfg reemplazo_harness`** *and*
   **`--check-cfg=cfg(reemplazo_harness)`** (the `check-cfg` is what keeps
   `unexpected_cfgs` from firing under `-D warnings`), so the file's harness
   arm is selected and the fake kernel — reached through the
   `reemplazo_harness_syscall` symbol (§1.2) — receives the calls. The
   `rustc --test` line must therefore look like:

   ```sh
   rustc --test -D warnings \
     --cfg reemplazo_harness \
     --check-cfg=cfg(reemplazo_harness) \
     --check-cfg=cfg(test) \
     --target x86_64-apple-darwin \
     -o target/alloc-harness/alloc-harness \
     user/stdpal/alloc-harness/harness.rs
   ```

   (the exact paths are the author's choice; the **flags** are not). A
   harness that compiles the file **without** `--cfg reemplazo_harness` would
   select the raw-asm arm and **fault on the host** — that is mutation (1)
   below, and it must fail **loudly**, not silently.

   > **Why `--check-cfg=cfg(test)` is also required** (the cross-review's
   > F2-3, GLM-5.3-Flash, 2026-12-03, reproduced on the pinned nightly
   > `6905905bb`): the harness's own `#[test]` functions expand `cfg(test)`
   > **inside attribute-macro context**, where rustc checks cfg names against
   > **only the explicitly passed `--check-cfg` values**. Without the extra
   > flag the mandated line above fails with
   > `error: unexpected cfg condition name: test` under `-D warnings`.
   > `#[test]` is unavoidable — a `rustc --test` run with no `#[test]`
   > functions is a **vacuous 0-test harness**, which §5.4 item 7 forbids.
   > The flag is **additive** and **harness-side only**: the §5.2 `std`-build
   > side is unaffected, because no `#[test]` expansion occurs in a non-test
   > `build-std` build (`cfg_select!` is a bang macro expanded by rustc
   > itself, so its cfgs are checked normally).
3. It provides a **fake kernel** whose `mmap`/`munmap` enforce the **live**
   rules: page-aligned base, monotonically advancing high-water mark that
   never moves back, exact-length-only unmap, the per-mapping byte cap, the
   live-page budget, the VMA cap, the window bound, and the no-address-reuse
   rule.
4. The fake's rules must be a **literal transcription** of `mmpolicy`'s, with
   **`mmpolicy/src/lib.rs:line` anchors in the comments**, and the constants
   must be **re-read from the tree** and listed in the report. (The
   alternative — a path dependency on `mmpolicy` — would pull the kernel-side
   policy crate into the PAL workspace and change the fixture's dependency
   graph; it is the author's call, but if chosen it must not change the
   **default** fixture build.)
5. It is **committed** and run by **one command** from `user/stdpal/`.
6. It is **not** wired into `cargo xtask check` — that gate must stay
   independent of the pinned nightly's `rust-src`.
7. It is **non-vacuous**: the report must show a **mutation sweep** turning
   the harness **red** each time. The sweep's **minimum** set is:
   1. **bind the fake to the non-harness arm** — compile the exact file
      *without* `--cfg reemplazo_harness` (or with the cfg but with the
      harness symbol unbound). The harness must fail **loudly** (a fault or a
      link error), never silently pass;
   2. **round down** instead of up in the length function;
   3. **drop the alignment check** (serve `align > 4096` instead of refusing);
   4. **unmap with the wrong length** (the exact-size convention, §4.3);
   5. **ignore the `munmap` result** (swallow the failed unmap instead of
      aborting);
   6. **return a non-null pointer for a zero size**;
   7. **`realloc` with `new_size == 0`** — the PAL must return **null** and
      leave the old block **live and byte-identical** (and the live-page
      count unchanged). This is a distinct contract case from the ordinary
      grow/shrink paths: upstream's `GlobalAlloc::realloc` requires
      `new_size > 0` (`library/core/src/alloc/global.rs:301`) and upstream's
      `System::shrink` never forwards a zero `new_size` to the PAL
      (`library/std/src/alloc.rs:282-287`), so the PAL's behaviour there is
      **defensive** — a PAL that called `mmap(page_round(0))` would get
      `EINVAL` → null → the old block intact, which is correct, but only
      because the null propagates. The harness must pin that null and the
      untouched old block; the mutation is a PAL that returns a fresh pointer
      or frees the old block.
8. **The harness must pin the abort's shape.** The refusal path must
   **not unwind** (§4.3): the test must observe a **non-unwinding** abort
   (`SIGABRT` / `SIGILL` / the process's exit), and must **fail** if the
   refusal instead unwinds as a panic. A harness that catches the unwinding
   panic as "the expected failure" is vacuous on this point.
9. **The harness must pin the length convention.** For `size = 1`, `4095`,
   `4096`, `4097` and the cap, the fake must record a `requested_len` equal
   to the **page-rounded** length (§4.3), and `dealloc` must unmap **that**
   value — never the exact byte count.

### 5.5 The operator-only lanes (the author runs **none**)

- `cargo xtask smoke-user` → **0** (the **36-marker** chain). The count is
  **36** today — B3 landed (`8cf4ae5`) and grew the chain **35 → 36** with
  `USER_WINDOW_OK` between `USER_SURFACE_OK` and `USER_NET_OK`
  (`xtask/src/main.rs:888-938`; the marker at `:929`). **D4's own expected
  delta is zero: the chain must be 36 before and after D4 — D4 adds no
  marker.** (D4 is a host-proved allocator plus a link proof; the *ring-3*
  allocator proof is not D4's gate, so a new marker would be a scope
  expansion.) D4 touches no kernel file, so this is a **regression** gate.
  The author must **re-read the count from `xtask/src/main.rs` at
  implementation time** and report the number it actually ran against — the
  chain is the operator's to grow, and a stale count in this packet must not
  become a stale gate.

  > **What "36" counts.** The marker vector holds **37** entries, because
  > B2b's install proof contributes the **log line** `gfx: ring-3 compositor
  > installed` alongside the 36 milestone markers. The repository's own
  > convention — `docs/agent-briefs/18-ual5-b3-ring3-proof.md`'s status line
  > and `docs/agent-briefs/00-current-state.md`'s "Landed and lane-verified
  > since the last snapshot" paragraph — counts the **36** milestones and
  > quotes the `gfx:` line separately. Quote the number the **repository**
  > uses (36), and if the vector's length is quoted at all, quote both
  > (37 entries / 36 milestones), so the gate is not read as stale.
- `cargo xtask stdhello-test` → **0** (the ALLOC_P0 lane). Also a regression
  gate.
- Optionally: the operator may try to **execute** the `std`-linked binary in
  ring 3. **If it does not run, that is expected** (D4 is not a runtime
  stage). Record the exact failure verbatim.

## 6. The reviewer's attack list

1. **The `munmap` length must be byte-identical to the `mmap` request, and
   that length is the page-rounded one.** Reconstruct the length function in
   both `alloc` and `dealloc` and prove
   they agree for `size = 1`, `4095`, `4096`, `4097` and the cap. A divergence
   → `EINVAL` → a leaked mapping and a wrong live-page count. The harness must
   assert that the fake kernel's live-page count returns to its baseline.
   **The convention is the rounded one** (§4.3): the fake records a
   `requested_len` equal to `page_round(size)`, and `dealloc` unmaps **that**
   value. The **exact-size** reading is a finding, not an alternative.
2. **The alignment claim.** For every `align` in `{1,2,4,8,16,32,64,128,256,512,1024,2048,4096}`,
   the returned pointer must satisfy `ptr % align == 0`. For `align > 4096`,
   the allocator must return **null**, not an under-aligned pointer. **An
   under-aligned pointer is an F1** — it is silent UB.
3. **The zero-size case.** `GlobalAlloc::alloc` with `size == 0` is UB
   (`library/core/src/alloc/global.rs:196-198`), and `imp::alloc` is reachable
   with a zero size through `__rdl_alloc`
   (`library/std/src/alloc.rs:474-481`). The PAL must return **null**, never a
   dangling pointer, and the harness must pin it.
4. **The `realloc` failure path.** Force an allocation failure in the middle
   of a `realloc`: the old block's contents and the live-page count must be
   **unchanged** (`library/core/src/alloc/global.rs:288-290`).
5. **The `realloc` in-place trap.** If the implementation returns the same
   pointer for a shrink, then `dealloc` with the **new** layout computes a
   different length → `munmap` with the wrong length → `EINVAL` → a leak.
   Either there is no in-place shrink, or it is restricted to
   `mapping_len(new) == mapping_len(old)` **and** the rounded convention holds
   (§4.4). The reviewer must find the shrink
   case and prove the accounting closes.
6. **The `realloc` with `new_size == 0`.** A distinct contract case from the
   ordinary grow/shrink paths: upstream requires `new_size > 0`
   (`library/core/src/alloc/global.rs:301`) and upstream's `System::shrink`
   never forwards a zero `new_size` to the PAL
   (`library/std/src/alloc.rs:282-287`). The PAL's behaviour there is
   therefore **defensive**, and it must be: return **null**, leave the old
   block **live and byte-identical**, and leave the live-page count unchanged.
   A PAL that maps `page_round(0)` (which the kernel answers `EINVAL`) and
   propagates the null is correct; a PAL that frees the old block, or that
   returns a fresh pointer, is a finding.
7. **The `realloc` peak.** `realloc` that maps before unmapping holds **two**
   mappings at once. Check that the **peak** live pages (old + new, plus the
   loader's charge) is under the post-D1 `MAX_LIVE_PAGES` and the kernel's
   `MAX_USER_PAGES`. If it is not, the allocator must fail loudly instead of
   silently exceeding.
8. **The `alloc_zeroed` shortcut.** The kernel's `mmap` returns **zeroed**
   pages (`kernel/src/userland/mm.rs:528`), so `alloc_zeroed` may be `alloc` —
   but the harness must prove the bytes are zero, and the doc comment must
   state that the guarantee comes from the kernel. If the PAL ever stops
   relying on it, it must zero explicitly.
9. **A failed `munmap` is fatal, not ignored — and the fatal is
   non-unwinding.** It means the accounting is
   already wrong. Check the PAL aborts (the `user/stdhello` precedent,
   `user/stdhello/src/main.rs:88-90`), and check that the abort **does not
   unwind**: upstream's contract says unwinding out of a global allocator is
   UB (`library/core/src/alloc/global.rs:158-160`), and on the host harness
   an unwinding "fatal" would unwind out of `alloc` instead of halting. The
   abort must be `core::intrinsics::abort()` or `crate::process::abort()`,
   **never `panic!`**, and it must not allocate.
10. **The window exhaustion.** The high-water mark **never moves back**
    (`mmpolicy/src/lib.rs:1241-1262`), so the **cumulative** mapped bytes over
    the process lifetime are bounded by the 1 MiB window, not by the live-page
    budget. Construct an allocate/free loop and show where it stops — and that
    the stop is a **loud** `ENOMEM` → null → abort, not a silent success and
    not a hang.
11. **The 16-VMA limit.** Show that the **peak number of simultaneously live
    mappings** (including `realloc`'s peak) stays under `MAX_LIVE_VMAS` minus
    the loader/stack VMAs, and that hitting the cap is `ENOMEM` → null →
    abort.
12. **The harness must not be vacuous.** Mutate the PAL (bind the fake to the
    non-harness arm, round down instead of
    up, drop the alignment check, unmap with the wrong length, ignore the
    `munmap` result, return a non-null pointer for a zero size, mishandle
    `realloc` with `new_size == 0`) and confirm the harness goes **red** each
    time. A harness
    that stays green under mutation is an F2.
13. **The `unsafe`/lint envelope.** `library/std/src/sys/alloc/mod.rs:1` is
    `#![forbid(unsafe_op_in_unsafe_fn)]`, and the lint level is inherited by
    the child module. The harness must compile the generated file with
    `-D warnings` **and** with the inherited denial. Every `unsafe` block
    must carry a `// SAFETY:` comment that states the invariant.
14. **The patch must be pinned to the pristine tree** and must apply **after**
    `0001`–`0004`, in that order; the identity quadruple must be
    `0 / 0 / 1 / 0`; a forward `git apply --check` against a **modified** tree
    must fail.
15. **Nothing else moved.** The patch must not touch a file outside
    `sys/alloc/`; the live ABI must be unchanged (`0..=39`); `kernel/**`,
    `mmpolicy/**`, `userlib/**` and `docs/syscall-abi.md` must be untouched by
    the diff; the repository's `cargo xtask check` must stay green.
16. **The ISA ceiling**: the linked artifact must contain no SSE4+/AVX
    instructions (`user/stdpal/scan_isa.py` — the gate, not the subject).
17. **The honesty of the capability claim.** The report must say plainly that
    alignments above 4096 are **not served** (if Option 1 is chosen) and that
    this is a **known gap** with the planned fix (the proposed
    `mem_map_aligned`, **51** under D-15's reserved block — the operator's
    working-tree ledger, `docs/agent-briefs/91-decisions-ledger.md:204-268`).
    A
    report that claims "arbitrary alignment" without the qualifier is an F2.
18. **The syscall path and its seam.** Check the PAL's own `int 0x80` sequence:
    `rax` =
    the number, `rdi`/`rsi` = the arguments, the result in `rax` as an `i64`,
    a negative result treated as an errno, and **no** dependency on the
    repository's `userlib` crate (`userlib/src/lib.rs:724-751`). Then check
    the **seam** (§1.2): the name is `reemplazo_syscall`; the cfg is
    `reemplazo_harness`; the `std` build compiles the **raw-asm arm only**
    (the symbol `reemplazo_harness_syscall` must be **absent** from the
    linked artifact); the harness compiles the **same exact file** with
    `--cfg reemplazo_harness --check-cfg=cfg(reemplazo_harness)
    --check-cfg=cfg(test)`; and the
    **only** syscall path in the file is through the seam — a second, direct
    `asm!` anywhere in `reemplazo.rs` is a finding, because it would bypass
    the fake and fault the host run.

## 7. What the operator wants in the report

1. The **measurement commands**, verbatim, with **exit codes**.
2. The **arithmetic**: the page charge per allocation class, the peak live
   pages, the peak live VMAs, the cumulative address consumption, and the
   comparison against the **post-D1** `MAX_LIVE_PAGES`,
   `MAX_PAGES_PER_MAPPING`, `MAX_LIVE_VMAS`, `MAX_WINDOW_SPAN`, and the
   kernel's `MAX_USER_PAGES` / `MAX_USER_TABLES`.
3. The **diffs**: `git diff --stat`, the full `0005` patch, the
   README/PATCHING/STD-BUILD-LOG additions, and the harness.
4. **The proof that the runaway bound bites**: the exact loop count, the
   kernel's errno, the PAL's null, and the abort, with the output.
5. The **harness output**: the test count and the test names that cover each
   invariant, plus the **mutation sweep** showing the harness going red.
6. The **patch identity quadruple**: `0 / 0 / 1 / 0`.
7. The **preparer idempotence** and the **installed-toolchain-unchanged**
   hashes.
8. **What could not be verified**: the QEMU lanes (the operator's), and
   whether the `std`-linked binary can actually be executed in ring 3 (**to
   be measured**).
9. The **alignment coverage table**: `align → served / refused (null)`.
10. The **chosen `realloc` shape** (R1 or R2) with its peak-live-pages
    consequence, and — if R2 — the in-place condition.
11. The **length convention**, stated plainly: the mapped length is
    `page_round(layout.size())`, `dealloc` unmaps that same value, and the
    fake kernel's recorded `requested_len` is the rounded length.
12. The **seam's evidence**: the seam's name and cfg, the harness's exact
    `rustc --test` line (with `--cfg reemplazo_harness`,
    `--check-cfg=cfg(reemplazo_harness)` **and** `--check-cfg=cfg(test)` — the
    last one is **mandatory**, see §5.4's note), and the proof that the `std`
    build compiled the **raw-asm arm only** — e.g. `nm`/`llvm-nm` on the
    linked artifact showing that `reemplazo_harness_syscall` is **absent**.
13. The **abort mechanism**: which non-unwinding abort the PAL uses
    (`core::intrinsics::abort()` or `crate::process::abort()`), and the
    harness evidence that the refusal path **does not unwind**.
14. The **`realloc` with `new_size == 0`** case: the PAL's return value and
    the old block's byte-identical survival.

## 8. Risks and falsifiers

- **R-D4-1 — The cumulative window, not the live-page budget, is the binding
  bound.** *Claim:* because the high-water mark never moves back
  (`mmpolicy/src/lib.rs:1241-1262`), a program that allocates and frees
  repeatedly exhausts the 1 MiB window long before the live-page budget.
  *Falsifier:* the harness drives N allocate/free cycles against the fake
  kernel and shows the live-page count returning to its baseline each cycle
  while the cumulative mapped bytes grow monotonically; the first `ENOMEM`
  arrives at the window bound, not the page bound. *Mitigation if confirmed:*
  a **separate** slice that raises `MAX_WINDOW_SPAN` or that reuses addresses
  in the kernel — **not D4**.
- **R-D4-2 — The base-recovery problem forbids `align > 4096` without a new
  syscall.** *Claim:* `dealloc(ptr, layout)` cannot reconstruct an
  over-allocated mapping's base, because the live `munmap` matches on the
  exact base and the exact originally-requested length
  (`mmpolicy/src/lib.rs:1213-1221`). *Falsifier:* a proof that `(ptr, layout)`
  uniquely determines the mapping base under the kernel's rules. *Mitigation:*
  the proposed syscall **`mem_map_aligned`** — **51** under **D-15**'s
  reserved block 40–60 (the operator's working-tree ledger,
  `docs/agent-briefs/91-decisions-ledger.md:204-268`;
  the plan's §4.2 table row already reads **51** in the working tree,
  `docs/std-port-plan.md:222` — it read **49** at `:213` in HEAD `f117668`)
  — as a separate slice that lands the kernel
  handler, the `userlib` mirror and the ABI row in one change (D-4).
- **R-D4-3 — `realloc`'s peak exceeds the budget.** *Claim:* map-new-then-
  unmap-old holds two mappings at once. *Falsifier:* the harness's
  peak-live-page assertion.
- **R-D4-4 — The `std`-linked binary cannot run in ring 3, so D4's proof is
  host-only.** *Claim:* `std`'s runtime needs more than the allocator (stdio,
  a clock, `std::rt`, the TLS destructor path — UAL-8). *Falsifier:* the
  operator runs it and it completes. **This is not a D4 failure either way;**
  it is recorded.
- **R-D4-5 — The fake kernel drifts from the real one.** *Claim:* a host fake
  can drift from `kernel/src/userland/mm.rs`. *Falsifier:* the fake is a
  literal transcription with `mmpolicy/src/lib.rs:line` anchors, its constants
  are re-read from the tree, and the reviewer re-checks them against the
  file. *Mitigation:* the `mmpolicy` path dependency (§5.4, item 4).
- **R-D4-6 — The upstream contract drifts.** *Claim:* the pinned nightly is
  fixed, so the §1.1 anchors cannot drift **without** a toolchain bump, which
  is itself a pinned, separate change. *Falsifier:* the preparer's
  toolchain-commit check failing.
- **R-D4-7 — A `std` build pulls in a second allocator expectation.** *Claim:*
  upstream's `std` may require an allocator with a stronger contract than the
  live `mmap` can serve (e.g. `alloc_zeroed` on a non-zeroed mapping, or an
  allocation larger than the per-mapping cap). *Falsifier:* the link
  acceptance and the ISA scan stay green and the diagnostic count stays at
  **0**. *Mitigation:* report it; it is not D4's to fix.

---

## Corrections to the earlier plan

Recorded because the tree disagrees with the earlier plan. The tree wins.

1. **`mem_map_aligned` is neither 46 nor 49: its settled number is 51.** The
   D4 row of the stage plan said
   "the proposed `mem_map_aligned` (46 in the plan)"
   (`docs/agent-briefs/20-std-port-s1.md:72` at HEAD `f117668`; the row is at
   `:74` in the working tree). The plan's §4.2 table put it at **49**
   (`docs/std-port-plan.md:213` at HEAD) after UAL-5's B2 renumber
   (37–55 → 40–58, `docs/agent-briefs/00-current-state.md:230-232` at HEAD;
   `:342-344` in the working tree); **46** was `fs_unlink`
   (`docs/std-port-plan.md:210` at HEAD). **D-15** has since settled the
   whole proposed block: one reserved block, **40–60**, with UAL-6 taking
   **40**/`41` and the `std` plan's block shifting **+2** (40–58 → 42–60),
   which puts **`mem_map_aligned` at 51**
   (the operator's working-tree ledger,
   `docs/agent-briefs/91-decisions-ledger.md:204-268`, the canonical table at
   `:216-238`; D-15 is **not yet committed** at HEAD `f117668`).
   **The operator's one-pass renumber has already landed in the working
   tree**: the plan's §4.2 table now reads `| 51 | mem_map_aligned |`
   (`docs/std-port-plan.md:222` in the working tree), `fs_unlink` is now
   **48** (`:219`) and **46** is `clock_sleep`; the stage plan's D4 row now
   reads "**51** in the plan, under D-15". **So both stale numbers (46 and
   49) are gone from the tree, and the number D4 records is 51.**
   **D4 still lands no syscall at all** — the number is
   recorded here only so that the separate `mem_map_aligned` slice takes
   **51** from D-15's table and not a re-derived number.
2. **"Over-allocate and trim" is not implementable against the live
   `munmap`.** The stage plan offers "the PAL does the alignment work" as the
   alternative (`docs/agent-briefs/20-std-port-s1.md:72` at HEAD `f117668`;
   `:74` in the working tree), and the plan's
   §4.2 note does the same (`docs/std-port-plan.md:226-230` at HEAD;
   `:235-239` in the working tree). The tree shows
   a partial or wrong-length unmap is `EINVAL`
   (`mmpolicy/src/lib.rs:1213-1221`;
   `kernel/src/userland/mm.rs:653-656`), so the excess can **never** be
   trimmed, and the over-allocated mapping's **base is not recoverable** from
   `(ptr, layout)`. §3.2 states the corrected option set.
3. **The D4 gate's "an over-allocation is eventually trimmed" is not
   implementable** (`docs/agent-briefs/20-std-port-s1.md:72` at HEAD; `:74` in
   the working tree). It is replaced
   by "either there is no over-allocation (Option 1), or the **whole**
   over-allocated mapping is released exactly once (Option 2)".
4. **A bound the plan does not name: the cumulative address consumption.** The
   plan's §6.3 lists the page budget and the per-mapping budget
   (`docs/std-port-plan.md:455-475` at HEAD `f117668`; `:464-484` in the
   working tree), but not the 1 MiB `MAX_WINDOW_SPAN`
   with its **never-moving** high-water mark (`mmpolicy/src/lib.rs:439`,
   `:1241-1262`), which bounds the cumulative bytes ever mapped. §4.1 adds it
   as a distinct runaway bound.
5. **The plan's §6.3 point 1 is an obligation D4 inherits.** The kernel's own
   inventory (`kernel/src/memory.rs:392-394`) must move with `mmpolicy`, or
   the process hits the kernel's `PageLimit` instead
   (`docs/std-port-plan.md:461-465` at HEAD `f117668`; §6.3 point 1 at
   `:470-474` in the working tree). D4 must re-verify it and report it.
6. **The plan's §4.1 row for `mmap`/`munmap` is correct but now
   D1-dependent.** It records "the per-process live-page budget is 64 pages"
   (`docs/std-port-plan.md:187`); after **D1** the budget changes, and D4's
   numbers are the **current** ones, to be re-read from the tree.
7. **The plan's §6.3 point 2 — "use a free list, not a bump allocator" — is
   superseded.** The plan says: *"Use a free list, not a bump allocator. The
   live `mmap` gives one bounded mapping per call and `munmap` frees it; a
   `std` program reallocates constantly, and a bump allocator would exhaust
   the live-page budget on fragmentation alone"*
   (`docs/std-port-plan.md:466-469` at HEAD `f117668`; §6.3 point 2 at
   `:475-478` in the working tree). That advice is **not implementable**
   against the live kernel: the kernel **never reuses an address** — the
   high-water mark never moves back (`mmpolicy/src/lib.rs:1241-1262`), and
   `release` never touches `self.next` — so a PAL free list cannot return a
   freed *address*; the only free list that exists is the kernel's **VMA
   slots**, and those are reused on their own (§4.1's `MAX_LIVE_VMAS` row).
   Option 1 (one mapping per allocation) therefore **is** the bump shape the
   plan warns about, and D4 must not "fix" that mid-slice by inventing a PAL
   free list: a PAL free list would either alias live mappings (UB) or need
   a kernel change to become sound. The real consequence is **not**
   fragmentation — it is **R-D4-1**, the **cumulative** 1 MiB window, which
   this packet **measures** (the allocate/free cycle count) instead of
   assuming.
