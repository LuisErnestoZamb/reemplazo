# S0 `build-std=std` diagnostics

Recorded on 2026-12-02 with `nightly-2026-11-20` (`rustc` commit
`6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`). Both builds used the established
release, `panic_abort`, and `compiler-builtins-mem` options. The BEFORE target
JSON had no `singlethread` field; the AFTER target adds only
`"singlethread": true`, as established by `probe-max-threads.sh`.

## BEFORE: installed, unmodified `rust-src`

Run from `user/stdpal/`:

```sh
cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
  -Z build-std=std,panic_abort \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json \
  > target/stdpal/logs/before.log 2>&1
```

Exit code: **101**.

The eleven diagnostics recorded in `README.md:260-282` are:

```text
error: none of the predicates in this `cfg_select` evaluated to true
  .../library/std/src/sys/alloc/mod.rs:66:1

error: none of the predicates in this `cfg_select` evaluated to true
  .../library/std/src/sys/io/error/mod.rs:1:1

error: Using no_threads implementation on a target with threads
  .../library/std/src/sys/sync/condvar/no_threads.rs:15:1
error: Using no_threads implementation on a target with threads
  .../library/std/src/sys/sync/mutex/no_threads.rs:13:1
error: Using no_threads implementation on a target with threads
  .../library/std/src/sys/sync/once/no_threads.rs:15:1
error: Using no_threads implementation on a target with threads
  .../library/std/src/sys/sync/rwlock/no_threads.rs:13:1

error[E0432]: unresolved imports `crate::sys::io::decode_error_kind`, `crate::sys::io::errno`, `crate::sys::io::format_error`, `crate::sys::io::is_interrupted`
error[E0432]: unresolved import `imp`
error[E0432]: unresolved imports `error::decode_error_kind`, `error::errno`, `error::format_error`, `error::is_interrupted`
error[E0432]: unresolved imports `super::key::Key`, `super::key::LazyKey`, `super::key::get`, `super::key::set`

error: could not compile `std` (lib) due to 11 previous errors
```

The new BEFORE run reproduced that failure. Its raw primary diagnostics and
locations (notes omitted) were:

```text
error: none of the predicates in this `cfg_select` evaluated to true
   --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/alloc/mod.rs:66:1
error: none of the predicates in this `cfg_select` evaluated to true
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/io/error/mod.rs:1:1
error: Using no_threads implementation on a target with threads
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/sync/condvar/no_threads.rs:15:1
error: Using no_threads implementation on a target with threads
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/sync/mutex/no_threads.rs:13:1
error: Using no_threads implementation on a target with threads
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/sync/once/no_threads.rs:15:1
error: Using no_threads implementation on a target with threads
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/sync/rwlock/no_threads.rs:13:1
error[E0432]: unresolved imports `crate::sys::io::decode_error_kind`, `crate::sys::io::errno`, `crate::sys::io::format_error`, `crate::sys::io::is_interrupted`
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/io/error.rs:10:15
error[E0432]: unresolved import `imp`
   --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/alloc/mod.rs:113:9
error[E0432]: unresolved imports `error::decode_error_kind`, `error::errno`, `error::format_error`, `error::is_interrupted`
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/io/mod.rs:54:17
error[E0432]: unresolved import `imp`
   --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/alloc/mod.rs:127:17
error[E0432]: unresolved imports `super::key::Key`, `super::key::LazyKey`, `super::key::get`, `super::key::set`
  --> /Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src/sys/thread_local/os.rs:1:18
error: could not compile `std` (lib) due to 11 previous errors
```

The README's condensed item 8 covers both unresolved `imp` sites. The raw log
prints the `alloc_zeroed` re-export failure at `mod.rs:127` separately; it has
the same missing-`imp` cause as `mod.rs:113`.

## AFTER: patched out-of-tree `rust-src`

Preparation:

```sh
./prepare-sysroot.sh
```

Build run from `user/stdpal/`:

