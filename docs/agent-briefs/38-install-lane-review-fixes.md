# 38 — The install lane's review fixes: the push path must fit the heap, the collector must see every halt

**Stage:** a **surgical review-fix slice** on top of the landed install-lane slice.
**Author:** Kimi K3.1 Pro. **Reviewer:** a model that is not Kimi.
**Status:** open — the packet is written, the slice is not started.
**Depends on:** nothing (the five commits it fixes are all landed).
**Touches the exclusive Docker/QEMU lanes?** The host gates do not; the
**runtime** proof does (see §7).

---

## 0. What this slice is

The install-lane slice — five commits, all landed:

| Commit | Subject |
|---|---|
| `b8c002d` | build: raise the push pack cap to 8 MiB (the measured pack is 2,100,572 B) |
| `8b516c2` | build: give the install lane a 300 s budget against the measured breakdown |
| `2d3eab8` | test(mmpolicy): pin the page-rounding clause (the two surviving mutants) |
| `edf38a9` | build: fail the lane fast on a guest `FATAL:` instead of waiting out the budget |
| `3f8da09` | build: keep the push mock's capture ceiling above the kernel's pack cap |

— was cross-reviewed by **MiniMax-M3.1-Flash**, which returned
**PASS-WITH-FIXES — 0 F1, 3 F2, 4 F3**. The full review is at
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-install-lane.md`
(≈700 lines). **Read it — it is the specification.** This packet restates the
findings, adds the operator's decision (**D-25**, §4.2) and fixes the packet's
own scope.

The three F2s:

- **F2-1** — the lane collector aborts only on a line that **starts** with
  `FATAL:`. The kernel also halts with `PANIC:`, `syscall: exit(` and
  `tcp: connect rejected`; each of those burns the whole lane budget (300 s)
  before the lane reports anything.
- **F2-2** — the 8 MiB push-pack cap is **unreachable**: the pack is written
  *into* the request buffer, so the path holds **two** pack-sized allocations
  against a **fixed 16 MiB** kernel heap. At the cap the path needs
  ≈16.78 MiB > 16,777,216 B, so the boundary symptom is
  `"request allocation refused"`, not the intended `PackTooLarge`.
- **F2-3** — the guard that `3f8da09` exists to provide is **vacuous**: the
  host mock compares its capture ceiling against a **duplicated literal**
  (`xtask/src/mocks.rs:563`), not against the kernel's constant. Raising both
  caps to 16 MiB left the suite green.

---

## 1. Scope — the files you may touch

| File | What changes |
|---|---|
| `xtask/src/main.rs` | **F2-1** (the halt prefixes) and **F3-2** (mid-line halts), **F3-3** (the FAIL message) |
| `xtask/src/mocks.rs` | **F2-3** (the shared constant) and **F3-4** (the comment's scope) |
| `kernel/src/git_push.rs` | **F2-2** (the pack path) and the stale comments |
| `kernel/src/git_store.rs` | the cap constant's home, the stale comments, the measurement figure (**F3-1**) |
| `kernel/src/heap.rs` | publish `HEAP_BYTES` so the cap can be derived from it |
| `net/src/http.rs` | a **head-only** POST builder, if the chosen design needs one (§4.3) |
| `git-pack/src/write.rs` | a **fallible** append, if the chosen design needs one (§4.3) |
| `mmpolicy/src/lib.rs` | the **shared** cap constant, if it lives there (§5) |

**Files you must NOT touch:** `kernel/src/userland/**`, `kernel/src/gfx/**`,
`kernel/src/netstack.rs`, `kernel/src/main.rs`, `kernel/src/sched.rs`,
`xtask/src/build.rs` (**another agent is editing it right now**),
`xtask/src/abi.rs`, `user/**`, `userlib/**`, `docs/syscall-abi.md`,
`docs/roadmap.md`, `docs/agent-briefs/00-current-state.md`,
`docs/agent-briefs/91-decisions-ledger.md`, `AGENTS.md`,
`.cargo/config.toml`.

---

## 2. F2-1 — the collector must recognise the kernel's real halt emissions

**The rule today** (`xtask/src/main.rs:2361`):

```rust
if line.starts_with("FATAL:") {
    collected.push(line.clone());
    return Err(line);
}
```

**The four real halt prefixes** (each verified in the review against the live
tree):

| Prefix | Emitted by | Meaning |
|---|---|---|
| `FATAL:` | the kernel's `fatal()` helpers everywhere | a deliberate, diagnosed failure |
| `PANIC:` | `kernel/src/main.rs:1000` (`#[panic_handler]`) | **the OOM signature** — `kernel/src/heap.rs:24-30` documents that a failed allocation reaches the panic handler |
| `syscall: exit(` | `kernel/src/userland/syscall.rs:212` | `sys_exit` always halts (the `EXIT_HOOK` path is dead — `set_exit_hook` is never called) |
| `tcp: connect rejected` | `kernel/src/netstack.rs:962` | a refused connect |

**The fix** — a named constant and a token test (this also closes **F3-2**,
the mid-line halt):

```rust
/// The halt emissions the kernel and the ring-3 apps actually produce.
/// `PANIC:` is the OOM signature (`kernel/src/heap.rs`); `syscall: exit(`
/// and `tcp: connect rejected` are the two other halt paths the review
/// found. A **token** test (not a line-prefix test) also catches a halt that
/// lands mid-line — the shell's prompt (`kernel/src/shell.rs:154`) and the
/// ring-3 write (`kernel/src/userland/syscall.rs:205`) both print without a
/// newline. `EXC:` is deliberately absent: the plain smoke lane prints
/// `smoke| EXC: breakpoint at rip=… — resumed cleanly` legitimately.
const HALT_TOKENS: [&str; 4] = [
    "FATAL:",
    "PANIC:",
    "syscall:",
    "tcp:",
];
```

The exact shape is yours, but it must satisfy all of these:

1. It catches a **token** (a whitespace-delimited word), not a mere substring:
   `USER_FAULT:` must **not** match `FATAL:`, and
   `diagnostic: the words FATAL: and EXC: are quoted here` must **not** match
   either — the existing test
   `marker_wait_embedded_fatal_text_does_not_trip_halt`
   (`xtask/src/main.rs:2568-2589`) pins exactly that scenario and **must stay
   green**. The review notes the repository never emits a real `FATAL:` in the
   middle of a line, so a *token* test is the conservative choice: split the
   line on whitespace and compare the token.
2. It catches each of the **four** prefixes.
3. It catches a halt that lands **mid-line** (after the shell's prompt, or
   after a ring-3 `USER_NET_OK polls=3`).
4. It does **not** trip on `EXC:` (the plain smoke lane's legitimate
   breakpoint line).
5. The doc comment at `xtask/src/main.rs:2333` must stop claiming *"Every
   kernel and ring-3 halt line starts with `FATAL:`"* — that claim is false.
   List the real prefixes instead.

**One host test per prefix**, plus the mid-line case, plus the two negative
cases above. The reviewer reproduced the miss with scratch probes; your tests
must be at least as strong.

---

## 3. F2-2 — the push path must fit the kernel heap it runs in

### 3.1 The facts (all verified in the review)

| Allocation | Size | Source |
|---|---|---|
| `request` (holds the **pack**) | `REQUEST_CAP` = 8,389,632 B **reserved up front** (2,049 × 4 KiB frames) | `kernel/src/git_push.rs:101,175` |
| `wire` (the HTTP envelope copy) | `request.len() + 1024` ≈ 2,102,180 B at today's pack | `kernel/src/git_push.rs:203-208,239` |
| per-object compressed buffer | transient, ≤ ~250 KiB here | `git-pack/src/write.rs:180` |

- There are **two** pack-sized allocations, not three.
- The binding constraint is the kernel's **fixed 16 MiB** heap
  (`kernel/src/heap.rs:44`, `HEAP_BYTES = 16 << 20` = 16,777,216 B = 4,096
  frames) — **not** the target's 2.9 GB of RAM.
- The up-front reservation is **51 % of the entire heap as a single contiguous
  run**; the POST copy adds another ≈2.1 MiB ⇒ **≈62.6 %** of the heap live at
  the peak.
- At the 8 MiB cap the path needs ≈**16.78 MiB > 16,777,216 B** ⇒ the cap is
  **not reachable**, and the failure is the misleading
  `"request allocation refused"` instead of the self-diagnosing
  `PackTooLarge` that `b8c002d` deliberately added.
- The pack is written into `request` by
  `crate::git_store::write_push_pack(drive, &mut request, &plan)`
  (`kernel/src/git_store.rs:940`) through `git_pack::PackWriter`, whose
  appends are `Vec::extend_from_slice` (`git-pack/src/write.rs:153,196,234`) —
  **an OOM there panics**, it does not return an error.

### 3.2 The decision (**D-25**, binding — do not relitigate)

1. **The heap does not grow to accommodate the feature.** The 16 MiB heap is a
   deliberate, documented choice; a feature must fit the budget it was given.
2. **Remove the second copy.** The POST **head** is small (≈200 B) and is
   built separately; the head and the body are then sent as **two writes on
   one TCP connection**. If `net::http` has no head-only builder, **add one** —
   do **not** hand-roll the HTTP format outside `net::http`.
3. **Do not reserve the whole cap for a small pack.** The request buffer's
   capacity must be close to what it uses, and every growth must be a
   **checked** `try_reserve` so an OOM is a clean error, **never a panic**.
4. **The cap must be reachable and derived.** `PUSH_PACK_CAP` must be tied to
   `HEAP_BYTES` by a compile-time assertion, so the two cannot drift and the
   cap's boundary case produces the **intended refusal**, not an OOM panic.
5. **One shared constant, imported by both sides** (D-12: host-testable
   kernel-side policy belongs in `mmpolicy`). The host test must compare the
   push mock's capture ceiling against that **shared** constant — not against
   a hardcoded literal, which is what made the guard vacuous.
6. **The stale comments must be corrected** (§3.5).

### 3.3 The two admissible designs — pick one and justify it

**Design A — one buffer, exactly reserved, no growth copy.** Keep the pack in
one `Vec`, remove the HTTP envelope copy, and make the buffer's capacity an
**upper bound** on the pack so the writer never grows it (a growth would need
the old and the new block live at once). The upper bound can come from the
sum of the loose objects' stored sizes (the compressed-on-disk sizes, which
bound the pack) plus per-object slack, or from any other bound you can
justify. The reservation is a `try_reserve_exact` ⇒ a clean error on failure.
The cap stays the heap-derived bound.

**Design B — stream the pack; never hold it.** Send the head, then the command
pkt-lines, then the pack **object by object** into a bounded scratch buffer
(the kernel already has a bounded `SCRATCH` for the loose objects), enforcing
the cap as bytes are produced. The peak becomes one object (≤ ~250 KiB today)
instead of a pack-sized buffer, and the cap becomes a **protocol** bound rather
than a memory bound. This needs `git-pack`'s writer to append to a **fallible
sink** rather than to a `&mut Vec<u8>` — a real API change to a shared crate,
with host tests.

**Both are acceptable. Choose one, and say in the commit body why.** If you
choose B, the `git-pack` change must keep the crate's contract (`no_std`,
`alloc` only, no new dependency) and its existing host tests green.

Whatever you choose:

- **No OOM may panic.** If the buffer can still grow, the growth must go
  through a fallible reserve that returns an error, and the error must reach
  the caller as a clean `Err`, not a `PANIC:`.
- **The cap must be reachable.** At the cap, the path must produce the
  **intended refusal** (`PackTooLarge` / the cap's own diagnostic) and not an
  allocation failure. Prove it with a test or a mutation (§8).
- **The cap must be derived from the heap.** A compile-time assertion, e.g.
  `const _: () = assert!(PACK_CAP + HEAD + SLACK <= crate::heap::HEAP_BYTES);`
  (publish `HEAP_BYTES` as `pub(crate)`), or a cap that is literally
  `HEAP_BYTES / N`. **State the arithmetic** in the commit body: the cap, the
  peak at the cap, and the heap's headroom.

**Do not lower the cap below what the repository actually needs** without
saying so: today's measured pack is **2,100,572 B** (§3.5) and the graph
grows as the repository grows. If your design forces a smaller cap, report the
new number and the growth headroom it buys, and **say what happens when the
repository outgrows it**.

### 3.4 The measurement obligation

Your commit body must carry a table like this, with **measured** numbers (a
host measurement is acceptable for the buffer sizes; the *runtime* peak is the
operator's lane):

| Quantity | Value |
|---|---|
| the pack's measured size today | 2,100,572 B |
| the cap (and how it is derived from `HEAP_BYTES`) | … |
| the up-front reservation | … |
| the peak heap live at the cap | … |
| the heap's headroom at that peak | … |
| the failure at the cap | the **intended** refusal (name it) |

### 3.5 The comments to correct

- `kernel/src/git_push.rs:48-52` — *"Peak heap has three pack-sized copies …
  ≈ 24 MiB at the 8 MiB cap, ≈ 0.8% of the target's 2.9 GB RAM"*. Wrong
  twice: there are **two** copies, and the denominator is the **16 MiB kernel
  heap**, not the target's RAM. Rewrite it against your measured design.
- `kernel/src/git_store.rs:97-102` — the same measurement, plus the stale
  figure (**F3-1**, below) and the claim that the cap *"leaves room for
  repository growth"*, which must be restated against the real headroom.

---

## 4. F2-3 — one shared cap constant

Today (`xtask/src/mocks.rs:561-568`):

```rust
#[test]
fn push_capture_cap_stays_above_kernel_pack_cap() {
    const KERNEL_PUSH_PACK_CAP: usize = 8 * 1024 * 1024;   // ← a copy
    const { assert!(PUSH_CAPTURE_CAP > KERNEL_PUSH_PACK_CAP); }
    assert_eq!(PUSH_CAPTURE_CAP, 9 * 1024 * 1024);
}
```

The kernel's constant lives in a `no_std`, `x86_64-unknown-none`-only crate,
so the test pins the *number*, not the *relationship*. The review proved the
vacuity: raising **both** caps to 16 MiB left the suite green.

**The fix.** Put the cap in a crate that **both** sides import, and make the
mock's ceiling a **derived** value:

- The natural home is `mmpolicy` (**D-12**: host-testable kernel-side policy
  belongs there) — it is `#![no_std]`, `#![forbid(unsafe_code)]`, no
  dependencies, and both the kernel and `xtask` can depend on it. `xtask` does
  **not** depend on it today; add it as a path dependency (no new external
  crate enters the tree).
- If you judge `mmpolicy` the wrong home (it is the *memory* policy crate, and
  a git-pack cap is not memory policy), then put it in `git-pack` — which
  `xtask` **already** depends on (`xtask/Cargo.toml:37`) and which the kernel
  already depends on (`kernel/Cargo.toml:28`) — and **say why** in the commit
  body. Either way: **one** constant, imported by **both** sides.

Then:

- `PUSH_CAPTURE_CAP` must be **derived** from the shared constant (e.g.
  `shared + 1 MiB`), never a second literal.
- The host test must compare the **mock's ceiling** against the **shared
  constant**, and it must be **non-vacuous**: a mutation that raises the
  shared constant above the mock's ceiling must turn the suite **red** (§8).

**F3-4, in the same file.** `xtask/src/mocks.rs:375-378`'s comment says the
9 MiB ceiling is *"deliberately above the kernel's 8 MiB `PUSH_PACK_CAP`"* —
true for the **host-QEMU** backend (`serve_chat_mock`), but the **container**
mock (`xtask/src/mocks.rs:219-227`) captures with
`nc … >> push-capture.bin` and has **no cap at all**. Say which backend the
cap belongs to, and note that the container backend is deliberately uncapped
(or give it a cap for symmetry — then the *same* shared constant must bound
it).

---

## 5. The four F3s

| F3 | Where | The fix |
|---|---|---|
| **F3-1** | `kernel/src/git_store.rs:98-99` | The committed measurement **2,101,002** is a scratch-tool artifact (`String::from_utf8_lossy` inflated binary tree objects). The true figure is **2,100,572 B**, and the overage is **3,420 B**, not 3,850. Fix the number, and make the documented re-derivation route **binary-safe** (`git cat-file --batch`, raw bytes — not `git cat-file <type>` through a `String`). |
| **F3-2** | `xtask/src/main.rs` | A genuine `FATAL:` that lands **mid-line** is missed (the shell's prompt and the ring-3 write both print without a newline). Folded into §2's token test. |
| **F3-3** | `xtask/src/main.rs:1741-1747,2239-2245` | The FAIL message says *"guest halted after {after}"* where `after` is the last **matched** marker — it can point at the wrong phase in a 27-marker chain. Print the marker count too: `"guest halted after {after} ({next_marker}/{markers.len()} markers matched): {line}"`. Cosmetic; the verdict is unaffected. |
| **F3-4** | `xtask/src/mocks.rs:375-378` | The capture cap belongs to the **host-QEMU** mock only. Folded into §4. |

---

## 6. The acceptance gate

Run these and record the **exact exit codes and counts** in the commit body:

| Gate | Expected |
|---|---|
| `cargo test -p mmpolicy` | 0 (the counts depend on what you add) |
| `cargo test -p xtask` | 0 (the baseline at `b30ae5b` is **72** bin + 8 integration) |
| `cargo test -p git-pack` | 0 (if you touched it) |
| `cargo test -p net` | 0 (if you touched it) |
| `cargo xtask check` | 0 — **if this fails because of `xtask/src/build.rs`, that is another agent's in-flight work: report it and do not touch that file** |
| `cargo fmt --all -- --check` | 0. **Never run a writing `cargo fmt` in the live tree** — other agents are editing concurrently. Use `rustfmt --edition 2024 <file>` on your own files. |
| `cargo clippy --workspace --all-targets -- -D warnings` | **101** — pre-existing: the untouched `user/hello` crate **and** the kernel's host-target `Vec`/unwinding/duplicate-`panic_impl` failures. Reproduce it on the parent and say so. **Do not fix it.** |
| `cargo clippy -p xtask --all-targets -- -D warnings` | 0 |
| `cargo clippy -p git-pack --all-targets -- -D warnings` | 0 (if you touched it) |
| `git diff --check` | 0 |
| the ISA scan + its five negative controls | unchanged (report the result) |
| `cargo xtask smoke-install` | **operator-exclusive** — you must **not** run it. Say so in the commit body. |

## 7. The runtime proof (the operator's job)

The slice's *runtime* effect — that the install lane still reaches
`GIT_PUSH_OK`, that the pack path fits the heap, and that a halt is now
detected in seconds instead of after the 300 s budget — is proven by
`cargo xtask smoke-install`, which the **operator** runs exclusively. Your
commit body must say **"no Docker/QEMU lane was run"**.

## 8. The mutation proofs (mandatory)

Run each in a scratch copy under
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/` — never
in the live tree — and record each exit code:

1. Remove one of the four halt prefixes from the rule ⇒ the prefix's host test
   goes **red**.
2. Make the token test a plain substring test ⇒ the
   `USER_FAULT:` / quoted-text test goes **red**.
3. Make the mock's capture ceiling **equal** to (or below) the shared cap ⇒
   the shared-constant test goes **red** (this is the review's proof that the
   old guard was vacuous).
4. Raise the shared cap above the mock's ceiling ⇒ the same test goes **red**.
5. If you chose Design A: make the reservation the **whole** cap again (the
   old `try_reserve_exact(REQUEST_CAP)`) ⇒ the heap-fit assertion (or its
   test) goes **red**.
6. If you chose Design A: make the writer's append **fallible-but-ignored**
   (or revert `git-pack` to `extend_from_slice`) ⇒ the no-panic test goes
   **red**.
7. If you chose Design B: make the sink ignore the cap ⇒ the cap test goes
   **red**.

## 9. The STOP conditions

**Stop and report** — do not improvise — if:

- the pack path **cannot** be made to fit the 16 MiB heap without lowering the
  cap below the repository's current need (say the number you need and the
  number you can afford);
- the `net::http` head-only builder would have to change the **wire format**
  of any existing request (the AI mock, the git fetch, the installer fetch —
  all share `net::http`);
- the mock's container backend cannot honour the shared cap without changing
  what the operator's lane captures;
- any gate outside your scope is red and the fix is not yours.

## 10. The risks

| Risk | Mitigation |
|---|---|
| The heap-fit assertion is a **compile-time** bound, but the allocator is **first-fit** — a fragmented heap can still refuse the reservation | report the *runtime* peak; the operator's lane is the proof. A clean `Err` (never a panic) is the fallback. |
| Streaming the pack (Design B) changes `git-pack`'s writer API — a shared crate the host validator also uses | keep the crate's contract; keep its host tests green; the decoder side is untouched |
| A split POST (head, then body) could break the mock | the host mock already parses `Content-Length` and reads until the body is complete (`xtask/src/mocks.rs:413-440`); the container mock's `nc` appends to a file. **Prove it** with the host test that drives a split request through the bounded reader. |
| The install lane's 300 s budget is the wall | the measured breakdown is: boot+network+fetch ≈ 55 s, checkout ≈ 34 s, store ≈ 11 s, verify ≈ 3 s, push ≈ 4 s. Keep the push phase within it and say what you measured. |
