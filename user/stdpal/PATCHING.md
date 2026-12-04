# S0 patched `rust-src` substrate

This workspace patches a disposable copy of the pinned nightly's `rust-src`.
The installed toolchain is never edited. The upstream changes are a **sorted
patch series**, applied in C-locale lexical order:

| Patch | What it adds upstream |
|---|---|
| `patches/0001-std-alloc-reemplazo-s0.patch` | the `target_os = "reemplazo"` allocator dispatch arm and its compile-only, always-allocation-failing module (**S0**) |
| `patches/0002-std-io-error-reemplazo-s1.patch` | the `target_os = "reemplazo"` arm of `sys/io/error` and the four-function `sys/io/error/reemplazo.rs` backend (**D2**) |
| `patches/0003-std-thread-local-key-reemplazo-s1.patch` | the `target_os = "reemplazo"` arm of `sys/thread_local`'s key dispatch and the process-local `sys/thread_local/key/reemplazo.rs` backend (**D3**) |
| `patches/0004-std-random-reemplazo-s1.patch` | the `target_os = "reemplazo"` arm of `sys/random` and its `sys/random/reemplazo.rs` backend — a fail-closed `fill_bytes` and an allocation-free `hashmap_random_keys` (**D3b**) |
| `patches/0005-std-alloc-reemplazo-s1.patch` | the mapping-backed `sys/alloc/reemplazo` implementation over live `mmap`/`munmap`, with the cfg-gated host syscall seam (**D4**) |

Patches `0001`–`0004` touch disjoint upstream files. `0005` deliberately layers
on the S0 `sys/alloc/reemplazo.rs` body introduced by `0001`; it changes no
other upstream file, so the sorted order is required. The series grows one
patch per `std`-port slice; the preparer itself never changed to accommodate
it.

**`0004` also edits an upstream exclusion list.** Upstream's free
`hashmap_random_keys` is gated by `#[cfg(not(any(...)))]`; `0004` adds
`target_os = "reemplazo"` to that list so the free function is **not**
compiled for this target and cannot collide with the backend's exported
`hashmap_random_keys` (nor call the deliberately aborting `fill_bytes`). That
one-line addition is the only hunk outside the new module.

The generated tree is `target/stdpal/rust-src/library/`; `target/` is ignored.
Re-running the preparer replaces that whole generated tree, so local edits under
it are intentionally discarded.

## Prepare and build

From this directory:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
  -Z build-std=std,panic_abort \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json