```sh
env __CARGO_TESTS_ONLY_SRC_ROOT=/Users/luiszambrano/codigo/arepitas/reemplazo/user/stdpal/target/stdpal/rust-src/library \
  CARGO_TARGET_DIR=target/stdpal/after-target \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
  -Z build-std=std,panic_abort \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json \
  > target/stdpal/logs/after.log 2>&1
```

Exit code: **101**. Cargo proved the source selection with:

```text
Compiling std v0.0.0 (/Users/luiszambrano/codigo/arepitas/reemplazo/user/stdpal/target/stdpal/rust-src/library/std)
```

The actual AFTER primary diagnostics and locations (notes omitted) were:

```text
error: none of the predicates in this `cfg_select` evaluated to true
  --> target/stdpal/rust-src/library/std/src/sys/io/error/mod.rs:1:1
error[E0432]: unresolved imports `crate::sys::io::decode_error_kind`, `crate::sys::io::errno`, `crate::sys::io::format_error`, `crate::sys::io::is_interrupted`
  --> target/stdpal/rust-src/library/std/src/io/error.rs:10:15
error[E0432]: unresolved imports `error::decode_error_kind`, `error::errno`, `error::format_error`, `error::is_interrupted`
  --> target/stdpal/rust-src/library/std/src/sys/io/mod.rs:54:17
error[E0432]: unresolved imports `super::key::Key`, `super::key::LazyKey`, `super::key::get`, `super::key::set`
  --> target/stdpal/rust-src/library/std/src/sys/thread_local/os.rs:1:18
error: could not compile `std` (lib) due to 4 previous errors
```

## Difference table

| BEFORE item | AFTER state | Reason |
| --- | --- | --- |
| 1. `sys/alloc/mod.rs:66` unmatched `cfg_select` | **Cleared** | The patch adds the sole S0 `target_os = "reemplazo"` arm and module. |
| 2. `sys/io/error/mod.rs:1` unmatched `cfg_select` | Remains | S1's I/O-error backend is intentionally not implemented. |
| 3. Condvar `no_threads` refusal | **Cleared** | The probed `"singlethread": true` target field removes `target_has_threads`. |
| 4. Mutex `no_threads` refusal | **Cleared** | Same temporary single-threaded S1 target setting. |
| 5. Once `no_threads` refusal | **Cleared** | Same temporary single-threaded S1 target setting. |
| 6. Rwlock `no_threads` refusal | **Cleared** | Same temporary single-threaded S1 target setting. |
| 7. `std/src/io/error.rs` unresolved imports | Remains | The I/O-error dispatch still selects no implementation. |
| 8. `sys/alloc` unresolved `imp` imports at `:113` and `:127` | **Cleared** | The new module supplies `alloc`, `dealloc`, `realloc`, and `alloc_zeroed` with upstream signatures. |
| 9. `sys/io/mod.rs` unresolved re-exports | Remains | The I/O-error backend is still absent. |
| 10. `sys/thread_local/os.rs` unresolved key imports | Remains | TLS keys belong to S2 and are intentionally not implemented. |
| 11. Summary | **Changed** from 11 to 4 previous errors | Seven raw primary diagnostics were removed; none was added. |
| New diagnostics | **None** | Every AFTER diagnostic was present in the BEFORE failure groups. |

S0's acceptance condition is met: the patched tree does not produce the same
eleven-error list. This is not a successful `std` build, link, or runtime
proof. The always-null allocator is only an honest compile substrate; S1 must
replace it before claiming allocation or ring-3 execution.

## D2: the I/O-error PAL takes the count from 4 to 1

Recorded on 2026-12-03 with the same pinned toolchain and build options. The
BEFORE tree had only `0001-std-alloc-reemplazo-s0.patch`; the AFTER tree has
that patch plus `0002-std-io-error-reemplazo-s1.patch`. These are raw primary
diagnostics, excluding the final Cargo summary from the count.

### D2 BEFORE: allocator patch only

The preparer and build ran from `user/stdpal/` with
`CARGO_TARGET_DIR=target/stdpal/d2-baseline-target`; the complete log is
`target/stdpal/logs/d2-before.log`.

