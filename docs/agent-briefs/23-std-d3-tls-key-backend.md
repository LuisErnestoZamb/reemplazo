# Stage D3 — the `std` TLS key backend (`sys/thread_local/key/reemplazo`)

**Status:** ready to launch **after D2 has landed** (see §0). **Independent of
UAL-5's B2** — it adds no syscall number and touches no file that B2 touches.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

## The goal, in one line

Make the patched-`std` build's TLS key diagnostic **go away** — and let the
cascade reveal what it was hiding (the count goes **1 → 2**, and the two that
appear are the `sys/random` backend's, which are D3b's slice, not D3's).

## 0. Preconditions and ordering (read this first)

- **D2 must have landed.** D2 generalises `user/stdpal/prepare-sysroot.sh` from
  "apply one hard-coded patch" to "apply every `patches/*.patch`, in sorted
  order, each with its own check / apply / identity pair". D3 relies on that
  loop and **must not edit the script**: it adds **one patch file**,
  `user/stdpal/patches/0003-std-thread-local-key-reemplazo-s1.patch`, and the
  script picks it up by itself.
  - **If the script still applies a single hard-coded patch when D3 starts,
    D3 must STOP and report that** — do not edit the script concurrently with
    another agent. The operator sequences the two slices.
- The three patches touch **disjoint** files, so they apply cleanly in order:
  `0001` → `sys/alloc/*`, `0002` → `sys/io/error/*`, `0003` →
  `sys/thread_local/*`. Each patch's context lines still match the **pristine**
  pinned `rust-src` (the patches are applied sequentially to the same tree, but
  no patch touches another's files).
- **The `std` is upstream `std`, patched.** Never reimplement `std` in the
  repository.

## 1. The upstream facts (measured, not remembered)

The pinned toolchain is `nightly-2026-11-20`
(`rustc` commit `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`), whose `rust-src`
lives at:

```
~/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/
```

### 1.1 Which backend is selected, and why

`library/std/src/sys/thread_local/mod.rs:36-56` is a `cfg_select!` with three
arms:

| arm | predicate | our target |
|---|---|---|
| `no_threads` | `any(all(target_family = "wasm", not(atomics), not(wasi)), uefi, zkvm, trusty, vexos)` | no |
| `native` | `target_thread_local` | **no** (our target has no native TLS) |
| `_` | everything else | **yes → `mod os;`** |

So our target uses the **`os`** backend, whose first line is the failing
import:

```rust
// library/std/src/sys/thread_local/os.rs:1
use super::key::{Key, LazyKey, get, set};
```

### 1.2 The dispatch site that fails

`library/std/src/sys/thread_local/mod.rs:165-218`:

```rust
pub(crate) mod key {
    cfg_select! {
        any(
            all(not(target_vendor = "apple"), not(target_family = "wasm"), target_family = "unix"),
            all(not(target_thread_local), target_vendor = "apple"),
            target_os = "teeos",
            target_os = "wasi",
        ) => { /* racy + unix */ }
        all(not(target_thread_local), target_os = "windows") => { /* windows */ }
        all(target_vendor = "fortanix", target_env = "sgx") => { /* sgx */ }
        target_os = "xous" => { /* xous */ }
        target_os = "motor" => { /* motor */ }
        _ => {}            // <-- our target lands here: nothing is exported
    }
}
```

The `_ => {}` arm exports **nothing**, so `os.rs`'s four names are unresolved.
The diagnostic is:

```
error[E0432]: unresolved imports `super::key::{Key, LazyKey, get, set}`
  --> .../sys/thread_local/os.rs:1:5
```

### 1.3 Who else imports the four names

`library/std/src/sys/thread_local/guard/key.rs`'s `key_based` module (the
`not(target_thread_local)` variant — **our** case) imports the same three:

```rust
use crate::sys::thread_local::key::{LazyKey, get, set};
```

`guard/mod.rs`'s `_ =>` arm selects `mod key;` → `guard::key` → so
`guard::enable`, `LOCAL_POINTER_NEEDS_DTOR` and `cleanup_pending` already
resolve (they are **not** part of the four diagnostics).

`destructors/mod.rs`'s `_ =>` arm selects `list::register` / `list::run` and
needs **no** key backend.

**Therefore the backend must export exactly four names**: `Key`, `LazyKey`,
`get`, `set` — and they must be reachable as `crate::sys::thread_local::key::*`
(i.e. `pub(super) use` inside `mod key`).

### 1.4 The required API (copy the shape from `key/racy.rs` + `key/unix.rs`)

```rust
pub struct Key;                                   // opaque, Copy
pub struct LazyKey { /* ... */ }
impl LazyKey {
    pub const fn new(dtor: Option<unsafe extern "C" fn(*mut u8)>) -> LazyKey;
    pub fn force(&self) -> super::Key;             // `super` == `mod key`
}
pub unsafe fn get(key: Key) -> *mut u8;
pub unsafe fn set(key: Key, value: *mut u8);
```

- `LazyKey::new` must be **`const`** — upstream writes
  `static CLEANUP: LazyKey = LazyKey::new(Some(run));` and
  `Storage::new()` is a `const fn`.
- `force()` is called on a `&'static self` and returns the key.
- `get`/`set` are **`unsafe fn`** — upstream's call sites are already inside
  `unsafe {}` blocks, and defining them as safe functions would produce
  `unused_unsafe` warnings at those call sites.
- `Key` must be `Copy` (it is passed by value everywhere).

### 1.5 The sentinel protocol `os.rs` expects — **this is the load-bearing part**

`os.rs`'s `Storage::get` does:

```rust
let ptr = unsafe { get(key) as *mut Value<T> };
if ptr.addr() > 1 { /* a live value */ } else { /* try_initialize */ }
```

and `try_initialize` distinguishes `ptr.addr() == 1` ("the destructor is
running") from null ("not initialised"). `destroy_value` stores the sentinel
`1` and then null. `guard/key.rs` stores the sentinels `1` (`DEFER`) and `2`
(`RUN`) in its own key.

**So `get` must return exactly the pointer that `set` stored, null when the
key was never set, and `set` must accept the sentinels `1` and `2` verbatim.**
A backend that normalises, drops or shifts those values breaks `std` in ways
that compile cleanly.

### 1.6 The lint envelope the backend inherits

`library/std/src/sys/thread_local/mod.rs` carries:

```rust
#![forbid(unsafe_op_in_unsafe_fn)]
#![deny(clippy::arithmetic_side_effects, clippy::expect_used, clippy::unwrap_used,
        clippy::indexing_slicing, clippy::panic, clippy::unreachable, clippy::unimplemented)]
```

These are **inherited** by the new submodule. Even though the `clippy::` lints
do not fire under plain `rustc`, the repository's discipline is to respect
them: **no `unwrap()`, no `expect()`, no indexing (`table[i]`), no `panic!`,
no `unreachable!`, and no unchecked arithmetic.** Use `slice.get(i)` and
`checked_*`, and abort loudly (`rtabort!`) where upstream aborts.

`#![forbid(unsafe_op_in_unsafe_fn)]` is a **rustc** lint: inside our `unsafe
fn get` / `unsafe fn set`, every unsafe operation must sit in its own
`unsafe { … }` block.

## 2. The truthful implementation for this target

Our target spec sets **`"singlethread": true`** — there is exactly **one**
thread — and the target has **no OS TLS** and **no libc**.

The honest implementation is therefore a **process-local, bounded key table**:

- a `static` array of slots, each holding the value pointer (an
  `AtomicPtr<u8>`) and the destructor (an `AtomicUsize` holding the function
  pointer, `0` = none);
- a global atomic counter claims the next free slot when `LazyKey::force()`
  runs for the first time; the claim is a CAS on the `LazyKey`'s own
  `AtomicUsize`, so a second `force()` returns the same slot;
- `get(key)` loads the slot's pointer; `set(key, value)` stores it;
- **exhaustion is loud**: `rtabort!("out of TLS keys")`, mirroring
  `key/unix.rs`'s `rtabort!("out of TLS keys")`.

**There is no syscall and no kernel round-trip** — the table lives in the
ring-3 program's own data segment. Do **not** invent a syscall for this: D3
adds **no syscall number**, and the live ABI (after B2 landed **37–39**) stays
`0..=39`.

**The table must be bounded.** A `thread_local!` declaration costs one key, so
the table size is the program's key budget. Size it explicitly (256 slots is a
reasonable choice: 4 KiB of static data = one extra loader page, which D1's
cap raise will account for) and **document the number in the module header**.

### 2.1 The honest gaps (state them; do not paper over them)

1. **The destructor never runs.** Upstream's OS backend calls the key's
   destructor at thread exit. There is no thread-exit path in ring-3 yet, so
   our backend **stores** the destructor (so the future UAL-8 exit path can run
   it) but **never invokes it**. The consequence is real and must be written
   down: `crate::rt::thread_cleanup()` is only called from that destructor, so
   it does not run at process exit, and a `thread_local!`'s destructor does not
   run either. That is a **leak**, not a crash. `std`'s own stdout flush is
   unaffected (`rt::cleanup()` — a different function — does run, from
   `lang_start_internal`).
2. **`thread_local!` at runtime also needs D4.** `os.rs`'s `Storage::get`
   allocates the value with `crate::alloc::System`, i.e. the **global
   allocator**. Until D4 lands, the S0 allocator stub returns null and
   upstream's own code aborts with `"Allocation failure"`. **D3's gate is
   therefore the *build*, not the runtime behaviour** — and D3 must say so in
   its report rather than claiming a working `thread_local!`.
3. **One thread, so "thread-local" is process-local.** The backend must not
   pretend to be per-thread; with `singlethread: true` it is exactly that.

## 3. The patch

Two hunks:

- `library/std/src/sys/thread_local/mod.rs`: add the arm

  ```rust
  target_os = "reemplazo" => {
      mod reemplazo;
      pub(super) use reemplazo::{Key, LazyKey, get, set};
  }

  ```

  (the arm goes **before** the `_ => {}` arm; `cfg_select!` arms are
  order-sensitive and the `_` arm must stay last).

- **new file** `library/std/src/sys/thread_local/key/reemplazo.rs`: the four
  items.

The patch is **generated against the pristine pinned `rust-src`**, so its
context lines must match that tree exactly (the `0001` and `0002` patches are
the reference for the format and the hunk headers).

**The patch mechanism** is already in the repository: `user/stdpal/prepare-sysroot.sh`
copies `library/` out of the installed `rust-src` into
`user/stdpal/target/stdpal/rust-src/` and applies the tracked patches with the
discipline **A2** hardened (repository-root guard **before** any `rm -rf`, the
physical-destination guard, and per patch: `git apply --check` → `git apply` →
"no longer applicable" → `git apply --reverse --check`). **Do not weaken any
of those guards.**

## 4. The gate

**The TLS diagnostic must go, and the build must reveal what it was hiding.**

The one remaining diagnostic that D2 leaves is the TLS key one:

```
error[E0432]: unresolved imports `super::key::{Key, LazyKey, get, set}`
  --> .../sys/thread_local/os.rs:1:5
```

> **Correction to `docs/agent-briefs/20-std-port-s1.md`:** its D3 row said
> "The remaining diagnostics gone (3 → 0)". The corrected count is **1 → 2**
> (D2 takes 4 → 1). The operator fixes the S1 brief; the author of D3 does not
> edit it.

### The measured reality: D3's count goes **1 → 2**, not 1 → 0

**This is the single most important thing in this section, and it was
measured, not reasoned.** The operator built the patched tree in a scratch
copy, one slice at a time, with the real pinned toolchain:

| tree | diagnostics | the remaining ones |
|---|---|---|
| `0001` only (S0) | **4** | `sys/io/error` (3, one cause) + the TLS key import (1) |
| `0001` + **D2** | **1** | the TLS key import |
| `0001` + **D2** + **D3** | **2** | **two `fill_bytes` errors** (see below) |
| `0001` + **D2** + **D3** + **D3b** | **0** | — and the build **exits 0** |

**rustc's error cascade was masking a third obstacle.** With D2 alone the
`sys/random` backend's missing `fill_bytes` is invisible — rustc stops
reporting downstream errors once an earlier one is unresolved. D3 resolves
the TLS import and **reveals** the two `fill_bytes` diagnostics:

```
error[E0425]: cannot find function `fill_bytes` in module `sys`
   --> .../std/src/random.rs:148:14
error[E0425]: cannot find function `fill_bytes` in this scope
   --> .../std/src/sys/random/mod.rs:121:5
```

**Those two belong to the `random` backend — D3b's slice, not D3's.**
`docs/agent-briefs/25-std-d3b-random-backend.md` is that packet, and it was
written from the same measurement. The operator has already proved, in
scratch, that **D2 + D3 + D3b builds and links the real `std` for this target
with exit 0**.

So **D3's gate is**:

1. The TLS diagnostic is **gone** — the count goes from **1 to 2**, and the
   two that appear must be **exactly** the two `fill_bytes` diagnostics
   above, verbatim.
2. **No new diagnostic** may appear besides those two. A third kind of error
   is an F2 for the reviewer, not something to fix in this slice.
3. The build's exit code stays **101** (the `std` library still cannot link
   without the random backend). **A green build is not D3's achievement** — if
   the author gets exit 0 with only D3, something is wrong with the
   measurement and must be reported.

