# Userland syscall ABI (live, numbers 0–94)

Status: **live.** This document describes the ABI the kernel implements today, read
off the dispatch code rather than off a plan. Every row below was checked against
the handler it names; where this document and the code disagree, **the code wins**
and §8 lists the disagreements that the previous revision of this file carried.

The numbers are stable ABI: `kernel/src/userland/syscall.rs` and its per-subsystem
siblings define them, and `userlib/src/lib.rs` mirrors them for user programs. The
whole live surface is the 89 ratified numbers spanning `0..=94`, all with handlers.
Number 58 and range `62..=66` remain reserved.

## 0. ABI version (D-56)

`ABI_VERSION = 1` (u32) — the kernel↔userland boundary version, defined in
`kernel/src/userland/mod.rs`, mirrored in `userlib/src/lib.rs`, and canonical in
`mmpolicy::ABI_VERSION`. The `xtask` abi guard pins all four representations.

- The **staged** path (one checkout builds kernel + userland) needs no runtime
  handshake: consistency is by construction and the abi guard is the enforcer.
- The **fetched** path (a payload.tar fetched from a different checkout) carries
  the version in a manifest line (`name abi-version len`). The kernel refuses the
  whole payload on any mismatch, malformed line, or missing manifest (fail-closed,
  loud). Bumped only by a ratified D-15 ledger amendment; the syscall numbers stay
  `0..=94`.

## 1. Mechanism

`int $0x80`, not `syscall`/`sysret`.

- The IDT installs a **DPL 3 gate at vector 128** (`0x80`): `USER_INTERRUPT_GATE =
  0xEE` and `USER_VECTOR = 0x80` in `kernel/src/idt.rs`; the vector-128 arm of
  `interrupt_dispatch` loads the registered syscall hook (`kernel/src/idt.rs`,
  vector arm at line 407).
- The privilege transition itself is ring-0 code: **GDT6 + TSS** in
  `kernel/src/entry.S` (`gdt64`, and the `ltr` before `kernel_main`), with the TSS
  `RSP0` rewritten on **every** context switch by `idt::set_tss_rsp0`
  (`kernel/src/idt.rs`) called from `kernel/src/userland/sched.rs`
  (`install_context`). There is no `swapgs` and no ad-hoc stack juggling.
- The vector-128 stub pushes the vector and the error code;
  `kernel/src/interrupts.S::isr_common` then saves every GPR into `idt::Frame`
  (`kernel/src/idt.rs`, `pub struct Frame`) in the exact order the Rust struct
  declares, so the SysV argument registers land in the fields this ABI names.
- The hook is `kernel/src/userland/mod.rs::syscall_hook`, registered through
  `idt::register_syscall_hook`. It intercepts `NR_EXIT` before dispatch and
  otherwise calls `syscall::dispatch_resume`.
- `dispatch` / `dispatch_resume` (`kernel/src/userland/syscall.rs`) read the
  syscall number from `frame.rax`, and `dispatch_inner` **writes the result back
  into `frame.rax`** (`unsafe { (*ptr).rax = ret as u64 }`) before the common
  epilogue restores the GPRs and `iretq` returns to CPL3. Either calling
  convention therefore works: the value in `frame.rax` is the ABI result.

## 2. Register convention and return values

| Item | Convention |
| --- | --- |
| Selector | `int $0x80`, IDT vector 128, DPL 3 (`kernel/src/idt.rs`) |
| Number | `rax` on entry (read from `frame.rax`) |
| Args | SysV: `rdi, rsi, rdx, r10, r8, r9` → `frame.rdi … frame.r9` |
| Result | `i64` in `rax` (`frame.rax` is also written by `dispatch_inner`) |
| Errors | negative errno, never an exception thrown into user space |
| Preserved | every other register, restored by the common interrupt epilogue |
| Concurrency | single core; the `int 0x80` path runs with interrupts masked, so no user page can change under a validated buffer |

A **negative** return is an errno; **zero or positive** is a success value. The
success value is syscall-specific (byte counts, a packed address, an opaque
handle, a pid) — it is not normalized to `0`.

## 3. Dispatch chain

`dispatch_inner` (`kernel/src/userland/syscall.rs`) handles twenty-one numbers inline and
lets everything else fall through a fixed chain of per-subsystem dispatchers:

```text
inline:      0 write · 1 exit · 2 yield · 3 time · 31 mmap · 32 munmap
             · 42 clock_monotonic · 43 clock_realtime · 44 clock_sleep
             · 45 random_bytes · 51 mem_map_aligned
             · 52 thread_create · 53 thread_join · 54 thread_exit · 55 tls_set
             · 56 futex_wait · 57 futex_wake · 93 thread_detach
               (inline because they can return a peer frame)
             · 74 clip_set · 75 clip_get · 76 clip_clear
               (inline arm → `userland::clip::dispatch_clip`)
chain:       console::dispatch_extra  (4, 5, 6, 7, 8, 9, 30)
          → pipe::dispatch_pipe       (60, and 11 … 13 on a pipe or on 0, 1, 2 of a map)
           → fs::dispatch_fs            (10 … 15, 46 … 49, 91, 92)
          → spawn::dispatch_spawn      (22, 23, 24, 50, 59, 61, 81, 94 — and 25 … 27 delegated to ipc)
          → net::dispatch_net          (16 … 21)
          → log::dispatch_log          (28, 29)
          → gfx_surface::dispatch_gfx_surface (33 … 36, 79)
          → gfx_window::dispatch_gfx_window   (37 … 39)
          → gfx_event::dispatch_gfx_event     (40, 41)
          → socket::dispatch_socket             (67…73)
          → sshd::ring3::dispatch_sshd3         (77, 80)
          → driver_info::sys_driver_info        (78)
          → steplog::sys_steplog_read           (84)
          → driver_work::dispatch               (82, 83, 85)
          → syscall::dispatch_machine           (86 … 90)
          → ENOSYS (-38)
```

Each link returns `None` for a number it does not own, so the chain is
order-independent in effect but fixed in source order. An unknown number ends at
`ENOSYS` (`kernel/src/userland/syscall.rs`).

## 4. The live syscall table

The table lists the 89 ratified numbers. Number 58 and range `62..=66` remain
reserved. "Failure"
lists the errno values the handler can actually return.