Exit code: **101**. Exact primary diagnostic list and locations (notes omitted):

```text
error: none of the predicates in this `cfg_select` evaluated to true
  --> target/stdpal/rust-src/library/std/src/sys/io/error/mod.rs:1:1
error[E0432]: unresolved imports `crate::sys::io::decode_error_kind`, `crate::sys::io::errno`, `crate::sys::io::format_error`, `crate::sys::io::is_interrupted`
  --> target/stdpal/rust-src/library/std/src/io/error.rs:10:15
error[E0432]: unresolved imports `error::decode_error_kind`, `error::errno`, `error::format_error`, `error::is_interrupted`
  --> target/stdpal/rust-src/library/std/src/sys/io/mod.rs:54:17
error[E0432]: unresolved imports `super::key::Key`, `super::key::LazyKey`, `super::key::get`, `super::key::set`
  --> target/stdpal/rust-src/library/std/src/sys/thread_local/os.rs:1:18
error: could not compile `std` (lib) due to 4 previous errors
```

### D2 AFTER: allocator and I/O-error patches

The build used the same source override and options, with
`CARGO_TARGET_DIR=target/stdpal/d2-after-target`; the complete log is
`target/stdpal/logs/d2-after.log`. Cargo selected the generated sources under
`target/stdpal/rust-src/library/std`.

Exit code: **101**. Exact primary diagnostic list and location (notes omitted):

```text
error[E0432]: unresolved imports `super::key::Key`, `super::key::LazyKey`, `super::key::get`, `super::key::set`
  --> target/stdpal/rust-src/library/std/src/sys/thread_local/os.rs:1:18
error: could not compile `std` (lib) due to 1 previous error
```

### D2 difference table

| BEFORE item | AFTER state | Reason |
| --- | --- | --- |
| `sys/io/error/mod.rs:1` unmatched `cfg_select` | **Cleared** | The `reemplazo` arm selects the new backend. |
| `std/src/io/error.rs:10` unresolved imports | **Cleared** | The backend supplies all four functions with upstream's signatures. |
| `sys/io/mod.rs:54` unresolved re-exports | **Cleared** | The selected module exports `decode_error_kind`, `errno`, `format_error`, and `is_interrupted`. |
| `sys/thread_local/os.rs:1` unresolved key imports | Remains | This is D3's disjoint TLS-key backend, deliberately not changed by D2. |
| Summary | **Changed** from 4 to 1 previous errors | Three raw primary diagnostics removed; zero added. |
| `fill_bytes` / `sys/random` diagnostics | **Absent in both runs** | D2 does not select or patch a random backend. The later errors already measured with D3 also applied are outside this slice. |

The arithmetic is **4 - 3 = 1**, not 4 → 3: the first three diagnostics have
one cause. D2 is still not a successful `std` build, link, ISA-artifact scan,
or ring-3 runtime proof. A host-only harness compiled the generated backend
and passed one test covering every errno mapping and message, unknown errnos,
initial `errno() == 0`, and always-false `is_interrupted`; that harness is not
a target-runtime claim.

## D3: the TLS backend clears its one error and reveals two random errors

Recorded on 2026-12-03 with the same pinned toolchain and build options. The
BEFORE tree had `0001` + `0002`; the AFTER tree adds only
`0003-std-thread-local-key-reemplazo-s1.patch`. These are raw primary
diagnostics, excluding the final Cargo summary from the count.

### D3 BEFORE: allocator and I/O-error patches

The preparer and build ran from `user/stdpal/` with
`CARGO_TARGET_DIR=target/stdpal/d3-baseline-target`; the complete log is
`target/stdpal/logs/d3-before.log`.

Exit code: **101**. Exact primary diagnostic list and location (notes omitted):

```text
error[E0432]: unresolved imports `super::key::Key`, `super::key::LazyKey`, `super::key::get`, `super::key::set`
   --> target/stdpal/rust-src/library/std/src/sys/thread_local/os.rs:1:18
error: could not compile `std` (lib) due to 1 previous error
```

