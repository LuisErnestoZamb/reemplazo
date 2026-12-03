# Stage D2 — the `std` I/O-error PAL (`sys/io/error/reemplazo`)

**Status:** ready to launch. **Independent of UAL-5's B2** — it adds no
syscall number and touches no file that B2 touches, so it can run in
parallel with the window track. It is the first slice of the **real `std`**
runtime (stage D, `docs/agent-briefs/20-std-port-s1.md`), the largest
remaining objective.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

## The goal, in one line

Make the patched-`std` build's diagnostic count go **4 → 1**: the
`sys/io/error` backend is the only *host-side* obstacle besides the TLS key
backend.

## The upstream facts (measured, not remembered)

The pinned toolchain is `nightly-2026-11-20`
(`rustc` commit `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`), whose `rust-src`
lives at:

```
~/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/
```

**The dispatch site** — `library/std/src/sys/io/error/mod.rs:1` is a
`cfg_select!` whose arms each do `mod <backend>; pub use <backend>::*;`
(`hermit`, `motor`, `sgx`, `solid`, `uefi`, `any(target_family = "unix", …)`,
`windows`, `xous`, `any(target_os = "vexos", …)`). Our target matches **none**
of them → *"none of the predicates in this `cfg_select` evaluated to true"*.

**The re-export site** — `library/std/src/sys/io/mod.rs:54`:

```rust
pub use error::{decode_error_kind, errno, format_error, is_interrupted};
```

This line is **unconditional** (the `#[cfg]` above it only guards
`error::set_errno` and `error::errno_location`), so the backend must export
**exactly those four names** — the re-export fails otherwise.

**The four call sites** — `library/std/src/io/error.rs`:

| line | use |
|---|---|
| 10 | `use crate::sys::io::{decode_error_kind, errno, format_error, is_interrupted};` |
| 44 | `Error::from_raw_os_error(errno())` — inside `Error::last_os_error()` |
| 78 | `&OsFunctions { format_os_error: format_error, decode_error_kind, is_interrupted };` |

**The signatures** (the shape to copy is `sys/io/error/windows.rs`, the
upstream backend with no libc):

```rust
pub fn errno() -> i32
pub fn is_interrupted(errno: i32) -> bool
pub fn decode_error_kind(errno: i32) -> io::ErrorKind
pub fn format_error(errno: i32, f: &mut fmt::Formatter<'_>) -> fmt::Result
```

Note `errno()` takes **no argument** on every upstream backend: it returns
the *current* last-error. `format_error` takes the errno **and** the
formatter (it writes the message through it).

## The errno set to map

The kernel's live errno set is exactly seven values (see
`docs/syscall-abi.md` §5 and `kernel/src/userland/syscall.rs`):

| errno | name | `ErrorKind` | upstream's equivalent |
|---|---|---|---|
| `-1` | `EINVAL` | `InvalidInput` | `EINVAL => InvalidInput` |
| `-2` | `EFAULT` | `Uncategorized` | upstream has no `EFAULT` arm → `Uncategorized` |
| `-11` | `EAGAIN` | `WouldBlock` | `x if x == EAGAIN \|\| x == EWOULDBLOCK => WouldBlock` |
| `-12` | `ENOMEM` | `OutOfMemory` | `ENOMEM => OutOfMemory` |
| `-13` | `EPERM` | `PermissionDenied` | `EACCES \| EPERM => PermissionDenied` |
| `-16` | `EBUSY` | `ResourceBusy` | `EBUSY => ResourceBusy` |
| `-38` | `ENOSYS` | `Unsupported` | `ENOSYS => Unsupported` |

Everything else → `Uncategorized`. `is_interrupted(errno)` → `false` for
every value: the kernel has **no** `EINTR`, so "interrupted" is unreachable
and the honest answer is always `false`.

**`errno()` and the last-error slot.** Our syscalls return the errno
**directly** (a negative return value), not through a thread-local slot, and
the target is `singlethread: true` — there is exactly one thread. The honest
implementation is a **PAL-local last-error slot** (a plain `static` is
truthful for a single-threaded target; an `AtomicI32` is also fine and costs
nothing), initialised to `0`, which the PAL's **own** syscall wrappers will
update once D5 adds them. Until then `errno()` returns `0`, so
`Error::last_os_error()` yields an `Uncategorized` error — that is the truth,
not a stub. **Do not** invent a libc, a TLS block or a kernel round-trip for
this.

**`format_error`.** Upstream uses `strerror_r`; we have no libc, so the
backend writes its own messages for the seven errnos ("invalid argument",
"bad address", "resource temporarily unavailable", "out of memory",
"operation not permitted", "resource busy", "function not implemented") and
"unknown error (errno N)" for anything else. The message goes through the
`fmt::Formatter`, so use `write!(f, …)`.

## The patch mechanism (already in the repo)

`user/stdpal/prepare-sysroot.sh` copies `library/` out of the installed
`rust-src` into `user/stdpal/target/stdpal/rust-src/` and applies the
tracked patches with this discipline (read the script; it is 113 lines):

1. refuse to run unless the script is inside a **git checkout**;
2. refuse if the patched destination would land **outside** the repository;
3. `git apply --directory="$WORK_REL" --check "$PATCH"` — a context or pin
   mismatch stops here, **before** anything is applied;
4. `git apply --directory="$WORK_REL" "$PATCH"`;
5. **identity check 1**: the patch must **no longer** be applicable;
6. **identity check 2**: `git apply --reverse --check "$PATCH"` must succeed.

