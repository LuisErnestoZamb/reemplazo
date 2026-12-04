# S0 `build-std=std` diagnostics

Recorded on 2026-12-02 with `nightly-2026-11-20` (`rustc` commit
`6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`). Both builds used the established
release, `panic_abort`, and `compiler-builtins-mem` options. The BEFORE target
JSON had no `singlethread` field; the AFTER target adds only
`"singlethread": true`, as established by `probe-max-threads.sh`.

## Hash methods (every digest quoted below is re-derivable)

A single ELF's SHA-256 is produced by:

```sh
BIN=target/stdpal/d3b-std-linked-target/x86_64-reemplazo-user/release/examples/std-linked
shasum -a 256 "$BIN"
```

Every generated-tree and installed-toolchain digest below uses this exact
command, with `ROOT` set to the tree's `library/` directory. It hashes regular
files only, in sorted relative-path order, with explicit path and content
lengths; it never follows symlinks or hashes the absolute build root:

```sh
ROOT=target/stdpal/rust-src/library  # or the installed library/ path
python3 - "$ROOT" <<'PY'
import hashlib
import sys
from pathlib import Path

root = Path(sys.argv[1])
files = sorted(
    (p for p in root.rglob("*") if p.is_file() and not p.is_symlink()),
    key=lambda p: p.relative_to(root).as_posix(),
)
digest = hashlib.sha256()
for path in files:
    relative = path.relative_to(root).as_posix().encode("utf-8")
    data = path.read_bytes()
    digest.update(len(relative).to_bytes(8, "big"))
    digest.update(relative)
    digest.update(len(data).to_bytes(8, "big"))
    digest.update(data)
print(f"{digest.hexdigest()} files={len(files)}")
PY
```

Earlier drafts quoted tree and transient-canary hashes without this command.
Those under-specified values are replaced below by either this reproducible
method or a file count plus a byte-for-byte comparison; no canary digest is
quoted without its content and command.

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
library tree contained **3,787 files** and compared identical both times; the
old under-specified digest is not retained. The installed toolchain library
contained **3,784 files** before and after and compared byte-identical. The
external canary contained **one file** and likewise compared byte-identical;
no transient-canary digest is quoted. For `0003`, applied after `0001` and
`0002`, the forward check exited **0**,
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

> These keys are not cryptographically secure: fixed user stack, no ASLR,
> and a counter starting at 0 make them constant/predictable across boots,
> not a secret. They exist only to blunt hash-flooding within one boot.

For a given call sequence, the keys repeat across boots on this target: the
user stack is fixed at `USER_END - USER_STACK_SIZE`
(`kernel/src/memory.rs:385-387`, `kernel/src/userland/spawn.rs:69-72`), there
is no ASLR, and the counter starts at 0. They are not a secret and are not a
defence against an attacker. The keys use no `Box`, `Vec`, `String`, allocator,
or syscall. XOR with one stack address preserves the difference between
consecutive counter values, so `k1 != k2`; the atomic counter makes successive
pairs differ within one boot. This is only a hash-seed staging measure, not
cryptographic randomness.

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