| # | Name | Args (SysV order) | Success | Failure |
| --- | --- | --- | --- | --- |
| 0 | `write` (console) | `fd: u64, buf: *const u8, len: u64` | bytes written (`len`) | `-1` `EINVAL`, `-2` `EFAULT`; with a map (94) also `-11` `EAGAIN`, `-13` `EPERM`, `-28` `ENOSPC` |
| 1 | `exit` | `code: i64` | never returns to user space | — |
| 2 | `yield` | — | `0` | — |
| 3 | `time` | — | milliseconds since boot (`crate::clock::now_ms()`) | — |
| 4 | `read` (console) | `fd: u64, buf: *mut u8, len: u64` | bytes copied, or `0` when no line is ready | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM`; with a map (94) also `-11` `EAGAIN` |
| 5 | `vga_dims` | — | `cols \| (rows << 16)` | `-1` `EINVAL`, `-13` `EPERM` |
| 6 | `vga_put_cell` | `x: u64, y: u64, glyph: u64, attr: u64` | `0` | `-1` `EINVAL`, `-13` `EPERM` |
| 7 | `vga_clear` | — | `0` | `-13` `EPERM` |
| 8 | `vga_flush` | — | `0` | `-13` `EPERM` |
| 9 | `vga_peek` | `x: u64, y: u64` | `glyph \| (attr << 8)` | `-1` `EINVAL`, `-13` `EPERM` |
| 10 | `open` | `path: *const u8, path_len: u64, flags: u64` | tagged fd (`0x4000_0000 \| index`) | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM`, `-14` `ENOENT`, `-17` `EEXIST`, `-28` `ENOSPC` |
| 11 | `close` (fs) | `fd: u64` | `0` | `-1` `EINVAL`, `-5` `EIO` |
| 12 | `fs_read` | `fd: u64, buf: *mut u8, len: u64` | bytes read | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 13 | `fs_write` | `fd: u64, buf: *const u8, len: u64` | bytes written | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM`, `-28` `ENOSPC` |
| 14 | `stat` | `fd: u64, out: *mut u8, len: u64` | `vfs::STAT_LEN` (16); bit 0 of byte 9 means that the file is not on a disk | `-1` `EINVAL`, `-2` `EFAULT` |
| 15 | `readdir` | `fd: u64, out: *mut u8, len: u64, cursor: *mut u64` | bytes written, `0` only when there are no more entries | `-1` `EINVAL`, `-2` `EFAULT` |
| 16 | `dns_resolve` | `name: *const u8, name_len: u64, out: *mut u8, out_len: u64` | packed IPv4 (`u32` big-endian) | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN`, `-13` `EPERM` |
| 17 | `sock_connect` | `ip: *const u8, ip_len: u64, port: u64` | opaque socket handle | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN`, `-12` `ENOMEM`, `-13` `EPERM` |
| 18 | `sock_send` | `handle: i64, buf: *const u8, len: u64` | bytes sent (a short count is possible) | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN` |
| 19 | `sock_recv` | `handle: i64, buf: *mut u8, len: u64` | bytes copied, `0` on an orderly close | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN` |
| 20 | `sock_close` | `handle: i64` | `0` | `-1` `EINVAL`, `-11` `EAGAIN` |
| 21 | `tls_upgrade` | `handle: i64, host: *const u8, host_len: u64` | the same handle, now TLS-flagged | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN`, `-12` `ENOMEM`, `-13` `EPERM` |
| 22 | `spawn` | `path: *const u8, path_len: u64, argv: *const u8, argv_len: u64` | child pid | `-1` `EINVAL`, `-2` `EFAULT`, `-7` `E2BIG`, `-13` `EPERM` |
| 23 | `waitpid` | `pid: u32, opts: u64` | the child's exit code, or `0` with `WNOHANG` | `-1` `EINVAL`, `-16` `EBUSY` |
| 24 | `kill` | `pid: u32` | `0`; killing oneself (`0` or the own pid) is `exit(0)` and does not return | `-13` `EPERM` |
| 25 | `ipc_send` | `handle: u64, buf: *const u8, len: u64` | bytes queued | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 26 | `ipc_recv` | `buf: *mut u8, len: u64` | bytes copied, `0` when the inbox is empty | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 27 | `ipc_close` | — | `0` | `-13` `EPERM` |
| 28 | `log_write` | `buf: *const u8, len: u64` | `0` | `-1` `EINVAL` |
| 29 | `log_read` | `seq: u64, buf: *mut u8, len: u64` | `512` (one record) | `-1` `EINVAL`, `-2` `EFAULT` |
| 30 | `key_read` | — | one key event, `0` when none is waiting | `-13` `EPERM` |
| 31 | `mmap` | `len: u64` | the mapping's base address | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM` |
| 32 | `munmap` | `address: u64, len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM` |
| 33 | `gfx_surface_create` | `width: u64, height: u64` | opaque surface handle | `-1` `EINVAL`, `-12` `ENOMEM`, `-13` `EPERM` |
| 34 | `gfx_surface_map` | `handle: i64` | page-aligned user VA of the first pixel | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM` |
| 35 | `gfx_surface_read` | `handle: i64, offset: u64, buf: *mut u8, len: u64` | bytes copied | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 36 | `gfx_surface_unmap` | `handle: i64` | `0` (mapped or never mapped) | `-1` `EINVAL`, `-12` `ENOMEM`, `-13` `EPERM` |
| 37 | `gfx_window_create` | `surface: i64, x: i32, y: i32, title: *const u8, title_len: u64` | opaque window id | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM`, `-38` `ENOSYS` |
| 38 | `gfx_window_present` | `window: i64` | `0` | `-1` `EINVAL`, `-13` `EPERM`, `-38` `ENOSYS` |
| 39 | `gfx_window_destroy` | `window: i64` | `0` | `-1` `EINVAL`, `-13` `EPERM`, `-38` `ENOSYS` |
| 40 | `gfx_event_read` | `buf: *mut u8, len: u64` | `16` (one record), or `0` when nothing is waiting | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 41 | `gfx_wait_event` | `buf: *mut u8, len: u64, timeout_ms: u64` | `16` (one record), or `0` on timeout | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 42 | `clock_monotonic` | — | nanoseconds since boot (10 ms resolution) | — |
| 43 | `clock_realtime` | — | Unix epoch nanoseconds (whole-second precision) | `-1` `EINVAL` |
| 44 | `clock_sleep` | `deadline_ns: i64` | `0` | `-1` `EINVAL` |
| 45 | `random_bytes` | `buf: *mut u8, len: u64` | bytes written (`len`) | `-1` `EINVAL`, `-2` `EFAULT` |
| 46 | `seek` | `fd: u64, offset: i64, whence: u64` | new offset | `-1` `EINVAL` |
| 47 | `truncate` | `fd: u64, len: u64` | `0` | `-1` `EINVAL`, `-13` `EPERM` |
| 48 | `fs_unlink` | `path: *const u8, path_len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-5` `EIO`, `-13` `EPERM`, `-14` `ENOENT` |
| 49 | `fs_rename` | `old: *const u8, old_len: u64, new: *const u8, new_len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-5` `EIO`, `-13` `EPERM`, `-14` `ENOENT` |
| 50 | `proc_args` | `out: *mut u8, out_len: u64` | serialized record length | `-1` `EINVAL`, `-2` `EFAULT` |
| 51 | `mem_map_aligned` | `len: u64, align: u64, flags: u64` | aligned mapping address | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM` |
| 52 | `thread_create` | `entry: u64, arg: u64, stack_top: u64, tls: u64` | positive process-local tid | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN` |
| 53 | `thread_join` | `tid: u32, code_out: *mut i64` | `0`; writes the exit code | `-1` `EINVAL`, `-2` `EFAULT` |
| 54 | `thread_exit` | `code: i64` | never returns to the calling thread | — |
| 55 | `tls_set` | `base: u64` | `0` | `-1` `EINVAL` |
| 56 | `futex_wait` | `uaddr: *mut u32, expected: u32, timeout_ns: u64` | `0` on wake/value change; `timeout_ns` is relative: nanoseconds from the call (`0` = no deadline) | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN` |
| 57 | `futex_wake` | `uaddr: *const u32, count: u32` | number of threads woken | `-1` `EINVAL`, `-2` `EFAULT` |
| 59 | `wait_any` | `out_pid: *mut u8, out_len: u64, opts: u64` | reaped child's exit code, or `0` with `WNOHANG` and no exited child | `-1` `EINVAL`, `-2` `EFAULT`, `-16` `EBUSY` |
| 60 | `pipe_create` | `out: *mut u8, out_len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM` |
| 61 | `spawn_path` | `path: *const u8, path_len: u64, argv: *const u8, argv_len: u64` | pid | `-1` `EINVAL`, `-2` `EFAULT`, `-5` `EIO`, `-7` `E2BIG`, `-8` `ENOEXEC`, `-11` `EAGAIN`, `-12` `ENOMEM`, `-13` `EPERM`, `-14` `ENOENT` |
| 67 | `sock_bind` | `handle: i64, ip: *const u8, ip_len: u64, port: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN`, `-12` `ENOMEM`, `-13` `EPERM` |
| 68 | `sock_listen` | `handle: i64, backlog: u64` | `0` | `-11` `EAGAIN`, `-12` `ENOMEM`, `-13` `EPERM` |
| 69 | `sock_accept` | `handle: i64` | fd (a new opaque handle for the connection), or `-11` `EAGAIN` if no connection pending | `-11` `EAGAIN`, `-12` `ENOMEM`, `-13` `EPERM` |
| 70 | `sock_send2` | `fd: i64, buf: *const u8, len: u64` | bytes sent | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN`, `-13` `EPERM` |
| 71 | `sock_recv2` | `fd: i64, buf: *mut u8, len: u64` | bytes copied, `0` on close | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN`, `-13` `EPERM` |
| 72 | `sock_close2` | `fd: i64` | `0` | `-1` `EINVAL`, `-11` `EAGAIN` |
| 73 | `sock_open` | `()` | fd (the handle of a new listener) | `-12` `ENOMEM`, `-13` `EPERM` |
| 74 | `clip_set` | `buf: *const u8, len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT` |
| 75 | `clip_get` | `buf: *mut u8, len: u64` | bytes copied (`0` when the selection is empty) | `-1` `EINVAL`, `-2` `EFAULT` |
| 76 | `clip_clear` | `()` | `0` | — |
| 77 | `sshd_keys` | `out: *mut u8, len: u64` | `64` (the whole `host_seed ‖ authorized key` block) | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 78 | `driver_info` | `out: *mut u8, len: u64, count_out: *mut u64` | bytes written (multiple of 80), or negative errno; `count_out` receives entry count | `-1` `EINVAL`, `-2` `EFAULT` |
| 79 | `gfx_framebuffer_size` | — | `(width << 32) | height` | `-14` `ENOENT` |
| 80 | `sshd_exec` | `cmd: *const u8, cmd_len: u64, out: *mut u8, out_len: u64, conn: i64` | `(status << 32) + bytes written` | `-1` `EINVAL`, `-2` `EFAULT`, `-11` `EAGAIN`, `-13` `EPERM` |
| 81 | `app_list` | `out: *mut u8, len: u64` | bytes written, `0` when there are no programs | `-1` `EINVAL`, `-2` `EFAULT` |
| 82 | `driver_work` | `out: *mut u8, len: u64` | bytes written (multiple of 120), `0` when no driver is looked for | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 83 | `driver_answer` | `location: u64, revision: u64, yes: u64` | `0` | `-1` `EINVAL`, `-11` `EAGAIN`, `-13` `EPERM` |
| 84 | `steplog_read` | `out: *mut u8, len: u64` | bytes written: whole lines, each at most 96 bytes with its line feed (`LINE_BYTES`); desktop only | `-1` `EINVAL` (`len` below one line), `-2` `EFAULT`, `-13` `EPERM` |
| 85 | `driver_retry` | `()` | `0`: the Drivers worker is woken to try again what was refused or failed. It does not download a driver that is already kept (`Stored`), so a refused newer version of a kept driver is not retried | `-11` `EAGAIN` when no worker waits for a try (none is looking for drivers, or it has ended), `-13` `EPERM` |
| 86 | `power_off` | — | never returns: the machine is off | `-5` `EIO`, `-13` `EPERM` |
| 87 | `sshd_state` | `op: u64, out: u64` | `op` 0: `0` stopped, `1` running, `2` not installed; `op` 1 and 2: `0` | `-1` `EINVAL`, `-11` `EAGAIN`, `-13` `EPERM`, `-14` `ENOENT` |
| 88 | `kernel_log_read` | `seq: u64, buf: *mut u8, len: u64` | bytes written (whole records), `0` when no line is newer | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 89 | `fs_grant` | `pid: u64, root: *const u8, root_len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-12` `ENOMEM`, `-13` `EPERM` |
| 90 | `fs_revoke` | `pid: u64, root: *const u8, root_len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-13` `EPERM` |
| 91 | `fs_mkdir` | `path: *const u8, path_len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-5` `EIO`, `-13` `EPERM`, `-14` `ENOENT`, `-17` `EEXIST`, `-20` `ENOTDIR`, `-28` `ENOSPC` |
| 92 | `fs_rmdir` | `path: *const u8, path_len: u64` | `0` | `-1` `EINVAL`, `-2` `EFAULT`, `-5` `EIO`, `-13` `EPERM`, `-14` `ENOENT`, `-16` `EBUSY`, `-20` `ENOTDIR`, `-39` `ENOTEMPTY` |
| 93 | `thread_detach` | `tid: u32` | `0` | `-1` `EINVAL` |
| 94 | `spawn_stdio` | `path: *const u8, path_len: u64, argv: *const u8, argv_len: u64, stdio: *const u8, stdio_len: u64` | pid | those of `spawn_path`, and `-12` `ENOMEM` when a pipe or a file is passed and no memory is left for an owner |

A `gfx_surface_create` handle is a **positive `i64`**, so ring 3 can tell it
apart from an errno by sign alone. Layout: tag `0xC000_0000` in bits 30–31,
the slot index in bits 0–29 (`0x3FFF_FFFF`), and the usable slot generation
in bits 32–62 (bit 63 stays clear). The generation is capped at
`0x7FFF_FFFF`: after 2³¹ unmap/create
cycles on one slot, `gfx_surface_unmap` retires it permanently —
`gfx_surface_create` returns `ENOMEM` rather than ever re-encoding that slot,
so a generation can never wrap onto a handle from an earlier slot lifetime.
The encode/decode arithmetic lives in `mmpolicy`
(`surface_handle_encode`/`surface_handle_decode`); the kernel maps a malformed
or stale handle to `EINVAL` and a live foreign handle to `EPERM`, exactly as
the table above records.

### Notes on individual rows

- **78 `driver_info`**: an entry's state is 0 (detected, runs without a driver of
  ours), 1 (loaded), 2 (working) or 3 (needs a driver and has none: the same ones
  the account console counts, `kernel/src/drivers.rs::is_missing`).
- **0 `write` is the console write**, not a filesystem write: fd `1` and `2` are the
  same console and fd `0` is refused with `EINVAL`. The buffer must be UTF-8; a
  non-UTF-8 payload is refused with `EINVAL` rather than reinterpreted
  (`kernel/src/userland/syscall.rs::sys_write`).
- **1 `exit`** is intercepted by the adapter in `kernel/src/userland/mod.rs` before
  dispatch and routed to the scheduler's termination path.
  `kernel/src/userland/syscall.rs::sys_exit` remains the fail-closed fallback: it
  prints a notice, calls the installed exit hook, and halts the CPU if the hook
  ever returns.
- **4 `read` is the console read**; **12 `fs_read` / 13 `fs_write` are the volume
  calls**. The two families share no descriptor space: console fds are `0/1/2`,
  volume fds are tagged `0x4000_0000 | index`
  (`kernel/src/userland/fs.rs`), so a random integer can never alias a volume
  descriptor. `read` is non-blocking and returns `0` when no complete line is
  waiting.
- **13 `fs_write`** puts all the bytes into a regular file or none: a file holds
  32 KiB, and a write that would end past that, or that there is no memory for, is
  `ENOSPC` and moves nothing.
  `EPERM` is a descriptor that is not open for writing, or a pipe that nobody
  reads (60).
- **10 `open`** accepts only the known flag bits (`O_RDONLY`/`O_WRONLY`/`O_RDWR`,
  `O_CREAT`, `O_EXCL`, `O_TRUNC`, `O_APPEND`); an unknown bit is refused with
  `EINVAL`, and so is `O_EXCL` (`0x80`) without `O_CREAT`. With both, a name that
  a file or a directory has is `EEXIST` and nothing is opened or truncated; no
  other process can take the name between the check and the creation. A
  path that tries to escape the volume returns `EPERM`
  (`kernel/src/userland/vfs.rs::validate_path`), and so does one that the
  process may not use (89). A name that is not there, without `O_CREAT`, or a
  parent directory that is not there, is `ENOENT`, which `std` reads as
  `io::ErrorKind::NotFound`. A new file takes one of the volume's slots. Their
  number is not fixed: it comes from the size of the partition that keeps the files
  (`filestore::slots_in`), or from the memory when no disk keeps them.
  `ENOSPC` means that none is free; a file that is there still opens. No number of
  open files is fixed, for a program or for all of them: the table grows, and `ENOMEM` means that the kernel's heap has no
  memory left for programs. Then no file was made or truncated. The fd is the lowest free
  place of the one table, so a closed number is given out again at once, also to
  another process; a number is only good for the process that got it.
- **15 `readdir`** lists a directory of any length in as many calls as it takes, as
  FreeBSD's `getdirentries` does with `basep`. `*cursor` is `0` for the first call;
  each call writes as many whole records of 64 bytes as fit in `out` (kind, length
  of the name, name) and puts in `*cursor` where the next one goes on. The caller
  repeats until the answer is `0`, which means the end and nothing else, also for an
  empty directory. The value is opaque: only `0`, or what a call on the same directory
  returned, is good. The kernel keeps no position in the descriptor, so a listing
  starts again with `0`. An entry that is there all the time is listed exactly once,
  whatever is made, renamed or removed between two calls; one made meanwhile may be
  missing. `EINVAL` is a descriptor that is no directory, a cursor past the end, or an
  `out` with fewer than 64 bytes (or more than 64 KiB), and `EFAULT` also a `cursor`
  that the caller cannot write. After an error `*cursor` is as it was.
- **16 `dns_resolve`** resolves an IPv4 literal locally and only resolves a named
  host that is on the pinned-root whitelist (`github.com`, `api.github.com`);
  anything else is `EPERM`. A named lookup that fails is `EAGAIN`.
- **17–21** use opaque handles tagged `0x8000_0000` with a generation counter, so
  a stale handle can never address a replacement socket
  (`kernel/src/userland/net.rs`). A program can have as many connections, with TLS
  or without, as there is memory for: a connection takes 20 KiB and its TLS session
  about as much again, both back at once when it is closed or its program ends.
  `ENOMEM` from `sock_connect` made no connection, and from `tls_upgrade` it left the
  plain one as it was. `tls_upgrade` calls port 443 of the same peer anew, and answers
  `EPERM` for a handle that has TLS already. Handshakes are made one after another.
  `sock_send` and `sock_recv` never wait, with TLS neither: `EAGAIN` when there
  is nothing to read or no room, and a short count when only a part fits.
  A count is what the kernel took, not what the other end has: with TLS the rest
  of it leaves with the next call. `sock_close` gives that rest up to 2 s; without
  TLS it drops what was not sent, and so does a program that ends without it.
- **System calls that wait** (`clock_sleep`, `gfx_wait_event`, the disk behind
  `close`, `fs_unlink`, `fs_rename`, `fs_mkdir`, `fs_rmdir` and `log_read`, `sock_close` with TLS, and `dns_resolve`, `sock_connect`,
  `tls_upgrade`) stop only the thread that made them; the other threads of the
  program and the other processes run meanwhile (`kernel/src/userland/turn.rs`).
  Buffers are validated again after a wait, since a sibling can unmap them:
  `EFAULT` then. One thread at a time uses the network that
  way: `sock_send` and the other calls that do not wait answer `EAGAIN` until it
  is done, and the calls that do wait take their turn.
- **22 `spawn`** resolves only the one registered executable, `/CHILD.ELF`
  (`kernel/src/userland/spawn.rs::CHILD_IMAGE`); an unknown path is `EINVAL`, not a
  silent fallback to whatever image happens to be staged.
- **23 `waitpid`** is a bounded poll: an alive child is `-16` (`EBUSY`) unless
  `WNOHANG` is set, in which case the call returns `0`.
- **24 `kill`** answers `0` at once. A process in the middle of a disk or network
  operation finishes or abandons that first, and one with files to save saves
  them itself; `waitpid` says `EBUSY` until then. It never returns to ring 3.
  A restart of the machine waits for them, up to 15 s.
- **28 `log_write`** maps a refused user buffer to `EINVAL` rather than `EFAULT`
  (`kernel/src/userland/log.rs::sys_log_write` drops the validator's error). This is
  a live inconsistency with every other subsystem, recorded here as the code's
  behavior; it is not a documented contract.
- **25–27 `ipc_send` / `ipc_recv` / `ipc_close`** are the IPC trio, implemented in
  `kernel/src/userland/ipc.rs` and reached through `spawn::dispatch_spawn`'s fallback
  (`kernel/src/userland/spawn.rs:342`). The failure sets in §4 are exact:
  `ipc_send` returns `EPERM` for a forged handle, a full inbox or a message to the
  Drivers program that is not from the desktop (82), `EINVAL` for a length
  over the inbox cap, and `EFAULT` for a bad user buffer; `ipc_recv` returns `EINVAL` for a
  length over the cap, `EFAULT` for a bad buffer, and `EPERM` when the caller's inbox is
  closed; `ipc_close` can fail only with `EPERM`. A full inbox is refused, never truncated,
  and `ipc_recv` is non-blocking — it returns `0` when the inbox is empty. A
  message wakes a receiver that sleeps in `yield`.
- **2 `yield`** gives the processor to whoever the kernel's levels put first
  (`mmpolicy::priority`). A second one within the same 10 ms tick sleeps until
  the next tick, also while others run, so a loop around it does not keep the
  processor.
- **30 `key_read`** has exactly one failure mode: `EPERM`, when another process owns the
  console input queue (`kernel/src/userland/console.rs:99-109`, `:253-274`). It returns `0`
  when no key event is waiting and a non-negative event code otherwise. A letter with
  Ctrl held is its control code (Ctrl+A is 1, Ctrl+Z 26), so Ctrl+H, Ctrl+I and Ctrl+M are
  also Backspace, Tab and Enter; Ctrl changes no other key (`mmpolicy::keys`).
- **31 `mmap`** is deliberately smaller than POSIX `mmap`: one anonymous
  private, zero-filled, user-RW mapping per call, at the lowest place above the
  process's highest loader page that is large enough. More than the memory that is
  free for programs at that moment is `ENOMEM`: no process has a limit of its own, and
  the kernel keeps a part for itself (`mmpolicy::budget`). Other threads run while a
  long mapping is made. Only a
  length of 0 or above 1 GiB is `EINVAL`. `mmap` validates the result
  by reading every committed mapping back before publishing it
  (`kernel/src/userland/mm.rs`). The page below each mapping is never mapped while
  the mapping lives (`mmpolicy::MAPPING_GUARD_BYTES`): `std` relies on it as the
  guard of each thread's stack. What `munmap` releases can be given out again, so
  the addresses limit what a process maps at one time and not in its whole life.
  There is no limit of their number (`mmpolicy::mappings`): the kernel's list of them
  takes memory for programs too, and without any `mmap` is `ENOMEM`. Neighbours of
  the same length are one entry of that list, but they stay mappings of their own.
- **32 `munmap`** releases one whole mapping, named by its address and the length
  that was asked for; anything else is `EINVAL`. One between others of its length may
  need a frame for the kernel's list. It may come from the part that the kernel
  keeps, so only a machine without a single free frame answers `ENOMEM`, and then
  the mapping is still there.
- **33–36 `gfx_surface_*`** manage kernel-owned, zero-filled pixel frames. Pixels are
  packed row-major, four bytes per pixel with no row padding, using the native
  `0x00RRGGBB` little-endian representation. A zero dimension, or more than the
  1 GiB of addresses that a process has, is `EINVAL`. There is no limit of the
  surfaces of a process or of their pages (issue #90): each takes its frames, and
  one for each 511 of them, from the memory that is free for programs, when it is
  created. Without enough of it the call is `ENOMEM` and takes nothing.
  Handles are tagged `0xC000_0000 | (generation << 32) | index`. The tag check
  is one-directional: volume and socket handles cannot decode as surfaces, but
  a surface handle also satisfies the broad fs/socket tag tests, so fs/net's
  bounded table lookups provide the reverse rejection. A live handle owned by
  another pid is `EPERM`.
  `gfx_surface_map` chooses the lowest VA that is free in the window of `mmap`,
  with an unmapped page on each side. The address of an unmapped surface can be
  given out again, to a surface or to `mmap`, and `munmap` of a surface is `EINVAL`.
  Without a place that is long enough, or a frame for the kernel's list, it is
  `ENOMEM`, and the surface is still there. Ring 3 writes
  pixels with ordinary stores. `gfx_surface_read` samples the backing physical
  frames through the 4 GiB supervisor identity map, so no user VA is retained by
  the kernel and the same mechanism can run under a foreign CR3. Its fourth
  argument (`len`) is in **r10**, like every other fourth syscall argument.
  `gfx_surface_unmap` releases a live owned surface whether or not it was
  mapped. For a mapped surface it clears the PTEs and VMA before retiring the
  handle and freeing the frames exactly once; a never-mapped surface has no
  PTEs or VMA to clear and is retired directly. For a mapped one, `ENOMEM` is
  possible as in `munmap` (32), with the surface still mapped. In either case a second unmap
  or any later stale-handle use is `EINVAL`, while a live foreign handle is
  `EPERM`. Process teardown likewise clears surface PTEs without freeing their
  frames, and the registry lazily prunes the dead owner's frames on the next
  surface or window call (`kernel/src/userland/gfx_surface.rs`,
  `kernel/src/userland/mm.rs`).
- **37–39 `gfx_window_*`** put a mapped shared surface on the native compositor.
  A window id is a positive `i64` encoding `(generation << 24) | slot`, with
  generation at least 1 and the lowest free slot; kernel-client ids 1 and 2 are
  not ring-3 addressable. No number of windows is fixed: a new one is `ENOMEM`
  only when the kernel has no memory left for programs. `gfx_window_create` validates the surface, geometry and
  printable-ASCII title and registers the window without presenting it; it is
  `EPERM` while the Drivers program shows its window (82).
  `gfx_window_present` synchronously renders and flushes the scene, sampling
  every user surface through its physical frames under the supervisor identity
  map. `gfx_window_destroy` removes the window, retires its slot generation and
  re-presents the remaining scene. A stale surface makes present fail with
  `EINVAL` while leaving the window alive for destroy. Window calls also prune
  dead owners' windows and surfaces before validating the request.
- **40–41 `gfx_event_read` / `gfx_wait_event`** share one queue and one record
  format. `gfx_event_read` polls the keyboard and mouse decoders once, then pops
  at most one event without sleeping. A successful call writes exactly one
  fixed 16-byte record and returns `16`; an empty queue returns `0`. `len` must
  be at least 16 and at most the 64 KiB user-I/O cap, but the pointer proof is
  for exactly the 16 bytes written, never for `len`. The record is
  little-endian: byte 0 is `kind` (1 key, 2 mouse); byte 1 is `flags` (bit 0
  mouse overflow, bit 1 mouse button-state change, zero for a key); bytes 2–3
  are reserved and zero; bytes 4–7 are `a` (key code, or mouse `dx` as `i32`);
  bytes 8–11 are `b` (zero for a key, or mouse `dy` as `i32`, positive down);
  bytes 12–15 are `c` (zero for a key, or the mouse button bitmask: left 1,
  right 2, middle 4). Key codes are exactly `key_read`'s vocabulary: ASCII and
  control bytes `0x01..=0x7F`, then Up, Down, Left, Right, Home, End, PageUp
  and PageDown as `0x80..=0x87`, and the same eight with Shift held as
  `0x88..=0x8F`, produced by the same `console::encode_key` as
  `key_read`. Non-ASCII characters are counted and refused, never mangled. The
  first ring-3 consumer claims the existing console input token; a foreign
  consumer gets `EPERM` before it can pump either decoder. The service records
  that token's owner pid, and owner teardown drains every queued event and
  resets the delivered button baseline only when the release pid matches, so
  the next owner inherits no stale input and a foreign release cannot drain the
  queue. The queue holds 64 events; a full queue refuses the new event and
  increments its drop counter rather than overwriting an older event. Overflow
  and non-ASCII refusal each print at most one serial diagnostic per boot; both
  diagnostics read the service's `dropped()` accessor and report its running
  combined count of queue-overflow and non-ASCII refusals.
  `gfx_wait_event` uses an absolute `now_ms() + timeout_ms` deadline, saturating
  on addition. It pumps and pops before checking that deadline, so a zero
  timeout is exactly one non-blocking poll. A timeout above 60,000 ms is
  `EINVAL`; there is no infinite wait. Between polls it calls
  `turn::pause`, which lets the other processes run, or sleeps until the next
  PIT IRQ when there are none. The clock has a real resolution of **10 ms** (100 Hz),
  so a timeout below 10 ms returns after the next tick and other timeouts may
  overshoot by one tick. The other threads of the process go on.
- **42–44 `clock_*`** share two explicit time bases. `clock_monotonic` returns
  `pit::ticks() * 10_000_000`: nanosecond units since boot with the PIT's
  **10 ms** resolution, saturated at `i64::MAX` rather than wrapping negative.
  `clock_realtime` independently reads the CMOS RTC and returns checked Unix
  epoch nanoseconds with a **zero fractional second**; an unavailable RTC or an
  `i64` overflow is `EINVAL`, never zero or a wrapped date. `clock_sleep` takes
  an **absolute deadline in the monotonic clock's units and epoch**, not a
  duration. A past deadline returns `0` immediately, a negative deadline or one
  more than **60 seconds** beyond the current reading is `EINVAL`, and a live
  deadline is reached without an early return. The thread is
  parked inside the call (`kernel/src/userland/turn.rs`), everything else runs
  meanwhile, and the processor halts between PIT ticks when none can.
- **45 `random_bytes`** fills exactly `len` bytes from the same seeded ChaCha12
  CSPRNG used by the kernel's network/TLS paths, in four-byte draws with a hard
  64 KiB request cap. `len == 0` returns `0` without touching the pointer. The
  Merom has no RDRAND/RDSEED, so the jitter pool is best-effort entropy, not a
  quantified hardware-entropy claim (`kernel/src/entropy.rs`).
- **46 `fs_seek`** accepts `whence` 0/1/2 (`SEEK_SET`/`SEEK_CUR`/`SEEK_END`) and
  checked signed addition. The resulting offset must be in `0..=32768`; an
  invalid fd/whence, overflow, negative result, or larger result is `EINVAL`.
- **47 `fs_truncate`** requires a writable regular-file descriptor and a length
  at most 32768. Growth is zero-filled and a shrink zeroes the discarded tail;
  the fd offset is unchanged. A read-only fd or non-file slot is `EPERM`.
- **48 `fs_unlink`** removes regular files only. A directory or a file with
  any open descriptor is `EPERM`: the bounded volume cannot defer slot reuse
  until close, so it refuses rather than letting a later create alias the fd.
  Removal clears the slot's data and path before marking it free.
- **49 `fs_rename`** renames regular files while preserving the source slot,
  so source fds stay valid. An existing unopened regular-file destination is
  cleared and replaced; a directory or open destination is `EPERM`. The new
  parent must exist and be a directory. Identical old/new paths return `0`
  when they name an existing regular file, including when that file is open.
- **50 `proc_args`** emits one record: bytes 0–3 `ARGV`,
  byte 4 version 1, byte 5 the low byte of `argc`, byte 6 `envc` (currently
  zero), byte 7 the high byte of `argc`, then one little-endian `u16` payload
  offset per argument and the NUL-terminated argv payload. A buffer of 64 KiB
  holds any record. `out_len == 0`, values over 64 KiB, a short output buffer or
  malformed argv are `EINVAL`; no partial record is returned. The whole declared
  output range is validated.
- **51 `mem_map_aligned`** accepts a nonzero length, a nonzero power-of-two
  alignment, and `flags == 0` (the only currently defined value). Alignments up
  to 4096 are those of `mmap`. With a larger one the mapping is at the lowest free
  multiple of it, without padding, and otherwise like one of `mmap`: `munmap` (32)
  with the returned address and the original `len` releases it. Unknown
  flags/alignment and a `len + align - 4096` above 1 GiB are `EINVAL`; no memory or
  no place is `ENOMEM`.
- **52 `thread_create`** creates one context in the calling process: the same
  CR3/VMAs and descriptor tables, but an independent 16 KiB kernel stack,
  caller-supplied user stack, FPU image, saved frame, FS base, and positive
  process-local monotonically increasing tid. Main is tid 0 and is never
  returned as a new tid. No process has a maximum of threads: each one, until it
  is joined or, detached (93), until it ends, takes five frames in one piece, and
  without that memory above the kernel's reserve the call is `EAGAIN` and changes
  nothing. `entry`
  and one byte in the page below the 16-aligned `stack_top` must pass user-read
  validation. `tls` must be nonzero, 16-byte aligned, and in the user range.
  The new context becomes `Ready`; creation itself does not switch to it.
- **53 `thread_join`** accepts only a tid in the calling process, refuses self
  and already-reaped, detached (93) or unknown tids, and validates all
  **eight** bytes of the `i64` output before consuming any status. An exited target is reaped once.
  For a live target the caller waits inside the call, and it is `EINVAL` when no
  sibling can ever go on (all of them wait for each other). A failed output
  write leaves an exited target joinable.
- **54 `thread_exit`** ends only the calling thread and frees its kernel stack
  as soon as the processor is off it. If it was the last one, the process ends
  with that code (the exact `NR_EXIT` path). When a process ends, its threads
  that wait end with it; one in the middle of a disk or network operation
  finishes or abandons that first.
- **55 `tls_set`** validates then immediately writes `IA32_FS_BASE` and records
  the base in the selected TCB (or the PCB's main context). Rejection changes
  neither the MSR nor the TCB. Every thread/process resume restores the
  selected context's base with `wrmsr`; every kernel/PID0 resume writes zero.
  GS is cleared independently and remains unused by the kernel.
- **52–57 scheduling model** is preemptive for ring-3 threads (D-33). The
  scheduler chooses a thread, not a process, and each program gets one turn
  however many threads it has. The tick switches only from ring 3 (the gate is
  deliberate: a tick never abandons a syscall while kernel borrows are live);
  inside a call a thread gives way at the points that `turn.rs` marks.
- **56 `futex_wait`** validates and reads the four-byte user word. A value
  different from `expected` returns `0` immediately. Otherwise the calling TCB
  waits by user virtual address in this process. `futex_wake` and a value
  mismatch return `0`; `timeout_ns == 0` means no deadline, and expiry returns
  `EAGAIN`. Any other `timeout_ns` is a duration, not a clock reading: the
  kernel adds it, saturating, to its own `clock::now_ns()`. An indefinite
  wait when no sibling can ever go on is `EINVAL` (the no-progress rule), never
  a permanent park.
- **57 `futex_wake`** validates the four-byte address, then wakes at most
  `count` same-process waiters by virtual-address identity and returns the
  actual number. `count == 0` is `EINVAL`; `u32::MAX` wakes all. It never reads
  or writes the futex value itself.
- **59 `wait_any`** requires at least four output bytes and validates exactly
  those four. It reaps the first exited child found in the bounded child table,
  writes that child's pid as a little-endian `u32`, and returns its exit code.
  With no reapable child, `WNOHANG` returns `0` without writing the pid;
  otherwise it returns `EBUSY`. A successful reap consumes the status once.
- **60 `pipe_create`** requires `out_len == 16` and writes two little-endian
  `u64` descriptors, read end first and write end second. Each fd is tagged
  `0x8000_0000 | (index << 1) | end` (`end` 0 read / 1 write), disjoint from
  volume descriptors. A pipe holds a power of two of 4096 to 65536 bytes:
  the largest one in 1/256 of the memory that is free for programs when it is made
  (65536 from 16 MiB free), and it does not change. There is no limit of their
  number: their memory is that for programs, and the call is `ENOMEM` when that
  many bytes cannot be had in one piece. Spawn inheritance gives each end at most one creator plus one
  child owner. Pipe reads use `EAGAIN` while empty with a live writer and `0`
  at EOF; writes may be short, return `EAGAIN` when full, and return `EPERM`
  after every reader closes.
- **61 `spawn_path`** starts, in this order: a program of the store when the path
  begins with `/APPS/`, a boot module (`/CHILD.ELF`, `/INIT.ELF`), or a file of the
  user volume. The store is read-only and apart from the user's files, which never
  stand in for a program: `/APPS/<NAME>.ELF`, with a name of 1 to 8 `A-Z` and
  `0-9`, comes from the boot module `apps` (a ustar archive), or without that
  module from the directory `/APPS` on the system partition of the disk that keeps
  the user's files (`kernel/src/userland/apps.rs`). There a file is read when it is
  opened, and nothing of it stays in memory but the process. `ENOENT`: no such
  program or file. `E2BIG`: a program over 2 MiB, or one that needs more than the
  112 pages (448 KiB) a process has for its image, or arguments that do not fit
  in the child. The size of the child's stack is chosen in the call: 1/256 of the
  memory that is free for programs, in whole pages, from 64 KiB to 8 MiB
  (`mmpolicy/src/stack.rs`). It is mapped whole when the child is loaded, or the
  child does not start (`ENOMEM`), and the page below it is never mapped, so an
  overflow ends the program. The arguments go at the top of that stack: a header
  of four `u64` at `0x80_3fff_ffe0` in every process (`argc`, the addresses of the
  first two arguments, the parent's pid), the strings below it, and `rsp` starts
  below them. `argv` may have as many as fit in a quarter of the stack, with the
  NUL after each, and in the largest record of `proc_args` (65535 bytes); nothing
  is cut off. The same holds for `spawn` (22) and `spawn_stdio` (94). `ENOEXEC`: not a valid ELF.
  `EAGAIN`: there is no PID for it. `EIO`: the disk did not give the
  file. `ENOMEM`: no memory. A program of the store is read by its own process,
  after the call answered (`kernel/src/userland/launch.rs`), so that a slow disk
  does not stop the caller: only `ENOENT`, `E2BIG` for the file's size or the
  arguments, `EAGAIN` and `ENOMEM` for its process come from the call, and the others are that process's exit code. `EPERM` is only for a path that leaves the volume.
  There is no limit of the number of processes: the table grows while there is
  memory for programs, and `ENOMEM` means that there is none for one more.
  `EAGAIN` means that no PID is left, which takes more processes than the memory
  can hold, or billions of them one after another.
  Number 22 keeps its own answers (`EPERM` without a PID, `EINVAL` for the rest).
- **81 `app_list`** writes the names of the store's programs in order, each
  followed by a line feed and without `.ELF`. There are at most 64, so 576 bytes
  are always enough; a buffer that is too small is `EINVAL` and stays untouched.
- **82 `driver_work` and 83 `driver_answer`** (issue #44) are for the process that
  loaded `/APPS/DRIVERS.ELF` from the store, which no program can write, and that
  the desktop started; every other one gets `EPERM`. The desktop is the only
  process with no parent. Nobody else may send that program a
  message (25) or open a window (37) while it shows one: a false key, or another
  picture over the question, would approve a driver. 82 writes one record of 120 bytes
  (`mmpolicy::drivers::Record`, at most 32) for each device without a driver that
  this boot knows how to ask for: where it is, how far its driver is, and why it
  is refused. It names no credential, address or key. 83 is the person's answer
  about the record with that location and revision: `yes` 1 or 0 to one that waits,
  or 1 to a declined one, to be asked again. The revision is another one as
  soon as the record is about something else, a package with the same name and
  build included; then it is `EAGAIN` and nothing happens. The answer is obeyed later, on the
  process of `kernel/src/userland/driver_work.rs`, and 82 shows it.
- **84 `steplog_read` and 85 `driver_retry`** are for the desktop alone, the process
  with no parent; every other one, the Drivers program included, gets `EPERM`.
  84 writes what the system did last for the person (`kernel/src/steplog.rs`):
  signing in, sending the list, getting drivers. There is one line for each step, newest
  last, as the account console shows it: the mark in eight columns (`en curso`,
  `listo`, `error`, or blank for a step whose result is in a later line), a space,
  ASCII text and a line feed. It keeps 16 steps. The newest lines that fit are
  written, none is cut, and `mmpolicy::steps::LOG_BYTES` (1536) bytes hold them all;
  fewer than `LINE_BYTES` (96) are `EINVAL`. No line has an email, code or
  credential. It does not wait, so a program that shows it live reads it again.
  85 has the process of `driver_work.rs` ask the service again now and download again
  what it refused in this boot. It skips the growing waits after a failure, and not
  a wait that the service asked for: then it asks as soon as that ends, and 84
  says when. `0` means that it was woken, not that anything went well. `EAGAIN`:
  that process does not exist, because there was nothing to look for or nothing that
  another try could change (after a 401 only a new sign-in helps).
- **86 `power_off`, 87 `sshd_state` and 88 `kernel_log_read`** are for the desktop
  alone too, checked in one place (`syscall::dispatch_machine`) before anything else.
  86 writes the files as a restart does (`storage::settle`) and turns the machine
  off (`kernel/src/power.rs`): state S5 in the PM1 control registers of the FADT,
  with the sleep types of the DSDT's `_S5_`. Only on a virtual machine, and if that
  did not work, it tries the emulators' ports `0x604` and `0xB004`. The serial port
  says which one it is before each try. It never restarts the machine: if it is
  still on, the answer is `EIO`.
  87 is about the SSH service beside the desktop (`kernel/src/sshd/ring3.rs`). `op` 0
  asks, 1 starts it and 2 stops it with the connection it has; both are `0` also
  when there was nothing to do. `out` is not used yet and must be 0, else `EINVAL`.
  `ENOENT`, or `2` to the question: this boot did not bring the service (`sshd3`), its
  keys (`sshd`) and a network, as no image for people does. `EAGAIN`: it is still
  finishing a remote command, or there is no process or memory for it. Its port
  stays closed to every other program while it is stopped, and the next boot starts it
  again: the choice is not stored.
  88 writes the lines that went to the serial port after number `seq`, oldest first
  (`kernel/src/klog.rs`). The first line of the boot is number 1, so 0 asks for all.
  Each is one record: its number (`u64`, little endian), the length of its text (`u8`)
  and the text in UTF-8 without the line feed, cut at 160 bytes. Only whole records
  are written, at most 4096 bytes in one call, so a reader calls again until the
  answer is 0. Fewer than 169 bytes of buffer are `EINVAL`. The kernel keeps the
  newest 16 KiB, and a gap in the numbers means that the lines between are gone.
  Unlike 29 it needs no disk and never waits.
- **89 `fs_grant` and 90 `fs_revoke`** are for the desktop alone too, checked in the
  same place. A program has no file when it starts, whoever starts it. 89 lets the
  living process `pid` use `root` and all below it until it ends; 90 takes back exactly
  that. The policy is `mmpolicy::access`: a root is an absolute path of at most 64
  bytes with one way to write it (no empty component, `.`, `..` or slash at the
  end, and not `/` alone), else `EINVAL`, and it never allows a sibling that starts
  with the same letters. A process has at most 8, and one more is `ENOMEM`. Giving
  one again is `0`; taking one that is not there is `EINVAL`.
  `open`, `fs_unlink`, `fs_rename` (both paths), `fs_mkdir`, `fs_rmdir` and `spawn_path` of a file on
  the volume answer `EPERM` for every other path, before they look whether it exists
  (`kernel/src/userland/access.rs`). An open descriptor keeps working after a
  90, and `readdir` and `stat` take descriptors. A process that nobody started, as the
  desktop, may use every file.
  The SSH service is the exception, whoever started it. Its sessions take the folder
  `/remote` for the whole volume: the kernel reads every path of the calls above as
  one below it, so `/` is `/remote`, which it may open and list but not remove, and
  `/DOC` is `/remote/DOC`. Here `.` and `..` are resolved, and a path that would
  leave the folder, or does not begin with `/`, is `ENOENT`, as is every path while
  there is no such folder. A root from 89 gives it nothing more, and `spawn`,
  `spawn_path` and `spawn_stdio` are `ENOENT` for it. The kernel makes `/remote`,
  empty, when it loads the files of a disk that has none; without such a disk there
  is no folder.
  The desktop gives each program `/APP/<NAME>` as soon as 57 answers, and a program
  that the desktop starts waits up to 2 s for it before its first instruction. The
  kernel makes that directory with the first file in it. Any other folder needs the
  person's yes in the desktop's question, which a program asks for with a message
  (`user/app/src/protocol.rs`), and lasts until the program ends.
- **91 `fs_mkdir` and 92 `fs_rmdir`** take the paths of `open`. A directory takes
  one of the volume's slots, as a file does (10), and `fs_mkdir` is `ENOSPC` when none
  is free. Its
  parent has to exist (`ENOENT`), except `/APP` and `/APP/<NAME>`, which the kernel
  makes on the way as it does for a file. `fs_rmdir` removes an empty directory:
  `ENOTEMPTY` when anything is below it, `EBUSY` while any process has it open.
  A file in the place of the directory (92) or of one on the way to it (both) is
  `ENOTDIR`. `/DOC` comes back when the machine starts, because `user/net`'s
  proof lists it. After `EIO` the change stays in memory, as for `fs_unlink`.

- **93 `thread_detach`**: nobody will join `tid`, a thread of the calling process
  and possibly the caller itself. Its place among the four is free as soon as it
  ends, or at once if it already has; the exit code is lost. `EINVAL` when there
  is no such thread, when it was joined, or while another thread waits for it in
  `thread_join`. A second call is `0` while the thread runs and `EINVAL` once it
  is gone. The kernel never frees the user stack, which is the program's memory;
  a tid is never used twice in a process, so that `EINVAL` tells the program that
  nothing runs on that stack any more and it may release it.
- **94 `spawn_stdio`** is `spawn_path` (same programs, arguments and errnos) with
  what the child has as its descriptors 0, 1 and 2. `stdio` is three little-endian
  `u64`s, `stdio_len` is 24, and each value is `0` (what the caller has in the same
  place: the console, unless it was started with a map itself), `1` (nothing: reads
  end at once, writes are thrown away), a pipe descriptor of the caller
  (`0x8000_0000 | …`), the read end for 0 and the write end for 1 and 2, which may be
  the same, or a file descriptor of the caller (`0x4000_0000 | index`), open for
  reading for 0 and for writing for 1 and 2. The child owns
  those ends and files and **no other**: it does not inherit as with 22 and 61. The
  caller keeps its own ends and closes them itself, or the pipe never ends. The map is
  checked before anything else, and a refused one makes no process: `EINVAL` for
  another length or value, or a descriptor that is closed, not the caller's or was
  never made; `EPERM` for the wrong end, a file that is not open for that, or a
  directory; `ENOMEM` without memory for one more owner. If another thread closes an
  end during the call, the child finds that descriptor closed; a file stays open for
  the child.
  A file is **shared, not opened again**: caller and child have the same open file,
  with one position and the flags of its `open`, so what one reads or writes moves the
  other, and `fs_seek` too. The child needs no right to the path. Each of them closes
  its own descriptor, in any order; the open file is gone with the last one, and the
  disk gets the changes with the last one that can write.
  In the child, 0, 1 and 2 are other names for those ends and files in 11–13, with the
  rules of 60 for a pipe; closing 1 leaves 2 open when they share one. The console's
  `write` (0) and `read` (4) follow the map too, so that a program that prints reaches
  the pipe: there they take any bytes, may be short, and return `EAGAIN`, and `EPERM`
  when nobody reads. With a file they are 13 and 12: never `EAGAIN`, `0` at its end,
  and `ENOSPC` when it cannot hold what is written. A closed one is `EINVAL`. An end that came through a map is not
  handed on by 22 or 61, only by another map. A process that was not started with a
  map sees no change in any call, so `ABI_VERSION` stays 1.
- **74–76 clipboard syscalls** (`clip_set`, `clip_get`, `clip_clear`) are the
  ring-3 face of the kernel-owned 4 KiB selection buffer
  (`kernel/src/clipboard.rs`, wrapped by `kernel/src/userland/clip.rs`). Access
  is **global by operator decision (issue #14)**: any ring-3 program may
  replace, read or clear the selection, so there is no owner table and no
  `EPERM` path. `clip_set` replaces the whole selection; a payload over 4096
  bytes is `EINVAL` **before** the user buffer is read, and the previous
  selection is unchanged on every refusal. `clip_get` copies the selection out
  and returns its byte count; a destination smaller than the selection is
  `EINVAL` and is left **byte-for-byte untouched** (the selection is staged in
  kernel memory first, so no partial copy is possible), and an empty selection
  returns `0`. `clip_clear` empties and scrubs the buffer and cannot fail.
  Both buffer calls go through `userptr` (read for `set`, `PRESENT+USER+R/W`
  write for `get`), so an unregistered range is `EFAULT` and an over-64 KiB
  length is `EINVAL`. The substrate's `ClipError` set maps one-to-one onto
  `EINVAL`: its two failures are malformed requests, never permission or
  memory-exhaustion refusals.

- **67–73 socket syscalls** (`sock_bind`, `sock_listen`, `sock_accept`,
  `sock_send2`, `sock_recv2`, `sock_close2`, `sock_open`) implement the
  server-mode TCP interface. They are dispatched when `socket::register(stack)`
  is called: in desktop mode, and wherever the SSH server (`user/sshd`) runs —
  as the only process of a boot, or next to the desktop. **On the ordinary boot path socket syscalls are NOT
  registered.**

  A process can have as many listeners and accepted connections as there is
  memory for: each socket takes 20 KiB, which go back at once when it is closed or
  its process ends. `ENOMEM` means that there was none for one more, and nothing
  changed. Handles have the form of those of 17 (`0x8000_0000 | (generation << 32)
  | index`) and are good only for the process that got them, each for its own
  calls: a listener's for `sock_bind`, `sock_listen`, `sock_accept` and
  `sock_close2`, an accepted connection's for `sock_send2`, `sock_recv2` and
  `sock_close2`. Any other is `EPERM`, and `EINVAL` from `sock_close2`.

  **`sock_open`** (73) makes a listener without a port. A second one is not
  refused. `EPERM` means that the netstack was not registered.

  **`sock_bind`** (67) makes it listen on `port`, which is passed as a **value**
  (`u64`), not a pointer. The IP pointer validates to exactly 4 bytes for IPv4
  (currently **ignored** — the local IP is always used). `EINVAL` too when
  somebody listens on the port, or the listener has one already. Once the SSH
  server has been started, its port and those of the log and the screenshot
  (22, 2224, 2226) are `EPERM` for every other process.

  **`sock_listen`** (68) lets `backlog` connections wait besides the one that is
  accepted next. Without it only that one can; what comes when all are taken is
  refused. The backlog only grows, and it is not cut to a maximum.

  **`sock_accept`** (69) polls once and returns a **new handle** for the
  connection that waits for longest. The listener keeps its handle and goes on
  listening, also while there are accepted connections; closing it ends those
  that nobody accepted, and no accepted one. `EAGAIN` when none waits. A peer
  that went away before the accept is no error: the listener waits for the next
  one. With `ENOMEM` the connection goes on waiting, so the caller can try again.

- **77 `sshd_keys`** (`kernel/src/sshd/ring3.rs`) is the key-material primitive
  the SSH server needs and no earlier syscall provided. The FAT16 key volume is
  a ring-0 service, so a CPL3 process could never read `/HOST.BIN` itself. The
  boot's staged `ServerConfig` — `host_seed ‖ authorized ed25519 public key`,
  64 bytes — is copied into the caller's buffer **once**, and only for the PID
  the kernel started as that server (`SERVICE_PID`); the staged copy is zeroed by the
  transfer. A server that 87 starts again gets the keys of the boot module, also once. Every other caller, every boot that staged no keys, and every
  second call get `EPERM`; a `len` other than exactly 64 is `EINVAL`. The
  buffer must be user-writable (`validate_write`), else `EFAULT`. A service that
  cannot stage keys listens but refuses every session — it never serves with a
  predictable zero host key.

- **80 `sshd_exec`** (`kernel/src/sshd/ring3.rs`) runs one remote command for
  the SSH server, from a closed list
  (`kernel/src/sshd/exec.rs`: `echo`, `ls [path]` and `cat <path>`, which only read
  and only in `/remote`, `sh` and its allowed builtins, `logstatus`,
  `showcase`, `usbdebug`, `kbdtest`, `screenshot`, `reboot`). Only the PID the
  kernel started as that server may call it; everyone else gets `EPERM`, and so
  does a boot with no network stack. While a command waits, other programs run,
  but not in `showcase` and `kbdtest`, which use the screen and the USB devices
  themselves; the network stack is the command's until it ends. The kernel cannot
  see SSH authentication, so the service must call it only after
  `USERAUTH_SUCCESS`. `cmd_len` is 1 to 256 and `out_len` exactly 4096, else
  `EINVAL`; both ranges are validated before anything runs. The command runs on
  the 64 KiB deep-work stack with IRQ0 enabled, because several commands wait on
  the PIT clock, and blocks the caller until it ends (`showcase` takes about
  24 s). One command runs at a time: a second call waits for it, and `EAGAIN` says
  that nothing was run. Longer output ends in `[output truncated]`. `conn` is the
  session's connection, as `sock_accept` gave it: `screenshot` is for its peer
  alone, and says so when `conn` is not an open connection of the service; the
  other commands ignore it. `reboot` resets the service's connections and does not
  return, so the service closes the one that asked for it first.

## 5. Errno values

| Value | Name | Defined in | Meaning |
| --- | --- | --- | --- |
| `-1` | `EINVAL` | `kernel/src/userland/syscall.rs` | the request itself is malformed |
| `-2` | `EFAULT` | `kernel/src/userland/syscall.rs` | the request names something that cannot exist in this address space |
| `-5` | `EIO` | `kernel/src/userland/syscall.rs` | the disk did not take the change (`close`, `fs_unlink`, `fs_rename`, `fs_mkdir`, `fs_rmdir`); it stays in memory and is tried again with the next change — or the disk did not give a program's file (`spawn_path`), or the machine did not go off (`power_off`) |
| `-7` | `E2BIG` | `kernel/src/userland/syscall.rs` | the program is larger than the limits (`spawn_path`), or its arguments do not fit in its stack (`spawn`, `spawn_path`, `spawn_stdio`) |
| `-8` | `ENOEXEC` | `kernel/src/userland/syscall.rs` | the file is not a valid ELF program (`spawn_path`) |
| `-11` | `EAGAIN` | `kernel/src/userland/{net,syscall}.rs` | no data / no answer yet; retry — or a futex deadline expired, or there is no PID for a process (`spawn_path`) |
| `-12` | `ENOMEM` | `kernel/src/userland/syscall.rs` | there is no memory for what the call needs, above what the kernel keeps for itself (`mmap`, `open`, a socket); nothing changed |
| `-13` | `EPERM` | `kernel/src/userland/syscall.rs` | permission, ownership, or a resource-table refusal |
| `-14` | `ENOENT` | `kernel/src/userland/syscall.rs` | no such file or parent directory (`open`, `fs_unlink`, `fs_rename`, `fs_mkdir`, `fs_rmdir`), or no real framebuffer is active (`gfx_framebuffer_size`), or no such program or file (`spawn_path`), or this boot has no SSH service (`sshd_state`) |
| `-16` | `EBUSY` | `kernel/src/userland/spawn.rs` | no requested child status is currently reapable (`waitpid`/`wait_any`), or a process has the directory open (`fs_rmdir`), or nothing else (`spawn_stdio` no longer refuses an end for its owners) |
| `-17` | `EEXIST` | `kernel/src/userland/syscall.rs` | the name is taken (`open` with `O_EXCL`, `fs_mkdir`) |
| `-20` | `ENOTDIR` | `kernel/src/userland/syscall.rs` | a file is where a directory must be (`fs_mkdir`, `fs_rmdir`) |
| `-28` | `ENOSPC` | `kernel/src/userland/syscall.rs` | the file cannot hold what the write has; nothing was written (`fs_write`, and `write` when the stream is a file); or the volume has no slot for a new file or directory (`open`, `fs_mkdir`) |
| `-38` | `ENOSYS` | `kernel/src/userland/syscall.rs` | unknown syscall number |
| `-39` | `ENOTEMPTY` | `kernel/src/userland/syscall.rs` | the directory has something in it (`fs_rmdir`) |

`mmpolicy` maps its own three-value error set onto the same numbers
(`Errno::Invalid = -1`, `Errno::Fault = -2`, `Errno::NoMemory = -12` in
`mmpolicy/src/lib.rs`), so `mmap`/`munmap` report the ABI errnos above without a
second table.

**`-16` is not `EAGAIN`.** `-16` is Linux's `EBUSY`, and this ABI uses it for one
thing only: "the requested child status is not reapable yet". The unified `EAGAIN` is
`-11`, shared by retryable I/O, bounded-resource refusal, and futex timeout; each
row states its exact meaning. The two markers mean different things, so they carry different numbers. The `-16` value is
**frozen**: changing it would silently change the meaning of every live `waitpid`
caller, so it stays `-16` until a migration can update the producers and the
consumers in one change (`kernel/src/userland/spawn.rs::EBUSY` documents this).

There is no `EBADF` in this ABI: an invalid or foreign descriptor is `EINVAL`.

## 6. User-pointer validation contract

`kernel/src/userland/userptr.rs` is the only place in the kernel that may turn a
user address into a pointer. The contract every syscall obeys:

1. **Fail closed.** A `(ptr, len)` pair is checked *before* any dereference. If the
   check fails, the syscall returns an errno and touches no user memory. No
   syscall ever recovers from a user `#PF`/`#GP` as a validator: a fault in CPL3
   kills the offending process (`kernel/src/userland/mod.rs::fault_hook`).
