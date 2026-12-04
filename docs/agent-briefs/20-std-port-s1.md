# Stage D — the real `std` runtime (S1 … S4)

**Status:** **D2, D3 and D3b landed and verified; D1 is in flight; D4 is
next.** S0 shipped (`c794430`): a reproducible patched `rust-src` substrate,
the `singlethread` probe resolved, the diagnostics 11 → 4 with no new
diagnostic. S0's review fixes are stage A2 (the scripts' N1/N2 landed in
`18bbaf9`; the GLM re-review landed **PASS**). D2 (`60c175b`, GLM **PASS**),
D3 (`998249c`, GLM **PASS**) and D3b (`7a5628d` + `f117668`, GLM **PASS**)
took the diagnostic count **4 → 1 → 2 → 0** and the build now **exits 0**.
**D1** (the page-cap raise) is in flight — see
`26-std-d1-page-cap-raise.md` — and **D4** (the mapping-backed
`GlobalAlloc`) is gated on it; D4's packet is
`28-std-d4-mapping-allocator.md`, cross-reviewed twice with both original F2s
closed. The per-sub-stage state is tracked in
`docs/agent-briefs/00-current-state.md`.

**The proposed syscall numbers are settled by decision D-15**
(`docs/agent-briefs/91-decisions-ledger.md`), which publishes **one** reserved
block, **40–60**, with a single canonical table. UAL-6 (the ring-3 event
service) takes **40** and **41** (`gfx_event_read` / `gfx_wait_event`), so the
`std` plan's block shifted **+2** (40–58 → **42–60**). D5–D7 use the
post-renumber numbers below. **D1–D3 do not need any new syscall number**, so
they can run in parallel with the window track — D2's packet is
`22-std-d2-io-error-pal.md` and D3's is `23-std-d3-tls-key-backend.md`.

**The effective order is D2 → D3 → D3b → D1 → D4.** D1 (the page-cap raise) must
precede D4 (the allocator), but D1's *numbers* must be measured from the real
ELF — and the real ELF only exists once the `std` library compiles **and
links**. The three pure `std`-patch slices come first; all of them are
independent of B2 and of each other's kernel side (they touch disjoint patch
files, and D3 must land after D2 so the preparer's patch loop is already in
place).

**D3b was discovered by measurement, not by reading.** The operator built
the patched `std` in a scratch tree, one slice at a time, and the diagnostic
count behaves as follows: S0 alone = **4**; **+D2** = **1** (the TLS key
import); **+D3** = **2** (two `fill_bytes` errors that D3 *revealed* — rustc's
cascade masks the later errors behind the earlier ones); **+D3b** = **0**, and
the build **exits 0**. The operator has already proved, in scratch, that a
`std`-linked binary (`format!`, `String`, `Vec`, `HashMap`) links against the
patched `std` with **exit 0**, and measured its page-rounded `PT_LOAD`
extents: **8 pages** across three segments — that is D1's sizing input, and
the ISA scan found **no** SSE4+/AVX instructions.

**Goal:** a ring-3 binary linked against the **real upstream `std`** (patched,
not reimplemented) runs `format!`, allocates, grows a `Vec`, writes to stdout,
reads a file, and reports the time.

## The binding constraint (measured, not estimated)

The per-process user-page budget is **64 pages**. The current core-only ring-3
ELF charges **5 loader pages + 4 stack pages = 9 of 64**. A trivial host `std`
program maps **76 pages** of text+data, so the loader charge alone crosses the
cap.

**Therefore the page-cap raise must land BEFORE the allocator.** This is the
ordering the plan already states and the reason S1 starts with the cap.

## The four remaining diagnostics

After S0 the build reports exactly four, and each has a known landing site:

| # | Diagnostic | Landing site |
|---|---|---|
| 1 | `sys/io/error`: "none of the predicates in this cfg_select evaluated to true" | a `target_os = "reemplazo"` arm plus a `sys/io/error/reemplazo` module exporting `decode_error_kind`, `errno`, `format_error`, `is_interrupted` |
| 2-4 | `sys/thread_local/key`: `unresolved imports super::key::{Key, LazyKey, get, set}` | a `target_os = "reemplazo"` arm in the key dispatch plus a `sys/thread_local/key/reemplazo` module |

