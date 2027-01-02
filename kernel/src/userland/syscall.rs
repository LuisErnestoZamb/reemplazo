//! Syscall ABI dispatch for the `int 0x80` boundary.
//!
//! `m-privilege` owns the privilege transition: GDT6 + TSS, the DPL3 gate at
//! vector 128, the `isr_128` stub and the IDT entry. Its vector-128 path
//! saves the exact [`Frame`](crate::idt::Frame) described in `idt.rs` and
//! calls this module. The only kernel entry point it needs is [`dispatch`]:
//!
//! ```text
//! 128 => { let ret = crate::userland::syscall::dispatch(frame);
//!          frame.rax = ret as u64; }   // isr_common then iretq
//! ```
//!
//! [`dispatch`] also writes `frame.rax` itself, so either convention works.
//! Arguments follow SysV (`rdi, rsi, rdx, r10, r8, r9`), which is exactly the
//! order `isr_common` pushes them. Negative return values are errnos;
//! positive/zero are success. No user pointer is ever dereferenced without
//! passing through [`userptr`].
//!
//! Milestone 1 is cooperative: `yield` returns to the caller and the
//! preemptive tick is milestone 2 (owned by the scheduler agent).

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::idt::Frame;

use mmpolicy::priority::Wake;

use super::access::{NR_FS_GRANT, NR_FS_REVOKE};
use super::userptr;

// Keep ALLOC_P0 inside the assigned dispatch surface; mod.rs remains owned by
// the userland integrator. The path is relative to this file's directory.
// The module is visible across `userland` (was syscall-private) so the
// scheduler's termination paths can drain a dying process's mmap frames via
// `mm::teardown_pid` (F1); the syscall handlers themselves stay `pub(super)`.
#[path = "mm.rs"]
pub(in crate::userland) mod mm;

// D5b's std-only capabilities stay in one feature module; the shared
// userland/mod.rs registration surface remains untouched.
#[path = "d5b.rs"]
pub(in crate::userland) mod d5b;

// --- Stable syscall numbers (mirrored in `userlib`) ----------------------
/// `write(fd: u64, buf: *const u8, len: u64) -> i64`
pub const NR_WRITE: u64 = 0;
/// `exit(code: i64) -> !`
pub const NR_EXIT: u64 = 1;
/// `yield() -> i64` (cooperative in milestone 1)
pub const NR_YIELD: u64 = 2;
/// `time() -> i64` (milliseconds since boot)
pub const NR_TIME: u64 = 3;
/// `mmap(len: u64) -> address` (ALLOC_P0 anonymous user-RW pages)
pub const NR_MMAP: u64 = 31;
/// `munmap(address: u64, len: u64) -> 0` (one whole ALLOC_P0 mapping)
pub const NR_MUNMAP: u64 = 32;
/// `clock_monotonic() -> i64` (nanoseconds since boot, monotonic)
pub const NR_CLOCK_MONOTONIC: u64 = 42;
/// `clock_realtime() -> i64` (Unix epoch nanoseconds)
pub const NR_CLOCK_REALTIME: u64 = 43;
/// `clock_sleep(deadline_ns: i64) -> i64` (absolute monotonic deadline)
pub const NR_CLOCK_SLEEP: u64 = 44;
/// `random_bytes(buf: *mut u8, len: u64) -> i64` (seeded kernel CSPRNG)
pub const NR_RANDOM_BYTES: u64 = 45;
/// `mem_map_aligned(len: u64, align: u64, flags: u64) -> address`
pub const NR_MEM_MAP_ALIGNED: u64 = 51;

// --- Socket syscalls (ABI 67–73, renumbered per D-15 + D-40) --------------
/// `sock_bind(handle, ip_ptr, ip_len, port) -> 0` (67).
pub const NR_SOCK_BIND: u64 = 67;
/// `sock_listen(handle, backlog) -> 0` (68).
pub const NR_SOCK_LISTEN: u64 = 68;
/// `sock_accept(handle) -> fd` (69).
pub const NR_SOCK_ACCEPT: u64 = 69;
/// `sock_send2(fd, buf, len) -> bytes` (70).
pub const NR_SOCK_SEND2: u64 = 70;
/// `sock_recv2(fd, buf, len) -> bytes | EAGAIN` (71).
pub const NR_SOCK_RECV2: u64 = 71;
/// `sock_close2(fd) -> 0` (72).
pub const NR_SOCK_CLOSE2: u64 = 72;
/// `sock_open() -> fd` (73): allocate the process's server-mode listener.
pub const NR_SOCK_OPEN: u64 = 73;