D2 adds a **second** patch, `user/stdpal/patches/0002-std-io-error-reemplazo-s1.patch`,
and the script must apply the patches **in order** (0001 then 0002), each
with its own check / apply / identity pair. The script's own checks (the
repository-root guard, the physical-destination guard, the idempotence) are
**A2's** and must not be weakened.

**The patch content** (two hunks):

- `library/std/src/sys/io/error/mod.rs`: add the arm
  ```rust
  target_os = "reemplazo" => {
      mod reemplazo;
      pub use reemplazo::*;
  }
  ```
- **new file** `library/std/src/sys/io/error/reemplazo.rs`: the four
  functions.

The patch is **generated against the pristine pinned `rust-src`**, so its
context lines must match that tree exactly (the `0001` patch is the
reference for the format and the hunk headers).

## The gate

**The diagnostic count must go from 4 to 1**, and the build must still fail
with exit 101 — the remaining diagnostic is the TLS key one
(`sys/thread_local/os.rs:1`: `unresolved imports super::key::{Key, LazyKey,
get, set}`), which is **D3**.

The three diagnostics that D2 clears are:

```
error: none of the predicates in this `cfg_select` evaluated to true
  --> .../sys/io/error/mod.rs:1:1
error[E0432]: unresolved imports `crate::sys::io::decode_error_kind`, `crate::sys::io::errno`, `crate::sys::io::format_error`, `crate::sys::io::is_interrupted`
  --> .../src/io/error.rs:10:15
error[E0432]: unresolved imports `error::decode_error_kind`, `error::errno`, `error::format_error`, `error::is_interrupted`
  --> .../sys/io/mod.rs:54:17
```

> **Correction to `docs/agent-briefs/20-std-port-s1.md`:** its D2 row says
> "One diagnostic gone (4 → 3)". That is **wrong** — the three diagnostics
> above share one cause, so the count goes **4 → 1**. The operator fixes the
> S1 brief; the author of D2 does not edit it.

The progress metric is the **raw error count**, and it must go **down**,
never sideways and never up. Record the run in
`user/stdpal/STD-BUILD-LOG.md` (the file already carries the BEFORE/AFTER
pattern and the difference table) and in `user/stdpal/README.md`.

## The rules

- The `std` is **upstream `std`, patched**. Never reimplement `std` in the
  repo; the port lives in `user/stdpal/patches/` and the PAL modules under
  `sys/*/reemplazo`.
- The **installed toolchain is never modified**. The preparer copies
  `library/` out and patches the copy.
- The env var `__CARGO_TESTS_ONLY_SRC_ROOT` is **temporary** (a cargo *test*
  hook). D2 keeps using it; the migration to a custom toolchain with a
  patched sysroot is a later step of the stage.
- **Never build with `-C target-cpu=native`.** The target's ISA ceiling is
  SSSE3; the baseline is x86-64-v1.
- The build is **expected to fail** (exit 101) while diagnostics remain.

## Verification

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

Report the **exit code** (101) and the **exact diagnostic list**. Plus:

- the preparer is **idempotent** (two consecutive runs → an identical tree
  hash) and leaves the **external** directory untouched;
- `git diff --check` → 0;
- `cargo xtask check` → 0 (the repo's gate; D2 must not break it).

**The operator owns the Docker/QEMU lanes** — the author runs **none**.

## The reviewer's attack list

1. **The count is the gate.** Re-run the build from a clean scratch: the
   error count must be **1**, and that one must be the **TLS key** diagnostic.
   A count of 3, or a *new* diagnostic, is an F2.
2. **The four names and their signatures** must match upstream exactly
   (`errno()`, `is_interrupted(i32) -> bool`,
   `decode_error_kind(i32) -> ErrorKind`,
   `format_error(i32, &mut Formatter) -> fmt::Result`). A signature that
   differs compiles only by luck — check it against `windows.rs`.
3. **The errno mapping** must match the table above, including `EFAULT →
   Uncategorized` and the always-`false` `is_interrupted`. Provoke each of
   the seven values through `decode_error_kind` and read back the kind.
4. **`errno()` must not lie.** It must not return a fabricated errno, and it
   must not pretend to be per-thread on a `singlethread` target. If the
   implementation uses a plain `static mut`, the aliasing must be sound
   (a single thread ⇒ exclusive access) and the `SAFETY` comment must say so.
5. **`format_error` must not panic** on an unknown errno and must write
   through the formatter.
6. **The patch must be pinned to the pristine tree**: a `git apply --check`
   against a *modified* `rust-src` must fail (the script's step 3), and the
   identity checks must hold after the apply.
7. **The preparer must keep A2's guarantees**: the repository-root guard
   runs **before** any `rm -rf`; the physical-destination guard refuses a
   symlinked destination; a refusal creates **nothing** outside the
   repository; the probe (if touched) cannot delete external content through
   an intermediate symlink.
8. **The installed toolchain must be untouched** — prove it by hashing
   `~/.rustup/toolchains/nightly-2026-11-20-*/lib/rustlib/src/rust/library`
   before and after the preparer run.
9. **The ISA ceiling**: the built artifact must not contain SSE4+/AVX
   instructions (`user/stdpal/scan_isa.py` exists for this).
10. **Nothing else moved**: the patch must not touch a file outside
    `sys/io/error/`, and the repo's own `cargo xtask check` must stay green.
