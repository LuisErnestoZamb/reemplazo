# `stdpal`: pinned-nightly `build-std` groundwork

This standalone workspace proves that this repository can compile **Rust's own
`core` and `alloc` sources** for the Reemplazo user target. Its local fixture
is deliberately `no_std`. The patched `build-std=std` work recorded below is a
staged port of upstream `std`, not a completed runtime, a GPUI proof, or a
ring-3 runtime proof.

The successful artifact is `target/x86_64-reemplazo-user/release/stdpal`.
`Cargo.lock` belongs to this isolated workspace. Nothing here is a member of the
root workspace, and the root toolchain is unchanged.

## 1. Toolchain pin and installation

`rust-toolchain.toml` pins:

```text
nightly-2026-11-20
rustc 1.102.0-nightly (6905905bb 2026-11-19)
commit 6905905bb7727fd0f9223f5fdc9ad4e62236d5a2
LLVM 23.1.6
cargo 1.102.0-nightly (f93c676e3 2026-11-15)
```

This is a fixed, available dated nightly rather than a moving `nightly`
channel. Nightly is required for Cargo's `-Z build-std`; `RUSTC_BOOTSTRAP=1` is
not used. `rust-src` supplies upstream's actual library sources, `llvm-tools`
supplies `rust-lld` and the ELF/disassembly tools, and `rustfmt`/`clippy` support
checks scoped to this workspace.

The exact installation commands run on the development Mac were:

```sh
rustup toolchain install nightly-2026-11-20 \
  --profile minimal --component rust-src,llvm-tools
rustup component add rustfmt clippy --toolchain nightly-2026-11-20
```

The checked-in toolchain file names all four components so rustup can also
install missing components automatically. Verification commands (all exit 0):

```sh
cd user/stdpal
rustup toolchain list
rustc -Vv
cargo -V
rustup component list --installed
```

Relevant actual output:

```text
nightly-2026-11-20-x86_64-apple-darwin (active)
rustc 1.102.0-nightly (6905905bb 2026-11-19)
commit-hash: 6905905bb7727fd0f9223f5fdc9ad4e62236d5a2
host: x86_64-apple-darwin
LLVM version: 23.1.6
cargo 1.102.0-nightly (f93c676e3 2026-11-15)
rust-src
llvm-tools-x86_64-apple-darwin
rustfmt-x86_64-apple-darwin
clippy-x86_64-apple-darwin
```

## 2. Reproducible `core` + `alloc` source build

From this directory, including from a clean local target directory:

```sh
cargo clean
cargo -Zjson-target-spec build --release \
  -Z build-std=core,alloc \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json
```

The source build completed with **exit 0**. Cargo's log names the real input
paths under the pinned sysroot:

```text
.../lib/rustlib/src/rust/library/compiler-builtins/compiler-builtins
.../lib/rustlib/src/rust/library/core
.../lib/rustlib/src/rust/library/alloc
```

It also builds the local `stdpal` fixture. The resulting unstripped ELF was
36,040 bytes in the verified build. `compiler-builtins-mem` supplies the bare
target's memory routines (the final symbol table includes `memcpy`) without a
host libc.

Nightly-2026-11-20 requires the JSON-target opt-in. In addition to the explicit
CLI flag, `.cargo/config.toml` contains:

```toml
[unstable]
json-target-spec = true
```

The config entry is needed for Cargo's build-std unit graph; the CLI flag alone
still produced the following pre-build error here (exit 101):

```text
error: `.json` target specs require -Zjson-target-spec to be added to the cargo invocation
```

The config also repeats `-C target-cpu=x86-64`,
`-C relocation-model=static`, and `-C code-model=large` for every target crate,
including build-std crates. There is no `target-cpu=native`, host feature
sampling, root-workspace dependency, Docker, or QEMU in this build.

The fixture links real `alloc::vec::Vec` and `alloc::string::String` operations.
Its bounded, process-lifetime bump allocator exists only to make that link
concrete; it is not proposed as the future `std` allocator. No runtime success
is claimed in this slice.

## 3. Target specification and why the fields matter

`targets/x86_64-reemplazo-user.json` starts from the established
`user/stdhello/targets/x86_64-reemplazo-user.json` without changing that file.

| Field/value | Reason |
| --- | --- |
| `arch = "x86_64"`, little-endian, 64-bit pointers | Matches the T7400 and the kernel's x86-64 user ABI. |
| `llvm-target = "x86_64-unknown-none-elf"` | Selects bare static ELF code generation, not a host executable format. |
| `os = "reemplazo"`, `vendor = "reemplazo"` | Gives std a distinct target cfg; importantly, it does **not** pretend to be Unix or another supported OS. |
| `cpu = "x86-64"` | Pins the x86-64-v1 baseline rather than the modern build host. |
| `features = "+mmx,+sse,+sse2,-sse3,-ssse3,-sse4.1,-sse4.2,-sse4a,-popcnt,-avx,-avx2,-avx512f"` | Explicitly excludes post-baseline ISA. Merom supports SSSE3, but it is disabled here to retain the repo's stricter v1 contract. |
| `code-model = "large"` | The user image is linked at `0x0000008000000000`, outside the small code model's addressing assumptions. |
| `relocation-model = "static"` | Produces fixed addresses suitable for the loader, which performs no dynamic relocation. |
| `dynamic-linking = false`, `position-independent-executables = false`, `static-position-independent-executables = false`, `plt-by-default = false` | Requests fixed `ET_EXEC`, with no interpreter, PIE, dynamic PLT, or runtime linker contract. |
| `panic-strategy = "abort"` (also release `panic = "abort"`) | Avoids claiming an unwinder/personality runtime that userland does not yet have. |
| `linker = "rust-lld"`, `linker-flavor = "gnu-lld"` | Uses the pinned toolchain's linker rather than a host system linker. |
| `max-atomic-width = 64` | Provides baseline 64-bit atomics without assuming wider atomic instructions. |
| `stack-probes.kind = "inline"` | Avoids an external stack-probe runtime dependency. |
| `eh-frame-header = false` | Avoids an unwind-header contract; the linker script also discards `.eh_frame*`. |
| `singlethread = true` | **Temporary, S1-only; removed in S2.** It removes the `target_has_threads` cfg, which makes upstream's `no_threads` backends legal and clears four of the eleven `std` diagnostics. It is a probe result, not a design: the finished userland must have real threads. |

