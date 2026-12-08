# Porting upstream Rust `std` to Reemplazo — PAL inventory and staged plan

## 1. Status

Status: **plan; partially implemented.** The document adds no code of its own,
but the patch substrate it planned now exists (`user/stdpal/patches/`, eight
patches) and the syscall block it asked for is live (`docs/syscall-abi.md`).
The stages not yet demonstrated remain planned. The document asserts nothing
that has not been executed.

Subject: make the **official upstream** Rust `std` compile, link, and run for
`target_os = "reemplazo"` by adding `std::sys::pal::reemplazo` (and the
per-subsystem `std::sys` modules it depends on) to a patched copy of the pinned
nightly's `rust-src`. This is the approach the existing groundwork already
names as the only reproducible one: "Editing an untracked installed toolchain in
place is not a reproducible port" (`user/stdpal/README.md:300`), with the two
acceptable shapes being a reviewable `rust-lang/rust` fork based on commit
`6905905bb7727fd0f9223f5fdc9ad4e62236d5a2` or "a reproducibly patched
copy/package of this nightly's `rust-src` in a custom sysroot used by
build-std" (`user/stdpal/README.md:295-298`).

Method: every statement about the Reemplazo tree cites `path:line` or exact
command output. Every statement about upstream `std` cites a path and line
inside the pinned nightly's `rust-src`; the sysroot location and the
abbreviation used below are given in §7.

Live ABI boundary: the whole live userland syscall surface is the 67 ratified
numbers spanning `0..=72` (`docs/syscall-abi.md:10`); number 58 and the range
`62..=66` remain reserved there. Numbers 33–36 are the UAL-4b shared surface
calls (`gfx_surface_create`/`map`/`read`/`unmap`), landed in commit
`bf6e7a3`; 37–39 are UAL-5's window calls (`gfx_window_create`/`present`/
`destroy`), and 40–41 are UAL-6's event calls (`gfx_event_read`/
`gfx_wait_event`) — graphics ABIs with no `std` surface. The `std` port's
numbers are live as well: 42–57 are the clocks, entropy, filesystem gaps,
argv, aligned mapping, thread/TLS and futex calls of §4.2, and 59–61 are
`wait_any`, `pipe_create` and `spawn_path` (D-47 moved `spawn_path` from 58 to
61). A number absent from the live table is a reservation, not an ABI.

---

## 2. The recorded `build-std=std` failure — the 11 errors

The pinned, unmodified `rust-src` was probed with the honest upstream command
(`user/stdpal/README.md:249-254`):

```text
cargo -Zjson-target-spec build --release \
  -Z build-std=std,panic_abort \
  -Z build-std-features=compiler-builtins-mem \
  --target targets/x86_64-reemplazo-user.json
```

It failed with **exit 101** (`user/stdpal/README.md:256`), and the eleven
recorded diagnostics are reproduced verbatim at `user/stdpal/README.md:260-282`
and re-verified on 2026-12-01 with "exit 101 again, same 11 errors"
(`user/stdpal/README.md:366-369`). They are the port's work list.

| # | Diagnostic (verbatim, condensed) | Upstream site | Why it fires for `target_os = "reemplazo"` | What must land to clear it |
| --- | --- | --- | --- | --- |
| 1 | `error: none of the predicates in this cfg_select evaluated to true` | `sys/alloc/mod.rs:66:1` | The `cfg_select!` at `sys/alloc/mod.rs:66-111` lists unix/wasi/teeos/trusty, windows, hermit, motor, sgx, solid, uefi, vexos, wasm, xous, zkvm. No arm matches, so no `imp` alias is created. | a `target_os = "reemplazo"` arm plus a `sys/alloc/reemplazo` module |
| 2 | `error: none of the predicates in this cfg_select evaluated to true` | `sys/io/error/mod.rs:1:1` | The arms at `sys/io/error/mod.rs:1-38` are hermit, motor, sgx, solid, uefi, unix/wasi/teeos, windows, xous, and a generic arm for vexos/wasm/zkvm/trusty. None matches. | a `target_os = "reemplazo"` arm plus a `sys/io/error/reemplazo` module |
| 3 | `error: Using no_threads implementation on a target with threads` | `sys/sync/condvar/no_threads.rs:15:1` | `compile_error!` fires when `target_has_threads` is true (`sys/sync/condvar/no_threads.rs:5-15`). The target spec (`user/stdpal/targets/x86_64-reemplazo-user.json`) declares no thread opt-out, so the predicate held. | a real condvar over a kernel futex |
| 4 | `error: Using no_threads implementation on a target with threads` | `sys/sync/mutex/no_threads.rs:13:1` | Same predicate, same reason. | a real mutex over a kernel futex |
| 5 | `error: Using no_threads implementation on a target with threads` | `sys/sync/once/no_threads.rs:15:1` | Same predicate, same reason. | a real `Once` over atomics |
| 6 | `error: Using no_threads implementation on a target with threads` | `sys/sync/rwlock/no_threads.rs:13:1` | Same predicate, same reason. | a real rwlock over a kernel futex |
| 7 | `error[E0432]: unresolved imports crate::sys::io::{decode_error_kind, errno, format_error, is_interrupted}` | imported at `io/error.rs:10` from `sys/io/mod.rs:54` | `sys/io/mod.rs:54` re-exports the four names out of the `error` submodule, which is empty because error 2 selected no implementation. | `sys/io/error/reemplazo` exporting `decode_error_kind`, `errno`, `format_error`, `is_interrupted` |
| 8 | `error[E0432]: unresolved import imp` | `sys/alloc/mod.rs:113` (`pub use imp::{alloc, dealloc, realloc}`) | The `use … as imp` alias only exists inside a matched `cfg_select` arm; error 1 matched none. | the same `sys/alloc/reemplazo` module as error 1 |
| 9 | `error[E0432]: unresolved imports error::{decode_error_kind, errno, format_error, is_interrupted}` | `sys/io/mod.rs:54` | The same chain as error 7, seen from the re-export site. | the same `sys/io/error/reemplazo` module as error 2 |
| 10 | `error[E0432]: unresolved imports super::key::{Key, LazyKey, get, set}` | `sys/thread_local/os.rs:1` | `sys/thread_local/mod.rs:36-58` routes a non-`target_thread_local` target to the `os` backend (`sys/thread_local/mod.rs:53-57`), and `sys/thread_local/os.rs:1` imports `super::key::{Key, LazyKey, get, set}`. The `key` submodule's own `cfg_select!` (`sys/thread_local/mod.rs:166-217`) ends in `_ => {}` (line 216), selecting no backend. | a `target_os = "reemplazo"` arm in the `key` dispatch plus a `sys/thread_local/key/reemplazo` module |
| 11 | `error: could not compile std (lib) due to 11 previous errors` | — | rustc's summary line; it is the aggregate of errors 1-10. | all of the above |

Two groups among the eleven are structural rather than additive, and they set
the shape of the whole port:

- Errors 1, 2, 8 and 9 all come from one mechanism: upstream's `std` reaches
  the OS through `cfg_select!` dispatch tables that have **no fallback arm**
  (`sys/alloc/mod.rs:66-111` and `sys/io/error/mod.rs:1-38` both end without a
  catch-all). Every `std::sys` module whose dispatch lacks a fallback must be
  given a `target_os = "reemplazo"` arm, one module at a time.
- Error 3-6 show that upstream's `no_threads` sync backends deliberately
  `compile_error!` rather than silently degrade when `target_has_threads` is
  set. The groundwork is explicit that this must not be dodged: the target
  carries `singlethread = true` as a **temporary S1-only exception**, it must
  be **removed in S2**, and that gate is owned by the UAL-8 row of
  `docs/roadmap.md` (R5 below). See `user/stdpal/README.md` §3 and
  `user/stdpal/PATCHING.md` for the disclosure.

`grep -r` over the pinned `rust-src` confirms the string `reemplazo` appears
nowhere in `library/` (`user/stdpal/README.md:370-371`), and
`sys/pal/mod.rs`'s `cfg_select!` falls through to
`_ => { mod unsupported; pub use self::unsupported::*; }`
(`user/stdpal/README.md:371-374`), so `std::sys::pal::reemplazo` must be added
to the `std` sources themselves.

