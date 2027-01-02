//! The kernel's side of the SSH server, which runs in ring 3 (`user/sshd`,
//! D-57).
//!
//! The kernel captures the service's ELF as the boot module `sshd3`, starts
//! it, hands it the key material once (ABI 77) and runs the remote commands
//! for it (ABI 80). The SSH protocol, its cryptography and every byte a peer
//! sends are handled at CPL3.
//!
//! - [`run`]: the service is the only process (the bring-up mode and a boot
//!   with a key volume). It never returns: when the service ends, for any
//!   reason, the machine reboots.
//! - [`start_beside_desktop`]: the service runs next to the desktop, from
//!   before its sign-in, and the desktop outlives it. There the person can
//!   stop it and start it again ([`sys_sshd_state`], ABI 87).
//!
//! ## Key material
//!
//! ABI **77** (`sshd_keys`) copies the boot's `host_seed ‖
//! authorized_client_key` into the calling buffer **once** and only for the
//! PID this module spawned. The transfer zeroes that copy. The boot module it
//! came from stays in the kernel (`crate::sshd_config`), and a service that is
//! started again gets its own copy from there, also once. A boot
//! without keys stages nothing and the call is `EPERM`: the service then
//! refuses every session instead of serving with a predictable zero key.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::keyfile::ServerConfig;
use crate::netstack::Stack;
use crate::userland::module;
use crate::userland::net::EAGAIN;
use crate::userland::sched;
use crate::userland::spawn as processes;
use crate::userland::syscall::{EINVAL, ENOENT, EPERM, NR_SSHD_EXEC};
use crate::userland::userptr;

/// `sshd_keys(out: *mut u8, len: u64) -> i64` (ABI 77): copy the boot's staged
/// sshd key material (`host_seed ‖ authorized ed25519 public key`, 64 bytes)
/// into the ring-3 service's buffer. One-shot, and only for the spawned PID.
/// Declared in `userland/syscall.rs` with the rest of the ABI; re-exported here
/// so the handler and the dispatch arm read one name.
pub(crate) use crate::userland::syscall::NR_SSHD_KEYS;

/// Length of the staged key block (`ServerConfig`'s two 32-byte halves).
pub(crate) const KEY_BLOCK_LEN: usize = 64;

/// The staged key bytes, written once before the service runs.
struct KeyStage(UnsafeCell<[u8; KEY_BLOCK_LEN]>);

// SAFETY: written on the single core while no service is alive, read and
// then zeroed by `sys_sshd_keys`, whose `KEYS_TAKEN` latch makes the transfer
// one-shot. The `int 0x80` gate runs with IF=0 and the kernel is single-core,
// so no writer and reader can overlap.
unsafe impl Sync for KeyStage {}

static KEYS: KeyStage = KeyStage(UnsafeCell::new([0; KEY_BLOCK_LEN]));
/// `true` between [`stage_keys`] and the one-shot transfer of ABI 77.
static KEYS_READY: AtomicBool = AtomicBool::new(false);
/// `true` after the single permitted ABI-77 transfer.
static KEYS_TAKEN: AtomicBool = AtomicBool::new(false);
/// The PID this module spawned, or `NO_PID`. ABI 77 answers `EPERM` to every
/// other caller (and to every boot that never spawned a service).
const NO_PID: u32 = u32::MAX;
static SERVICE_PID: AtomicU32 = AtomicU32::new(NO_PID);

/// May `pid` listen on `port`? Once the service exists, nobody else gets the ports
/// that whoever administers this machine trusts, also while they are free. The
/// rule is `mmpolicy::remote::may_bind`.
pub(crate) fn may_bind(pid: u32, port: u16) -> bool {
    let service = SERVICE_PID.load(Ordering::Acquire);
    let trusted = [
        super::LISTEN_PORT,
        crate::netlog::PORT,
        crate::screenshot::PORT,
    ];
    let service = (service != NO_PID).then_some(service);
    mmpolicy::remote::may_bind(service, pid, &trusted, port)
}