The target **does** set `singlethread`, and that is a deliberate **temporary**
exception to the rule stated in §"Real work still required" below, not a claim
about the finished system.

The field name was measured, not assumed: `user/stdpal/probe-max-threads.sh`
shows that `max-threads` is rejected as an unknown target-spec field and that
`"singlethread": true` is accepted and removes exactly the `target_has_threads`
cfg, with no new diagnostic. The probe output, the measurement of its effect
on the `target_has_atomic*` cfg set and on the generated code, and the
upstream caveat about its broader optimisation meaning are recorded in
`user/stdpal/PATCHING.md`.

**S2 must remove the field**, when UAL-8 lands the real thread and TLS
support. That gate is recorded in `docs/roadmap.md`'s UAL-8 row, and the
`std` port plan's R5 risk depends on it.

`user.ld` starts `.text` at user base + 4 KiB, page-separates `.text`, `.rodata`,
and `.data`, folds `.bss*` inputs into the single `.data` output, discards unwind
metadata, and links with 4 KiB maximum page alignment, a non-executable stack,
and `--no-undefined`.

### Exact loader constraints checked

`kernel/src/userland/elf.rs` and `kernel/src/userland/load.rs` were read before
choosing the link layout. The parser requires ELF64 little-endian x86-64
`ET_EXEC`, 64-byte ELF/56-byte program headers, at most 16 program headers,
nonempty in-file `PT_LOAD`s with `filesz <= memsz`, no `PF_W|PF_X`, no overlaps,
and load ranges in `[0x0000008000000000, 0x0000008040000000)`. Load alignment
must be a power of two of at least 4 KiB with matching file/virtual alignment.
The entry must be in the user range and in file-backed load data. The loader
also reserves the top 16 KiB for the user stack.

Two precise nuances: the parser is section-name agnostic and the loader can
zero-fill `memsz > filesz`; it does not literally count writable segments.
Thus “no `.bss` output section” and “exactly one writable `PT_LOAD`” are the
stricter established output invariants used by `stdhello` and retained here,
not misreported as section-name checks in the kernel parser.

## 4. Verified ELF and instruction set

With the pinned nightly selected by the toolchain file:

```sh
SYSROOT="$(rustc --print sysroot)"
HOST="$(rustc --print host-tuple)"
LLVM_BIN="$SYSROOT/lib/rustlib/$HOST/bin"
BIN=target/x86_64-reemplazo-user/release/stdpal

"$LLVM_BIN/llvm-readobj" \
  --file-headers --program-headers --sections "$BIN"
"$LLVM_BIN/llvm-objdump" \
  -d --no-show-raw-insn --x86-asm-syntax=intel "$BIN" \
  > target/stdpal.disasm
./target-cfg.sh target/stdpal/target-cfg.txt
python3 scan_isa.py target/stdpal.disasm target/stdpal/target-cfg.txt
```

`target-cfg.sh` runs exactly this command with the pinned nightly (the root
`1.98.1` stable toolchain cannot use `-Zunstable-options`):

```sh
rustc +nightly-2026-11-20 -Zunstable-options --print cfg \
  --target targets/x86_64-reemplazo-user.json \
  -C target-cpu=x86-64 > target/stdpal/target-cfg.txt
```

The helper writes through a temporary file and atomically renames it, so a failed
rustc invocation cannot leave a partial cfg that looks usable. `llvm-readobj`,
`llvm-objdump`, the cfg helper, and the scanner each exited 0. The verified ELF
facts are:

- ELF64, little-endian, `EM_X86_64`, type `ET_EXEC` (`0x2`).
- Entry `0x8000001000`, which is `_start` in the first executable load.
- 64-byte ELF header, 56-byte program-header entries, five total program
  headers (therefore three `PT_LOAD`s, below the loader's cap).
- Exactly these load segments; every alignment is 4,096 and every segment is
  inside the user window and below the reserved stack:

| Offset | Virtual address | File size | Memory size | Flags |
| ---: | ---: | ---: | ---: | --- |
| `0x1000` | `0x8000001000` | 6,143 | 6,143 | `R+X` |
| `0x3000` | `0x8000003000` | 720 | 720 | `R` |
| `0x4000` | `0x8000004000` | 16,400 | 16,400 | `R+W` |

- Exactly one writable load, no writable+executable load, no overlapping loads,
  and no second/extra writable load. The two non-load headers are `PT_GNU_RELRO`
  (covering the `.data` range) and `PT_GNU_STACK` (`RW`, not executable);
  neither is a `PT_LOAD`, and the kernel parser skips every non-`PT_LOAD`
  program header (`kernel/src/userland/elf.rs`: `if u32_at(ph, 0)? != PT_LOAD
  { continue; }`).
- Allocated output sections are only `.text`, `.rodata`, and `.data`. There is
  **no `.bss` output section**. The 16 KiB zero-initialized heap input was folded
  into PROGBITS `.data`, so the RW load has equal file/memory sizes.
- No dynamic interpreter or host-libc dependency is part of the link contract.

The final scan output was:

```text
ISA_SCAN_OK instructions=1753 unique_mnemonics=67 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=0 forbidden_target_features=0 cfg_target_features=4
```

`scan_isa.py` parses actual Intel-syntax instruction mnemonics rather than
searching for the strings `avx*`/`sse4*` (real AVX mnemonics normally begin
with `v`). It rejects AVX/AVX-512 `v*` and opmask instructions, the specific
SSE4/SSE4a/POPCNT and stricter SSE3/SSSE3 lists, and `FORBIDDEN_OTHER`, copied
from its source of truth in `xtask/src/stdhello_test.rs`. It deliberately does
not misclassify baseline SSE2 `pcmpgtb`, `pcmpeqd`, or `pinsrw` as SSE4. A
machine-checkable unittest keeps the Python and Rust `FORBIDDEN_OTHER` sets
identical. Empty or unreadable disassemblies fail closed.

The second argument is mandatory. The scanner accepts only the baseline
`target_feature` names `fxsr`, `mmx`, `sse`, `sse2`, and `x87`; the pinned target
currently prints exactly `fxsr`, `sse`, `sse2`, and `x87`. A missing, empty, or
malformed cfg, a non-x86-64 cfg, or any other feature (including `bmi1`,
`bmi2`, and `lzcnt`) is fatal. This gate is what permits the narrowly scoped
`tzcnt`/`lzcnt` disassembler-alias policy described in §9; it is not a general
waiver for BMI instructions.

This scan covers every real instruction mnemonic in the final linked
executable's disassembly. LLVM prints some `lock` prefixes on standalone
address lines; those prefixes are not counted as instructions, while the
following line's real mnemonic is still scanned. Future features can pull
different generic code into the image, so both the cfg and the disassembly scan
must be rerun for every new artifact; this is not a blanket proof about all
unused rlib code.

The scanner was also negative-tested so the `ISA_SCAN_OK` above cannot be
vacuous: a synthetic disassembly containing `popcnt`, `pcmpestrm`, `vmovdqa`,
and `palignr` (plus honest `add` and `lock cmpxchg`) is rejected with exit 1:

```text
FORBIDDEN SSE3/SSSE3: palignr (count=1, first disassembly line=4)
FORBIDDEN SSE4/POPCNT: pcmpestrm (count=1, first disassembly line=3)
FORBIDDEN SSE4/POPCNT: popcnt (count=1, first disassembly line=1)
FORBIDDEN AVX/AVX512: vmovdqa (count=1, first disassembly line=2)
ISA_SCAN_FAIL forbidden_mnemonics=4 forbidden_target_features=0 instructions=6
```

Scoped quality checks also pass:

```sh
cargo fmt -- --check                         # exit 0
cargo -Zjson-target-spec clippy --release \
  -Z build-std=core,alloc \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json -- -D warnings  # exit 0
```

## 5. Honest upstream `build-std=std` probe

The unmodified pinned `rust-src` tree was also probed, without adding a fake
PAL or changing the fixture to claim `std` support:

```sh
cargo -Zjson-target-spec build --release \
  -Z build-std=std,panic_abort \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json
```

This **failed with exit 101**, as expected for an unknown OS. Cargo did compile
the upstream `std` crate attempt and its dependencies before rustc rejected
`std`; this is not a successful std build. The primary diagnostics were:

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

At this source revision, `library/std/src/sys/pal/mod.rs` falls back to its
`unsupported` PAL for `target_os = "reemplazo"`. That does not make std usable:
the allocator and I/O-error cfg dispatches have no matching implementation, the
sync fallbacks deliberately reject a thread-capable target, and OS TLS keys are
empty. These errors define concrete next-milestone integration points.

## 6. Remaining work for real official Rust `std`

A new OS PAL cannot be added only in this application crate. The next milestone
must patch the **exact std sources being compiled**, using either:

1. a reviewable rust-lang/rust fork based on commit
   `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`, or
2. a reproducibly patched copy/package of this nightly's `rust-src` in a custom
   sysroot used by build-std.

Editing an untracked installed toolchain in place is not a reproducible port.
The required implementation includes, at minimum:

| Area | Real work still required |
| --- | --- |
| PAL dispatch | Add `std::sys::pal::reemplazo` and its `target_os = "reemplazo"` dispatch, then wire every other relevant `std::sys` cfg; one new `pal/mod.rs` branch alone is insufficient for this nightly. |
| Allocation | Add the `std::sys::alloc` implementation and `alloc`/`dealloc`/`realloc`/`alloc_zeroed` over validated page mappings, including alignment, growth, OOM, and exact-length unmapping. |
| stdio + I/O errors | Implement stdin/stdout/stderr over the real read/write ABI, std buffering/error behavior, and `decode_error_kind`, `errno`, `format_error`, and `is_interrupted` for Reemplazo's negative-errno ABI. |
| args/env + cwd | Define a kernel/user startup contract for argv and environment (the current `_start` receives no argc/argv), owned `OsString` conversion, environment mutation rules, and current-directory behavior. |
| Threads | Real spawn/stack setup/guard pages, IDs, join/detach, exit cleanup, scheduling, sleep/yield, and per-process address-space semantics. The temporary `singlethread` probe flag (§3) must be **removed** when this work lands — it is a diagnostic workaround, not thread support. |
| TLS | Native or OS-key TLS, key creation/access/destruction, thread-local destructors, runtime init/cleanup, and the `std::sys::thread_local` cfg integration. |
| Futex + sync | Atomic-user-word wait/wake with validation and timeouts, then real mutex, condvar, rwlock, once, and thread-parker implementations instead of `no_threads`. |
| Time | `Instant` from a monotonic clock, `SystemTime` from an epoch-aware wall clock, precision/overflow behavior, and sleep/deadlines. Boot milliseconds alone do not provide `SystemTime`. |
| Filesystem | Owned fd lifecycle, `File`/`OpenOptions`/`Read`/`Write`/`Seek`, paths/metadata/directories, and missing kernel operations such as seek, removal, and rename where std requires them. |
| Random | A kernel-backed cryptographic entropy API suitable for `HashMap` seeds; the T7400 cannot be assumed to provide RDRAND. |
| Process/runtime | Exit/abort, spawn/wait/status and stdio inheritance as supported, `std::rt` init/cleanup, allocation-error behavior, panic output/stack-overflow policy, and initially `panic_abort`. Backtrace/unwinding must not be claimed until implemented. |
| Other std surfaces | Audit `std::net`, path/os-string conventions, and any additional cfg-selected modules pulled in by actual consumers. |
| Runtime acceptance | Re-run the ELF/ISA checks on a std-linked binary, then run ring-3 tests for console, allocation, files, time, threads/TLS/futex, random, and process behavior. Only those passing services may be claimed. |

Even a complete std PAL is not by itself GPUI support: GPUI's graphics,
windowing, fonts, input, threading, and dependency requirements remain separate
acceptance work.

## Verification log

Everything above was independently re-verified on 2026-12-01 (review pass by
GLM-5.3-Flash against Kimi's original slice), from this directory, with these
observed results:

```sh
rustup toolchain list                     # nightly-2026-11-20-x86_64-apple-darwin present
rustc -Vv                                 # 1.102.0-nightly (6905905bb 2026-11-19), LLVM 23.1.6
rustup component list --installed --toolchain nightly-2026-11-20
                                          # rust-src + llvm-tools + rustfmt + clippy
cargo clean                               # full rebuild, not incremental trust
cargo -Zjson-target-spec build --release \
  -Z build-std=core,alloc \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json   # exit 0 (clean: 48.4 s; warm: exit 0)
cargo fmt -- --check                      # exit 0
cargo -Zjson-target-spec clippy --release \
  -Z build-std=core,alloc \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json -- -D warnings   # exit 0
cargo build --release --target targets/x86_64-reemplazo-user.json
                                          # exit 101 with .cargo/config.toml removed:
                                          # "error: `.json` target specs require
                                          # -Zjson-target-spec to be added to the cargo
                                          # invocation" (config restored afterwards)
```

Re-checked ELF facts (identical to section 4): 36,040-byte ELF64 `ET_EXEC`,
entry `0x8000001000` = `_start`, 5 program headers = 3 `PT_LOAD` (6,143 B
`R+X` / 720 B `R` / 16,400 B `R+W`) + `PT_GNU_RELRO` + `PT_GNU_STACK`, all
`PT_LOAD` alignments 4,096, all inside the loader's user window, `filesz ==
memsz` on every load, and no `.bss` section (only `.text`, `.rodata`,
`.data`, plus non-alloc `.symtab`/`.strtab`). `llvm-nm` shows the linked
upstream library code is real, not stubbed: `alloc::raw_vec::RawVecInner::
reserve`/`finish_grow`, `handle_alloc_error`, `core::fmt::write`,
`Formatter::pad_integral`, `core::panicking::panic_nounwind_fmt`, and
compiler-builtins `memcpy` (via `compiler-builtins-mem`).

Re-run ISA scan with the mandatory cfg: `ISA_SCAN_OK instructions=1753
unique_mnemonics=67 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0
rep_bsf_bsr_aliases=0 forbidden_target_features=0 cfg_target_features=4`
(exit 0), plus the negative test above (exit 1).

Re-run the upstream std probe (section 5): exit 101 again, same 11 errors
(2 × `cfg_select` at `sys/alloc/mod.rs:66:1` and `sys/io/error/mod.rs:1:1`,
4 × `no_threads` in `sys/sync/{condvar,mutex,once,rwlock}/no_threads.rs`,
5 × `E0432` unresolved imports in `sys/io`, `sys/thread_local`, and pals).
`grep -r` over the pinned rust-src tree confirms the string `reemplazo`
appears nowhere in `library/` — `sys/pal/mod.rs`'s `cfg_select!` falls
through to `_ => { mod unsupported; pub use self::unsupported::*; }`, so a
`std::sys::pal::reemplazo` module must be added to the std sources
themselves.

Housekeeping re-checked: stray `__pycache__/` directories are removed or
ignored by `.gitignore`'s `__pycache__/` line; `git status --short
--untracked-files=all` shows no cache entry. `user/stdpal/target` remains
ignored by `user/*/target`, and the root `Cargo.toml`/`Cargo.lock` contain no
`stdpal` member.

## Proven vs not proven

**Proven:** the pinned nightly and rust-src installation; custom-target cfg;
source compilation of upstream `core`/`alloc`; a fixed static `ET_EXEC` satisfying
the inspected load-layout invariants; absence of post-v1 instruction mnemonics
in that final linked image; scoped fmt/clippy; and the exact upstream std
failure mode.

**Not proven:** any `std` compilation or link, any `std::sys::pal::reemplazo`,
ring-3 execution of this fixture, real hardware execution, GPUI compatibility,
or the root repository's normal QEMU/xtask smoke chains. Those were deliberately
not run in this toolchain-only, isolated-workspace slice.

## 7. D2: upstream `std` I/O-error backend

`patches/0002-std-io-error-reemplazo-s1.patch` adds a `reemplazo` arm to
upstream `library/std/src/sys/io/error/mod.rs` and the new upstream-side module
`library/std/src/sys/io/error/reemplazo.rs`. It changes no target JSON, kernel,
userlib, syscall-number, or random/TLS source. The preparer applies the patch
series in C-locale lexical order: `0001` (the S0 allocator), then `0002` (this
backend). Every patch has its own forward check, application, no-longer-
applicable check, and reverse-identity check; any failure removes the generated
tree. The A2 repository-root and physical-destination guards remain before the
copy and every removal.

The backend's complete public surface is upstream's required four functions:

```rust
pub fn errno() -> i32
pub fn is_interrupted(errno: i32) -> bool
pub fn decode_error_kind(errno: i32) -> io::ErrorKind
pub fn format_error(errno: i32, f: &mut fmt::Formatter<'_>) -> fmt::Result
```

It maps Reemplazo's direct negative syscall returns as follows:

| errno | Name | `std::io::ErrorKind` | Message |
| ---: | --- | --- | --- |
| -1 | `EINVAL` | `InvalidInput` | `invalid argument` |
| -2 | `EFAULT` | `Uncategorized` | `bad address` |
| -11 | `EAGAIN` | `WouldBlock` | `resource temporarily unavailable` |
| -12 | `ENOMEM` | `OutOfMemory` | `out of memory` |
| -13 | `EPERM` | `PermissionDenied` | `operation not permitted` |
| -16 | `EBUSY` | `ResourceBusy` | `resource busy` |
| -38 | `ENOSYS` | `Unsupported` | `function not implemented` |

Every other value maps to `Uncategorized` and formats as
`unknown error (errno N)`. The gaps are deliberate and explicit: upstream has
no distinct `ErrorKind` for `EFAULT`; Reemplazo has no `EINTR`, so
`is_interrupted` is always false; and there is no libc or OS TLS. The atomic
last-error slot is process-wide because the current target is single-threaded.
It starts at zero and D2 adds no writer or syscall: `errno()` therefore returns
zero until D5's PAL syscall wrappers add the recording path. This is not
thread-local storage or a claim that I/O syscalls already exist in `std`.

From `user/stdpal/`, reproduce the diagnostic gate with:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d2-after-target \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --target targets/x86_64-reemplazo-user.json
```

The author-measured result on 2026-12-03 is exit **101** with exactly **one**
primary diagnostic, down from **four**: only the unresolved TLS-key import at
`sys/thread_local/os.rs:1` remains. No `fill_bytes` diagnostic appears with D2
alone. `STD-BUILD-LOG.md` records both exact lists and the difference table.
There is still no successful `std` library artifact or linked ring-3 image, so
D2 claims no runtime behavior, final-artifact ISA scan, Docker/QEMU result, or
cross-model verification.

## 8. D3: upstream `std` TLS-key backend

`patches/0003-std-thread-local-key-reemplazo-s1.patch` adds a `reemplazo` arm
before the empty fallback in `library/std/src/sys/thread_local/mod.rs`, plus
`library/std/src/sys/thread_local/key/reemplazo.rs`. The preparer's existing
sorted loop applies it after `0001` and `0002`; D3 does not modify the preparer,
any random source, the target JSON, the kernel, `userlib`, or the syscall ABI.

The module exports exactly the four names upstream's `os.rs` and `guard/key.rs`
import:

```rust
#[derive(Clone, Copy)]
pub struct Key { /* private slot + generation */ }
pub struct LazyKey { /* private atomic token + destructor */ }

impl LazyKey {
    pub const fn new(dtor: Option<unsafe extern "C" fn(*mut u8)>) -> LazyKey;
    pub fn force(&self) -> super::Key;
}

pub unsafe fn get(key: Key) -> *mut u8;
pub unsafe fn set(key: Key, value: *mut u8);
```

This is truthful process-local storage for the temporary single-threaded S1
target, not pretend per-thread support. The bounded table has **256 slots**,
each holding an atomic value pointer, destructor word, and generation (**6 KiB**
total on x86-64), plus one atomic claim counter. The first `force()` claims a
slot and publishes its nonzero token with a CAS; later calls return the same
slot. Slots are never reclaimed. The slot-and-generation pair is checked on
every access, so two live keys cannot alias; the 257th distinct claim aborts
with `rtabort!("out of TLS keys")` rather than wrapping onto slot zero. There
is no allocator, `Box`, syscall, or kernel round-trip.

`get` returns exactly what `set` stored and starts at null. It does not inspect,
normalise, or dereference the pointer. Upstream's without-provenance sentinel
**1** therefore survives both as `os.rs`'s "destructor running" marker and as
`guard/key.rs`'s `DEFER`; sentinel **2** survives as `RUN`. This is required by
`os.rs`'s `ptr.addr() > 1` / `== 1` branches and the guard's `DEFER`/`RUN`
transition.

The limitations are explicit:

1. There is no UAL-8 thread-exit path. The backend stores key destructors but
   never invokes them, so `thread_local!` destructors and
   `crate::rt::thread_cleanup()` never run. That is a leak, not a claim of
   cleanup. The separate `rt::cleanup()` stdout path is unaffected.
2. A working `thread_local!` also needs **D4**. Upstream `os.rs` allocates its
   value through `System`; the S0 allocator returns null and upstream aborts
   with `"Allocation failure"`. D3 proves the backend and the build boundary,
   not a running `thread_local!`.
3. Storage is process-local only because `singlethread: true` is the current
   temporary target truth. S2/UAL-8 must replace this staging backend when real
   threads land.

Reproduce the diagnostic gate from `user/stdpal/` with:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d3-after-target \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --target targets/x86_64-reemplazo-user.json
```

The author-measured result on 2026-12-03 is exit **101**. D2's one TLS `E0432`
is gone. The count changes **1 → 2** because rustc's cascade now reveals exactly
these two pre-existing D3b errors and nothing else:

```text
error[E0425]: cannot find function `fill_bytes` in module `sys`
   --> target/stdpal/rust-src/library/std/src/random.rs:148:14
error[E0425]: cannot find function `fill_bytes` in this scope
   --> target/stdpal/rust-src/library/std/src/sys/random/mod.rs:121:5
```

The exact BEFORE/AFTER lists and cascade table are in `STD-BUILD-LOG.md`. Two
preparer runs produced the same generated-tree hash; the installed toolchain
and an external canary were byte-identical before and after. The `0003` forward
check/apply/repeated-forward/reverse-identity exits were **0 / 0 / 1 / 0**, as
required. A host-only harness passed sentinel round trips, repeated-`force`
idempotence, non-aliasing live keys, and loud 257th-key exhaustion; the module
also passed its inherited Clippy envelope with `-D warnings`. The live-tree
`cargo xtask check` exited **0**.

D3 alone still has no linked `std` artifact, so it has no new final-artifact ISA
scan and no ring-3 runtime claim. No Docker/QEMU lane was run, and cross-model
review remains required before this slice can be called verified.

## 9. D3b: upstream `std` random backend and the first `std` link

`patches/0004-std-random-reemplazo-s1.patch` adds a `reemplazo` arm to upstream
`library/std/src/sys/random/mod.rs` and the new upstream-side module
`library/std/src/sys/random/reemplazo.rs`. The preparer's existing sorted loop
applies it after `0001`, `0002`, and `0003`. D3b does not modify the preparer,
the earlier patches, the target JSON, the kernel, `userlib`, or the syscall ABI.

The patch uses **Shape B**: the arm exports both `fill_bytes` and
`hashmap_random_keys`, and `target_os = "reemplazo"` is added to upstream's
`#[cfg(not(any(...)))]` exclusion list. Consequently the free
`hashmap_random_keys` at the bottom of upstream `mod.rs` is not compiled for
Reemplazo. It cannot duplicate the backend's exported name, and HashMap seeding
does not call the deliberately aborting `fill_bytes`.

There is no kernel entropy source yet. `fill_bytes` therefore follows
upstream's `unsupported` precedent and panics rather than returning predictable
bytes as random data. The target's `panic-strategy = "abort"` makes that a loud
abort. The doc comment names the future replacement: the proposed
`random_bytes` syscall **43** after the UAL-5 renumber, in D5–D7. This slice
adds no syscall number.

`hashmap_random_keys` uses only a stack address and an `AtomicU64` monotonic
counter. It has no `Box`, `Vec`, `String`, allocation, or syscall; this matters
because the S0 allocator returns null until D4. XOR with the stack address
preserves the difference between consecutive counter values, so each returned
pair has distinct keys and successive calls return different pairs. The
security posture is deliberately limited and quoted verbatim from the backend:

> These keys are not cryptographically secure: fixed user stack, no ASLR,
> and a counter starting at 0 make them constant/predictable across boots,
> not a secret. They exist only to blunt hash-flooding within one boot.

For a given call sequence, the keys repeat across boots on this target: the
user stack is fixed at `USER_END - USER_STACK_SIZE`
(`kernel/src/memory.rs:385-387`, `kernel/src/userland/spawn.rs:69-72`), there
is no ASLR, and the counter starts at 0. They are not a secret and are not a
defence against an attacker.

### Diagnostic gate

From `user/stdpal/`, reproduce the successful build with:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d3b-after-target \
  cargo +nightly-2026-11-20 -Zjson-target-spec build --release \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --target targets/x86_64-reemplazo-user.json
```

The author-measured BEFORE run on 2026-12-03, with only `0001`–`0003`, exited
**101** with exactly the two `fill_bytes` E0425 diagnostics recorded in
`STD-BUILD-LOG.md` and zero warnings. With `0004`, the build exits **0** with an
empty diagnostic list: **0** primary diagnostics and **0** warnings. The count
therefore goes **2 → 0**, with no new diagnostic revealed.

### Opt-in real `std`-linked fixture

`examples/std-linked.rs` is a separate, opt-in example; it does not change the
default `no_std` `core,alloc` fixture. It uses `#![feature(restricted_std)]`,
`format!`, `String`, `Vec`, and `HashMap`. The package build script supplies the
established `user.ld` fixed-address layout; the additional
`examples/std-linked.ld` overlay supplies `ENTRY(main)`, rooting the exported
Rust `main` without changing the default fixture's `ENTRY(_start)` or requiring
a `_start` stub. Build it from `user/stdpal/` with:

```sh
RUST_SRC=$(./prepare-sysroot.sh)
env __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" \
  CARGO_TARGET_DIR=target/stdpal/d3b-std-linked-target \
  cargo +nightly-2026-11-20 rustc --release --example std-linked \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    -- -C "link-arg=-T$PWD/examples/std-linked.ld"
```

The link exits **0** with no diagnostics or warnings. The resulting
**46,232-byte** artifact is
`target/stdpal/d3b-std-linked-target/x86_64-reemplazo-user/release/examples/std-linked`.
Its three page-rounded `PT_LOAD` extents are five `R-X` pages at
`0x8000001000..0x8000006000`, one `R--` page at
`0x8000006000..0x8000007000`, and two `RW-` pages at
`0x8000007000..0x8000009000`: **8 pages total**, with 4 KiB alignment. The full
file/memory sizes and SHA-256 are in `STD-BUILD-LOG.md`.

**The artifact is not bit-reproducible across build roots.** Three distinct
SHA-256 values have been observed for the same source. For the first two
builds, the difference was fully localised to the crate-disambiguator string
in `.rodata` and the matching symbol names (rustc derives that hash from the
crate's absolute source identity): `.text` and `.data` were **byte-identical**,
and the page-rounded `PT_LOAD` extents and ISA verdict were identical. The
third isolated build also retained the same size, 8-page extents, and v1 scan
verdict under the corrected scanner. The **extents** and the **scan** are the
reproducible measurements; a SHA-256 identifies one build, not the port.
`STD-BUILD-LOG.md` records all three hashes, their exact `shasum -a 256`
command, and the original byte-level comparison. **D1 must never size its page
caps from a SHA-256.**

The final-artifact scan used the pinned toolchain's `llvm-objdump`, the
mandatory cfg, and the two-argument scanner:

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

The helper's exact underlying cfg command is:

```sh
rustc +nightly-2026-11-20 -Zunstable-options --print cfg \
  --target targets/x86_64-reemplazo-user.json \
  -C target-cpu=x86-64 > target/stdpal/d3b-evidence/target-cfg.txt
```

All three steps exited **0**. The actual corrected-scanner output is:

```text
ISA_SCAN_OK instructions=4906 unique_mnemonics=86 sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0 rep_bsf_bsr_aliases=9 forbidden_target_features=0 cfg_target_features=4
```

The nine aliases require explanation, not a ceiling change. Bytes `F3 0F BC`
(and `F3 0F BD`) encode both TZCNT/LZCNT on a BMI/LZCNT-capable processor and
BSF/BSR with a redundant REP prefix on a pre-BMI processor; no byte pattern
can distinguish those readings. With the pinned LLVM, the non-BMI lowering is
`rep bsf`/`rep bsr`, which is x86-64-v1-legal on Merom. The scanner therefore
accepts only the `tzcnt`/`lzcnt` **labels** under the mandatory cfg gate, and
reports their count. A cfg containing `bmi1`, `bmi2`, `lzcnt`, an unknown
feature, or any other post-v1 feature fails even when the disassembly is
clean; a `tzcnt` disassembly plus a `bmi1` cfg also fails. The measured cfg has
exactly the four baseline features shown above. The operator's byte-level
review also found that every one of these nine sites is guarded by a
zero-check branch, so BSF-versus-TZCNT's zero-input difference is unobservable
in this artifact. This is an alias policy for this measured lowering, not
permission to emit BMI.

The old one-argument scanner falsely passed this artifact and an empty
disassembly. Its 4,928 count also included 22 standalone `lock` prefix lines;
the corrected 4,906 count excludes those prefixes but scans every following
real instruction. `STD-BUILD-LOG.md` records the isolated positive gate, the
old scanner's false PASS, and each negative control's exit code.

Two preparer runs both exited **0** and produced the identical 3,788-file
content hash `7be57ad7477207c2fd8e5a11edcd18957589897e05d556c1602d1b9b85db758d`.
The installed 3,784-file toolchain hash stayed
`2a0deaf50fb71878e7721a2ec8e8be9f2522293b512e5be4562dbd672fdde4fc`.
`STD-BUILD-LOG.md` gives the exact Python tree-hash command that re-derives
both values; the external one-file canary was unchanged and no un-re-derivable
canary digest is quoted. The `0004` forward-check/apply/repeated-forward/
reverse-check exits were **0 / 0 / 1 / 0** after the earlier series; all six
earlier-patch files compared byte-identical afterward. A host-only harness
passed two tests against the exact generated backend.
`python3 -m unittest discover -s user/stdpal/tests -v` exited **0** with **17**
scanner tests, and the live-tree `cargo xtask check` exited **0**.

This is an author-measured compile/link result, **not** cross-model
verification or a ring-3 runtime claim. No Docker/QEMU or real-hardware lane
was run. The S0 allocator still returns null, so the example's allocation-using
body cannot run successfully yet; D4 is still required. `fill_bytes` still
aborts intentionally until real OS entropy lands. Cross-model review remains
required before D3b can be called verified.

## 10. D4: the mapping-backed `std` allocator

`patches/0005-std-alloc-reemplazo-s1.patch` replaces only the S0 bodies in
`library/std/src/sys/alloc/reemplazo.rs`. It leaves the dispatch arm from
`0001`, every file added by `0002`–`0004`, the target JSON, the preparer, the
kernel, `userlib`, and the syscall ABI unchanged. The ordered series is now:

| Patch | Role |
| --- | --- |
| `0001-std-alloc-reemplazo-s0.patch` | allocator dispatch and the always-null S0 substrate |
| `0002-std-io-error-reemplazo-s1.patch` | I/O-error backend (D2) |
| `0003-std-thread-local-key-reemplazo-s1.patch` | process-local TLS-key backend (D3) |
| `0004-std-random-reemplazo-s1.patch` | fail-closed random backend and the first clean `std` link (D3b) |
| `0005-std-alloc-reemplazo-s1.patch` | mapping-backed `alloc`, `alloc_zeroed`, `dealloc`, and `realloc` (D4) |

### Mapping, length, and alignment contract

Every nonzero allocation is one **distinct** anonymous mapping. Both `alloc`
and `dealloc` use the same pure length function,
`page_round(layout.size())`; the value passed to `mmap` is therefore already
page-rounded, and the value passed to `munmap` is byte-identical to it. The
mapping base itself is returned to the caller. This is deliberately **not**
the exact-byte convention: the kernel records the requested length and only
releases an exact base/length match, so exact-byte unmapping or an in-place
shrink that changed the page count would make a later legal `dealloc` fail.

The page-aligned base satisfies every power-of-two layout alignment through
4096. Alignments above 4096 return null. This is a known capability gap, not
arbitrary-alignment support: the live `munmap` cannot trim a sub-range, and an
over-allocated mapping's base cannot be reconstructed from `(ptr, layout)`.
The separate proposed `mem_map_aligned` syscall is **51** under D-15; D4 adds
no syscall and does not implement that future work.

`alloc_zeroed` relies explicitly on the kernel's zero-filled-frame `mmap`
contract. A zero-sized allocation returns null defensively. A negative or zero
syscall result becomes null; upstream's infallible allocation path then turns
it into `AllocError` and a non-unwinding abort. A failed `munmap`, a double
release, a null release, or an invalid release layout calls
`crate::process::abort()` directly without formatting, allocating, or unwinding
through `GlobalAlloc`.

`realloc` uses **R1**: map new, copy `min(old_size, new_size)`, then release the
old mapping with its original layout. There is no in-place shrink. Allocation
failure leaves the old mapping live and byte-identical. The defensive
`new_size == 0` case returns null without mapping or releasing anything. R1's
transient cost is two live mappings (old plus new), which the harness includes
in its peak accounting.

### The testable syscall seam

The PAL cannot use the repository's `userlib` crate. Both traps therefore go
through one `unsafe fn reemplazo_syscall(nr: u64, a1: u64, a2: u64) -> i64`.
With `not(reemplazo_harness)`, it issues the live `int 0x80` ABI with syscall
31 (`mmap`) or 32 (`munmap`). With `reemplazo_harness`, it calls the host's
single `reemplazo_harness_syscall` symbol instead. The generated module imports
`core::alloc::Layout` and `core::ptr`, so the host mounts that **exact file** in
a submodule; the harness definition remains outside the mounted namespace,
avoiding the same-scope `include!` name collision.

The `std` build declares but does not set the cfg with
`RUSTFLAGS="--check-cfg=cfg(reemplazo_harness)"`. It consequently compiles only
the raw-assembly arm, and the linked artifact has no
`reemplazo_harness_syscall` reference. The harness additionally sets the cfg
and declares `cfg(test)`; the latter is required under `-D warnings` for the
`#[test]` attribute-macro expansion on this pinned nightly.

In a fresh physical clone, the BEFORE and AFTER `std` builds both exited **0**
with **0 diagnostics and 0 warnings**. The real `std`-linked example also linked
with exit **0** and no diagnostics. Its 46,768-byte artifact retains the same
three extents (5 + 1 + 2 = **8 pages**) and passes the mandatory-cfg ISA scan:
5,211 instructions, 87 unique mnemonics, zero SSE3/SSSE3, SSE4/POPCNT,
AVX/AVX-512, `FORBIDDEN_OTHER`, or forbidden target features, and the same nine
baseline-legal rep-bsf/bsr aliases. Empty input, four synthetic forbidden
mnemonics, and a `bmi1` cfg each make the scanner exit **1**. Exact commands,
the ELF dump, and all outputs are in `STD-BUILD-LOG.md`.

### Post-D1 accounting

The constants are re-read from `mmpolicy/src/lib.rs`,
`kernel/src/memory.rs`, and `kernel/src/userland/syscall.rs` on every
invocation. The runner also executes the dependency-free host-only
`mmpolicy` binary `stdpal-caps`, which prints the compiled parent-frame cap and
the inventory required by `max_table_frames_for_adjacent_spans`; the harness
refuses to run if they differ. The generated PAL's `PAGE_SIZE`, `NR_MMAP`, and
`NR_MUNMAP` declarations must exactly match these live-tree values. The measured
`std` ELF still charges 8 `PT_LOAD` pages plus 4 stack pages; three loader
VMAs plus the stack take 4 VMA slots. The fake also reserves the two possible
surface VMAs, a conservative 6 reserved VMAs in total.

| Quantity | Post-D1 bound | D4 host measurement |
| --- | ---: | ---: |
| Mapping request at `size = 1`, `4095`, `4096` | page rounding | 1 page; rounded `mmap`/`munmap` length 4096 |
| `size = 4097` | page rounding | 2 pages; rounded length 8192 |
| Per-mapping maximum | 96 pages = **393,216 bytes** (384 KiB) | exactly 96 pages accepted; the next byte is `EINVAL` (`-1`) → null |
| Live pages | **96** | loader 12 + acceptance-fixture peak 12 = **24** |
| Live VMAs | **38** | 6 reserved + acceptance-fixture anonymous peak 8 = **14** |
| R1 grow probe (8000 → 16000 bytes) | same page/VMA bounds | peak 12 + 2 + 4 = **18 pages**, 6 + 2 = **8 VMAs** |
| Cumulative anonymous window | **1024 pages = 4,194,304 bytes** (4 MiB) | acceptance fixture **12 pages = 49,152 bytes** |
| Parent-table-frame inventory | **11 required / 11 cap** | read from the compiled policy; the adjacent 4 MiB anonymous + 16 MiB surface spans require 11 |
| Loader-owned kernel inventories | **128 pages / 64 table frames** | only the loader charges these: **12 pages** and conservatively about **7 table frames** |

The acceptance fixture holds six one-page allocations while an 8000-byte
allocation grows to 16000 bytes. Its R1 peak is therefore
`12 loader + 6 small + 2 old + 4 new = 24` pages and
`6 reserved + 6 small + 2 old/new = 14` VMAs. After every release it returns to
12 pages and 6 reserved VMAs. Its cumulative consumption is
`2 old + 6 small + 4 new = 12` pages.

The cumulative window, not the live-page budget, is the runaway bound for a
one-page allocate/free loop: **1024 complete cycles** consume all 4 MiB while
the live charge returns to the 12 loader pages after every cycle. Mapping
number 1025 receives `ENOMEM` (`-12`), the PAL returns null, and the explicit
allocation-error child dies with `SIGABRT`; it neither hangs nor reports
success. Equivalently, an eight-page-per-cycle workload survives 128 cycles.
Freed VMA slots are reused, but freed addresses are never reused.

`memory::map_user_page(` has exactly two call sites, both in
`kernel/src/userland/load.rs` (the ELF extents and four-page stack). `sys_mmap`
uses `prepare_current_leaf` + `write_entry_phys`, so anonymous D4 mappings do
not enter `MAX_USER_PAGES`/`MAX_USER_TABLES`; those inventories bound only the
loader charge above. The fake does **not** model the parent-table-frame charge
or the overlap preflight; its `CAPS` line says `table_frame_charge=not_modelled`.
The parent-frame bound itself is pinned by `mmpolicy`'s host tests and by the
compiled cap-versus-required check above.

### One-command host proof

From `user/stdpal/`:

```sh
python3 alloc-harness/run.py
```

The runner invokes `prepare-sysroot.sh`, mechanically re-reads the caps,
compiles the exact generated PAL, runs 17 tests, restores the generated file,
and requires all eight mutations to fail. It derives the compilation target
from `rustc -vV` (`x86_64-apple-darwin` on the measured host). Its underlying
compile command is:

```sh
rustc --edition=2024 --test -D warnings \
  --cfg reemplazo_harness \
  '--check-cfg=cfg(reemplazo_harness)' \
  '--check-cfg=cfg(test)' \
  --target x86_64-apple-darwin \
  -o target/alloc-harness/alloc-harness \
  alloc-harness/harness.rs
```

The tests cover rounded length classes, every supported alignment and the
over-page refusal, zeroed and zero-sized allocation, distinct/no-reused
mappings, exact whole unmapping, R1 grow/shrink/copy/failure/zero-size behavior,
per-mapping/live-page/VMA/window exhaustion, non-unwinding aborts, and the
acceptance accounting. The fatal cases distinguish over-cap kernel rejection,
the `mapping_len == None` refusal, and the pre-syscall null-release refusal.
The mutation sweep removes the harness cfg, rounds down, drops the alignment
check, uses exact-byte unmap, swallows `munmap` failure, drops the null-release
check, returns a nonzero pointer for zero size, and returns a fresh pointer for
zero-sized `realloc`. No mutation survives. The null-check mutant is killed by
a child that would otherwise receive a deliberately forced successful fake
`munmap`, so the case cannot pass through the generic `EINVAL` path by accident.

This remains a host-proved allocator plus a patched-`std` build/link proof. It
is not ring-3 execution, real-hardware validation, or cross-model verification.
The operator owns `smoke-user` (36 milestones; 37 vector entries including the
separate compositor log line), `stdhello-test`, and every other Docker/QEMU
lane. D4 runs none of them and changes no expected marker or lane behavior.
Cross-model review of this slice is **pending**.