---

## 3. PAL module inventory

### 3.1 The upstream `std::sys::pal` shape

`sys/pal/mod.rs:1-67` is a pure `cfg_select!` over operating systems. The
directories that exist under `sys/pal/` are: `hermit`, `itron`, `motor`, `sgx`,
`solid`, `teeos`, `trusty`, `uefi`, `unix`, `unsupported`, `vexos`, `wasi`,
`wasm`, `windows`, `xous`, `zkvm`. For `target_os = "reemplazo"` the dispatch
lands on `unsupported` (`sys/pal/mod.rs:63-66`), whose entire content is
`sys/pal/unsupported/mod.rs:1-4` re-exporting `sys/pal/unsupported/common.rs`.
That file is 21 lines of refusals: `init`/`cleanup` are empty
(`sys/pal/unsupported/common.rs:5-9`), `unsupported()` returns
`Error::UNSUPPORTED_PLATFORM` (`sys/pal/unsupported/common.rs:11-17`), and
`abort_internal` calls `core::intrinsics::abort_immediate()`
(`sys/pal/unsupported/common.rs:19-21`).

The closest structural model for a bare-metal, non-Unix target is Hermit.
`sys/pal/hermit/mod.rs` provides the shape a Reemplazo PAL should copy:
a `time` module re-exported from the Unix time implementation
(`sys/pal/hermit/mod.rs:24-25`), `unsupported`/`unsupported_err`
(`:27-33`), `abort_internal` (`:35-37`), `init(argc, argv, sigpipe)` (`:41-45`),
`cleanup()` (`:49`), `runtime_entry(argc, argv, env)` (`:51-75`), the
`IsNegative` trait with `cvt`/`cvt_r` (`:77-120`). The Reemplazo PAL needs the
same set, with `cvt`/`cvt_r` implementing Reemplazo's **negative-errno**
convention instead of Hermit's negative-return convention.

### 3.2 The `std::sys` modules that must be wired

Every row below was read in the pinned `rust-src`. "Selected today" is what
the `cfg_select!` picks for `target_os = "reemplazo"`.

| Upstream module | Dispatch site | Selected today | What the Reemplazo side must supply |
| --- | --- | --- | --- |
| `sys/pal` | `sys/pal/mod.rs:6-67` | `unsupported` (`:63-66`) | `pal::reemplazo` with `time`, `cvt`, `cvt_r`, `init`, `cleanup`, `runtime_entry`, `abort_internal` |
| `sys/alloc` | `sys/alloc/mod.rs:66-111` | **none** (error 1) | `alloc`, `dealloc`, `realloc` over `mmap`/`munmap`; `alloc_zeroed` has its own `cfg_select!` at `:115-125` that also needs a Reemplazo arm |
| `sys/io/error` | `sys/io/error/mod.rs:1-38` | **none** (error 2) | `decode_error_kind`, `errno`, `format_error`, `is_interrupted`, plus `errno_location` for thread-local errno |
| `sys/io` | `sys/io/mod.rs:54` | broken re-export (errors 7, 9) | the re-export resolves once `sys/io/error` has a backend |
| `sys/sync/mutex` | `sys/sync/mod.rs:3` | `no_threads` (error 4) | futex-backed mutex |
| `sys/sync/condvar` | `sys/sync/mod.rs:1` | `no_threads` (error 3) | futex-backed condvar |
| `sys/sync/rwlock` | `sys/sync/mod.rs:6` | `no_threads` (error 6) | futex-backed rwlock |
| `sys/sync/once` | `sys/sync/mod.rs:4` | `no_threads` (error 5) | atomic `Once`/`OnceState` |
| `sys/sync/futex` | `sys/sync/futex/mod.rs:1-39` | `_ => {}` (`:38`) — no futex at all | `futex_wait`/`futex_wake` over a user word |
| `sys/sync/thread_parking` | `sys/sync/thread_parking/mod.rs:1-46` | `unsupported` (`:42-45`) | a `Parker`; the existing `sys/sync/thread_parking/futex.rs:1-16` depends only on the generic futex API (`crate::sys::sync::futex::{futex_wait, futex_wake}`, `SmallFutex`, `SmallPrimitive`) and can be reused unchanged |
| `sys/thread_local` | `sys/thread_local/mod.rs:36-58` | `os` (`:53-57`) | a `key` backend arm in `sys/thread_local/mod.rs:166-217`; destructors and `guard` |
| `sys/thread` | `sys/thread/mod.rs:1-136` | `unsupported` (`:129-135`) | `Thread::new`, `join`, `sleep`, `yield_now`, `available_parallelism`, `DEFAULT_MIN_STACK_SIZE` |
| `sys/time` | `sys/time/mod.rs:1-43` | `unsupported` (`:39-42`) | `Instant`, `SystemTime`, `UNIX_EPOCH` |
| `sys/random` | `sys/random/mod.rs:1-108` | `_ => {}` (`:107`) — the `hashmap_random_keys` fallback at `:110-125` needs `fill_bytes` | `fill_bytes` |
| `sys/stdio` | `sys/stdio/mod.rs:3-52` | `unsupported` (`:48-51`) | stdin/stdout/stderr, `is_terminal` |
| `sys/fs` | `sys/fs/mod.rs:8-54` | `unsupported` (`:50-53`) | the file-descriptor surface behind `std::fs` |
| `sys/args` | `sys/args/mod.rs:16-71` | `unsupported` (`:67-70`) | `init`, `args`; also extend the `#[cfg(...)]` gate at `sys/args/mod.rs:5-14` that compiles the shared `common` module |
| `sys/env` | `sys/env/mod.rs:17-62` | `unsupported` (`:58-61`) | `init`, `getenv`, `setenv`, `remove_var`; also extend the `common` gate at `sys/env/mod.rs:5-15` |
| `sys/process` | `sys/process/mod.rs:1-22` | `unsupported` (`:18-21`) | `Command`, `Child`, `ExitStatus`, `getpid` |
| `sys/paths` | `sys/paths/mod.rs:1-65` | `unsupported` (`:61-64`) | `getcwd`, `home_dir`, `temp_dir`, `split_paths` |
| `sys/net` | `sys/net/mod.rs:1-7` | not OS-gated in the same way | `TcpStream`, `TcpListener`, `UdpSocket`, `hostname` |
| `sys/pipe` | `sys/pipe/mod.rs:3-20` | `unsupported` (`:16-19`) | `pipe` for `Command` stdio piping |
| `sys/exit` | `sys/exit.rs:94-152` | the `_` arm calls `core::intrinsics::abort_immediate()` (`:148-151`) | a `target_os = "reemplazo"` arm that exits through the kernel instead of aborting |

The shape of the port is therefore **two layers**, not one: a
`std::sys::pal::reemplazo` module that owns the facade (`time`, `cvt`,
`init`, `runtime_entry`), **and** one `target_os = "reemplazo"` arm per
`std::sys` module that needs one. The groundwork already states this
conclusion: "one new `pal/mod.rs` branch alone is insufficient for this
nightly" (`user/stdpal/README.md:305`).

### 3.3 The proposed `std::sys::pal::reemplazo` contents

| PAL item | Model | Reemplazo obligation |
| --- | --- | --- |
| `time` | `sys/pal/hermit/mod.rs:24-25` re-exports `../unix/time.rs` | a Reemplazo time module over the monotonic and wall-clock calls of §4.2 |
| `cvt` / `cvt_r` | `sys/pal/hermit/mod.rs:106-120` | convert the ABI's **negative** errno returns into `io::Error`; `is_interrupted` must map `-11` (`EAGAIN`) to `Interrupted` (`docs/syscall-abi.md:175`) |
| `init(argc, argv, sigpipe)` | `sys/pal/hermit/mod.rs:41-45` | seed `sys::args` from the `proc_args` call (§4.2) |
| `cleanup()` | `sys/pal/hermit/mod.rs:49` | release ring-3 resources at exit |
| `runtime_entry(argc, argv, env)` | `sys/pal/hermit/mod.rs:51-75` | call `main`, run TLS destructors, `rt::thread_cleanup`, then exit — the current `_start` in `user/stdpal/start.S:5-8` only calls `main` and has no argc/argv contract |
| `abort_internal()` | `sys/pal/hermit/mod.rs:35-37` | trap to the kernel's `exit` path with an abort status distinct from a normal exit |