/// The folder that `pid` takes for the whole volume, when it is the service: its
/// sessions see nothing outside it. The service cannot change that, and it keeps
/// it for as long as it lives. `None` for every other process.
pub(crate) fn session_root(pid: u32) -> Option<&'static [u8]> {
    let service = SERVICE_PID.load(Ordering::Acquire);
    (service != NO_PID && service == pid).then_some(mmpolicy::remote::ROOT)
}

/// Stage the boot's key material for the service's one ABI-77 read.
fn stage_keys(cfg: &ServerConfig) {
    // SAFETY: no reader exists: `SERVICE_PID` names nobody, or a service that
    // has ended. Single core, on the boot path or with interrupts off.
    let dst = unsafe { &mut *KEYS.0.get() };
    dst[..32].copy_from_slice(&cfg.host_seed);
    dst[32..].copy_from_slice(&cfg.client_key);
    KEYS_TAKEN.store(false, Ordering::Release);
    KEYS_READY.store(true, Ordering::Release);
}

/// The answers of [`sys_sshd_state`] to a question.
const STOPPED: i64 = 0;
const RUNNING: i64 = 1;
const NOT_INSTALLED: i64 = 2;
/// Its operations.
const QUERY: u64 = 0;
const ENABLE: u64 = 1;
const DISABLE: u64 = 2;

/// The person stopped the service that is still alive: a remote command is
/// being finished.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// ABI 87, for the desktop, which the caller has checked. `op` 0 answers
/// whether the service runs; 1 starts it and 2 stops it, both `0` also when
/// there was nothing to do. `out` is not used yet and has to be 0.
///
/// - `-1` `EINVAL`: another `op` or `out`
/// - `-14` `ENOENT`: this boot did not bring the service, its keys or a network
/// - `-11` `EAGAIN`: it is still ending, or there is no place or memory for it
#[inline(never)] // a row of the stack budget gate
pub(crate) fn sys_sshd_state(op: u64, out: u64) -> i64 {
    if op > DISABLE || out != 0 {
        return EINVAL;
    }
    // It ran beside this desktop once, so all it needs is there.
    if !crate::services::beside_desktop() {
        return if op == QUERY { NOT_INSTALLED } else { ENOENT };
    }
    let pid = SERVICE_PID.load(Ordering::Acquire);
    let alive = sched::process_is_live(pid);
    match op {
        QUERY if alive => RUNNING,
        QUERY => STOPPED,
        ENABLE if alive && STOPPING.load(Ordering::Relaxed) => EAGAIN,
        ENABLE if alive => 0,
        ENABLE => match crate::sshd_config() {
            Some(cfg) if start(&cfg) => 0,
            Some(_) => EAGAIN,
            None => ENOENT,
        },
        _ if !alive => 0,
        _ => {
            // Nobody else gets its port: `SERVICE_PID` still names it.
            STOPPING.store(true, Ordering::Relaxed);
            serial_println!("sshd3: the person stops the service pid={pid}");
            if processes::terminate(pid, 0) {
                0
            } else {
                EAGAIN
            }
        }
    }
}

/// ABI 77 — the one-shot key transfer.
///
/// Returns `64` (the whole block) on success, or a negative errno:
///
/// - `-13` `EPERM`: the caller is not the spawned service, or the block was
///   already taken, or this boot staged no keys
/// - `-1` `EINVAL`: `len` is not exactly [`KEY_BLOCK_LEN`]
/// - `-2` `EFAULT`: the destination is not a writable user range
pub(crate) fn sys_sshd_keys(buf: u64, len: u64) -> i64 {
    if SERVICE_PID.load(Ordering::Acquire) != sched::current_pid() {
        return EPERM;
    }
    if len != KEY_BLOCK_LEN as u64 {
        return EINVAL;
    }
    if userptr::validate_write(buf, KEY_BLOCK_LEN).is_err() {
        return crate::userland::syscall::EFAULT;
    }
    if !KEYS_READY.load(Ordering::Acquire) {
        return EPERM;
    }
    if KEYS_TAKEN.swap(true, Ordering::AcqRel) {
        return EPERM;
    }
    // SAFETY: `validate_write` proved the destination is a writable user
    // range; `KEYS` is this module's static, single-core, IF=0. The copy makes
    // the destination fully initialized (64 bytes), then the kernel copy is
    // zeroed so the one-shot property holds even if the process leaks it.
    unsafe {
        let src = KEYS.0.get().cast::<u8>();
        core::ptr::copy_nonoverlapping(src, buf as *mut u8, KEY_BLOCK_LEN);
        core::ptr::write_bytes(src, 0, KEY_BLOCK_LEN);
    }
    KEYS_READY.store(false, Ordering::Release);
    KEY_BLOCK_LEN as i64
}

