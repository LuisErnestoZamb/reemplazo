# Stage D3b — the `std` random backend (`sys/random/reemplazo`)

**Status:** ready to launch. **Independent of UAL-5's B2** — it adds no
syscall number and touches no file that B2 touches.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

## The goal, in one line

Make the patched-`std` build's diagnostic count go **2 → 0** *after* D2 and
D3 have landed: the random backend is the **last** host-side obstacle.

## 0. How this slice was discovered (the measurement is the evidence)

The operator measured the diagnostic count in a scratch copy of the patched
tree, one slice at a time, with the real pinned toolchain:

| tree | diagnostics | the remaining ones |
|---|---|---|
| `0001` only (S0) | **4** | `sys/io/error` (3, one cause) + the TLS key import (1) |
| `0001` + **D2** | **1** | `error[E0432]: unresolved imports super::key::{Key, LazyKey, get, set}` |
| `0001` + **D2** + **D3** | **2** | `error[E0425]: cannot find function fill_bytes in module sys` (×2) |
| `0001` + **D2** + **D3** + **D3b** | **0** | — and the build **exits 0** |

**The important consequence:** rustc's error cascade is *masking*. Fixing
one error can **reveal** the next, so the count must be read as "the errors
visible at this stage", not "the errors that exist". **This slice's gate is
therefore stated against the D2+D3 tree**, not against the S0 baseline: the
count must go **2 → 0** and the build must go from exit 101 to exit **0**.

The operator has already proven, in scratch, that **D2 + D3 + D3b builds the
real `std` for this target with exit 0** — the patched `std` library
compiles *and* links. That is the shape this slice must reproduce with the
*repository's* patch files.

## 1. The upstream facts (measured, not remembered)

The pinned toolchain is `nightly-2026-11-20`
(`rustc` commit `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`), whose `rust-src`
lives at:

```
~/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/
```

### 1.1 The dispatch site

`library/std/src/sys/random/mod.rs:1-108` is a `cfg_select!` with **no**
`target_os = "reemplazo"` arm. The arm list covers linux/android, windows,
apple, the BSDs, emscripten, espidf, hermit, fuchsia, wasip1, wasip2/3,
zkvm, and the "unsupported" group (wasm-unknown, xous, vexos, l4re).

The fallback `_ => {}` arm exports **nothing**, so `sys::random` has no
`fill_bytes`.

### 1.2 The two call sites that fail

`library/std/src/random.rs:148` (inside `SystemRng::fill_bytes`):

```rust
fn fill_bytes(&mut self, bytes: &mut [u8]) {
    sys::fill_bytes(bytes)     // `use crate::sys::random as sys;` at :54
}
```

and `library/std/src/sys/random/mod.rs:119-125` — the **free** function
`hashmap_random_keys`, which is compiled for every target **except** the
ones listed in the `#[cfg(not(any(...)))]` at `:110-118`:

```rust
pub fn hashmap_random_keys() -> (u64, u64) {
    let mut buf = [0; 16];
    fill_bytes(&mut buf);                       // <-- the second failure
    let k1 = u64::from_ne_bytes(buf[..8].try_into().unwrap());
    let k2 = u64::from_ne_bytes(buf[8..].try_into().unwrap());
    (k1, k2)
}
```

The two diagnostics are therefore:

```
error[E0425]: cannot find function `fill_bytes` in module `sys`
   --> .../std/src/random.rs:148:14
error[E0425]: cannot find function `fill_bytes` in this scope
   --> .../std/src/sys/random/mod.rs:121:5
```

### 1.3 The trap: `hashmap_random_keys` must **not** be exported twice

The `cfg_select!` arm and the free function at `:119` are **both** in the
module `sys::random`. If our arm exports a `hashmap_random_keys` **and** the
free function is still compiled, the name is defined **twice** → a new
diagnostic (E0255, "the name is defined multiple times").

The `#[cfg(not(any(...)))]` list at `:110-118` is exactly the set of targets
whose `cfg_select!` arm exports its own `hashmap_random_keys` (linux,
android, wasm-unknown, wasi-not-p1, xous, vexos, l4re). **Our target must
be added to that list** if our arm exports `hashmap_random_keys`, or the arm
must export **only** `fill_bytes` and let the free function stand.

**Two shapes are acceptable. Pick one and say which:**

- **Shape A (minimal):** the arm exports **only** `fill_bytes`. The free
  `hashmap_random_keys` stays compiled and calls our `fill_bytes`. **No
  change to the `#[cfg(not(any(...)))]` list is needed.**