---

## 4. Kernel syscall support: live surface and the D-15 block

### 4.1 What the live surface can serve today

The live ABI is `0..=72` (`docs/syscall-abi.md:10`). The rows below are the
original pre-`std` subset (`0..=39`) that a `std` PAL could use, with the gap
that remained; the calls added for `std` are §4.2.

| # | Live call | `std` surface it can serve | Gap that remains for a real `std` |
| --- | --- | --- | --- |
| 0 | `write` (console) | raw stdout/stderr writes | console-only; fd `0` is refused with `EINVAL` and fds `1`/`2` are the same console (`docs/syscall-abi.md:116-119`); no `is_terminal` answer |
| 1 | `exit` | process termination | no distinct abort status; `sys_exit` is the fail-closed fallback (`docs/syscall-abi.md:120-124`) |
| 2 | `yield` | `thread::yield_now` | — |
| 3 | `time` | a millisecond tick source | milliseconds since boot only (`docs/syscall-abi.md:83`), and the kernel derives it from a 100 Hz PIT (`kernel/src/clock.rs:23-25`, `kernel/src/pit.rs:14`), so the real resolution is 10 ms, not 1 ms |
| 4 | `read` (console) | stdin | line-oriented and non-blocking: returns `0` when no complete line is waiting (`docs/syscall-abi.md:125-130`) |
| 10-15 | `open`/`close`/`fs_read`/`fs_write`/`stat`/`readdir` | part of `std::fs` | no seek, no set-length, no remove, no rename, no metadata beyond the 16-byte `stat` record (`kernel/src/userland/vfs.rs:34`); the per-fd offset is an internal counter advanced by read/write (`kernel/src/userland/fs.rs:193-203`) with no syscall to move it |
| 16-21 | `dns_resolve`/`sock_*`/`tls_upgrade` | part of `std::net` | no listener, no UDP, DNS limited to a pinned-root whitelist (`docs/syscall-abi.md:135-137`) |
| 22-24 | `spawn`/`waitpid`/`kill` | part of `std::process` | `spawn` resolves only the one registered executable `/GIT.ELF` (`kernel/src/userland/spawn.rs:66`, `docs/syscall-abi.md:142-144`); `waitpid` is a bounded poll that returns `-16` `EBUSY` for a live child unless `WNOHANG` is set (`docs/syscall-abi.md:145-146`) |
| 31-32 | `mmap`/`munmap` | the substrate for a `GlobalAlloc` | one bounded anonymous private mapping per call, 4 KiB-aligned only, and the per-process live-page budget is 64 pages (§6) |
| 33-36 | `gfx_surface_create`/`map`/`read`/`unmap` | none | the UAL-4b shared pixel surface is a graphics ABI: the kernel owns the frames, the handle is not a file descriptor, and no `std` surface maps onto it |
| 37-39 | `gfx_window_create`/`present`/`destroy` | none | the UAL-5 compositor window is a graphics ABI: the window id is not a file descriptor, and no `std` surface maps onto it |

Everything else in `0..=41` is console, VGA, log, IPC, key-event, or
graphics traffic with no `std` surface.

### 4.2 The D-15 block (42 and above) — settled, and live for `std`

The numbers are settled by decision D-15 and most are now live: `42–57` and
`59–60` have kernel handlers, `userlib` mirrors and rows in
`docs/syscall-abi.md` §4 today; `58` is reserved and `spawn_path` lives at
`61` (D-47). A number absent from that table is still a reservation, and
adding one takes a kernel handler, a `userlib` mirror and a row in
`docs/syscall-abi.md` in the same change: "a new number must be added here and
mirrored in `userlib` in the same change" (`docs/syscall-abi.md` §10).

> **The numbers below are settled by decision D-15**
> (`docs/agent-briefs/91-decisions-ledger.md`), which publishes **one**
> reserved block, **40–60**, with a single canonical table. UAL-6 (the ring-3
> event service) takes **40** and **41** (`gfx_event_read` / `gfx_wait_event`),
> so the `std` plan's block shifted **+2** (40–58 → 42–60). This plan's
> **internal order is unchanged**. A future slice takes its number from the D-15
> table rather than inventing a block. Existing numbers never move; later
> decisions amend the table in place (D-47 moved `spawn_path` from 58 to 61
> beside the socket calls 67–72).

| # | Name | Purpose | `std` surface unlocked | Stage |
| --- | --- | --- | --- | --- |
| 42 | `clock_monotonic` | nanoseconds since boot, monotonic | `Instant::now`, `Instant::elapsed` | S1 |
| 43 | `clock_realtime` | Unix epoch seconds plus nanoseconds | `SystemTime::now`, `UNIX_EPOCH` | S1 |
| 44 | `clock_sleep` | sleep until a monotonic deadline | `thread::sleep` | D5a |
| 45 | `random_bytes` | kernel entropy | `HashMap` seeds, `RandomState` | S1 |
| 46 | `seek` | move a file descriptor's offset | `File::seek`, `SeekFrom` | S1 |
| 47 | `truncate` | set a file's length | `File::set_len` | S1 |
| 48 | `fs_unlink` | remove a file | `fs::remove_file` | S1 |
| 49 | `fs_rename` | rename a file | `fs::rename` | S1 |
| 50 | `proc_args` | fetch argc/argv/envp for the calling process | `env::args`, `env::args_os` | S1 |
| 51 | `mem_map_aligned` | map an anonymous region with an explicit alignment and flags | `GlobalAlloc` alignment, `alloc_zeroed` | S1 |
| 52 | `thread_create` | create a thread inside the calling process | `thread::spawn` | S2 |
| 53 | `thread_join` | join and reap a thread | `JoinHandle::join` | S2 |
| 54 | `thread_exit` | terminate the calling thread | thread teardown | S2 |
| 55 | `tls_set` | publish the calling thread's FS base | `thread_local!` | S2 |
| 56 | `futex_wait` | atomic wait on a user word until an absolute deadline | `Mutex`, `Condvar`, `Parker` | S2 |
| 57 | `futex_wake` | wake N waiters on a user word | `Mutex`, `Condvar`, `Parker` | S2 |
| 58 | *(reserved)* | `spawn_path` is 61 (D-47) | — | — |
| 59 | `wait_any` | wait for any child | `Child::wait` | S3 |
| 60 | `pipe_create` | create an anonymous pipe | `Command` stdio piping | S3 |

Two design notes on this table.

`mem_map_aligned` exists because the live `mmap` returns a 4 KiB-aligned
address only, while `GlobalAlloc` must honour arbitrary layout alignments
(`user/stdpal/README.md:306`). Over-allocating and trimming is the
alternative, but it multiplies the page cost against the per-process budget in
§6, so an aligned mapping call is the cheaper long-term shape.

`proc_args` exists because the current startup contract has no argc/argv: the
`spawn` path writes a bespoke 256-byte block containing `argc`, the first two
argv pointers, the parent pid, and the flat NUL-separated strings
(`kernel/src/userland/spawn.rs:187-224`), and the fixture's `_start` simply
calls `main` with no arguments (`user/stdpal/start.S:5-8`). `std` needs a
contract, not a block format.

---

## 5. Threads and TLS analysis

### 5.1 What the kernel already provides

The scheduler is preemptive — "the scheduler is preemptive (hito 2 landed)"
(`docs/syscall-abi.md:271`) — and round-robin with a 100 ms quantum:
`QUANTUM_TICKS = 10` (`kernel/src/userland/sched.rs:45`) over a 100 Hz PIT
(`kernel/src/pit.rs:14`).

Per-PID kernel stacks are **16 KiB each with a guard**, as required:
`KERNEL_STACK_SIZE = 16 * 1024` (`kernel/src/userland/process.rs:46`), stored
in a static `[KernelStack; MAX_PROCS]` (`kernel/src/userland/sched.rs:95`)
where each `KernelStack` carries an 8-word guard of `STACK_GUARD_MAGIC`
(`kernel/src/userland/sched.rs:77`, `:89`) checked by `check_stack_guards()`
(`kernel/src/userland/sched.rs:222-238`). `MAX_PROCS = 8`
(`kernel/src/userland/process.rs:26`) and `MAX_FDS = 16`
(`kernel/src/userland/process.rs:49`).