/// Exact output buffer length ABI 80 requires.
pub(crate) const EXEC_OUT_CAP: usize = 4096;

/// The command and reply of the one ABI-80 call in flight. The worker runs on
/// another stack, so nothing can be borrowed across the switch.
struct ExecSlot {
    cmd: [u8; ssh_wire::EXEC_COMMAND_MAX],
    cmd_len: usize,
    /// The handle of the session's connection.
    conn: i64,
    out: [u8; EXEC_OUT_CAP],
    out_len: usize,
    status: u32,
}

struct ExecCell(UnsafeCell<ExecSlot>);

// SAFETY: touched only by `sys_sshd_exec` and the worker it runs to completion,
// never at the same time: the deep-work latch keeps a second call out while the
// worker waits. Single core, and no interrupt handler uses it.
unsafe impl Sync for ExecCell {}

static EXEC: ExecCell = ExecCell(UnsafeCell::new(ExecSlot {
    cmd: [0; ssh_wire::EXEC_COMMAND_MAX],
    cmd_len: 0,
    conn: 0,
    out: [0; EXEC_OUT_CAP],
    out_len: 0,
    status: 0,
}));

/// A remote diagnostic uses the screen and the USB devices itself.
static HAS_THE_DEVICES: AtomicBool = AtomicBool::new(false);

/// Must the timer keep off the input devices?
pub(crate) fn has_the_devices() -> bool {
    HAS_THE_DEVICES.load(Ordering::Relaxed)
}