The TLS diagnostic **survives `singlethread`** because
`library/std/src/sys/thread_local/mod.rs:36-58` never consults that flag — it
selects the `os` backend, whose key submodule's own `cfg_select!` ends in
`_ => {}` and selects no backend. That is a *measured* result, not a guess.

## The sub-stages

Each is one slice, one review, one commit. The order is forced.

| Sub-stage | What lands | Gate |
|---|---|---|
| **D1** | **Raise the user-page caps.** The loader's page-rounded `PT_LOAD` extents and the 16 KiB stack are charged against the same 64 pages before the heap gets anything. Raise the per-process live-page budget and the per-mapping budget to what a `std` program actually needs, and keep the accounting exact. | The trivial `std` proxy links and runs; `mmpolicy`'s budget tests updated to the new numbers; the anonymous cap still bounds a runaway process. The packet is **`26-std-d1-page-cap-raise.md`**, and it carries the operator's **measurement**: a real `std`-linked binary for this target has **8 page-rounded `PT_LOAD` pages** across three segments (5 R+X + 1 R + 2 RW), the ISA scan finds **no** SSE4+/AVX, and the ring-3 stack is **16 KiB = 4 pages**. The packet also names the two constants that *look* alike and are not (`MAX_MAPPING_BYTES` = 256 KiB is a byte ceiling; `MAX_WINDOW_SPAN` = 1 MiB is an **address** window), and pins the surface budgets as **untouched**. |
| **D2** | **`sys/io/error/reemplazo`.** The four exported functions, mapping the kernel's errno set (`EINVAL -1`, `EFAULT -2`, `EAGAIN -11`, `ENOMEM -12`, `EPERM -13`, `EBUSY -16`, `ENOSYS -38`) onto `std::io::ErrorKind`. | **Three diagnostics gone (4 → 1)** — the three that share the one cause (the unmatched `cfg_select`, the two unresolved-import groups) clear together; a ring-3 test that provokes each errno sees the right `ErrorKind`. The packet is `22-std-d2-io-error-pal.md`. |
| **D3** | **The TLS key backend.** `sys/thread_local/key/reemplazo` with `Key`, `LazyKey`, `get`, `set`. The key path must be **truthful**: `singlethread: true` does not remove the requirement, it only moves it. | The TLS diagnostic gone (**1 → 2** after D2's 4 → 1 — D3 *reveals* the `random` backend's two errors, which the cascade had masked); the packet is `23-std-d3-tls-key-backend.md`. A working `thread_local!` additionally needs **D4** (the value is allocated with the global allocator) and the exit-time destructor needs UAL-8's thread-exit path — D3 must say so, not claim it. |
| **D3b** | **The random backend.** `sys/random/reemplazo` with `fill_bytes` (and, depending on the chosen shape, `hashmap_random_keys`). Found by **measurement**: rustc's cascade was hiding it behind the TLS error. | The last two diagnostics gone (**2 → 0**) and the build **exits 0**; the packet is `25-std-d3b-random-backend.md`. `fill_bytes` must fail **loudly** (there is no entropy syscall yet — the planned `random_bytes` is syscall **45** under D-15, a later stage); `hashmap_random_keys` must not allocate (the allocator is still the S0 stub until D4) and must not claim to be cryptographically secure. |
| **D4** | **A mapping-backed `GlobalAlloc`.** The S0 stub returns null (legal per upstream's contract: null means failure → `AllocError` → abort), but a real `std` needs an allocator. It must map and unmap through the kernel's bounded anonymous mappings, and it must honour arbitrary alignments — `mmap` is only 4 KiB-aligned, so either the PAL does the alignment work or the proposed `mem_map_aligned` (**51** in the plan, under D-15) lands first. | `Vec` grows and shrinks; the live-page budget is never exceeded; an over-allocation is eventually trimmed. |
| **D5** | **Clocks, entropy, fs seek/truncate/unlink/rename, argv/envp, aligned mapping.** The S1 syscall set — the plan's numbers, **42–51** under D-15 (they were 40–49 before UAL-6 took 40–41). Each number lands in the kernel, the `userlib` mirror and the §4 table **in the same change**. | `Instant::now`, `SystemTime::now`, `thread::sleep`, `HashMap`'s `RandomState`, `File::seek`/`set_len`, `fs::remove_file`/`rename`, `env::args` all work in a ring-3 test. |
| **D6** | **S2: threads, TLS base publication, futex.** `thread_create`/`thread_join`/`thread_exit` (**52–54**), `tls_set` (**55**), `futex_wait`/`futex_wake` (**56–57**). The scheduler must publish each thread's FS base instead of zeroing it (`kernel/src/userland/sched.rs:552` today). | A two-thread ring-3 test that exchanges data through a `Mutex` and a `Condvar`. |
| **D7** | **S3: generalised spawn, wait-any, pipes.** **58–60**. The spawn path must leave the single registered `/GIT.ELF` executable (`kernel/src/userland/spawn.rs:66`), and the argc/argv/envp startup contract that `runtime_entry` needs must be settled. | A ring-3 test spawns a second `std` binary with arguments and an environment, pipes its output, and observes its exit status. |

## Rules for this stage

- **D5 and D6 are NOT separate work from UAL-7 and UAL-8 — they are the SAME
  work.** The syscall numbers are identical because the work is identical:
  D5's clocks are UAL-7's clocks (**42**, **43**, **44**), and D6's threads
  and TLS are UAL-8's (**52**–**57**). **Do not implement either pair twice.**
  One slice lands each set of numbers in the kernel, the `userlib` mirror,
  `docs/syscall-abi.md` and the `std` plan's table **in the same change**,
  and the two gates assert the same behaviour from the two directions. See
  `docs/agent-briefs/30-ual6-8-input-timers-threads.md`'s merge table. The
  settled order is **D5 + UAL-7 → UAL-6 → D6 + UAL-8 → D7 → UAL-9**.
- **The `std` is upstream `std`, patched.** Never reimplement `std` in the repo;
  the port lives in `user/stdpal/patches/` and the PAL modules under
  `sys/*/reemplazo`.
- **The installed toolchain is never modified.** The preparer copies
  `library/` out and patches the copy.
- **The env var is temporary.** `__CARGO_TESTS_ONLY_SRC_ROOT` is a cargo
  *test* hook. At S1, migrate to the supported route the reviewer verified: a
  custom toolchain whose sysroot contains the patched `rust-src`, so Cargo's
  default path picks it up with no env var.
- **Never build with `-C target-cpu=native`.** The target's ISA ceiling is
  SSSE3; the baseline is x86-64-v1, and `std` is built with the pinned
  nightly for the custom target.
- **Every new syscall number lands in three places at once** or the drift
  guard fails the build.
- **A `std` program must not exceed the RAM budget.** 2.9 GB on the target,
  and the page accounting is per process, not per machine.

## The build command (from `user/stdpal/`)

```
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
    CARGO_TARGET_DIR=target/stdpal/<dir> \
    cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
      -Z build-std=std,panic_abort \
      -Z build-std-features=compiler-builtins-mem \
      --target targets/x86_64-reemplazo-user.json
```

The build is expected to **fail** while diagnostics remain: the diagnostic
count is the progress metric, and it must go **down**, never sideways.

## The plan

`docs/std-port-plan.md` is the authoritative plan: the 11 original errors
verbatim, the PAL inventory, the proposed numbers (now **42–60** under
decision **D-15** — the plan's original 37–55 moved by **+3** when UAL-5's B2
took 37–39, and by a further **+2** when UAL-6 took 40–41; the **+2** move is
recorded in the plan and in the decisions ledger), the memory budget, the S0–S4
stages, and the ranked risks with falsifiers. Read §4, §6 and §9 before
starting a sub-stage.

**The numbering is a hard coupling.** The **live** ABI ends at 39
(`docs/syscall-abi.md`'s title and §10's live `Numbers` row); the next free
number is **40**; and the **proposed** block is **42–60** with UAL-6's **40** /
**41** in front of it, all in the D-15 table. Check `docs/syscall-abi.md` and
the plan's §4.2 table against the D-15 table before you trust either. A slice
that lands one of these numbers must add it to `kernel/src/userland/syscall.rs`,
`userlib/src/lib.rs` and `docs/syscall-abi.md` **together**, and the ABI guard
then pins the three.

## Verification

`cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask`, plus a
new ring-3 lane for the `std` program (there is already a `stdhello-test`
lane — model the new one on it). The operator owns the Docker/QEMU lanes.