// --- Clipboard syscalls (ABI 74–76, issue #14) ----------------------------
/// `clip_set(buf, len) -> 0`: replace the system-wide selection.
pub const NR_CLIP_SET: u64 = 74;
/// `clip_get(buf, len) -> bytes`: copy the whole selection, never a prefix.
pub const NR_CLIP_GET: u64 = 75;
/// `clip_clear() -> 0`: scrub and empty the system-wide selection.
pub const NR_CLIP_CLEAR: u64 = 76;

// --- Ring-3 sshd key staging (ABI 77, D-57 increment 2) -------------------
/// `sshd_keys(out, len) -> 64`: one-shot copy of the boot's staged
/// `host_seed ‖ authorized key` block into the spawned ring-3 service. The
/// handler and its PID/one-shot policy live in `kernel/src/sshd/ring3.rs`;
/// the number is declared here with the rest of the ABI so the
/// kernel/userlib/docs agreement gate sees it.
pub const NR_SSHD_KEYS: u64 = 77;

/// `sshd_exec(cmd, cmd_len, out, out_len, conn) -> (status << 32) | bytes`: run one
/// remote command for the ring-3 sshd. Handler and policy in
/// `kernel/src/sshd/ring3.rs`.
pub const NR_SSHD_EXEC: u64 = 80;
/// `steplog_read(out: *mut u8, len: u64) -> bytes written` (84), in
/// `kernel/src/steplog.rs`.
pub const NR_STEPLOG_READ: u64 = 84;

// --- The computer itself (ABI 86–88, issues #72 and #73): desktop only -----
/// `power_off()`: it only returns, with an errno, if the machine stays on.
pub const NR_POWER_OFF: u64 = 86;
/// `sshd_state(op, out) -> state | 0`: ask about the SSH service, start it or
/// stop it, in `kernel/src/sshd/ring3.rs`.
pub const NR_SSHD_STATE: u64 = 87;
/// `kernel_log_read(seq, buf, len) -> bytes`: the newer lines of the kernel's
/// log, in `kernel/src/klog.rs`.
pub const NR_KERNEL_LOG_READ: u64 = 88;

// --- Driver info syscall (ABI 78, driver list for ring-3 desktop) ---------
/// `driver_info(out: *mut u8, len: u64, count_out: *mut u64) -> i64`: copy the
/// kernel's detected driver table into `out`. Returns the number of bytes
/// written, or a negative errno. `count_out` receives the number of entries.
/// Each entry is 80 bytes: location(4) + vendor_id(2) + device_id(2) +
/// class(1) + subclass(1) + prog_if(1) + revision(1) + state(1) + name(64) +
/// reserved(3).
pub const NR_DRIVER_INFO: u64 = 78;

/// Size of one driver info entry in bytes (must match userlib).
pub const DRIVER_INFO_ENTRY_SIZE: usize = 80;

/// Maximum number of driver entries we can return.
pub const DRIVER_INFO_MAX_ENTRIES: usize = 64;

// --- Errno values (negative returns, mirrored in `userlib`) --------------
pub const EINVAL: i64 = -1;
pub const EFAULT: i64 = -2;
/// The disk did not take what the call wanted to keep.
pub const EIO: i64 = -5;
pub const E2BIG: i64 = -7;
pub const ENOEXEC: i64 = -8;
pub const EAGAIN: i64 = -11;
pub const ENOENT: i64 = -14;
pub const ENOMEM: i64 = -12;
pub const EPERM: i64 = -13;
/// The name is taken (`O_EXCL`, `fs_mkdir`).
pub const EEXIST: i64 = -17;
pub const ENOTDIR: i64 = -20;
/// A regular file cannot hold what a write has, or the volume one more file or
/// directory; nothing was written or made.
pub const ENOSPC: i64 = -28;
pub const ENOTEMPTY: i64 = -39;
pub const ENOSYS: i64 = -38;

