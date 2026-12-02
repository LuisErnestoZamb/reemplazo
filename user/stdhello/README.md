# ALLOC_P0 — real ring-3 `alloc`, not `std`

`stdhello` is a `no_std` + `alloc` ET_EXEC proof. It does **not** contain or
claim Rust `std`, GPUI support, or `STD_PAL_OK`.

The `PageAllocator` requests zeroed user pages through syscalls 31/32. Each
allocation has its own kernel VMA; there is no static-array heap. The proof
grows and checks a `Vec<u8>` and a `String`, forces both to reallocate, formats
a report with `format!`, writes it through the real `write(1, …)` console path,
and checks neighbouring sentinels after reallocation and drops. Successful
ring-3 execution prints `ALLOC_P0_OK`; failure prints `ALLOC_P0_FAIL` and exits
nonzero.

## P0 kernel contract

- `mmap(len)` chooses the address and returns zero-filled, anonymous, user-RW
  pages. One mapping is at most 64 pages; a process has at most 64 live
  allocation pages and 16 live VMAs.
- `munmap(address, len)` accepts only the exact base and originally requested
  length of one live mapping. Partial unmap, splitting, hints, file mappings,
  `mprotect`, and virtual-address reuse are intentionally absent.
- Virtual addresses advance through a bounded 1 MiB window above the loader's
  highest mapping. Physical data frames are released on unmap. Empty paging
  table frames stay allocated; process/address-space teardown retains the
  existing scheduler tombstone policy and is not solved by P0.
- Allocations support alignments up to one page; over-aligned requests return
  null. Stable `alloc`'s default allocation-error path reaches this binary's
  panic handler, which prints a failure and exits nonzero.
- The legacy two-VMA `userptr` envelope extends to the allocation high-water
  mark. Existing per-page PRESENT/USER/RW checks remain mandatory, so holes
  left by unmap are not dereferenceable through syscall buffers.

These limits make P0 a deliberate vertical slice, not a general-purpose memory
manager. A production allocator should add VMA reuse/free ranges, demand
paging, per-process resource teardown, and eventually `mprotect`/guard pages.

## Build the P0 ELF (installed stable toolchain)

The actual P0 build uses the already installed `x86_64-unknown-none` `core`.
No host kernel build, root workspace edit, or `target-cpu=native` is involved:

```sh
cd user/stdhello
RUSTFLAGS='-C target-cpu=x86-64 -C relocation-model=static -C code-model=large' \
  cargo build --release --target x86_64-unknown-none
objdump -p target/x86_64-unknown-none/release/user-stdhello
objdump -h target/x86_64-unknown-none/release/user-stdhello
```

The linker script keeps one fixed-address image, folds `.bss` input into the
established `.data` output when RW data exists, emits no `.bss` output section,
and never requests a writable+executable `PT_LOAD`.

## Custom target and the remaining `STD_PAL_OK` work

`targets/x86_64-reemplazo-user.json` is the future `build-std` target: x86-64
baseline with SSE/SSE2 only, no SSE3/SSSE3 requirement, no SSE4/POPCNT/AVX,
static relocation, large code model, `rust-lld`, and `panic=abort`. The custom
`os = "reemplazo"` is intentional: it must select a real std PAL rather than
silently using the unsupported PAL.

A custom target has no prebuilt `core`/`alloc`/`std`. The pinned stable 1.98.1
toolchain also lacks `rust-src`, and stable Cargo cannot run `-Z build-std`.
Therefore P0 builds with `x86_64-unknown-none`; the JSON is syntax/CFG checked,
not presented as a completed std build.

Before attempting `build-std`, the following work is still required:

1. Add `std::sys::pal::reemplazo` and its cfg dispatch in the exact Rust source
   version used for the build. Wire allocation to the validated page syscalls,
   and implement stdout/stderr plus the `std::io` error/result conventions.
2. **Threads/TLS/futex:** real thread creation and stacks, scheduler blocking
   and wakeup, thread IDs/join/detach, thread-local destructors and TLS access,
   futex wait/wake, and synchronization primitive support. P0 is single-threaded
   and has none of these.
3. **Time:** std-compatible `Instant` and `SystemTime`, clock precision and
   sleep/deadline behaviour. The existing boot-millisecond syscall is only a
   possible monotonic source; there is no wall-clock/std wrapper yet.
4. **Filesystem:** std fd ownership and `File`/`OpenOptions`/`Read`/`Write`/
   `Seek`, paths, metadata, directories, removal/rename and error mapping. The
   small existing volume syscalls are not the official std FS PAL.
5. **Random:** a kernel-backed cryptographic entropy syscall and std `hashmap`
   random seed support. No entropy API exists in P0.
6. **Process:** std argv/env/current-dir handling, spawn/wait/status and stdio
   inheritance. P0 has exit and a restricted spawn path, not the std process
   PAL. Also complete args/env, panic/stack-overflow hooks and any required
   `std::net` surface before claiming broader std/GPUI compatibility.
7. Install a pinned nightly with `rust-src`, implement the PAL in that source
   tree, then use `-Z build-std=std,panic_abort` (and the required
   compiler-builtins memory feature if the link needs it) against the custom
   target. Do not treat a successful host/std or unsupported-PAL build as a
   ring-3 proof.

`STD_PAL_OK` is earned only when the resulting custom-target, std-linked ELF
runs in ring 3 and its std console, allocation, and each claimed PAL service
pass runtime tests. `ALLOC_P0_OK` alone does not establish that milestone, and
GPUI additionally needs its actual windowing, input, threading, timing, font,
and graphics dependencies satisfied.