### D3 AFTER: allocator, I/O-error, and TLS-key patches

The build used `CARGO_TARGET_DIR=target/stdpal/d3-after-target`; the complete
log is `target/stdpal/logs/d3-after.log`. Cargo selected the generated sources
under `target/stdpal/rust-src/library/std`.

Exit code: **101**. Exact primary diagnostic list and locations (notes omitted):

```text
error[E0425]: cannot find function `fill_bytes` in module `sys`
   --> target/stdpal/rust-src/library/std/src/random.rs:148:14
error[E0425]: cannot find function `fill_bytes` in this scope
   --> target/stdpal/rust-src/library/std/src/sys/random/mod.rs:121:5
error: could not compile `std` (lib) due to 2 previous errors
```

There is no TLS diagnostic, no third kind of error, and no warning in the AFTER
log. `sys/random/*` is untouched; those two diagnostics are D3b's work.

### D3 difference table

| BEFORE item | AFTER state | Reason |
| --- | --- | --- |
| `sys/thread_local/os.rs:1` unresolved `Key`, `LazyKey`, `get`, `set` | **Cleared** | The `reemplazo` dispatch arm exports exactly those four names from the new backend. |
| `std/src/random.rs:148` missing `sys::fill_bytes` | **Revealed** | Resolving the earlier TLS import lets rustc's cascade reach the previously masked random backend error. |
| `sys/random/mod.rs:121` missing local `fill_bytes` | **Revealed** | Same lifted cascade; D3 deliberately does not patch random. |
| Summary | **Changed** from 1 to 2 previous errors | The addressed TLS cause is gone; the total rises only because two pre-existing, masked errors become visible. |

The count is therefore **1 → 2**, not a regression and not a successful build.
A zero-exit build with only D3 would be an invalid measurement.

### D3 implementation and verification facts

The process-local table has **256 slots**. Each slot contains an atomic value
pointer, an atomic destructor word, and an atomic generation: 24 bytes per slot,
or **6 KiB** on x86-64, plus the global claim counter. A key carries its slot and
generation. `NEXT_SLOT.fetch_add(1)` claims each slot at most once, slots are
never reclaimed, and `LazyKey`'s CAS publishes one stable token per lazy key.
The 257th claim executes `rtabort!("out of TLS keys")`; it cannot wrap onto or
alias a live slot. `get`/`set` validate the generation and load/store the raw
pointer verbatim, including null and upstream's without-provenance sentinels
**1** and **2**.

A host-only harness compiled the exact generated module with the inherited
`unsafe_op_in_unsafe_fn` and Clippy lint envelope. Final results, all with an
explicit `x86_64-apple-darwin` host target:

- `cargo clippy --lib -- -D warnings`: exit **0**;
- null plus sentinel `1`, sentinel `2`, ordinary pointer, and repeated-`force`
  round trips: exit **0**, one test passed;
- two live keys retaining independent values across overwrites: exit **0**, one
  test passed;
- 256 successful claims followed by a caught `"out of TLS keys"` refusal on the
  257th: exit **0**, one test passed.

The target preparer ran twice after D3 with exit **0** both times. The generated
library hash was identical both times:
`96760dbdb8ebb2e869aba5b7dafe47c149a6eaeafc2f74a34b703036438aef54`
(3,787 files). The installed toolchain library hash stayed
`e5dfd30007114e0f384a05d4c807c2ce46870abbc6f11bf52f2b524dedf05d82`
(3,784 files) before and after, and the external one-file canary hash stayed
`f53fcfdeefc393326e1fde750f80c9898cc568d1129cdfc54ab205ebd694a32a`.
For `0003`, applied after `0001` and `0002`, the forward check exited **0**,
application exited **0**, the required repeated forward check exited **1**, and
reverse identity exited **0**. The live-tree `cargo xtask check` exited **0**.