/// Hard cap per `write` call; matches `userptr::MAX_IO_LEN`.
const MAX_WRITE: u64 = userptr::MAX_IO_LEN as u64;

/// Longest kernel-side park accepted by `clock_sleep`. The wait does not
/// schedule another process, so an unbounded deadline would park the machine.
pub const MAX_SLEEP_NS: i64 = 60_000_000_000;

/// Optional termination hook installed by the scheduler. `0` = no process
/// subsystem yet, in which case `exit` prints and parks the CPU.
static EXIT_HOOK: AtomicU64 = AtomicU64::new(0);

/// Install the process-termination callback (kernel-only). The scheduler
/// passes its `terminate_current(code)` here; the default is a safe halt.
pub fn set_exit_hook(hook: extern "C" fn(i64)) {
    EXIT_HOOK.store(hook as usize as u64, Ordering::Relaxed);
}

/// Dispatch one syscall from the saved interrupt frame.
///
/// Called from `m-privilege`'s vector-128 arm. Reads the number from
/// `frame.rax`, the six SysV arguments from the saved GPRs, and returns the
/// result (also stored back into `frame.rax` for either caller convention).
pub fn dispatch(frame: &mut Frame) -> i64 {
    let (ret, _next) = dispatch_inner(frame);
    ret
}

/// Like [`dispatch`], but also returns the frame the caller must resume.
///
/// Ordinary syscalls return the incoming frame. `Yield` returns the frame
/// of the next runnable process, so the `int 0x80` hook can make the switch
/// real by returning *this* value instead of its own `frame` pointer.
///
/// **Integrator action (mod.rs, `syscall_hook`):** replace
/// `syscall::dispatch(f);` with
/// `let resume = syscall::dispatch_resume(f);` and return `resume` at the
/// end of the adapter (keep the `NR_EXIT` arm's `exit_current` path).
pub fn dispatch_resume(frame: &mut Frame) -> *mut Frame {
    let (_ret, next) = dispatch_inner(frame);
    next
}