The FS/GS bases are managed by the kernel and zeroed on every switch into a
user context: `clear_fs_gs()` writes `IA32_FS_BASE` (`0xC000_0100`) and
`IA32_GS_BASE` (`0xC000_0101`) to zero
(`kernel/src/idt.rs:302-321`), and the scheduler calls it before resuming any
process with a non-zero user entry (`kernel/src/userland/sched.rs:548-553`,
and again at `kernel/src/userland/sched.rs:1062`). This is the single
structural change that user TLS requires: the roadmap already names it —
"stop clearing FS/GS for threads that own an FS base"
(the **UAL-8 row** of `docs/roadmap.md`).

### 5.2 The FS-base problem, stated precisely

`iretq` does not restore FS/GS (`kernel/src/idt.rs:296-300`), so the kernel
must publish a thread's TLS base before every entry into ring 3. Two
consequences follow, and both are cheap to state and expensive to get wrong:

1. **`FSGSBASE` is outside this target's ISA floor.** The ISA scan in the repo
   already forbids anything above x86-64-v1 for this target
   (`xtask/src/stdhello_test.rs:9-11`), and the target spec pins
   `"cpu": "x86-64"` with `+sse,+sse2` and no `+fsgsbase`
   (`user/stdpal/targets/x86_64-reemplazo-user.json:4`, `:9`). The user side
   therefore cannot use `wrfsbase`/`rdfsbase`; the base must be written by the
   kernel with `wrmsr` on `IA32_FS_BASE`, exactly as `clear_fs_gs()` already
   does. `fs:`-prefixed accesses still work — only the fast base-update
   instruction is missing — so upstream's `target_thread_local` path is not
   required, and the OS-key path (`sys/thread_local/mod.rs:53-57`) remains
   correct.
2. **The kernel must stop zeroing FS for TLS-owning threads.** The current
   unconditional `clear_fs_gs()` at `kernel/src/userland/sched.rs:552` is
   exactly what upstream's `sys/thread_local/os.rs:1` key backend needs
   removed: the key backend stores each thread's TLS pointer in a per-thread
   slot addressed through FS, so a zeroed FS base destroys it on every
   reschedule.

### 5.3 What upstream `std` requires from a thread-capable PAL

| Upstream requirement | Site | Reemplazo obligation |
| --- | --- | --- |
| `Thread::new(stack, init)` | `sys/thread/unsupported.rs:19-21` returns `UNSUPPORTED_PLATFORM` today | a real thread spawn over `thread_create` (52) |
| `Thread::join` | `sys/thread/unsupported.rs:23-26` is a no-op | `thread_join` (53) |
| `sleep` | `sys/thread/unsupported.rs:44-46` **panics** with `"can't sleep"` | `clock_sleep` (44) |
| `yield_now` | `sys/thread/unsupported.rs:36-38` is a no-op | the live `yield` (2) already suffices |
| `DEFAULT_MIN_STACK_SIZE` | `sys/thread/unsupported.rs:15` is 64 KiB; the Unix arm uses 2 MiB (`sys/thread/unix.rs:33`); Hermit uses 1 MiB (`sys/thread/hermit.rs:15`) | a Reemplazo value that fits the §6 budget |
| TLS key backend | `sys/thread_local/mod.rs:166-217`, `_ => {}` at `:216` | `sys/thread_local/key/reemplazo` with `Key`, `LazyKey`, `get`, `set` |
| TLS destructors + guard | `sys/thread_local/mod.rs:67-93`, `:98-157` | destructor list and a thread-exit hook |
| futex | `sys/sync/futex/mod.rs:38` selects nothing | `futex_wait` (56) / `futex_wake` (57) |
| `Parker` | `sys/sync/thread_parking/mod.rs:42-45` selects `unsupported` | reuse `sys/sync/thread_parking/futex.rs` unchanged; it depends only on the generic futex API (`sys/sync/thread_parking/futex.rs:1-16`) |

### 5.4 The `max-threads` question — RESOLVED: the field is `singlethread`

Errors 3-6 fire because `target_has_threads` was **true** for the JSON target
spec (`user/stdpal/targets/x86_64-reemplazo-user.json:1-26` declares no thread
opt-out). There is a target-spec knob that flips that predicate off and makes
the `no_threads` backends legal, which produces a compiling `std` with no
thread support. That was a legitimate **S0 probe**, because it unblocks errors
1, 2 and 7-11 without pretending to have threads.

**The probe has run and the question is closed.** The plan's literal
`max-threads` hypothesis is **false** for this rustc: the field is rejected as
an unknown target-spec field. The field that works is **`"singlethread":
true`**, and `user/stdpal/probe-max-threads.sh` records the three-line result:

```text
baseline: target_has_threads=present
max-threads=1: rejected as an unknown target-spec field
singlethread=true: target_has_threads=absent
```

The upstream mechanism, at the pinned rustc `6905905bb`:
`compiler/rustc_target/src/spec/json.rs:190` makes `singlethread` a legal JSON
field; `compiler/rustc_session/src/config/cfg.rs:309-311` is the **only** cfg
effect (`target_has_threads` disappears); `compiler/rustc_target/src/spec/mod.rs:2139-2142`
documents that the field *"affects both optimizations (e.g., atomics can be
lowered to regular operations) and is also exposed as cfg(target_has_threads)"*.

**Measured for this toolchain and target: the optimisation half does not
materialise.** A `#![no_std]` probe with `fetch_add` / `compare_exchange` /
`fence` at SeqCst compiles to **identical** normalised disassembly with and
without the field (`lock cmpxchgq` and `lock xaddq` preserved in both), and the
`target_has_atomic*` cfg sets are identical. The field's only real effect here
is the `target_has_threads` cfg. (`compiler/rustc_codegen_llvm/src/context.rs:577-585`
would emit a `"thread-model"="single"` module flag, but only on LLVM ≥ 24.0.0;
this toolchain is LLVM 23.1.6.)

**The flag is temporary staging, not a design.** `singlethread` is **not** in
the final target: the real work is scheduled as UAL-8 — "`thread_create`/
`thread_join`/`tls_set`; stop clearing FS/GS for threads that own an FS base —
the GPUI prerequisite" (the **UAL-8 row** of `docs/roadmap.md`; cite the row
by name, never by line number — the roadmap grows) — and the flag must be
**removed in S2**, with that gate recorded in the UAL-8 roadmap row (R5 below).
The disclosure lives in `user/stdpal/README.md` §3 and `user/stdpal/PATCHING.md`.

**Why the env var is also temporary.** The build currently selects the patched
source tree through `__CARGO_TESTS_ONLY_SRC_ROOT`, cargo's own *test* hook
(`src/compiler/standard_lib.rs::detect_sysroot_src_path` at cargo commit
`f93c676e3e7ab1aee08dc95d869700f6b99a1a20`). A **supported alternative
exists** and was verified end to end: a custom toolchain whose sysroot contains
the patched `rust-src` makes Cargo's default path pick it up, with no env var
and no test hook (`rustup toolchain link patched-review <sysroot>` → the
identical four remaining diagnostics). S1 should migrate to that route; the
plan's own S0 deliverable already describes it as *"a reproducibly patched
copy/package of this nightly's `rust-src` in a custom sysroot used by
build-std"* (`docs/std-port-plan.md:565-572`).

---

## 6. Memory budget

The target has 2.9 GB of RAM (`docs/dependencies.md:10`) on a 120 GB 5400 rpm
disk (`docs/git-ssh-deps.md:5`), so RAM is not the scarce resource — **per-process
user address space is**. The numbers below are the ones that bind.

### 6.1 The binding caps