- **Shape B (upstream's `unsupported` shape):** the arm exports **both**
  `fill_bytes` and `hashmap_random_keys`, **and** `target_os = "reemplazo"`
  is added to the `#[cfg(not(any(...)))]` list at `:110-118` so the free
  function is not compiled for our target.

Shape B is what upstream does for `xous`/`vexos`/`l4re`, and it has one
advantage: the free function's `try_into().unwrap()` cannot panic in our
backend. **But Shape B touches a second hunk in the same file** — that is
fine (one patch, two hunks), as long as the author states the choice.

### 1.4 What upstream's `unsupported` backend does (the precedent)

`library/std/src/sys/random/unsupported.rs` — the whole file:

```rust
use crate::ptr;

pub fn fill_bytes(_: &mut [u8]) {
    panic!("this target does not support random data generation");
}

pub fn hashmap_random_keys() -> (u64, u64) {
    // Use allocation addresses for a bit of randomness. This isn't
    // particularly secure, but there isn't really an alternative.
    let stack = 0u8;
    let heap = Box::new(0u8);
    let k1 = ptr::from_ref(&stack).addr() as u64;
    let k2 = ptr::from_ref(&*heap).addr() as u64;
    (k1, k2)
}
```

Note the honest comment: *"This isn't particularly secure, but there isn't
really an alternative."* **That is the posture this slice must take.**

### 1.5 The constraint that matters here

The kernel exposes **no** entropy syscall yet. The `std` port's plan
proposes `random_bytes` as syscall **43** (after the UAL-5 renumber), but
that is a **later** stage (D5–D7) and **D3b adds no syscall number** — the
live ABI stays as it is.

So the backend **cannot** produce real entropy. It must say so.

## 2. The truthful implementation for this target

The target has no OS entropy source, no libc, and (for now) a **stub**
global allocator.

- **`fill_bytes` must fail loudly**, not return predictable bytes and call
  them random. Upstream's `unsupported` **panics**; that is the precedent.
  A panic in `std` on a target with `panic = "abort"` is an abort — loud and
  fail-closed. Say in the doc comment exactly why, and name the future
  syscall that will replace it.
- **`hashmap_random_keys` must not need the allocator.** Upstream's
  `unsupported` allocates a `Box` — but our allocator is still the S0 stub
  (every allocation returns null) until **D4**, so a `Box::new` would abort.
  Derive the two keys from the **stack address** plus a **monotonic
  counter**, and **do not allocate**. (The operator's scratch prototype used
  exactly this shape and the build linked cleanly.)
- **Document the security posture honestly**: the keys are *not*
  cryptographically secure, they are *not* unpredictable across boots, and
  their only purpose is to blunt hash-flooding. `HashMap`'s `RandomState`
  uses them as a hash seed — **not** as a secret.

## 3. The patch

Two hunks in `library/std/src/sys/random/mod.rs` (Shape B) or one hunk
(Shape A), plus a **new file**
`library/std/src/sys/random/reemplazo.rs`.

The patch is **generated against the pristine pinned `rust-src`**, so its
context lines must match that tree exactly (the `0001` patch is the format
reference). The file number is **`0004`** — the `std` port's patch files are
numbered in landing order, and `0001` (alloc), `0002` (io-error, D2),
`0003` (thread-local, D3) come first.

**The patch mechanism** is in the repository: `user/stdpal/prepare-sysroot.sh`
copies `library/` out of the installed `rust-src` into
`user/stdpal/target/stdpal/rust-src/` and applies the tracked patches with
the discipline **A2** hardened (repository-root guard **before** any
`rm -rf`, the physical-destination guard, and per patch: `git apply --check`
→ `git apply` → the "no longer applicable" case → `git apply --reverse
--check`). **D3b must not edit that script** — D2 generalised it to a sorted
loop over `patches/*.patch`, and the loop picks `0004` up by itself.

> **If `prepare-sysroot.sh` still applies a single hard-coded patch when D3b
> starts, D3b must STOP and report that.** The operator sequences the slices.

**If D2 and D3 have not landed yet**, D3b must **not** land: its gate is
measured against the D2+D3 tree. Wait for them.

## 4. The gate

**The diagnostic count must go from 2 to 0, and the build must go from exit
101 to exit 0.**

The two remaining diagnostics that D2+D3 leave are:

```
error[E0425]: cannot find function `fill_bytes` in module `sys`
   --> .../std/src/random.rs:148:14
error[E0425]: cannot find function `fill_bytes` in this scope
   --> .../std/src/sys/random/mod.rs:121:5
```

The progress metric is the **raw error count**, and it must go **down**,
never sideways and never up. If the build surfaces a **new** diagnostic
after this slice's names resolve, record it verbatim and report it — that is
an F2 for the reviewer to judge, not something to fix in this slice.

**The strongest possible gate, and the one the operator wants:** the build
must not merely *compile* the `std` library — it must **link a real
`std`-linked binary**. The operator has already done this in scratch: a
fixture that uses `format!`, `String`, `Vec` and `HashMap` links against the
patched `std` with **exit 0**, and the resulting ELF's page-rounded
`PT_LOAD` extents are the input **D1** needs for the page-cap raise.

Two facts the operator measured about that path, which this slice must
preserve:

- The fixture needs `#![feature(restricted_std)]` — the upstream gate for a
  standard library built for a platform it does not know. Without it, the
  link fails with `error[E0658]: use of unstable library feature
  restricted_std`.
- The fixture needs the `.cargo/config.toml` `[unstable] json-target-spec =
  true` (the CLI `-Zjson-target-spec` alone does **not** reach Cargo's
  `build-std` unit graph for a JSON target) and the `-C target-cpu=x86-64`
  rustflags.

**The ISA ceiling** must hold: the linked artifact must contain **no**
SSE4+/AVX instructions. The operator's scratch measurement found **none**.

Record the run in `user/stdpal/STD-BUILD-LOG.md` (the file already carries
the BEFORE/AFTER pattern and the difference table) and in
`user/stdpal/README.md`.

### The ordering consequence

The effective order remains:

```
D2 (io-error PAL) → D3 (TLS key backend) → D3b (random backend) → D1 (measure, then raise the caps) → D4 (allocator)
```

D1's *numbers* must be measured from the real ELF, and the real ELF only
exists once the `std` library compiles **and links**. D3b is the slice that
makes the link possible.

## 5. The rules

- The **installed toolchain is never modified**. The preparer copies
  `library/` out and patches the copy.
- The env var `__CARGO_TESTS_ONLY_SRC_ROOT` is **temporary** (a cargo *test*
  hook). D3b keeps using it; the migration to a custom toolchain with a
  patched sysroot is a later step of the stage.
- **Never build with `-C target-cpu=native`.** The target's ISA ceiling is
  SSSE3; the baseline is x86-64-v1.
- **The `std` is upstream `std`, patched.** Never reimplement `std` in the
  repository.
- **The operator owns the Docker/QEMU lanes** — the author runs **none**.

## 6. Verification

From `user/stdpal/`:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
    CARGO_TARGET_DIR=target/stdpal/<dir> \
    cargo +nightly-2026-11-20 build --release \
      -Z build-std=std,panic_abort \
      -Z build-std-features=compiler-builtins-mem
```

Report the **exit code** (0) and the **exact diagnostic list** (empty). Plus:

- the preparer is **idempotent** (two consecutive runs → an identical tree
  hash) and leaves the **external** directory untouched;
- the installed toolchain is **untouched** — hash
  `~/.rustup/toolchains/nightly-2026-11-20-*/lib/rustlib/src/rust/library`
  before and after;
- `git diff --check` → 0;
- `cargo xtask check` → 0.

## 7. The reviewer's attack list

1. **The count is the gate.** Re-run the build from a clean scratch: the
   error count must be **0** and the build must exit **0**. A count of 1, or
   a *new* diagnostic, is an F2.
2. **The duplicate-definition trap.** Prove the chosen shape (A or B) does
   **not** define `hashmap_random_keys` twice. If Shape B, prove
   `target_os = "reemplazo"` is in the `#[cfg(not(any(...)))]` list at
   `:110-118`; if Shape A, prove the arm exports **only** `fill_bytes`.
3. **`fill_bytes` must not lie.** It must fail loudly, not fill with
   predictable bytes. Check the panic message says *why*.
4. **`hashmap_random_keys` must not allocate.** Prove it does not call the
   allocator (the S0 stub returns null → an abort). Check the code, and
   check that it does not use `Box`, `Vec`, `String` or any allocating
   helper.
5. **The two keys must differ** and must not be a fixed compile-time
   constant (two `HashMap`s in one process must not share a seed). Prove it
   by reading the code and, if the author factors the derivation into a pure
   function, by a host-side harness.
6. **The honesty of the security posture.** The report must say the keys are
   **not** cryptographically secure and **not** unpredictable across boots.
   **A report that claims cryptographic randomness is an F2.**
7. **The `unsafe`/lint envelope.** `sys/random/mod.rs` carries no
   `forbid(unsafe_op_in_unsafe_fn)`, but the repository's discipline still
   applies: no `unwrap`/`expect`/indexing/`panic!` **in the new file**
   unless the panic **is** the fail-closed mechanism (`fill_bytes`'s
   upstream-precedent panic is the one legitimate use — say so explicitly).
8. **The patch must be pinned to the pristine tree**: a `git apply --check`
   against a *modified* `rust-src` must fail (the script's step 3), and the
   identity checks must hold after the apply. The new patch must apply
   **after** `0001`, `0002` and `0003`, in that order.
9. **The preparer must keep A2's guarantees**: the repository-root guard
   runs **before** any `rm -rf`; the physical-destination guard refuses a
   symlinked destination; a refusal creates **nothing** outside the
   repository; the probe cannot delete external content through an
   intermediate symlink.
10. **The installed toolchain must be untouched** — prove it by hashing it
    before and after.
11. **The ISA ceiling**: the built artifact must not contain SSE4+/AVX
    instructions (`user/stdpal/scan_isa.py` exists for this).
12. **Nothing else moved**: the patch must not touch a file outside
    `sys/random/`, the live ABI must be unchanged, and the repository's own
    `cargo xtask check` must stay green.