fn dispatch_inner(frame: &mut Frame) -> (i64, *mut Frame) {
    // `userptr` already holds the current process's real VMA snapshot: the
    // scheduler publishes it on every switch and mm republishes each successful
    // mmap/munmap commit. No syscall-time coarse-envelope repair is needed.
    let nr = frame.rax;
    let ptr: *mut Frame = frame;
    let (ret, next) = match nr {
        NR_WRITE => (sys_write(frame.rdi, frame.rsi, frame.rdx), ptr),
        NR_EXIT => (sys_exit(frame.rdi as i64), ptr),
        NR_YIELD => (0, sys_yield(ptr)),
        NR_TIME => (sys_time(), ptr),
        NR_MMAP => (mm::sys_mmap(mmpolicy::MappingRequest::new(frame.rdi)), ptr),
        NR_MUNMAP => (mm::sys_munmap(frame.rdi, frame.rsi), ptr),
        NR_CLOCK_MONOTONIC => (crate::clock::now_ns(), ptr),
        NR_CLOCK_REALTIME => (sys_clock_realtime(), ptr),
        NR_CLOCK_SLEEP => (sys_clock_sleep(frame.rdi as i64), ptr),
        NR_RANDOM_BYTES => (d5b::sys_random_bytes(frame.rdi, frame.rsi), ptr),
        NR_MEM_MAP_ALIGNED => (
            d5b::sys_mem_map_aligned(frame.rdi, frame.rsi, frame.rdx),
            ptr,
        ),
        n @ (NR_CLIP_SET | NR_CLIP_GET | NR_CLIP_CLEAR) => {
            let args = [
                frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
            ];
            match super::clip::dispatch_clip(n, args) {
                Some(ret) => (ret, ptr),
                None => (ENOSYS, ptr),
            }
        }
        n @ (super::thread::NR_THREAD_CREATE
        | super::thread::NR_THREAD_JOIN
        | super::thread::NR_THREAD_EXIT
        | super::thread::NR_TLS_SET
        | super::thread::NR_FUTEX_WAIT
        | super::thread::NR_FUTEX_WAKE
        | super::thread::NR_THREAD_DETACH) => super::thread::dispatch_thread(
            n,
            [
                frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
            ],
            ptr,
        ),
        n => (
            crate::userland::console::dispatch_extra(
                n,
                [
                    frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                ],
            )
            .or_else(|| {
                crate::userland::pipe::dispatch_pipe(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::fs::dispatch_fs(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::spawn::dispatch_spawn(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::net::dispatch_net(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::log::dispatch_log(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::gfx_surface::dispatch_gfx_surface(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::gfx_window::dispatch_gfx_window(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::gfx_event::dispatch_gfx_event(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::userland::socket::dispatch_socket(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                crate::sshd::dispatch_ring3(
                    n,
                    [
                        frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
                    ],
                )
            })
            .or_else(|| {
                if n == NR_DRIVER_INFO {
                    let out_ptr = frame.rdi;
                    let len = frame.rsi;
                    let count_out_ptr = frame.rdx;
                    Some(driver_info::sys_driver_info(out_ptr, len, count_out_ptr))
                } else if n == NR_STEPLOG_READ {
                    Some(crate::steplog::sys_steplog_read(frame.rdi, frame.rsi))
                } else {
                    let args = [frame.rdi, frame.rsi, frame.rdx];
                    super::driver_work::dispatch(n, args).or_else(|| dispatch_machine(n, args))
                }
            })
            .unwrap_or(ENOSYS),
            ptr,
        ),
    };
    // Capture the last errno for diagnostic purposes when the process exits.
    // Only negative return values are errnos; positive/zero indicate success.
    if ret < 0 {
        super::sched::record_errno(ret);
    }
    // SAFETY: `ptr` was derived from the live `&mut frame` and is the only
    // handle used again after the match (the Yield arm may have handed the
    // raw pointer to the scheduler). Writing through it keeps that single
    // provenance chain instead of reviving the `&mut`.
    unsafe { (*ptr).rax = ret as u64 };

    // The marker fires on the first real dispatch even if the integrator
    // never calls `selftest()` explicitly. The flag is set before the
    // self-test runs, so the nested dispatch below cannot recurse.
    if !SELFTEST_DONE.load(Ordering::Relaxed) {
        selftest();
    }
    (ret, next)
}

/// Dispatch 86 to 90, which are the desktop's alone. `None` means "not mine".
#[inline(never)] // a row of the stack budget gate
fn dispatch_machine(nr: u64, args: [u64; 3]) -> Option<i64> {
    if !matches!(
        nr,
        NR_POWER_OFF | NR_SSHD_STATE | NR_KERNEL_LOG_READ | NR_FS_GRANT | NR_FS_REVOKE
    ) {
        return None;
    }
    if !super::driver_work::is_desktop(super::sched::current_pid()) {
        return Some(EPERM);
    }
    Some(match nr {
        NR_POWER_OFF => sys_power_off(),
        NR_SSHD_STATE => crate::sshd::sys_sshd_state(args[0], args[1]),
        NR_KERNEL_LOG_READ => crate::klog::sys_kernel_log_read(args[0], args[1], args[2]),
        _ => super::access::sys_change(nr, args[0], args[1], args[2]),
    })
}

/// `power_off`: the files go to the disk first, as before a restart. It
/// returns only if the machine is still on.
fn sys_power_off() -> i64 {
    super::storage::settle();
    super::turn::alone(|| {
        super::driver_work::trial::clean_end();
        crate::power::power_off();
    });
    EIO
}

/// `write`: validate the user buffer, then mirror the bytes to the serial
/// console and the VGA text buffer through the kernel's existing print path.
///
/// Milestone 1 is text-only: non-UTF-8 payloads are refused with [`EINVAL`]
/// instead of being reinterpreted. Binary fds are a later milestone.
fn sys_write(fd: u64, buf: u64, len: u64) -> i64 {
    // stdout (1) and stderr (2) are the same console here; fd 0 is an input
    // fd and is refused. The blueprint's errno table has no EBADF, so an
    // invalid descriptor maps to EINVAL.
    if fd != 1 && fd != 2 {
        return EINVAL;
    }
    // Not the console for a process that was started with a map (94).
    if let Some(ret) = super::pipe::console_call(false, fd, buf, len) {
        return ret;
    }
    if len > MAX_WRITE {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(buf, len as usize) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let text = match core::str::from_utf8(bytes) {
        Ok(t) => t,
        Err(_) => return EINVAL,
    };
    serial_print!("{text}");
    len as i64
}

/// `exit`: end the current process. Until the scheduler installs a hook, the
/// only honest behaviour for a bare kernel is a loud, fail-closed halt.
fn sys_exit(code: i64) -> i64 {
    serial_println!("syscall: exit({code}) — no process scheduler yet");
    let hook = EXIT_HOOK.load(Ordering::Relaxed);
    if hook != 0 {
        // SAFETY: the only writer is `set_exit_hook`, a kernel-only function
        // called with a real `extern "C" fn(i64)`; `0` means "not installed".
        // Single-core, hook is installed before any user process runs.
        let terminate: extern "C" fn(i64) =
            unsafe { core::mem::transmute::<u64, extern "C" fn(i64)>(hook) };
        terminate(code);
    }
    crate::halt()
}

/// `yield`: hand the CPU to the next runnable process through the same
/// scheduler entry point used by the tick (`sched::yield_current`). The
/// returned frame is the one the `int 0x80` hook must resume; `dispatch`
/// (used by the current adapter) still returns only the `0` result.
///
/// The D-38 idle policy widened to ring-3 (D-49, packet §7 answer 1): a lone
/// poller already parked; now a **repeat yield inside one PIT tick** also
/// sleeps until the next tick, so two poll loops (the shell and the Demo tab)
/// cannot ping-pong at full speed. Whoever else can run does so meanwhile, and
/// otherwise the processor halts. A message ends the sleep sooner.
fn sys_yield(frame: *mut Frame) -> *mut Frame {
    crate::services::report_timer();
    let now = crate::pit::ticks();
    // This yield counts for the next one, whatever becomes of it.
    let last =
        super::sched::with_current_thread(|thread| core::mem::replace(&mut thread.last_yield, now));
    // A same-tick repeat yield must **not** hand off: `yield_current` ->
    // `resume_context` installs the peer's CR3, `current_pid` and FPU *before*
    // returning, while this kernel RSP is still the caller's; sleeping after
    // such a switch would happen in a half-switched context (layer-A F1). It
    // sleeps instead, which lets the others run in its own way.
    let next = if mmpolicy::yield_should_switch(last, now) {
        super::sched::yield_current(frame)
    } else {
        frame
    };
    // `next == frame` is exactly "the scheduler performed no hardware switch
    // for this yield": `resume_context` returns a peer's frame only after it
    // installed that peer's CR3/`current_pid`/FPU. Only that context may park
    // (the policy states the same rule and is host-tested).
    let switched = next != frame;
    if mmpolicy::may_park_yield(switched) {
        // No peer was more urgent, or this yield was coalesced. Nothing was
        // switched out: `yield_current` either was not called or returned this
        // same frame, so CR3, `current_pid` and FPU are still this process's,
        // and this is a system call like any other that waits.
        super::turn::pause(now + 1, Wake::Clock);
    }
    next
}

/// `time`: whole milliseconds since boot, from the PIT-driven monotonic
/// clock (same source smoltcp uses, `crate::clock::now_ms`).
fn sys_time() -> i64 {
    crate::clock::now_ms() as i64
}

/// `clock_realtime`: whole-second CMOS RTC reading expressed as Unix epoch
/// nanoseconds. An unavailable clock or an out-of-range epoch is `EINVAL`;
/// neither may masquerade as the valid 1970-01-01 value zero.
fn sys_clock_realtime() -> i64 {
    let Some(seconds) = crate::rtc::now_epoch() else {
        return EINVAL;
    };
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|nanos| i64::try_from(nanos).ok())
        .unwrap_or(EINVAL)
}

/// `clock_sleep`: park this syscall until an absolute `clock::now_ns()`
/// deadline, while other processes run.
fn sys_clock_sleep(deadline_ns: i64) -> i64 {
    if deadline_ns < 0 {
        return EINVAL;
    }
    let now = crate::clock::now_ns();
    if deadline_ns > now.saturating_add(MAX_SLEEP_NS) {
        return EINVAL;
    }
    while crate::clock::now_ns() < deadline_ns {
        let left_ms = (deadline_ns - crate::clock::now_ns()).max(0) as u64 / 1_000_000;
        // Rounded up: the loop looks at the clock again.
        super::turn::pause(
            crate::pit::ticks() + left_ms * crate::pit::HZ / 1000 + 1,
            Wake::Clock,
        );
    }
    0
}

// --- Driver info syscall handler -----------------------------------------
mod driver_info {
    use super::*;
    use crate::drivers;
    use crate::hwdetect;
    use crate::pci::{self, Scan};
    use pci::Device as PciDevice; // from external `pci` crate

    /// Driver state as reported to userland.
    #[repr(u8)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum DriverState {
        /// Device detected but no driver attached.
        Detected = 0,
        /// Driver initialized but device not fully operational.
        DriverLoaded = 1,
        /// Driver initialized and device operational.
        Ok = 2,
        /// The device needs a driver and there is none.
        Missing = 3,
    }

    /// Packed driver info entry (80 bytes).
    /// Layout:
    ///   bus: u8, device: u8, function: u8, _reserved0: u8 (4)
    ///   vendor_id: u16, device_id: u16 (4)
    ///   class: u8, subclass: u8, prog_if: u8, revision: u8 (4)
    ///   state: u8 (1)
    ///   name: [u8; 64] (64)
    ///   _reserved1: [u8; 3] (3)
    /// Total: 80 bytes
    #[repr(C, packed)]
    pub struct DriverInfoEntry {
        pub bus: u8,
        pub device: u8,
        pub function: u8,
        _reserved0: u8,
        pub vendor_id: u16,
        pub device_id: u16,
        pub class: u8,
        pub subclass: u8,
        pub prog_if: u8,
        pub revision: u8,
        pub state: u8,
        pub name: [u8; 64],
        _reserved1: [u8; 3],
    }

    const _: () = assert!(core::mem::size_of::<DriverInfoEntry>() == super::DRIVER_INFO_ENTRY_SIZE);

    /// Get the global PCI scan (cached at boot).
    fn get_scan() -> &'static Scan {
        crate::pci::boot_scan()
    }

    /// Classify a device and determine its driver state.
    fn classify_device(dev: &PciDevice) -> (DriverState, [u8; 64]) {
        let (driver_name, needs_driver) = hwdetect::classify(dev);
        let state = if drivers::covers(dev) {
            DriverState::Ok
        } else if drivers::is_missing(dev) {
            // The same devices as on the account console.
            DriverState::Missing
        } else if needs_driver || matches!(dev.class, 0x06 | 0x11) {
            // Bridges and performance counters run without a driver of ours.
            DriverState::Detected
        } else {
            DriverState::DriverLoaded
        };

        let mut name = [0u8; 64];
        let bytes = driver_name.as_bytes();
        let len = bytes.len().min(63);
        name[..len].copy_from_slice(&bytes[..len]);
        (state, name)
    }

    /// Syscall handler: `driver_info(out, len, count_out) -> bytes_written`.
    pub fn sys_driver_info(out_ptr: u64, len: u64, count_out_ptr: u64) -> i64 {
        if out_ptr == 0 || count_out_ptr == 0 {
            return super::EINVAL;
        }
        if len == 0 {
            return super::EINVAL;
        }

        let scan = get_scan();
        let max_entries = (len as usize / DRIVER_INFO_ENTRY_SIZE)
            .min(DRIVER_INFO_MAX_ENTRIES)
            .min(scan.count());

        // Validate user buffer
        let out_slice = match super::userptr::validated_slice_mut(
            out_ptr,
            max_entries * DRIVER_INFO_ENTRY_SIZE,
        ) {
            Ok(s) => s,
            Err(e) => return e,
        };

        // Validate count_out buffer (8 bytes for u64)
        let count_slice = match super::userptr::validated_slice_mut(count_out_ptr, 8) {
            Ok(s) => s,
            Err(e) => return e,
        };

        let mut written = 0usize;
        let mut entry_count = 0u64;

        for dev in scan.devices.iter().flatten() {
            if entry_count >= max_entries as u64 {
                break;
            }
            let (state, name) = classify_device(dev);

            let entry = DriverInfoEntry {
                bus: dev.location.bus,
                device: dev.location.device,
                function: dev.location.function,
                _reserved0: 0,
                vendor_id: dev.vendor_id,
                device_id: dev.device_id,
                class: dev.class,
                subclass: dev.subclass,
                prog_if: dev.prog_if,
                revision: dev.revision,
                state: state as u8,
                name,
                _reserved1: [0, 0, 0],
            };

            // SAFETY: `entry` is a live, initialized `DriverInfoEntry`, `repr(C,
            // packed)` of integers and byte arrays, so it has no padding, and its size
            // is `DRIVER_INFO_ENTRY_SIZE` (asserted above). `u8` has no alignment, and
            // nothing writes `entry` while `entry_bytes` lives.
            let entry_bytes = unsafe {
                core::slice::from_raw_parts(
                    &entry as *const DriverInfoEntry as *const u8,
                    DRIVER_INFO_ENTRY_SIZE,
                )
            };
            let dst = &mut out_slice[written..written + DRIVER_INFO_ENTRY_SIZE];
            dst.copy_from_slice(entry_bytes);
            written += DRIVER_INFO_ENTRY_SIZE;
            entry_count += 1;
        }

        // Write count
        count_slice[..8].copy_from_slice(&entry_count.to_le_bytes());

        written as i64
    }
}

// --- Internal proof / SYSCALL_OK marker ----------------------------------
static SELFTEST_DONE: AtomicBool = AtomicBool::new(false);

/// Exercise the complete path once and print `SYSCALL_OK`. Safe to call
/// repeatedly; only the first call does work.
///
/// The integrator should call this from the shell immediately **after**
/// `SHELL_OK` (so the smoke's marker order becomes `… SHELL_OK →
/// SYSCALL_OK → KEYBOARD_OK`). A real first `dispatch` also triggers it.
pub fn selftest() {
    if SELFTEST_DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    run_selftest();
}

fn run_selftest() {
    // A successful Write must read a genuine user mapping: user-net's
    // USER_CONSOLE_OK performs that proof immediately after this selftest.
    // The old proof temporarily widened the bounds to 0..u64::MAX and named
    // kernel .rodata as a user VMA; real page-table validation must (and does)
    // reject that fabrication. Keep only checks valid in the live process.
    let mut bad_ptr: Frame = new_frame();
    bad_ptr.rax = NR_WRITE;
    bad_ptr.rdi = 1;
    bad_ptr.rsi = 0xdead_beef; // not in any registered VMA
    bad_ptr.rdx = 4;
    let refused = dispatch(&mut bad_ptr);

    let mut unknown: Frame = new_frame();
    unknown.rax = u64::MAX;
    let missing = dispatch(&mut unknown);

    if refused != EFAULT || bad_ptr.rax != EFAULT as u64 {
        serial_println!("FATAL: syscall: bad user pointer was not refused ({refused})");
        crate::halt();
    }
    if missing != ENOSYS {
        serial_println!("FATAL: syscall: unknown number was not ENOSYS ({missing})");
        crate::halt();
    }
    serial_println!("SYSCALL_OK"); // machine-checked by `cargo xtask smoke`
}

/// An all-zero `Frame` is a valid starting point: `idt::Frame` is a
/// `#[repr(C)]` bundle of integer registers (no references), so zero is a
/// legal bit pattern for every field.
fn new_frame() -> Frame {
    // SAFETY: see above — every field of `Frame` is a u64 and zero is valid.
    unsafe { core::mem::zeroed::<Frame>() }
}