| Budget | Value | Site |
| --- | --- | --- |
| Page size | 4096 B | `mmpolicy/src/lib.rs:58` |
| Live VMAs per process | 16 | `mmpolicy/src/lib.rs:61` |
| Pages per mapping | 64 (256 KiB) | `mmpolicy/src/lib.rs:64`, `:70` |
| **Live user pages per process** | **64 (256 KiB)** | `mmpolicy/src/lib.rs:67` |
| Allocation window span | 256 pages (1 MiB) | `mmpolicy/src/lib.rs:75` |
| User data pages tracked per process (kernel inventory) | 128 (512 KiB) | `kernel/src/memory.rs:394` |
| Page-table frames per process | 64 (256 KiB) | `kernel/src/memory.rs:392` |
| User stack per process | 16 KiB | `kernel/src/memory.rs:387` |
| Kernel heap | 16 MiB | `kernel/src/heap.rs:44` |
| Kernel stacks | 8 × 16 KiB = 128 KiB | `kernel/src/userland/process.rs:46`, `kernel/src/userland/sched.rs:95` |
| Physical frames tracked | 4 GiB, 128 KiB bitmap | `kernel/src/memory.rs:19`, `:21` |

### 6.2 The 256 KiB cap is the whole problem

`MAX_LIVE_PAGES = 64` is not a heap budget — it counts **every** live user page
in the process, because the loader's `PT_LOAD` extents and the user stack are
inserted into the same `VmaSet` through `insert_fixed`
(`kernel/src/userland/mm.rs:185` for the loader segments, `:204-209` for the
stack), and `insert_fixed` adds their page count to `live_pages`
(`mmpolicy/src/lib.rs:614-615`) before checking it against `MAX_LIVE_PAGES`.

So the arithmetic is:

- A `std`-linked binary's text plus data is routinely tens to hundreds of
  KiB, and it is charged to the 256 KiB budget **before** the heap gets
  anything.
- The user stack takes 16 KiB of the same budget.
- A default Rust thread stack is 2 MiB (`sys/thread/unix.rs:33`); at 64 KiB
  (`sys/thread/unsupported.rs:15`) a thread still consumes a quarter of the
  entire process budget. Four 64 KiB thread stacks exhaust the whole 256 KiB,
  and the loader segments and the main stack have already taken part of it —
  so two or three threads is the realistic ceiling, before any heap
  allocation.

The per-mapping cap is the same 256 KiB (`mmpolicy/src/lib.rs:70`), so a single
mapping can already consume the entire process budget, and the allocation
window is only 1 MiB wide (`mmpolicy/src/lib.rs:75`).

#### 6.2a The loader charge, measured

The arithmetic above is not a projection; the baseline is measured on this
repository's own artifact and the `std` side is measured on a host binary as a
**proxy** (the authoritative ELF number belongs to stage S0, which is the first
stage that can build one).

**Baseline — the current core-only ring-3 binary.** `user/stdhello`'s ELF
(`user/stdhello/target/x86_64-unknown-none/release/user-stdhello`, 26 712 B)
has three `PT_LOAD` segments whose `p_memsz` values are `0x2baf`, `0x66e` and
`0x138` — 13 141 B in total. The loader does **not** charge `p_memsz`: it
charges the page-rounded extent of each segment
(`kernel/src/userland/mm.rs:171-177`: `first = vaddr` rounded down to the page
boundary, `last = segment_end` rounded up), so the charge is 3 pages
(`0x8000001000..0x8000004000`) + 1 page (`0x8000004000..0x8000005000`) + 1 page
(`0x8000005000..0x8000006000`) = **5 pages of 4 KiB**. The 16 KiB user stack
charges 4 more (`kernel/src/userland/mm.rs:204-209`, `USER_STACK_SIZE` at
`kernel/src/memory.rs:387`): **9 of the 64 live pages are spent before the heap
receives anything**, leaving 55 pages (220 KiB) of headroom for the allocator.

**Proxy — a trivial `std` program.** `rustc -O -C panic=abort` of
`fn main(){ println!("hello"); }` on this host produces a binary whose
`__TEXT` segment has `vmsize = 0x48000` (294 912 B = **72 pages**) and whose
`__DATA` segment has `vmsize = 0x4000` (16 384 B = **4 pages**): **76 loaded
pages of text plus data for a program that prints one line.** The stack adds 4
more, so the loader and stack alone would charge 80 of the 64 permitted pages —
the program cannot even be *loaded*, let alone allocate.

This is a Mach-O host binary, not the ELF the port will produce, so it is a
proxy and not the authoritative number; the Linux-shaped ELF will differ in
detail and will be larger or smaller by a constant factor, not by an order of
magnitude. The direction is what matters: **the loader charge grows from 5
pages to roughly 76–80 pages, a ~15× increase that crosses the 64-page cap
before a single heap byte is requested.** That is why §6.3's ordering
constraint — raise the caps first, then land the allocator — is not a
preference but a precondition.

This is a policy change, not a syscall change, and it must land before the
allocator does. The groundwork already flags the same ordering constraint:
"UAL-2 must precede any workload that maps more than a few pages (256 KiB
live cap, monotone leak)" (the **UAL-2 row** of `docs/roadmap.md`).

### 6.3 Consequences for the `std` allocator

`std::alloc`'s `GlobalAlloc` must serve `alloc`, `dealloc`, `realloc`, and
`alloc_zeroed` over the live `mmap`/`munmap` pair
(`user/stdpal/README.md:306`). Against the §6.2 arithmetic that means:

1. **Raise `MAX_LIVE_PAGES` and `MAX_PAGES_PER_MAPPING` first — but they are
   not the binding bound.** The kernel's own inventory
   (`kernel/src/memory.rs:394`, 128 pages) counts **only the loader's**
   tracked pages, because `sys_mmap` maps its pages through
   `prepare_current_leaf` + `write_entry_phys`, **bypassing**
   `memory::map_user_page`/`record_page` (see the doc comment at
   `kernel/src/userland/mm.rs:941-959`); `mmap`'d pages are drained separately
   by `teardown_pid`. So the loader charge (8 pages for the measured
   `std`-linked ELF + 4 for the 16 KiB stack = **12**) is far below 128 and
   the kernel inventory does **not** bind. What *does* bind is
   `MAX_LIVE_VMAS` (**16**: the loader takes one per `PT_LOAD` plus the
   stack) and the **cumulative** `MAX_WINDOW_SPAN` (1 MiB — its high-water
   mark **never moves back**, so it bounds the bytes ever mapped, not the live
   ones). Both are raised by **D1**.
2. **One `mmap` per allocation, with no address reuse — which *is* a bump
   shape.** *(This supersedes the earlier "use a free list" advice in this
   list: the kernel never reuses addresses, so a free list over recycled
   address space is not implementable.)* The live `mmap` gives one bounded
   mapping per call and `munmap` frees it; a `std` program reallocates
   constantly, so the **real** consequence is that the cumulative window —
   not fragmentation — is what runs out. A program that allocates and frees
   in a loop survives roughly `MAX_WINDOW_SPAN / page` cycles and then gets
   `ENOMEM` → PAL null → `AllocError` → abort.
3. **Do the alignment work in the PAL or via call 51.** `mmap` is
   4 KiB-aligned; `GlobalAlloc` must honour arbitrary alignments. (`51` is
   `mem_map_aligned` under decision **D-15**; it was `49` before the block
   shifted +2.)
4. **Keep the kernel-side inventory exact.** `MAX_USER_PAGES` exists so frames
   "can be freed on exit" (`kernel/src/memory.rs:393-394`); a `std` process
   that allocates and exits repeatedly would leak monotonically if the PAL
   over-maps and trims without a matching accounting path.

### 6.4 Non-executable pages

The kernel never enables `EFER.NXE`: `kernel/src/entry.S:109-113` sets only
`EFER.LME` (`0x100`) in MSR `0xc0000080`, and no code anywhere in
`kernel/src` writes `EFER.NXE`. The loader documents the consequence
precisely: `PF_W` pages are mapped writable, "still user, never exec enforced
until EFER.NXE is enabled by the privilege milestone"
(`kernel/src/userland/elf.rs:35-36`).

This is a statement about **the kernel's configuration**, not about the
Merom CPU's capabilities, and the distinction matters for the `std` port: it
is a configuration gap that the privilege milestone can close, and it is
orthogonal to the PAL work. It does mean that today a user page is
simultaneously writable and executable, which is a hardening gap in its own
right and not one this plan introduces.

---

## 7. Toolchain pinning and the patched `rust-src` fork

### 7.1 The pin