**Do not "fix" the `fill_bytes` errors.** They are D3b's, and touching
`sys/random/*` in D3 would break the slice separation the stage depends on.

The progress metric is the **raw error count**, and it must go **down** for
the *cause* D3 addresses — the TLS import — even though the *total* goes
**up** because the cascade lifts. Say this explicitly in the report; a
reviewer who sees "1 → 2" must be able to confirm that the two new ones are
the masked `fill_bytes` pair and not a regression D3 introduced.

Record the run in `user/stdpal/STD-BUILD-LOG.md` (the file already carries the
BEFORE/AFTER pattern and the difference table) and in `user/stdpal/README.md`.

### The ordering consequence (important)

The S1 brief put **D1 (the page-cap raise) first** because the cap must be
raised before the allocator. That is still true — **D1 must precede D4** — but
D1's *numbers* must be **measured from the real ELF**, and the real ELF only
exists once the `std` library compiles **and links**. So the effective order
is:

```
D2 (io-error PAL) → D3 (TLS key backend) → D3b (random backend) → D1 (measure, then raise the caps) → D4 (allocator)
```

D2, D3 and D3b are pure `std`-patch slices: they add **no syscall number**,
touch **no kernel file**, and are fully independent of UAL-5's B2.

## 5. The rules

- The **installed toolchain is never modified**. The preparer copies
  `library/` out and patches the copy.