These are host/build measurements, not cross-model verification. No linked
`std` artifact exists with D3 alone, so there is no new final-artifact ISA scan.
No Docker/QEMU lane or ring-3 runtime was run. The stored destructors never run
without UAL-8's thread-exit path; consequently `rt::thread_cleanup` and
`thread_local!` destructors do not run. `rt::cleanup()` is separate and is not
being discussed here. A working `thread_local!` also needs D4's allocator: the
S0 allocator returns null and upstream aborts with `"Allocation failure"`.

## D3b: the random backend takes the count from 2 to 0 and links `std`

Recorded on 2026-12-03 with the same pinned toolchain and build options. The
BEFORE tree had `0001` + `0002` + `0003`; the AFTER tree adds only
`0004-std-random-reemplazo-s1.patch`. These are raw primary diagnostics,
excluding the final Cargo summary from the count.

### D3b BEFORE: allocator, I/O-error, and TLS-key patches

The preparer exited **0**. The build ran from `user/stdpal/` with
`CARGO_TARGET_DIR=target/stdpal/d3b-baseline-target`; the complete log is
`target/stdpal/logs/d3b-before.log`.

Exit code: **101**. Exact primary diagnostic list and locations (notes omitted):

```text
error[E0425]: cannot find function `fill_bytes` in module `sys`
   --> target/stdpal/rust-src/library/std/src/random.rs:148:14
error[E0425]: cannot find function `fill_bytes` in this scope
   --> target/stdpal/rust-src/library/std/src/sys/random/mod.rs:121:5
error: could not compile `std` (lib) due to 2 previous errors
```

There were exactly **2** primary diagnostics and **0** warnings.

### D3b AFTER: the `reemplazo` random backend

The patch uses **Shape B**. Its `cfg_select!` arm exports both `fill_bytes` and
`hashmap_random_keys` from the new `sys/random/reemplazo.rs`, and its second
hunk adds `target_os = "reemplazo"` to the `#[cfg(not(any(...)))]` exclusion
list. Thus upstream's free `hashmap_random_keys` is not compiled for this
target: it cannot duplicate the exported name or call the deliberately
aborting `fill_bytes`.

The new backend is exactly:

```rust
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};

static NEXT_SEED: AtomicU64 = AtomicU64::new(0);

pub fn fill_bytes(_: &mut [u8]) {
    panic!("Reemplazo has no entropy source: random_bytes syscall 43 is not implemented");
}

pub fn hashmap_random_keys() -> (u64, u64) {
    let stack = 0u8;
    let stack_address = ptr::from_ref(&stack).addr() as u64;
    let sequence = NEXT_SEED.fetch_add(1, Ordering::Relaxed);
    let k1 = stack_address ^ sequence;
    let k2 = stack_address ^ sequence.wrapping_add(1);
    (k1, k2)
}
```

Its `fill_bytes` doc comment states that no OS entropy source exists, that the
proposed `random_bytes` syscall **43** after the UAL-5 renumber is future D5–D7
work, and that `panic-strategy = "abort"` makes the panic a loud abort. D3b
adds no syscall and leaves the live ABI unchanged. The panic is the one
intentional panic in the new file; it is the fail-closed mechanism, not an
error-handling shortcut.

The security-posture wording in the module is quoted verbatim:

> These keys are not cryptographically secure and are not unpredictable
> across boots. Their only purpose is to blunt hash-flooding by varying the
> hash seed; `HashMap`'s `RandomState` uses them as a seed, not as a secret.

The keys use no `Box`, `Vec`, `String`, allocator, or syscall. XOR with one
stack address preserves the difference between consecutive counter values, so
`k1 != k2`; the atomic counter makes successive pairs differ. This is only a
hash-seed staging measure, not cryptographic randomness or a defense against
an attacker who can predict the seed.