It is **46,232 bytes**. `shasum -a 256 "$BIN"` reported SHA-256
`a82d82ad4ec92c23f78b51911815bacbccfc80288625d6f9151a3fbd62574d05`
for this particular build root. It is ELF64 little-endian `ET_EXEC`,
`EM_X86_64`, entry `0x8000001de0` (the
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
./target-cfg.sh target/stdpal/d3b-evidence/target-cfg.txt
python3 scan_isa.py \
  target/stdpal/d3b-evidence/std-linked.disasm \
  target/stdpal/d3b-evidence/target-cfg.txt
```

`target-cfg.sh` uses the pinned nightly explicitly because the repository
root's `1.98.1` stable toolchain cannot run `-Zunstable-options`. Its exact
underlying command, also usable directly, is:

```sh
rustc +nightly-2026-11-20 -Zunstable-options --print cfg \
  --target targets/x86_64-reemplazo-user.json \
  -C target-cpu=x86-64 > target/stdpal/d3b-evidence/target-cfg.txt
```

The helper exited **0** and produced exactly `target_feature="fxsr"`, `"sse"`,
`"sse2"`, and `"x87"` — no BMI, LZCNT, AVX, SSE4, AES, PCLMUL, SHA, or RDRAND
feature. `llvm-objdump` exited **0**, and the two-argument scanner exited **0**:

```text
ISA_SCAN_OK instructions=4906 unique_mnemonics=86 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=9 forbidden_target_features=0 cfg_target_features=4
```

The nine reported labels are the operator-measured `rep bsf` aliases: `F3 0F
BC`/`F3 0F BD` has both a pre-BMI BSF/BSR-with-REP reading and a BMI/LZCNT
reading. The alias is accepted **only** because the mandatory cfg gate proves
the baseline target features; every one of the nine sites is also guarded by a
zero-check branch. This does not renegotiate the v1 ceiling. A `haswell` cfg,
any `bmi1`/`bmi2`/`lzcnt` feature, an unknown feature, or a missing/malformed
cfg fails closed. The old scanner's 4,928 count included 22 standalone `lock`
prefix lines emitted by LLVM; the new 4,906 count excludes prefixes while
scanning every following real mnemonic.

The committed fixture suite ran with:

```sh
python3 -m unittest discover -s user/stdpal/tests -v
```

Exit **0**, **17 tests**. It includes the combined `tzcnt` + `bmi1` refusal,
the exact Rust/Python `FORBIDDEN_OTHER` set comparison, operand-size forms,
raw-byte/prefix parsing, and every mandatory-cfg failure mode.

### Independent reproduction, negative controls, and what SHA-256 does *not* pin

The original operator reproduction used an isolated archive copy made into its
own git checkout. This F2 fix repeated the whole gate in a separate physical
`git clone`, overlaid only the scanner/test/helper/patch changes, and kept
`user/stdpal/target/` physical (not a symlink). The live tree was never used as
a build destination:

| Step | Exit | Result |
| --- | ---: | --- |
| `prepare-sysroot.sh` | **0** | the four-patch series applied |
| patched-`std` build | **0** | **0** primary diagnostics, **0** warnings |
| `std`-linked example build + link | **0** | **0** errors, **0** warnings |
| `llvm-objdump` | **0** | the real linked artifact disassembled |
| `target-cfg.sh` | **0** | exactly four baseline features |
| two-argument `scan_isa.py` | **0** | `ISA_SCAN_OK instructions=4906 unique_mnemonics=86 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=9 forbidden_target_features=0 cfg_target_features=4` |
| `python3 -m unittest discover -s tests -v` | **0** | **17 tests** |

The required negative controls were then run against that same artifact:

| Control | Exit | Output line |
| --- | ---: | --- |
| baseline cfg + `target_feature="bmi1"` | **1** | `ISA_SCAN_FAIL forbidden_mnemonics=0 forbidden_target_features=1 instructions=4906` |
| empty disassembly + valid baseline cfg | **1** | `ISA_SCAN_FAIL forbidden_mnemonics=0 forbidden_target_features=0 instructions=0` |
| real `-C target-cpu=haswell` cfg (cfg generation itself exited **0**) | **1** | `ISA_SCAN_FAIL forbidden_mnemonics=0 forbidden_target_features=11 instructions=4906` |
| **pre-fix** scanner on the real artifact | **0 — false PASS** | `ISA_SCAN_OK instructions=4928 unique_mnemonics=87 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0` |
| **pre-fix** scanner on the empty disassembly | **0 — false PASS** | `ISA_SCAN_OK instructions=0 unique_mnemonics=0 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0` |

The `bmi1` control also printed `FORBIDDEN target_feature: bmi1 (cfg line=39)`;
the `haswell` control printed eleven forbidden features, including `bmi1`,
`bmi2`, and `lzcnt`. Thus the alias cannot bypass the cfg gate, and the old
false-PASS hole is reproduced rather than inferred.

The original operator artifact was also **46,232 bytes**, with the same three
`PT_LOAD` extents (5 + 1 + 2 = **8** pages, 4 KiB alignment) and old-scanner
instruction count. `shasum -a 256 "$BIN"` gave it SHA-256
`492d8fa966e9f6e27ea13f4565a5142c670f29aade910ba941f65388edaebb72` — not the
author's `a82d82ad…`. The corrected-scanner scratch artifact is a third
identity: **46,232 bytes**, the same 8-page extents and v1 verdict, but SHA-256
`94ce9b0b0ababc6b60dec97e37c01c7bbfb52e01f8a8307c4a5cf80bbb2ff6ca`.
Three distinct full-file hashes have therefore been observed for the same
source; none is a page-cap input.

**The artifact is not bit-reproducible across build roots.** For the original
two binaries, the difference was fully accounted for by comparing them byte for
byte:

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
`std` artifact as a reproducible identity. Each hash above identifies only its
own build root, never a property of the port or an input to D1.

### D3b patch, preparer, and host verification facts

For `0004`, applied after `0001`, `0002`, and `0003` in that order, the forward
check exited **0**, application exited **0**, the required repeated forward
check exited **1**, and reverse identity exited **0**. Separate `cmp` checks
proved all six files added or changed by the three prior patches remained
byte-identical after `0004`: `sys/alloc/{mod,reemplazo}.rs`,
`sys/io/error/{mod,reemplazo}.rs`, `sys/thread_local/mod.rs`, and
`sys/thread_local/key/reemplazo.rs`.

The preparer exited **0** twice. Running the exact tree-hash command at the
top of this log before and after the second preparation produced the identical
result:

```text
7be57ad7477207c2fd8e5a11edcd18957589897e05d556c1602d1b9b85db758d files=3788
```

The same command on the installed toolchain library produced
`2a0deaf50fb71878e7721a2ec8e8be9f2522293b512e5be4562dbd672fdde4fc files=3784`
both before and after. The external canary contained **one file** and compared
byte-identical before and after; its former under-specified digest is removed.
Thus the preparer was idempotent and neither the installed toolchain nor the
external directory changed.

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

## D4: the mapping-backed allocator keeps the count at 0

Recorded on 2026-12-03 with the same pinned toolchain. All D4 build, link, and
harness measurements below were made in a fresh physical `git clone` at the
post-D1 tree, not in the killed attempt's leftover output directories. The
BEFORE source had `0001`–`0004`; AFTER adds only
`0005-std-alloc-reemplazo-s1.patch`. These counts include every line beginning
with `error` or `warning`, not merely a Cargo summary.

### D4 BEFORE: D3b's clean baseline

```sh
RUST_SRC=$(./prepare-sysroot.sh)  # 0001-0004 only
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d4-before-target \
  RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)" \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --target targets/x86_64-reemplazo-user.json