- The env var `__CARGO_TESTS_ONLY_SRC_ROOT` is **temporary** (a cargo *test*
  hook). D3 keeps using it; the migration to a custom toolchain with a patched
  sysroot is a later step of the stage.
- **Never build with `-C target-cpu=native`.** The target's ISA ceiling is
  SSSE3; the baseline is x86-64-v1.
- The build is **expected to fail** (exit 101) until D3b lands.
- The **operator owns the Docker/QEMU lanes** — the author runs **none**.

## 6. Verification

From `user/stdpal/`:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
    CARGO_TARGET_DIR=target/stdpal/<dir> \
    cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
      -Z build-std=std,panic_abort \
      -Z build-std-features=compiler-builtins-mem \
      --target targets/x86_64-reemplazo-user.json
```

Report the **exit code** (**101** — the build is still red without D3b) and
the **exact diagnostic list**: it must be **the two `fill_bytes` errors** and
nothing else. Plus:

- the preparer is **idempotent** (two consecutive runs → an identical tree
  hash) and leaves the **external** directory untouched;
- `git diff --check` → 0;
- `cargo xtask check` → 0 (the repository's gate; D3 must not break it).

**The operator owns the Docker/QEMU lanes** — the author runs **none**.

## 7. The reviewer's attack list

1. **The gate is the TLS diagnostic, not the total.** Re-run the build from a
   clean scratch: the TLS `E0432` must be **gone**, and the remaining
   diagnostics must be **exactly** the two `fill_bytes` `E0425`s, verbatim.
   The count therefore goes **1 → 2** — the cascade lifting, not a
   regression. A *third* kind of error, a changed `fill_bytes` message, or a
   build that exits 0 with only D3, is an F2.
2. **The four names and their signatures** must match upstream exactly
   (`Key: Copy`, `LazyKey::new` **const**, `force(&self) -> super::Key`,
   `unsafe fn get(Key) -> *mut u8`, `unsafe fn set(Key, *mut u8)`). Compare
   against `key/racy.rs` and `key/unix.rs`.
3. **The sentinel protocol** (§1.5): `get` returns exactly what `set` stored;
   null when unset; the sentinels `1` and `2` survive a round trip; `set`
   accepts them. Provoke it from a host-side harness if the author factors the
   table into a pure function — otherwise by reading the code and by a
   `std`-level test once D4 lands.
4. **`LazyKey::force()` must be idempotent**: two calls return the **same**
   key, and the slot is claimed exactly once.
5. **Exhaustion must be loud**: fill the table and confirm the abort, not a
   silent aliasing of two keys onto one slot. **A silent alias is an F1** —
   two `thread_local!`s would share a value.
6. **`unsafe` discipline**: `#![forbid(unsafe_op_in_unsafe_fn)]` is inherited
   — every unsafe operation inside an `unsafe fn` must be in its own `unsafe`
   block; no `unsafe` outside a documented invariant.
