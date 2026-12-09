//! D-57 increment 2 — bring the **ring-3** sshd (`user/sshd`) up at boot.
//!
//! Increment 1 landed the missing `sock_open` primitive (ABI 73) and the CPL3
//! engine, but nothing spawned it: the kernel kept serving `:2222` from ring 0.
//! This module is the spawn path, and the cutover decision it encodes is
//! deliberately **conservative**:
//!
//! - The ring-0 sshd keeps `:2222` on every boot that carries a key volume and
//!   no `sshd3` module. `cargo xtask smoke-ssh`'s proven chain
//!   (`SSHD_LISTEN_OK → KEXINIT → SESSION → INTEROP`) is untouched.
//! - A boot that **does** carry the `sshd3` ELF (a dedicated lane VM) never
//!   arms the ring-0 listener: this module takes the whole network stack,
//!   spawns the service, and the boot chain never resumes. Two listeners can
//!   therefore never race for the stack's one server socket, and a regression
//!   in the new path cannot pass by silently falling back to the old one.
//!
//! Full cutover (ring 0 retires `sshd::serve_*`, `:2222` served from CPL3 only)
//! is increment 3, once this spawn path has a green lane and a D-13 review.
//!
//! ## Key material
//!
//! The host key never crossed the syscall boundary before this increment. A
//! ring-3 process cannot read the FAT16 key volume (that parser and the disk
//! driver are ring-0 services), so ABI **77** (`sshd_keys`) is the missing
//! primitive: it copies the boot's staged `host_seed ‖ authorized_client_key`
//! into the calling buffer **once** and only for the PID this module spawned.
//! The kernel copy is zeroed by the transfer, so a second call can never mint
//! a second usable copy; a boot with no `/HOST.BIN` stages nothing and the
//! call is `EPERM` — the service then refuses every session instead of serving
//! with a predictable zero key.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use smoltcp::socket::tcp;

use crate::keyfile::ServerConfig;
use crate::netstack::Stack;
use crate::userland::module;
use crate::userland::sched;
use crate::userland::syscall::{EINVAL, EPERM};
use crate::userland::userptr;

/// `sshd_keys(out: *mut u8, len: u64) -> i64` (ABI 77): copy the boot's staged
/// sshd key material (`host_seed ‖ authorized ed25519 public key`, 64 bytes)
/// into the ring-3 service's buffer. One-shot, and only for the spawned PID.
/// Declared in `userland/syscall.rs` with the rest of the ABI; re-exported here
/// so the handler and the dispatch arm read one name.
pub(crate) use crate::userland::syscall::NR_SSHD_KEYS;

/// Length of the staged key block (`ServerConfig`'s two 32-byte halves).
pub(crate) const KEY_BLOCK_LEN: usize = 64;

/// The staged key bytes, written once by [`boot`] before the service runs.
struct KeyStage(UnsafeCell<[u8; KEY_BLOCK_LEN]>);

// SAFETY: written once on the single boot core before `enter_user`, read and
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