```

Exit **0**. Primary diagnostic list: **(empty)**. Warnings: **0**. Total:
**0**.

### D4 AFTER: `0005` and the raw syscall seam

```sh
RUST_SRC=$(./prepare-sysroot.sh)  # sorted 0001-0005 series
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d4-after-target \
  RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)" \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --target targets/x86_64-reemplazo-user.json
```

Exit **0**. Primary diagnostic list: **(empty)**. Warnings: **0**. Total:
**0**. The required cfg declaration reaches the `build-std` units through
`RUSTFLAGS`; no repository build-configuration file or upstream lint allowance
was needed, so STOP item 10 did not fire.

| BEFORE item | AFTER state | Reason |
| --- | --- | --- |
| Successful patched-`std` build | **Still exit 0** | The four upstream allocator signatures remain intact. |
| Diagnostics / warnings | **0 → 0** | The new module and its declared cfg introduce no diagnostic. |
| S0 allocation behavior | **Replaced** | Nonzero layouts now use distinct zero-filled mappings; alignment above one page returns null. |
| Harness symbol in target `std` | **Absent** | `reemplazo_harness` is declared but not set, selecting only `int 0x80`. |
| ABI / kernel / default fixture | **Unchanged** | D4 adds no number and touches only the upstream allocator body. |

The real opt-in link then ran with the same generated source:

```sh
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d4-std-linked-target \
  RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)" \
  cargo +nightly-2026-11-20 rustc --release --example std-linked \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    -- -C "link-arg=-T$PWD/examples/std-linked.ld"