7. **The lint envelope** (§1.6): no `unwrap`/`expect`/indexing/`panic!`/
   `unreachable!` and no unchecked arithmetic in the new file.
8. **The patch must be pinned to the pristine tree**: a `git apply --check`
   against a *modified* `rust-src` must fail (the script's step 3), and the
   identity checks must hold after the apply. The new patch must apply
   **after** `0001` and `0002`, in that order.
9. **The preparer must keep A2's guarantees**: the repository-root guard runs
   **before** any `rm -rf`; the physical-destination guard refuses a
   symlinked destination; a refusal creates **nothing** outside the
   repository; the probe cannot delete external content through an intermediate
   symlink.
10. **The installed toolchain must be untouched** — prove it by hashing
    `~/.rustup/toolchains/nightly-2026-11-20-*/lib/rustlib/src/rust/library`
    before and after the preparer run.
11. **The ISA ceiling**: the built artifact must not contain SSE4+/AVX
    instructions (`user/stdpal/scan_isa.py` exists for this).
12. **The honesty of §2.1**: the report must state that the destructor never
    runs, that `thread_cleanup` therefore does not run, and that a working
    `thread_local!` needs D4. **A report that claims a working `thread_local!`
    is an F2.**
13. **Nothing else moved**: the patch must not touch a file outside
    `sys/thread_local/`, the live ABI must stay `0..=39`, and the repository's
    own `cargo xtask check` must stay green.