`user/stdpal/rust-toolchain.toml:1-4` pins channel `nightly-2026-11-20` with
components `rust-src`, `llvm-tools`, `rustfmt`, `clippy`, profile `minimal`.
The recorded versions are `rustc 1.102.0-nightly (6905905bb 2026-11-19)`,
commit `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`, LLVM 23.1.6, and
`cargo 1.102.0-nightly (f93c676e3 2026-11-15)`
(`user/stdpal/README.md:17-21`). The pin is a fixed dated nightly rather than
a moving channel, and `RUSTC_BOOTSTRAP=1` is not used
(`user/stdpal/README.md:24-26`).

The target spec is `user/stdpal/targets/x86_64-reemplazo-user.json`:
`"os": "reemplazo"`, `"vendor": "reemplazo"`, `"cpu": "x86-64"`,
`"max-atomic-width": 64`, `"panic-strategy": "abort"`,
`"relocation-model": "static"`, `"code-model": "large"`, and an explicit
feature list with `+mmx,+sse,+sse2` and `-sse3,-ssse3,-sse4.1,-sse4.2,-sse4a,
-popcnt,-avx,-avx2,-avx512f` (`:2-25`). The repository's own ISA policy is
the same floor: nothing above x86-64-v1 may appear in a user binary
(`xtask/src/stdhello_test.rs:9-11`).