```

Exit **0**, **0** diagnostics, **0** warnings. The artifact is
`target/stdpal/d4-std-linked-target/x86_64-reemplazo-user/release/examples/std-linked`,
**46,768 bytes** in this build root (SHA-256
`d3ee6c3e3847a25150f700e8ec1244760bcd678db0f1ca0248c9a3ddf6f0bf18`; as
before, this identifies one root and is not an accounting input).
`llvm-readobj --file-headers --program-headers` exited **0** and measured:

| Flags | File/memory bytes | Page-rounded virtual extent | Pages |
| --- | ---: | --- | ---: |
| `R-X` | 18,501 / 18,501 | `0x8000001000..0x8000006000` | 5 |
| `R--` | 1,803 / 1,803 | `0x8000006000..0x8000007000` | 1 |
| `RW-` | 6,272 / 6,272 | `0x8000007000..0x8000009000` | 2 |
| **Total** | | | **8** |

Thus D4's added code does not change D1's loader charge: 8 `PT_LOAD` pages + 4
stack pages = **12**, with three loader VMAs + one stack VMA. Entry is
`0x8000001ec0`; every `PT_LOAD` remains 4096-aligned.

`llvm-nm` exited **0**, and its output contains no
`reemplazo_harness_syscall`. The disassembly contains live `int 0x80` sites,
including the PAL path; the target build did not bind the host fake.

### D4 ISA gate and negative controls

The final artifact was disassembled and scanned with the mandatory cfg:

```sh
SYSROOT=$(rustc +nightly-2026-11-20 --print sysroot)
HOST=$(rustc +nightly-2026-11-20 --print host-tuple)
LLVM_BIN="$SYSROOT/lib/rustlib/$HOST/bin"
BIN=target/stdpal/d4-std-linked-target/x86_64-reemplazo-user/release/examples/std-linked
"$LLVM_BIN/llvm-objdump" \
  -d --no-show-raw-insn --x86-asm-syntax=intel "$BIN" \
  > target/stdpal/d4-evidence/std-linked.disasm
./target-cfg.sh target/stdpal/d4-evidence/target-cfg.txt
python3 scan_isa.py \
  target/stdpal/d4-evidence/std-linked.disasm \
  target/stdpal/d4-evidence/target-cfg.txt