/// Stage the boot's key material for the service's one ABI-77 read.
fn stage_keys(cfg: &ServerConfig) {
    // SAFETY: no reader exists yet (`SERVICE_PID` is still `NO_PID` and the
    // service has not been entered); single-core boot path.
    let dst = unsafe { &mut *KEYS.0.get() };
    dst[..32].copy_from_slice(&cfg.host_seed);
    dst[32..].copy_from_slice(&cfg.client_key);
    KEYS_READY.store(true, Ordering::Release);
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

/// Dispatch ABI 77. `Some(..)` when the number is ours, `None` otherwise.
#[inline(never)]
pub(crate) fn dispatch_sshd3(nr: u64, args: [u64; 6]) -> Option<i64> {
    match nr {
        NR_SSHD_KEYS => Some(sys_sshd_keys(args[0], args[1])),
        _ => None,
    }
}

/// Hand the network stack to the ring-3 sshd and enter it. Never returns (the
/// service owns the machine until it exits; its `Exit` resumes PID0's
/// `idle_resume`, which is the ordinary one-shot reset path).
///
/// The caller must be the boot path with no other user process alive: the
/// loader has one scratch slot and the console has one owner.
pub(crate) fn boot(stack: &mut Stack, cfg: Option<&ServerConfig>) -> ! {
    // The same two lines the desktop/tab-shell lanes use: the service speaks
    // only through opaque socket handles, never through a kernel object.
    crate::userland::net::register(stack);
    crate::userland::socket::register(stack);
    if stack.dev.kind() == "e1000" {
        stack.set_static_ipv4();
    } else {
        // The same wired-LAN bring-up address the hardware lanes use; the
        // queue is up either way, which is all a listener needs.
        stack.set_static_ipv4_at(
            crate::hwtest::ADDR,
            crate::hwtest::PREFIX,
            crate::hwtest::GW,
        );
    }
    // One server socket is all the ring-3 path reuses (`sock_open`, 73). The
    // ring-0 sshd is never armed on this boot, so no second listener can
    // exist; prove that instead of assuming it.
    let state = stack
        .sockets
        .get::<tcp::Socket>(stack.listen_handle)
        .state();
    if !matches!(state, tcp::State::Closed) {
        serial_println!("FATAL: sshd3: server socket is {state:?}, not Closed at spawn");
        crate::halt();
    }

    match cfg {
        Some(cfg) => {
            stage_keys(cfg);
            serial_println!("sshd3: host key and authorized key staged for the ring-3 service");
        }
        None => serial_println!(
            "sshd3: no /HOST.BIN on the volume — the ring-3 listener will refuse every session"
        ),
    }

    let Some(raw) = module::sshd3_bytes() else {
        serial_println!("FATAL: sshd3: boot reached the spawn path with no captured ELF");
        crate::halt();
    };
    spawn_elf(raw)
}

/// Load, spawn and enter the ring-3 service. Mirrors `load::boot_proof`'s
/// spawn sequence (the loader and the scheduler own this contract), without
/// the `ELF_OK` marker: that marker belongs to the U1 `hello` proof and this
/// boot is a service boot, not the userland proof.
fn spawn_elf(raw: &[u8]) -> ! {
    match crate::userland::load::load(raw) {
        Ok(()) => {}
        Err(error) => {
            serial_println!("FATAL: sshd3: ELF load failed: {error:?}");
            crate::halt();
        }
    }
    let Some(spawned) = crate::userland::load::with_loaded(|process| {
        let cr3 = process.space.root.start_phys();
        let entry = process.entry;
        let ustack = process.user_stack_top;
        serial_println!(
            "sshd3: entry={entry:#x} user_stack={ustack:#x} bytes={}",
            raw.len()
        );
        sched::spawn_with_stack(entry, cr3, ustack).map(|pid| (pid, cr3, entry))
    }) else {
        serial_println!("FATAL: sshd3: load scratch empty at spawn");
        crate::halt();
    };
    let Some((pid, cr3, entry)) = spawned else {
        serial_println!("FATAL: sshd3: no PCB for the ring-3 service");
        crate::halt();
    };
    // The PCB owns the child's frames now; the scratch handle is dead weight.
    crate::userland::load::release_loaded();
    // Publish the caller identity **before** the service can call ABI 77.
    SERVICE_PID.store(pid, Ordering::Release);
    let kstack = match sched::stack_top_for_pid(pid) {
        Some(top) => top,
        None => {
            serial_println!("FATAL: sshd3: no kernel stack for pid {pid}");
            crate::halt();
        }
    };
    // `sshd3: spawned pid=…` — the lane keys SSHD_RING3_LISTEN_OK on the
    // service's own line, printed after its bind+listen succeeded.
    serial_println!("sshd3: spawned pid={pid} entry={entry:#x}");
    let current_owner = crate::userland::console::owner();
    match current_owner {
        Some(0) | None => crate::userland::console::set_owner(pid),
        Some(_) => {
            serial_println!("FATAL: sshd3: console already owned by another process");
            crate::halt();
        }
    }
    let frame = match sched::first_frame(pid) {
        Some(frame) => frame,
        None => {
            serial_println!("FATAL: sshd3: no first frame for pid {pid}");
            crate::halt();
        }
    };
    let resume = crate::userland::load::resume_address();
    // SAFETY: the frame was synthesized by `spawn_with_stack` on the process's
    // own kernel stack, `cr3` is the page table `load` just built, and `kstack`
    // is that PCB's stack top; interrupts are masked on the boot path.
    unsafe { sched::enter_user(frame, cr3, kstack, resume) }
}
