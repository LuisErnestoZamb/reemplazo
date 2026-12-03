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