```

All three commands exited **0**. Actual scanner output:

```text
ISA_SCAN_OK instructions=5211 unique_mnemonics=87 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=9 forbidden_target_features=0 cfg_target_features=4
```

The nine aliases remain the previously reviewed `F3 0F BC`/`F3 0F BD`
rep-bsf/bsr encodings, accepted only under the four-feature baseline cfg gate.
No SSE3/SSSE3, SSE4/POPCNT, AVX/AVX-512, `FORBIDDEN_OTHER`, or forbidden target
feature was found. Explicit negative controls against the same scanner and
artifact all failed closed:

| Control | Exit | Result |
| --- | ---: | --- |
| synthetic `popcnt`, `pcmpestrm`, `vmovdqa`, `palignr` | **1** | `ISA_SCAN_FAIL forbidden_mnemonics=4 forbidden_target_features=0 instructions=6` |
| empty disassembly + valid baseline cfg | **1** | `ISA_SCAN_FAIL forbidden_mnemonics=0 forbidden_target_features=0 instructions=0` |
| real disassembly + `target_feature="bmi1"` | **1** | `FORBIDDEN target_feature: bmi1`; `ISA_SCAN_FAIL forbidden_mnemonics=0 forbidden_target_features=1 instructions=5211` |

`python3 -m unittest discover -s tests -v` also exited **0** with **17/17**
scanner tests passing, including the combined alias+BMI refusal and the exact
Rust/Python forbidden-set comparison.

### D4 allocator harness: exact generated file and non-vacuity

From `user/stdpal/`, the complete committed gate is:

```sh
python3 alloc-harness/run.py
```

The runner first executes `./prepare-sysroot.sh`, re-reads the current policy,
kernel, and syscall constants, and emits them under
`target/alloc-harness/caps.rs`. The dependency-free host-only `mmpolicy` binary
`stdpal-caps` supplies the compiled table-frame cap and required inventory; any
mismatch stops the run. The generated PAL's page size and syscall declarations
must also match the live tree. The compilation host is derived from `rustc
-vV`. The runner then compiles the exact generated `sys/alloc/reemplazo.rs`,
mounted as a submodule, with this command on the measured host (exit **0**):

```sh
rustc --edition=2024 --test -D warnings \
  --cfg reemplazo_harness \
  '--check-cfg=cfg(reemplazo_harness)' \
  '--check-cfg=cfg(test)' \
  --target x86_64-apple-darwin \
  -o target/alloc-harness/alloc-harness \
  alloc-harness/harness.rs