2. **Per-page proof.** Every page covered by the range is walked in the current
   CR3 hierarchy and must be **PRESENT and USER** for a read, and **PRESENT, USER
   and R/W at every level** for a write
   (`kernel/src/memory.rs::current_user_page_flags`; the effective flags are the
   intersection of all levels, so a read-only intermediate level refuses a write).
   The walk reads the page tables through the supervisor identity map, never
   through the untrusted virtual address.
3. **The range must be wholly inside one accepted region.** A buffer that crosses
   a hole, straddles two adjacent regions, extends past the last mapping, or
   names kernel space is refused with `EFAULT`.
4. **Bounded.** A single call may touch at most 64 KiB (`MAX_IO_LEN`); a longer
   request is `EINVAL`. A zero-length request performs no access at all.
5. **No `&mut` to user memory escapes a syscall.** The kernel materializes a
   read-only `&[u8]` for input buffers and writes through a short-lived raw
   pointer for output buffers, always after the same proof. No reference outlives
   the call, and no `unwrap`/`expect` ever touches user data.
6. **Errors are errnos, not exceptions.** Every failure path returns `-1`/`-2`
   (or the subsystem's errno), never a kernel fault and never a panic.

The **region model behind rule 3 is a real per-process VMA list** (landed in UAL-4a,
commit `64b15f3`) — the allocator owns one `mmpolicy::VmaSet` per process (every loader
`PT_LOAD` extent, the stack, every live `mmap`, and every mapped shared surface),
and every context switch tells the validator whose list is valid. The validator asks
that list itself and has no copy (issue #94).
`kernel/src/userland/userptr.rs` is the authority for that contract and for the
validation itself.

One consequence of the real list is worth stating explicitly: a buffer that
straddles two **adjacent** VMA extents is now `EFAULT`, where the old coarse
envelope accepted it. That is a tightening, not a regression — the whole range must
fit inside one live VMA — and no live path depended on the looser rule (the
27-marker `smoke` chain is unchanged).

## 7. `userlib` — the user-side mirror

`userlib/` is a `no_std`, zero-dependency crate that links into user ELFs. It
mirrors **every** number and errno in §4 and §5 (`userlib/src/lib.rs`) and exposes
typed wrappers: `write_str`, `write`, `write_raw`, `exit`, `yield_now`/`r#yield`, `time`,
`read`, `key_read`, `console_dims`, `vga_put_cell`, `vga_clear`, `vga_flush`,
`vga_peek`, `log_write`, `log_read`, `fs_open`, `fs_close`, `fs_read`, `fs_write`,
`fs_stat`, `fs_readdir`, `dns_resolve`, `sock_connect`, `sock_send`, `sock_recv`,
`sock_close`, `tls_upgrade`, `mmap`, `munmap`, `gfx_surface_create`,
`gfx_surface_map`, `gfx_surface_read`, `gfx_surface_unmap`, `gfx_framebuffer_size`,
`gfx_window_create`,
`gfx_window_present`, `gfx_window_destroy`, `gfx_event_read`,
`gfx_event_read_raw`, `gfx_wait_event`, `gfx_wait_event_raw`,
`clock_monotonic_ns`, `clock_realtime_ns`, `clock_sleep_until`, `random_bytes`,
`fs_seek`, `fs_truncate`, `fs_unlink`, `fs_rename`, `fs_mkdir`, `fs_rmdir`, `proc_args`,
`mem_map_aligned`, `thread_create`, `thread_join`, `thread_detach`, `thread_exit`,
`tls_set`, `futex_wait`, `futex_wake`, `wait_any`, `pipe_create`, `spawn`,
`spawn_path`, `spawn_with_stdio` (94), `waitpid`, `kill`, `ipc_send`, `ipc_recv`, `ipc_close`,
`clip_set`, `clip_get`, `clip_clear`, `sshd_keys`, `driver_info`, `app_list`,
`driver_work`, `driver_answer`. Four decoding
helpers sit beside them and
are not syscall wrappers: `stat_size` (the `size` field of a `Stat` record),
`dirent_name` (one `Readdir` record's name), `ipc_handle` (the opaque inbox
handle for a pid — `0x5000_0000`, with the pid's low byte in bits 0–7 and its other
24 bits in bits 32–55, so a recycled slot has another handle),
and `EventRecord::from_bytes` (one fixed event record,
including kind/flags/reserved-field validation).

The raw `int $0x80` wrapper is the crate's only `unsafe` code, isolated in a
private `arch` module; the crate root is `#![deny(unsafe_code)]` (`forbid` cannot
be scoped to allow the asm wrapper — the documented deviation).

## 8. Differences from the previous revision of this document

The previous revision of this file described the milestone-1 surface: four
syscalls, a two-region `userptr` envelope, and a four-value errno table. The code
had moved on; the code wins in every one of these cases.

| Previous claim | Live code | Followed |
| --- | --- | --- |
| 4 syscalls (`write`, `exit`, `yield`, `time`) | 89 handled numbers spanning `0..=94` (58 and `62..=66` unassigned) | code |
| errno set `{ -1, -2, -13, -38 }` | `{ -1, -2, -5, -7, -8, -11, -12, -13, -14, -16, -17, -20, -28, -38, -39 }` | code |
| "two VMAs — `brk` or stack" as the validation envelope | one real per-process VMA list | code |
| `write` fd `0` refused with `EINVAL`, fd `1`/`2` the console | unchanged | code |
| `SYSCALL_OK` gate "to be wired by the integrator" | wired: `kernel/src/userland/syscall.rs::selftest` runs from the first dispatch and prints `SYSCALL_OK` | code |
| "milestone 1 is cooperative; the preemptive tick is milestone 2" | the scheduler is preemptive (hito 2 landed) | code |

The first userland milestone described the hito-1 surface (four syscalls, a four-value
errno table). That table is kept as the hito-1 record and now carries a pointer to
this document for the live surface.

## 9. The `SYSCALL_OK` gate

`kernel/src/userland/syscall.rs::selftest` runs the real `dispatch` path once and
asserts that a pointer outside every registered region is refused with `EFAULT`
and that an unknown number is refused with `ENOSYS`. On success it prints
`SYSCALL_OK`; on any mismatch it prints `FATAL: syscall:` and halts, so a broken
ABI cannot pass silently. The first real dispatch triggers it lazily, so a user
process exercises the gate even if nobody calls `selftest()` explicitly.
`cargo xtask smoke-user` asserts the marker.

## 10. What remains

| Item | State | What's left |
| --- | --- | --- |
| Numbers `0..=57`, `59..=61`, `67..=94` | handlers live and documented here | a new number must be added here and mirrored in `userlib` in the same change |
| `userlib` mirror | complete for the live surface | keep it in step with any new number |
| Pointer validation | contract in §6, implemented in `kernel/src/userland/userptr.rs`, backed by the real per-process VMA list (UAL-4a, `64b15f3`) | this file documents the contract, the code owns the detail; the list now makes the straddling case `EFAULT` where the old coarse envelope accepted it |
| `-16` vs `-11` | resolved by naming (`EBUSY` vs `EAGAIN`), value frozen | a future migration may unify the numbers once every caller moves together |
| `log_write` errno inconsistency | live (`EINVAL` where other subsystems return `EFAULT`) | decide with the log subsystem's owner; the table in §4 records the code's behavior |
| Errors via exceptions | none; the ABI is errno-only | keep it that way — a user fault kills the process instead of unwinding into user space |