The AFTER build used:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d3b-after-target \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --target targets/x86_64-reemplazo-user.json
```

The complete log is `target/stdpal/logs/d3b-after.log`. Exit code: **0**. Exact
primary diagnostic list: **(empty)**. Count: **0**. Warnings: **0**. Cargo names
`target/stdpal/rust-src/library/std` as the `std` source and finishes the
release build successfully.

### D3b difference table

| BEFORE item | AFTER state | Reason |
| --- | --- | --- |
| `std/src/random.rs:148` missing `sys::fill_bytes` | **Cleared** | The `reemplazo` dispatch arm exports the fail-closed function. |
| `sys/random/mod.rs:121` missing local `fill_bytes` | **Cleared** | The new target is excluded from upstream's free `hashmap_random_keys`; its own backend exports both required names. |
| Summary | **Changed** from 2 previous errors to a successful build | Both raw primary diagnostics removed; zero added. |
| New diagnostics or warnings | **None** | The AFTER diagnostic and warning lists are both empty. |
| Real `std`-linked executable | **Linked** | The opt-in example below links with exit 0. |

The arithmetic is **2 - 2 = 0**, and the build exit changes **101 → 0**. This
is the measured D3b gate, not merely an inspection of the patch.

### Real `std`-linked example, ELF extents, and ISA

`examples/std-linked.rs` is opt-in, so the default `no_std` `core,alloc`
fixture is unchanged. It has `#![feature(restricted_std)]` and uses `format!`,
`String`, `Vec`, and `HashMap`. The existing `.cargo/config.toml` supplies
`[unstable] json-target-spec = true` and `-C target-cpu=x86-64`; no native CPU
feature detection is used. The package build script still supplies `user.ld`'s
layout and default `ENTRY(_start)`. The additional `examples/std-linked.ld`
overlay contains `ENTRY(main)`, so the exported Rust `main` roots the link
without changing that default fixture or requiring a `_start` stub. Reproduce
the clean build and link from `user/stdpal/` with:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d3b-std-linked-target \
  cargo +nightly-2026-11-20 rustc --release --example std-linked \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    -- -C "link-arg=-T$PWD/examples/std-linked.ld"
```

This single clean Cargo invocation built upstream `std` and linked the example.
It exited **0** with **0** primary diagnostics and **0** warnings. The artifact
is:

```text
target/stdpal/d3b-std-linked-target/x86_64-reemplazo-user/release/examples/std-linked
```

It is **46,232 bytes**, SHA-256
`a82d82ad4ec92c23f78b51911815bacbccfc80288625d6f9151a3fbd62574d05`.
It is ELF64 little-endian `ET_EXEC`, `EM_X86_64`, entry `0x8000001de0` (the
`main` symbol), with three `PT_LOAD`s plus `PT_GNU_RELRO` and `PT_GNU_STACK`. Page-rounded extents
(end exclusive) are:
| Flags | File/memory bytes | Page-rounded virtual extent | Pages |
| --- | ---: | --- | ---: |
| `R-X` | 17,509 / 17,509 | `0x8000001000..0x8000006000` | 5 |
| `R--` | 1,803 / 1,803 | `0x8000006000..0x8000007000` | 1 |
| `RW-` | 6,272 / 6,272 | `0x8000007000..0x8000009000` | 2 |
| **Total** | | | **8** |

Every `PT_LOAD` has 4,096-byte alignment. The disassembly and scan commands
were:

```sh
SYSROOT=$(rustc +nightly-2026-11-20 --print sysroot)
HOST=$(rustc +nightly-2026-11-20 --print host-tuple)
LLVM_BIN="$SYSROOT/lib/rustlib/$HOST/bin"
BIN=target/stdpal/d3b-std-linked-target/x86_64-reemplazo-user/release/examples/std-linked
"$LLVM_BIN/llvm-objdump" \
  -d --no-show-raw-insn --x86-asm-syntax=intel "$BIN" \
  > target/stdpal/d3b-evidence/std-linked.disasm