Cargo requires the JSON-target opt-in on this nightly: `.cargo/config.toml`
sets `[unstable] json-target-spec = true`
(`user/stdpal/.cargo/config.toml:4-7`) and repeats the target CPU and
relocation flags for the build-std unit graph (`:12-20`). The same flags are
mandated by the repository's own rules: "Never build with `-C
target-cpu=native`" (`AGENTS.md:28`).

### 7.2 The two proven build commands

| Command | Result | Site |
| --- | --- | --- |
| `cargo -Zjson-target-spec build --release -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem --target targets/x86_64-reemplazo-user.json` | **exit 0** | `user/stdpal/README.md:68-76` |
| `cargo -Zjson-target-spec build --release -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem --target targets/x86_64-reemplazo-user.json` | **exit 101**, 11 errors | `user/stdpal/README.md:249-282` |

Both were re-verified on 2026-12-01 with identical outcomes
(`user/stdpal/README.md:323-349`, `:366-369`).

### 7.3 Where the upstream sources live, and which paths were verified to exist

The pinned `rust-src` tree resolves to the path returned by
`rustc +nightly-2026-11-20 --print sysroot`:

```text
/Users/luiszambrano/.rustup/toolchains/nightly-2026-11-20-x86_64-apple-darwin/lib/rustlib/src/rust/library/std/src
```

In the tables below, `STD` abbreviates that directory. Every path listed was
confirmed to exist in that tree by directory listing and by reading the cited
line ranges.

| Verified upstream path | What was read there |
| --- | --- |
| `STD/sys/pal/mod.rs` | the `cfg_select!` at `:6-67` and the `unsupported` fallback at `:63-66` |
| `STD/sys/pal/unsupported/mod.rs`, `STD/sys/pal/unsupported/common.rs` | the entire 21-line unsupported PAL |
| `STD/sys/pal/hermit/mod.rs` | the model PAL: `time`, `cvt`, `init`, `cleanup`, `runtime_entry`, `abort_internal` |
| `STD/sys/alloc/mod.rs` | `cfg_select!` at `:66-111`; `pub use imp::{alloc, dealloc, realloc}` at `:113`; the separate `alloc_zeroed` `cfg_select!` at `:115-125` |
| `STD/sys/io/error/mod.rs` | the `cfg_select!` at `:1-38` |
| `STD/sys/io/mod.rs` | the re-export at `:54` |
| `STD/io/error.rs` | the import at `:8-11` |
| `STD/sys/sync/mod.rs` | the module list at `:1-18` |
| `STD/sys/sync/condvar/no_threads.rs`, `…/mutex/no_threads.rs`, `…/once/no_threads.rs`, `…/rwlock/no_threads.rs` | the `compile_error!` at `:15`, `:13`, `:15`, `:13` |
| `STD/sys/sync/futex/mod.rs` | the `cfg_select!` at `:1-39`, empty fallback at `:38` |
| `STD/sys/sync/thread_parking/mod.rs` | the `cfg_select!` at `:1-46`, `unsupported` at `:42-45` |
| `STD/sys/sync/thread_parking/futex.rs` | `:1-16` — the only imports are the generic futex API, so the file is reusable unchanged |
| `STD/sys/thread_local/mod.rs` | the backend `cfg_select!` at `:36-58`; `destructors` at `:67-93`; `guard` at `:98-157`; the `key` `cfg_select!` at `:165-217` with the empty `_ => {}` at `:216` |
| `STD/sys/thread_local/os.rs` | the `use super::key::{Key, LazyKey, get, set}` at `:1` |
| `STD/sys/thread_local/key/` | directory listing: `racy.rs`, `sgx.rs`, `tests.rs`, `unix.rs`, `windows.rs`, `xous.rs` |
| `STD/sys/thread/mod.rs` | the `cfg_select!` at `:1-136` with `unsupported` at `:129-135`; `sleep_until` at `:154-168` |
| `STD/sys/thread/unsupported.rs` | `DEFAULT_MIN_STACK_SIZE` at `:15`; `Thread::new` at `:19-21`; `sleep` panic at `:44-46` |
| `STD/sys/thread/unix.rs` | `DEFAULT_MIN_STACK_SIZE = 2 * 1024 * 1024` at `:33` |
| `STD/sys/thread/hermit.rs` | `DEFAULT_MIN_STACK_SIZE = 1 << 20` at `:15` |
| `STD/sys/time/mod.rs` | the `cfg_select!` at `:1-43` |
| `STD/sys/random/mod.rs` | the `cfg_select!` at `:1-108`; `hashmap_random_keys` at `:110-125` |
| `STD/sys/stdio/mod.rs` | the `cfg_select!` at `:3-52` |
| `STD/sys/fs/mod.rs` | the `cfg_select!` at `:8-54` |
| `STD/sys/args/mod.rs` | the `common` gate at `:5-14`; the `cfg_select!` at `:16-71` |
| `STD/sys/env/mod.rs` | the `common` gate at `:5-15`; the `cfg_select!` at `:17-62` |
| `STD/sys/process/mod.rs` | the `cfg_select!` at `:1-22` |
| `STD/sys/paths/mod.rs` | the `cfg_select!` at `:1-65` |
| `STD/sys/pipe/mod.rs` | the `cfg_select!` at `:3-20` |
| `STD/sys/net/mod.rs` | `:1-7` |
| `STD/sys/exit.rs` | `:1-153` — the `exit(code)` dispatch at `:94-152` and its aborting `_` arm at `:148-151` |
| `STD/rt.rs` | `:1-140` |

### 7.4 The fork discipline

A port to a new OS is a patch to upstream `std`, not a vendored copy of it.
The constraints that follow from that:

- The patch must be **reviewable as a patch**: one `cfg_select!` arm plus one
  module per `std::sys` area, with no edits to upstream logic that is not
  OS-gated.
- The patch must be **reproducible**: a fork at commit
  `6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`, or a patched copy of the
  nightly's `rust-src` in a custom sysroot consumed by `build-std`
  (`user/stdpal/README.md:295-298`).
- The patch must be **re-buildable against the pin**: any upstream nightly bump
  is a rebase of the whole patch, and the eleven errors must be re-recorded
  because their line numbers will move.
- The patch must not **claim upstream acceptance**: a `std::sys::pal::reemplazo`
  in a fork is a fork's PAL until it is upstreamed or explicitly documented as
  a fork-only surface.

---

## 8. Staged plan S0–S4

Each stage has one deliverable and one acceptance test. A stage is not done
because it compiles; it is done because the acceptance test runs in ring 3 on
the real kernel.

### S0 — Reproducible patched-`rust-src` source of truth

Establish the patch substrate: a `rust-lang/rust` fork at commit
`6905905bb7727fd0f9223f5fdc9ad4e62236d5a2`, or a reproducibly patched copy
of the nightly's `rust-src` in a custom sysroot that `build-std` consumes
(`user/stdpal/README.md:295-298`), together with the patched
`x86_64-reemplazo-user.json` and the `max-threads` probe that decides whether
the S1 path is single-threaded or thread-capable (§5.4).

Acceptance: `build-std=std` on the patched tree either compiles or fails with
a **recorded, changed** diagnostic list — not with the same eleven errors.

### S1 — Single-threaded `std`: allocator, I/O errors, stdio, time, args, random, filesystem gaps

Land the `std::sys` modules that do not need threads: `sys/alloc/reemplazo`
(clearing errors 1 and 8), `sys/io/error/reemplazo` (clearing errors 2, 7 and
9), `sys/stdio/reemplazo`, `sys/time/reemplazo`, `sys/args/reemplazo`,
`sys/env/reemplazo`, `sys/random/reemplazo`, `sys/fs/reemplazo`,
`sys/paths/reemplazo`, and `sys/pal/reemplazo` itself. This requires the
kernel-side calls 42-51 and the `mmpolicy`/kernel page-cap raise
from §6.3.

Acceptance: a ring-3 binary linked against the patched `std` runs
`format!`, allocates and grows a `Vec`, writes to stdout, reads a file,
reports `Instant`/`SystemTime`, and seeds a `HashMap` — all on the real
kernel, asserted by a new marker in the `stdhello` lane
(`xtask/src/stdhello_test.rs:229`).

### S2 — Threads, TLS, and real synchronization

Land `sys/thread/reemplazo`, `sys/thread_local/key/reemplazo`,
`sys/sync/{mutex,condvar,rwlock,once}/reemplazo`, `sys/sync/futex/reemplazo`,
and a `target_os = "reemplazo"` arm in `sys/sync/thread_parking/mod.rs` that
reuses the existing futex `Parker` unchanged (clearing errors 3-6 and 10). This
requires the kernel-side calls 52-57 and the FS-base change
described in §5.2: the scheduler must publish each thread's FS base instead of
zeroing it (`kernel/src/userland/sched.rs:552`).

Acceptance: a two-thread ring-3 test that spawns, exchanges data through a
`Mutex` and a `Condvar`, exercises a `thread_local!` across a reschedule, and
joins — asserted by a new marker in `smoke-user`, with `smoke-git` green as
the multi-process regression (the **UAL-8 row** of `docs/roadmap.md`).

### S3 — Processes, pipes, and the runtime contract

Land `sys/process/reemplazo` and `sys/pipe/reemplazo`, generalise the spawn
path beyond the single registered `/GIT.ELF` image
(`kernel/src/userland/spawn.rs:66`), and settle the argc/argv/envp startup
contract that `runtime_entry` needs (§3.3). This requires the kernel-side
calls 59-61.

Acceptance: a ring-3 test that spawns a second `std` binary with arguments
and an environment, pipes its output, and observes its exit status — asserted
by a new marker in `smoke-user`.

The fd-passing shape the plan left open is settled by the kernel slice that
landed the inheritance: `spawn_path(path, argv)` gains **no** fd-map argument,
and at spawn commit time the child becomes a second owner of every pipe end the
caller holds (`kernel/src/userland/pipe.rs`, `pipe::inherit`). Descriptors are
process-independent (`0x8000_0000 | index << 1 | end`), so the parent passes the
write end's fd number in `argv` and the child calls `write` (13) on it; the
parent's own handle stays valid until it closes it, and a read sees EOF once the
write end has no owners (the child's exit releases its slot). One child per end
is the cap — a grandchild inherits nothing until a real fd table lands.

### S4 — Hardening, acceptance breadth, and the surface audit

Run the full `std` surface audit the groundwork asks for ("Audit `std::net`,
path/os-string conventions, and any additional cfg-selected modules pulled in
by actual consumers", `user/stdpal/README.md:316`), re-run the ELF and ISA
checks on a `std`-linked binary, and execute the ring-3 acceptance suite for
console, allocation, files, time, threads/TLS/futex, random, and process
behaviour (`user/stdpal/README.md:317`).

Acceptance: the `std`-linked binary passes the same ISA floor as every other
user ELF (`xtask/src/stdhello_test.rs:9-11`), every existing smoke chain is
green and unchanged in marker count, and the audit's findings are recorded as
either closed or explicitly deferred.

### Stage-to-syscall mapping

| Stage | Kernel work | Syscall numbers | `std::sys` modules |
| --- | --- | --- | --- |
| S0 | none | none | the patch substrate only |
| S1 | clocks, entropy, fs seek/truncate/unlink/rename, argv/envp, aligned mapping; raise the user page caps | 42-51 | `alloc`, `io/error`, `stdio`, `time`, `args`, `env`, `random`, `fs`, `paths`, `pal` |
| S2 | thread create/join/exit, TLS base publication, futex wait/wake | 52-57 | `thread`, `thread_local`, `sync/*` |
| S3 | generalized spawn, wait-any, pipes, startup contract | 59-61 (`58` reserved) | `process`, `pipe` |
| S4 | audit-driven | none planned | `net`, `paths`, `os_str`, remainder |

---

## 9. Ranked risks and their falsifiers

Each risk names the observation that would kill it. A risk without a
falsifier is a worry, not a risk.

### R1 — The 256 KiB per-process user-page cap makes a real `std` binary unrunnable

**Claim.** `MAX_LIVE_PAGES = 64` (`mmpolicy/src/lib.rs:67`) is charged with the
loader segments (`kernel/src/userland/mm.rs:185`) and the user stack
(`:204-209`), so a `std` binary's own text and data can exhaust the budget
before the heap receives a byte.

**Falsifier.** Measure the `std`-linked ELF's `PT_LOAD` extent: if the total
rounded to 4 KiB pages is under, say, 96 KiB — leaving ≥ 160 KiB of heap and
stack — the risk is materially smaller than stated and the cap raise can be
deferred. If it is over 192 KiB, the risk is confirmed and the cap raise
becomes a hard S1 prerequisite.

**Mitigation if confirmed.** Raise `mmpolicy`'s `MAX_LIVE_PAGES` and
`MAX_PAGES_PER_MAPPING` together with the kernel's `MAX_USER_PAGES`
(`kernel/src/memory.rs:394`), and record the new numbers where the caps are
defined (`mmpolicy/src/lib.rs:61-75`, `kernel/src/memory.rs:392-394`) in the
same change that raises them.

### R2 — The upstream fork drifts and the port becomes unmaintainable

**Claim.** The port is a patch to a pinned nightly (`user/stdpal/README.md:295-298`).
Upstream `std` moves; every nightly bump is a rebase, and the eleven recorded
errors' line numbers will move with it.

**Falsifier.** Rebase the patch onto two different nightlies and count the
conflicts. If the conflict count is small and localised to the `cfg_select!`
dispatch tables, the drift risk is low. If the conflicts reach into upstream
logic, the patch shape is wrong and the "one arm per module" discipline must
be revisited before S1 lands.

**Mitigation if confirmed.** Pin the fork, record the upstream base commit in
the fork's README, and re-record the diagnostic list on every bump — the
eleven errors are already a re-verified artefact, not a one-time observation
(`user/stdpal/README.md:366-369`).

### R3 — Thread support in the kernel is a larger change than S2 assumes

**Claim.** S2 needs per-thread kernel stacks, per-thread user stacks, per-thread
FS bases, and a futex, against a kernel whose PCB table is a fixed 8 entries
(`kernel/src/userland/process.rs:26`) and whose per-PID kernel stack is 16 KiB
with a guard (`kernel/src/userland/sched.rs:77-95`). A thread is not a process:
it shares the address space, so the current per-process page inventory
(`kernel/src/memory.rs:394`) and the single `ProcessMm`
(`kernel/src/userland/mm.rs:223`) are not sufficient to model it.

**Falsifier.** Write the thread table as a fixed array of N thread slots per
process and measure whether the existing scheduler's `install_context` path can
carry a second execution context without touching the address-space
machinery. If it can, S2 is a scheduler extension. If it cannot, S2 is a
scheduler rewrite and must be re-scoped before it starts.

**Mitigation if confirmed.** Sequence S2 behind the scheduler work and land
the TLS half (the `FS.base` publication change at
`kernel/src/userland/sched.rs:552`) separately from the futex half.

### R4 — The allocator cannot be made correct against the live `mmap`/`munmap`

**Claim.** `GlobalAlloc` needs alignment control, growth, exact-length
unmapping, and OOM behaviour (`user/stdpal/README.md:306`). The live `mmap`
is one bounded mapping per call at 4 KiB alignment
(`docs/syscall-abi.md:162-167`), and `munmap` is exact-length. A PAL that
over-allocates for alignment must trim, and trimming interacts with the
kernel's per-process page inventory in a way that can leak.

**Falsifier.** Implement the allocator's `alloc`/`dealloc`/`realloc` against
the live pair in a host-side test with a fake `mmap`/`munmap` that enforces
the live bounds, and assert that the total live pages never exceed the cap and
that every over-allocation is eventually trimmed. If the accounting closes,
the risk is bounded.

**Mitigation if confirmed.** Land `mem_map_aligned` (51) before
the allocator, and make the kernel-side page accounting exact rather than
approximate.

### R5 — `std`'s `no_threads` refusal turns into a permanent single-threaded `std`

**Claim.** Upstream's `no_threads` backends `compile_error!` on a
thread-capable target (`sys/sync/condvar/no_threads.rs:15`), which is a
deliberate upstream refusal, not an accident. If the S0 probe flips
`target_has_threads` off and that becomes the permanent configuration, the
port yields a `std` that cannot spawn threads, and the roadmap's UAL-8
("the GPUI prerequisite", the **UAL-8 row** of `docs/roadmap.md`) stays
blocked.

**Falsifier.** After S0, grep the built `std` for the thread-backend symbols
and check whether `std::thread::spawn` is reachable at all. If it is not, the
configuration is permanent and must be reversed before S2 is scheduled.

**Mitigation if confirmed.** The S0 probe is explicitly labelled as temporary
in the fork's README (`user/stdpal/README.md` §3) and in `PATCHING.md`, and the
permanent decision is gated on the UAL-8 roadmap row: **the target JSON's
`"singlethread": true` must be removed in S2**, when the real thread and TLS
support lands. The UAL-8 row of `docs/roadmap.md` now carries that gate
explicitly, so the risk cannot be forgotten.

**Status (2026-12-02): OPEN, with the gate in place.** The probe's field name
is resolved (§5.4: `singlethread`, not `max-threads`), the temporary label is
now consistent across the README, `PATCHING.md` and this plan, and the removal
gate is recorded in the UAL-8 roadmap row. The risk stays open until S2 removes
the field.

### R6 — The `max-threads` field name and semantics are assumed, not verified

**Claim.** This document asserts that a target-spec knob exists which drives
`target_has_threads`. That is a claim about rustc's target specification, and
it was **not verified in this repository** — the only direct evidence is the
observed error text "Using no_threads implementation on a target with threads"
(`user/stdpal/README.md:267-274`), which proves the predicate was true, not
which field controls it.

**Falsifier.** One probe: set the candidate field in a scratch copy of
`user/stdpal/targets/x86_64-reemplazo-user.json` and re-run the
`build-std=std` command. If the four `no_threads` errors disappear and no
new error appears, the field name and effect are confirmed. If the build
rejects the field, the assertion is wrong and the probe must be redone
against rustc's target-spec reference.

**Mitigation.** Until the probe runs, treat the field name as a hypothesis
and do not put it in any committed file.

**Status (2026-12-02): RESOLVED — the claim was wrong and is corrected.**
The probe ran (`user/stdpal/probe-max-threads.sh`) and the literal
`max-threads` hypothesis is **false**: rustc rejects it as an unknown
target-spec field. The field that works is **`"singlethread": true`**, which
removes exactly the `target_has_threads` cfg and nothing else that this
toolchain and target observe (§5.4 has the upstream file/line citations and
the measured codegen result). The field is in the committed target JSON as a
**temporary S1 staging** step, disclosed in the README and `PATCHING.md`, and
gated on removal by S2 (R5).

### R7 — The `std` binary's own footprint breaks the ISA and loader invariants

**Claim.** A `std`-linked ELF is far larger and more complex than the
`core`+`alloc` fixture, whose verified image was 36,040 bytes with three
`PT_LOAD` segments and no `.bss` (`user/stdpal/README.md:351-360`). The loader
accepts at most 16 program headers (`kernel/src/userland/elf.rs:27`) and the
ISA scan forbids anything above x86-64-v1
(`xtask/src/stdhello_test.rs:9-11`). A `std` build pulls in float formatting,
panic machinery, and `compiler-builtins` code that the fixture never linked.

**Falsifier.** Build the patched `std` binary and run the existing ISA scan
and the ELF layout checks that the `stdhello` lane already performs
(`xtask/src/stdhello_test.rs:229-243`). If the scan reports zero
SSE3+/SSSE3/SSE4/POPCNT/AVX mnemonics and the ELF still satisfies the loader
invariants, the risk is closed for that binary.

**Mitigation if confirmed.** Reduce the `std` profile (`panic = "abort"` is
already set in the target spec at
`user/stdpal/targets/x86_64-reemplazo-user.json:15`) and re-check the kernel's
own image, which already outgrew 2 MiB and forced the installer download cap
to 4 MiB (`docs/installer.md:1037-1038`).

### R8 — `std::net` pulls in a surface the live socket ABI cannot express

**Claim.** `sys/net/mod.rs:1-7` exposes `TcpStream`, `TcpListener`, `UdpSocket`,
and DNS. The live ABI has `dns_resolve` and client sockets only
(`docs/syscall-abi.md:96-101`), with no listener and no UDP, and DNS limited
to a whitelist.

**Falsifier.** Compile a `std` binary that imports `std::net` against the
patched tree and read the unresolved-symbol list. If the only gaps are
listener and UDP, the rest of `std::net` is usable over the existing calls.

**Mitigation if confirmed.** Ship `std::net` with the listener and UDP
operations returning `ErrorKind::Unsupported` rather than pretending the
surface exists.

---

## 10. Explicitly out of scope

This plan does **not** include the following. Each item is named so that its
absence is a decision rather than an omission.

| Out of scope | Why |
| --- | --- |
| Any change to `docs/roadmap.md`, `docs/syscall-abi.md`, `docs/userland.md`, or any source file | this document is the deliverable; the roadmap and ABI documents are updated when the corresponding code lands, in the same change, per `docs/syscall-abi.md:291` |
| Actually editing the installed toolchain in place | "not a reproducible port" (`user/stdpal/README.md:300`) |
| Any `cargo`, QEMU, Docker, or git run to produce this document | the document is a research artifact; the build and smoke commands belong to S0-S4 |
| Upstreaming the patch to `rust-lang/rust` | the fork is a project-local substrate; an upstream PR is a separate decision with its own review process |
| GPUI, windowing, fonts, input, and graphics | "Even a complete std PAL is not by itself GPUI support" (`user/stdpal/README.md:319-321`); the shared surface is UAL-4b/UAL-5 (the **UAL-4 and UAL-5 rows** of `docs/roadmap.md`) |
| A `std::process::Command` with full stdio inheritance, shell pipelines, or job control | S3 covers the minimum (`spawn_path`, `wait_any`, `pipe_create`); the rest needs a shell and a scheduler that S2 has not yet delivered |
| Unwinding, backtraces, and `panic = "unwind"` | the target spec is `panic-strategy = "abort"` (`user/stdpal/targets/x86_64-reemplazo-user.json:15`) and the groundwork says backtrace/unwinding "must not be claimed until implemented" (`user/stdpal/README.md:315`) |
| Signals, signal handlers, and `SIGSEGV`-based stack-overflow detection | not required by the `std` port itself; a separate milestone if a consumer needs it |
| Enabling `EFER.NXE` / making user pages non-executable | the kernel never sets it (`kernel/src/entry.S:109-113`); the gap belongs to the privilege milestone, not to this plan (§6.4) |
| `std::net` server sockets, UDP, and general DNS | the live socket ABI is client-side and whitelist-scoped (`docs/syscall-abi.md:96-101`); see risk R8 |
| Native hardware validation on the MacBook2,1 | the QEMU lanes (`cargo xtask smoke`, `smoke-user`, `stdhello-test`) are the acceptance surface for S0-S4; real-hardware validation is a separate, later step |
| A real-hardware GMA950/sky2 validation of any of this | the desktop lane records that "real-hardware GMA950/sky2 validation is still pending" (`AGENTS.md:47`) |