/// Runs the staged command on the 64 KiB stack (`shell::execute` and the
/// full-screen apps do not fit the 16 KiB per-process one).
fn exec_worker() {
    crate::bigstack::verify_bigstack_sp();
    // SAFETY: `sys_sshd_exec` holds the bigstack latch and keeps no reference
    // to the slot while this worker runs.
    let slot = unsafe { &mut *EXEC.0.get() };
    let ran = crate::userland::socket::with_stack(|stack| {
        // Until the command is done nobody else touches the stack, also while
        // a wait in it lets the others run: `on_big_stack` holds it.
        let command = &slot.cmd[..slot.cmd_len];
        let alone = super::exec::needs_the_devices(command);
        if alone {
            HAS_THE_DEVICES.store(true, Ordering::Relaxed);
            // SAFETY: the IDT, PIC and PIT are armed and only IRQ0 is unmasked.
            // Its handler counts the tick and returns this ring-0 frame
            // unswitched; it stays out of the network stack and the input
            // devices, which are marked as taken. No scheduler borrow is live.
            // IF=0 is restored below, before returning to the syscall path.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
        let (len, status) = super::exec::run_command(stack, command, slot.conn, &mut slot.out);
        if alone {
            // SAFETY: restores the `int 0x80` gate's IF=0.
            unsafe { core::arch::asm!("cli", options(nostack)) };
            HAS_THE_DEVICES.store(false, Ordering::Relaxed);
        }
        slot.out_len = len;
        slot.status = status;
    });
    match ran {
        Some(()) => crate::bigstack::set_success(),
        None => crate::bigstack::set_failure(),
    }
}

/// ABI 80: run one command of the closed list in `exec.rs` for the ring-3 sshd.
///
/// The kernel cannot see whether the SSH peer authenticated: the service calls
/// this only after `USERAUTH_SUCCESS`, and the PID check keeps every other
/// process out. The service therefore holds this authority, and nothing wider.
///
/// `conn` is the session's connection, as `sock_accept` gave it. Only
/// `screenshot` uses it, and it says when that is not an open one of the service.
///
/// Returns `(status << 32) | bytes written`, or a negative errno:
///
/// - `-13` `EPERM`: not the spawned service, or no network stack
/// - `-1` `EINVAL`: `cmd_len` is not `1..=256`, or `out_len` is not
///   [`EXEC_OUT_CAP`]
/// - `-2` `EFAULT`: a bad user range; nothing was run
/// - `-11` `EAGAIN`: the deep-work stack is in use
#[inline(never)]
pub(crate) fn sys_sshd_exec(cmd: u64, cmd_len: u64, out: u64, out_len: u64, conn: i64) -> i64 {
    if SERVICE_PID.load(Ordering::Acquire) != sched::current_pid() {
        return EPERM;
    }
    if cmd_len == 0 || cmd_len > ssh_wire::EXEC_COMMAND_MAX as u64 || out_len != EXEC_OUT_CAP as u64
    {
        return EINVAL;
    }
    // Both ranges are checked before the command can have any effect.
    if let Err(errno) = userptr::validate_write(out, EXEC_OUT_CAP) {
        return errno;
    }
    if let Err(errno) = userptr::validate_read(cmd, cmd_len as usize) {
        return errno;
    }
    // The command uses the network stack, and a TLS handshake the deep one.
    let _operation = crate::userland::turn::Operation::begin();
    if !crate::netstack::wait_until_free() {
        return EAGAIN;
    }
    // Only now: others may have run while it waited.
    let command = match userptr::validated_slice(cmd, cmd_len as usize) {
        Ok(bytes) => bytes,
        Err(errno) => return errno,
    };
    if !crate::bigstack::try_acquire_busy() {
        return EAGAIN;
    }
    {
        // SAFETY: the latch is held and the worker has not started.
        let slot = unsafe { &mut *EXEC.0.get() };
        slot.cmd[..command.len()].copy_from_slice(command);
        slot.cmd_len = command.len();
        slot.conn = conn;
        slot.out_len = 0;
        slot.status = 0;
    }
    crate::hwtest::extend_watchdog();
    // SAFETY: `exec_worker` is a plain `fn()` that reads only statics.
    unsafe { crate::bigstack::set_worker(exec_worker) };
    if crate::bigstack::on_big_stack() != Some(1) {
        return EPERM;
    }
    // SAFETY: the worker returned, so this is the only reference to the slot.
    let slot = unsafe { &*EXEC.0.get() };
    let len = slot.out_len.min(EXEC_OUT_CAP);
    // Others may have run while the command waited.
    if let Err(errno) = userptr::validate_write(out, EXEC_OUT_CAP) {
        return errno;
    }
    // SAFETY: `validate_write` just proved the whole output range writable.
    // `len` is within it, and a kernel static cannot overlap a user range.
    unsafe { core::ptr::copy_nonoverlapping(slot.out.as_ptr(), out as *mut u8, len) };
    (i64::from(slot.status) << 32) | len as i64
}

/// Dispatch ABI 77 and 80. `Some(..)` when the number is ours.
#[inline(never)]
pub(crate) fn dispatch_sshd3(nr: u64, args: [u64; 6]) -> Option<i64> {
    match nr {
        NR_SSHD_KEYS => Some(sys_sshd_keys(args[0], args[1])),
        NR_SSHD_EXEC => Some(sys_sshd_exec(
            args[0],
            args[1],
            args[2],
            args[3],
            args[4] as i64,
        )),
        _ => None,
    }
}

/// Run the service as the only process. Never returns: its end, by `exit` or
/// by a fault, reboots the machine, so a remote-only machine goes back to the
/// system its loader starts by default.
///
/// The caller must be the boot path with no other user process alive, and must
/// have set the stack's address.
pub(crate) fn run(stack: &mut Stack, cfg: Option<&ServerConfig>) -> ! {
    // The service speaks only through opaque socket handles, never through a
    // kernel object.
    crate::userland::net::register(stack);
    crate::userland::socket::register(stack);
    match cfg {
        Some(cfg) => {
            stage_keys(cfg);
            serial_println!("sshd3: host key and authorized key staged for the ring-3 service");
        }
        None => serial_println!(
            "sshd3: no /HOST.BIN on the volume — the ring-3 listener will refuse every session"
        ),
    }
    sched::reboot_on_exit();
    let Some(pid) = spawn() else {
        serial_println!("sshd3: the service could not start — rebooting");
        crate::logdisk::log(0xAD, b"sshd3: the service could not start");
        crate::power::wait_ms(5_000);
        crate::power::reboot();
    };
    enter(pid)
}

/// Give the service a process of its own beside the boot path, which goes on to
/// the sign-in and the desktop. PID0 counts as its parent, so its end ends
/// nothing else. `false`, after one line, when it cannot start.
pub(crate) fn start_beside_desktop(cfg: &ServerConfig) -> bool {
    // The console stays with the boot path, which gives it to the desktop.
    crate::userland::console::set_owner(0);
    start(cfg)
}

/// Start the service as a child of the kernel. None may be alive.
#[inline(never)] // a row of the stack budget gate
fn start(cfg: &ServerConfig) -> bool {
    stage_keys(cfg);
    STOPPING.store(false, Ordering::Relaxed);
    let Some(pid) = spawn() else {
        serial_println!("sshd3: the service could not start — no remote access");
        return false;
    };
    if !processes::adopt(pid) {
        // Nothing has run it yet, so it can be ended here.
        SERVICE_PID.store(NO_PID, Ordering::Release);
        let _ = processes::terminate(pid, 1);
        serial_println!("sshd3: no child record for the service — no remote access");
        return false;
    }
    true
}

/// Load the service and give it a process. `None` after one line with the
/// reason.
#[inline(never)] // a row of the stack budget gate
fn spawn() -> Option<u32> {
    let Some(raw) = module::sshd3_bytes() else {
        serial_println!("sshd3: this boot carries no `sshd3` module");
        return None;
    };
    if let Err(error) = crate::userland::load::load(raw, crate::memory::stack_size_now()) {
        serial_println!("sshd3: ELF load failed: {error:?}");
        return None;
    }
    let spawned = crate::userland::load::with_loaded(|process| {
        let cr3 = process.space.root.start_phys();
        let entry = process.entry;
        let ustack = process.stack;
        serial_println!(
            "sshd3: entry={entry:#x} user_stack={:#x} bytes={}",
            ustack.top,
            raw.len()
        );
        sched::spawn_with_stack(entry, cr3, ustack)
    })
    .flatten();
    let Some(pid) = spawned else {
        crate::userland::load::destroy_loaded();
        serial_println!("sshd3: no process slot for the service");
        return None;
    };
    // The process owns its frames now; the scratch handle is dead weight.
    crate::userland::load::release_loaded();
    // Publish the caller identity **before** the service can call ABI 77.
    SERVICE_PID.store(pid, Ordering::Release);
    serial_println!("sshd3: spawned pid={pid}");
    Some(pid)
}

/// Enter the service from the boot path.
fn enter(pid: u32) -> ! {
    match crate::userland::console::owner() {
        Some(0) | None => crate::userland::console::set_owner(pid),
        Some(_) => {
            serial_println!("FATAL: sshd3: console already owned by another process");
            crate::halt();
        }
    }
    let (Some(kstack), Some(cr3), Some(frame)) = (
        sched::stack_top_for_pid(pid),
        sched::cr3_for_pid(pid),
        sched::first_frame(pid),
    ) else {
        serial_println!("FATAL: sshd3: pid {pid} has no context to enter");
        crate::halt();
    };
    let resume = crate::userland::load::resume_address();
    // SAFETY: the frame was synthesized by `spawn_with_stack` on the process's
    // own kernel stack, `cr3` is the page table `load` just built, and `kstack`
    // is that PCB's stack top. A tick here sees a ring-0 frame and never
    // switches, and `enter_user` masks interrupts before it loads CR3 and RSP.
    unsafe { sched::enter_user(frame, cr3, kstack, resume) }
}