python3 scan_isa.py target/stdpal/d3b-evidence/std-linked.disasm
```

The scanner exited **0**:

```text
ISA_SCAN_OK instructions=4928 unique_mnemonics=87 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0
```

### The operator's independent reproduction, and what the SHA-256 does *not* pin

The operator reproduced the whole gate from the repository's own script and the
repository's own patch, in an isolated archive copy of the committed state plus
exactly this change (the copy was made its own git checkout, because
`prepare-sysroot.sh` refuses to run outside one):

| Step | Exit | Result |
| --- | ---: | --- |
| `prepare-sysroot.sh` | **0** | the four-patch series applied |
| patched-`std` build | **0** | **0** primary diagnostics, **0** warnings |
| `std`-linked example build + link | **0** | **0** errors, **0** warnings |
| `llvm-objdump` | **0** | |
| `scan_isa.py` | **0** | `ISA_SCAN_OK instructions=4928 unique_mnemonics=87 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0` |

The operator's artifact is also **46,232 bytes**, with the **same** three
`PT_LOAD` extents (5 + 1 + 2 = **8** pages, 4 KiB alignment) and the **same**
instruction count and mnemonic set. Its SHA-256 is
`492d8fa966e9f6e27ea13f4565a5142c670f29aade910ba941f65388edaebb72` — **not**
the author's `a82d82ad…`.

**The artifact is not bit-reproducible across build roots, and the difference
is fully accounted for.** Comparing the two binaries byte for byte:

| Section | Differing bytes |
| --- | ---: |
| `.text` (the code) | **0** |
| `.rodata` | **16** |
| `.data` | **0** |
| `.symtab` / `.shstrtab` / `.strtab` | 5,306 |

The `.rodata` difference is one 26-character crate-disambiguator string, and
the symbol-table difference is the *same* hash rendered into the legacy
mangled names (e.g. `Csl05Fhd4L1eG_` vs `CskLUO3VcBEn2_`). rustc derives that
hash from the crate's source identity, which includes the absolute build root,
so two builds in different directories produce different bytes. **The
executable code is identical.**

**What this means for the next slice:** D1 must size its page-cap raise from
the **page-rounded `PT_LOAD` extents** (8 pages) and from the ISA scan — both
of which **are** reproducible — and must **not** treat a SHA-256 of the linked
`std` artifact as a reproducible identity. The hash is recorded above as the
identity of *that one build*, not as a property of the port.

### D3b patch, preparer, and host verification facts

For `0004`, applied after `0001`, `0002`, and `0003` in that order, the forward
check exited **0**, application exited **0**, the required repeated forward
check exited **1**, and reverse identity exited **0**. Separate `cmp` checks
proved all six files added or changed by the three prior patches remained
byte-identical after `0004`: `sys/alloc/{mod,reemplazo}.rs`,
`sys/io/error/{mod,reemplazo}.rs`, `sys/thread_local/mod.rs`, and
`sys/thread_local/key/reemplazo.rs`.

The preparer exited **0** twice. Recursive SHA-256 hashes over sorted relative
paths, file lengths, and file contents were identical:

```text
e5dfd5450636025e430467ee9aacef2e6010d1da24119668bea1719fc6ad9e22 files=3788
```

The installed toolchain library hash was
`2a0deaf50fb71878e7721a2ec8e8be9f2522293b512e5be4562dbd672fdde4fc`
(3,784 files) both before and after. The external one-file canary directory
hash was `f45153ffe750b759898fd0fc79f6a346f21e5203ddcf3f0856cc51a70082c43b`
before and after. Thus the preparer was idempotent and neither the installed
toolchain nor the external directory changed.

A host-only harness compiled the exact generated `reemplazo.rs` with
`rustc --test -D warnings` and exited **0**: two tests passed, covering 129
successive seed pairs with distinct keys and changed pairs, plus the loud
`fill_bytes` panic and its `random_bytes syscall 43` message. This harness is
not a target-runtime test. The live-tree `cargo xtask check` exited **0**.

These are author measurements, not cross-model verification. No Docker/QEMU
lane, ring-3 execution, or real-hardware execution was run. The linked example
cannot yet perform its allocations at runtime because the S0 allocator returns
null; D4 remains necessary. `fill_bytes` intentionally aborts until the future
kernel entropy syscall exists. The 8-page ELF and clean ISA scan are link-time
facts only, not a claim that the binary has run.