```

The explicit edition is additive to the packet's required flags. The generated
PAL is not copied for the main proof. The harness's fake-kernel definition is
outside the PAL submodule, so its `extern "C"` declaration and the definition
do not collide. The fake enforces page-aligned monotonically advancing bases,
zero-filled pages, exact base/requested-length/mapped-length release, the
per-mapping cap, live pages, live VMAs, no address reuse, and the cumulative
window. It does not model the overlap preflight or parent-table-frame charge;
the latter is printed as `table_frame_charge=not_modelled` and is covered by the
`mmpolicy` host tests plus the compiled cap-versus-required consistency check.

The full run exited **0** with **17 passed, 0 failed**. The tests are:

```text
abort_child
acceptance_fixture_accounting
alignment_coverage_and_refusal
fake_kernel_requires_whole_exact_unmap
fatal_refusals_abort_without_unwind
length_classes_use_rounded_mmap_and_munmap
live_page_cap_is_enomem
mappings_are_distinct_and_addresses_never_reused
over_budget_abort_is_loud
per_mapping_cap_is_einval_not_enomem
realloc_failure_preserves_old_block_and_charge
realloc_grow_copy_release_and_peak
realloc_shrink_never_reuses_old_mapping
realloc_zero_is_defensive_and_preserves_old
vma_cap_is_enomem_and_slots_are_reused
window_is_the_cumulative_runaway_bound
zero_size_and_zeroed_allocation
```

`abort_child` is a no-op without its private environment variable and otherwise
runs only in a subprocess. `fatal_refusals_abort_without_unwind` requires
`SIGABRT` for a failed release, a double release, an over-cap kernel rejection,
a zero-sized release layout (`mapping_len == None`), and a null release; it
never accepts an unwinding panic. `over_budget_abort_is_loud` drives the
actual null → `handle_alloc_error` endpoint, requires `SIGABRT`, and asserts the
child's text contains `memory allocation of 1 bytes failed`. Its successful
parent-side proof prints:

```text
OVER_BUDGET errno=-12 pal=null abort=SIGABRT message=memory allocation of 1 bytes failed
```

On this 64-bit host, a valid `Layout` is capped at `isize::MAX`, so
`size + 4095` cannot overflow `usize`. The over-cap child therefore exercises
kernel `munmap` rejection, not the PAL's `mapping_len == None` branch. A
separate zero-sized-layout child reaches that branch before any syscall, and a
null-release child reaches the explicit null refusal. The null child arms a
forced-success fake `munmap` so a mutant that forwards null returns normally
instead of dying through the generic rejection path.

The runner then applies each mutation only to the disposable generated file,
recompiles it with `-D warnings`, runs the intended test by exact name, and
restores the original generated bytes in a `finally` block. Results:

| Mutation | Intended probe | Observed result |
| --- | --- | --- |
| bind the PAL to the raw non-harness arm | rounded mmap/munmap | **SIGILL** (Python return `-4`; shell 132) |
| round down | rounded mmap/munmap | exit **101**, test failed |
| drop the `align > 4096` refusal | alignment coverage | exit **101**, test failed |
| unmap exact bytes rather than rounded length | rounded mmap/munmap | **SIGABRT** (Python return `-6`; shell 134) |
| ignore a failed `munmap` | non-unwinding fatal refusals | exit **101**, child exited 0 instead of aborting |
| drop the null-release check | non-unwinding fatal refusals | exit **101**, the forced-success null-release child exited 0 instead of aborting |
| return non-null for zero size | zero-size/zeroed allocation | exit **101**, test failed |
| return a fresh pointer for `realloc(..., 0)` | zero-size `realloc` preservation | exit **101**, test failed |

Final line after the follow-up fix: `ALLOC_HARNESS_OK tests=17 mutations=8 survivors=0`.

### D4 accounting and runaway proof

The runner's cap extraction reported:

```text
CAPS page_size=4096 max_pages_per_mapping=96 max_mapping_bytes=393216 max_live_pages=96 max_live_vmas=38 max_window_span=4194304 max_table_frames_per_process=11 max_table_frames_required=11 max_user_pages=128 max_user_tables=64 nr_mmap=31 nr_munmap=32
```

The mapping length is always `page_round(size)`. For sizes **1**, **4095**, and
**4096**, both recorded requests are **4096** and the charge is **1 page**; for
**4097**, both are **8192** and the charge is **2 pages**; at
`MAX_MAPPING_BYTES = 393216`, both are **393216** and the charge is **96
pages**. One byte above the per-mapping cap reaches the fake kernel's literal
pre-rounding check and returns `EINVAL` (`-1`), not `ENOMEM`; the PAL returns
null. The separate live-page probe admits loader 12 + anonymous 84 = 96 pages,
then returns `ENOMEM` (`-12`) for one more page. The VMA probe fills four
loader/stack + two surface + 32 anonymous = 38 slots, then returns `ENOMEM`;
after release, a replacement reuses the slot but not its address.

The acceptance fixture prints:

```text
ACCOUNTING loader_pages=12 reserved_vmas=6 fixture_peak_pages=24 fixture_peak_vmas=14 cumulative_pages=12 final_pages=12
```

It holds six one-page allocations while R1 grows 8000 bytes (2 pages) to 16000
bytes (4 pages). The peak is `12 + 6 + 2 + 4 = 24` of 96 pages and
`6 reserved + 6 small + 2 old/new = 14` of 38 VMAs. The independent R1 grow test
without the six small mappings peaks at 18 pages and 8 VMAs. Failed growth
leaves the old bytes, live pages, live VMAs, high-water mark, and cumulative
charge unchanged. `realloc(..., 0)` returns null, performs no syscall, and
leaves the old block live and byte-identical. Both same-page-count and
cross-page-count shrinks allocate a distinct mapping; there is no in-place
release-length trap.

The cumulative-window proof prints:

```text
WINDOW cycles=1024 errno=-12 live_pages=12 cumulative_pages=1024 next_mapping=null
```

Exactly **1024** one-page allocate/free cycles succeed. Live pages return to 12
after every cycle, while cumulative consumption reaches **1024 pages = 4 MiB**.
The next `mmap` returns `ENOMEM` (`-12`), the PAL returns null, and the explicit
allocation-error subprocess aborts with `SIGABRT`. This is the measured binding
runaway bound; eight-page cycles equivalently survive 128 iterations.

The allocator serves and tests alignments
**1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096**, checking
`pointer % align == 0` for each. **8192 and 16384 are refused with null**, with
no `mmap` call and no charge; every larger-than-page alignment has the same
code-path refusal. This is Option 1's stated gap. Over-allocation cannot fix it
against exact whole-mapping `munmap`; proposed `mem_map_aligned` **51** is
separate D-15 work and was not added.

### D4 patch identity, preparation, and scope

With `0001`–`0004` already applied to the generated tree, the real commands
`git apply --directory=user/stdpal/target/stdpal/rust-src ...` produced:

```text
forward_check=0 apply=0 repeated_forward_check=1 reverse_check=0
```

`git apply --numstat` names exactly one upstream file:
`library/std/src/sys/alloc/reemplazo.rs` (138 insertions, 19 deletions). The
patch has no `sys/alloc/mod.rs` hunk and no other file. The preparer itself
also applied the sorted series successfully.

Using the exact tree-hash command at the top of this log, two preparations
produced the identical generated-tree result:

```text
7ba27b9dfdb6283035589cf81ca33043eaf85a0f0a0aa15c7a216458d5c3295c files=3788
```

The installed toolchain library before and after was identically:

```text
2a0deaf50fb71878e7721a2ec8e8be9f2522293b512e5be4562dbd672fdde4fc files=3784
```

The `map_user_page(` grep has exactly two loader call sites,
`kernel/src/userland/load.rs:105` and `:135` (plus its definition in
`memory.rs`). D4's `sys_mmap` path bypasses that inventory through
`prepare_current_leaf` + `write_entry_phys`. Only the loader's 12 pages and
conservatively about 7 table frames count against 128/64; D4's anonymous
mappings are governed by the post-D1 `mmpolicy` bounds. After D1b, the compiled
parent-frame cap and required inventory are both **11**; the harness reads and
cross-checks those values instead of re-deriving them. STOP item 7 therefore
does not fire.

### D4 host-gate exits

The required non-Docker gates ran against the shared live tree after the patch
and harness were in place:

| Gate | Exit | Observed result |
| --- | ---: | --- |
| `cargo test -p mmpolicy` | **0** | 78 policy + 4 `std_caps` + 1 doctest passed |
| `cargo test -p xtask` | **0** | 62 bin + 8 `elf_hostile` tests passed |
| `cargo xtask check` | **0** | host checks, tests, kernel clippy and cross-build passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | **101** | the documented pre-existing `user/hello`/kernel host-test unwinding and duplicate-`panic_impl` failures; no `stdpal`, harness, or `mmpolicy/src` diagnostic |
| `cargo fmt --all -- --check` | **0** | unchanged |
| `git diff --check` | **0** | no whitespace error |
| `rustfmt --edition 2024 --check user/stdpal/alloc-harness/harness.rs` | **0** | harness formatting clean |
| `python3 -m unittest discover -s tests -v` (from `user/stdpal`) | **0** | 17 scanner tests passed |

No writing `cargo fmt` was run in the shared tree. Only the D4-owned harness
was formatted directly. No Docker/QEMU command was invoked.

D4 changes no kernel, `mmpolicy`, `userlib`, ABI documentation, target JSON,
preparer, scanner, earlier patch, or Docker/QEMU lane. `stdhello-test`,
`smoke-user` (36 milestones; 37 vector entries including the separate
compositor line), and ring-3 execution of the linked example were **not run**;
they are operator-only or later runtime work. Expected lane delta is **none**.
This is an author measurement by Kimi K3.1 Pro; cross-model review is
**pending**, so D4 is not yet called verified.