```

The preparer prints the absolute patched `library/` path. It checks the full
rustc commit (`6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`), copies the installed
`library/` tree into `target/`, and then applies **every** patch in the series,
each with its own independent property checks:

- a forward `git apply --check` against the pristine context must succeed;
- the patch is applied;
- a second forward `git apply --check` must now **fail**, detecting double
  application;
- `git apply --reverse --check` must succeed, identifying the expected patched
  state.

A source/patch context mismatch or a toolchain commit mismatch is fatal, and a
failure inside the patch stage removes the whole generated tree rather than
leaving a half-applied series behind. All script writes are below
`user/stdpal/target/stdpal/rust-src/`.

For an isolated Cargo output directory as used in the recorded S0 build, add:

```sh
CARGO_TARGET_DIR=target/stdpal/after-target
```

to the build's environment. `STD-BUILD-LOG.md` records the real before/after
commands, exit codes, and diagnostics.

## How this Cargo finds the patched sources

`RUST_SRC_PATH` is **not** a `build-std` override in the pinned Cargo. This was
tested with a nonexistent value: the `core,alloc` build still exited 0 and named
the installed sysroot's `core`, `alloc`, and `compiler-builtins` paths.

The pinned Cargo source (`rust-lang/cargo` commit
`f93c676e3e7ab1aee08dc95d869700f6b99a1a20`,
`src/compiler/standard_lib.rs`, function `detect_sysroot_src_path`) first reads
`__CARGO_TESTS_ONLY_SRC_ROOT`; without it, Cargo constructs
`<sysroot>/lib/rustlib/src/rust/library`. The same source joins `Cargo.toml`
directly onto the selected path, so the environment value must name the
**`library/` directory**, not its parent.

A nonexistent `__CARGO_TESTS_ONLY_SRC_ROOT=/definitely/not/a/rust-src` fails
with exit 101 and `failed to read .../Cargo.toml`. The patched build's real log
names `target/stdpal/rust-src/library/std`, proving that the out-of-tree copy is
consumed. This variable is an internal Cargo test hook, not a stable interface;
it is valid for this pinned toolchain and must be re-checked on any Cargo bump.
The upstream source consulted is:

```text
https://github.com/rust-lang/cargo/blob/f93c676e3e7ab1aee08dc95d869700f6b99a1a20/src/compiler/standard_lib.rs
```

## `target_has_threads` probe (S0 / R6)

Run:

```sh
./probe-max-threads.sh
```

The script creates same-basename target JSON variants below
`target/stdpal/max-threads-probe/` and invokes:

```sh
rustc +nightly-2026-11-20 -Zunstable-options --print cfg --target <variant.json>
```

Observed result:

```text
baseline: target_has_threads=present
max-threads=1: rejected as an unknown target-spec field
singlethread=true: target_has_threads=absent
RESULT: "singlethread": true controls target_has_threads on nightly-2026-11-20
```

Thus the plan's literal `max-threads` hypothesis is false for this rustc. The
winning field is `"singlethread": true`. An unpatched `std` build with that
field changed from eleven errors to seven: exactly the four `no_threads`
diagnostics disappeared, with no new diagnostic.

**Upstream's caveat, and this toolchain's measurement.** Upstream documents
the field as broader than a cfg switch: at
`compiler/rustc_target/src/spec/mod.rs:2139-2142` (rustc `6905905bb`) it says
the field *"affects both optimizations (e.g., atomics can be lowered to
regular operations) and is also exposed as cfg(target_has_threads)"*. On
**this** toolchain and target the optimisation half does **not** materialise:
the `target_has_atomic*` cfg sets are identical with and without the field
(checked by `probe-max-threads.sh`, which now compares the entire cfg set
minus `target_has_threads` and fails closed on any other difference), and a
`#![no_std]` probe using `fetch_add`, `compare_exchange` and `fence` at
SeqCst compiles to identical normalised disassembly with and without it — the
`lock` prefixes survive in both. The field's only observable effect here is
the `target_has_threads` cfg. That is a measurement of *this* toolchain, not
a promise about another one, and it is one more reason the field stays
temporary staging gated on S2.

The tracked target JSON now sets only this additional field for the S1
single-threaded stage. This is temporary staging, not thread support and not a
claim that synchronization or TLS is implemented. S2 must remove it when real
threads, futexes, TLS, and synchronization land.

The allocator's compile-only state now exists only as the `0001` patch's S0
baseline: applying `0005` replaces it with one mapping per nonzero allocation,
using `page_round(layout.size())` for both `mmap` and `munmap`. Page alignment
serves layout alignments through 4096; larger alignments return null because
the live whole-mapping `munmap` cannot recover and trim an over-allocated base.
Failed release aborts without unwinding, and `realloc` uses
map-new/copy-min/unmap-old. This is a host-proved allocator plus a link proof,
not a ring-3 runtime claim.

The committed D4 regression harness is deliberately **not** part of
`cargo xtask check`, because it needs the pinned nightly's generated `rust-src`.
Run its complete test and mutation gate from this directory with:

```sh
python3 alloc-harness/run.py
```

The runner prepares the source, writes current cap constants under `target/`,
compiles the exact generated `sys/alloc/reemplazo.rs` with
`--cfg reemplazo_harness`, `--check-cfg=cfg(reemplazo_harness)`, and
`--check-cfg=cfg(test)`, runs 17 tests, and then proves all seven required PAL
mutations fail. It restores the generated PAL after the sweep. The `std` build
uses the same cfg declaration through command-line `RUSTFLAGS`, never through
`.cargo/config.toml` or an upstream lint allowance.
