//! Fase-1 tab shell: the ring-3 process the kernel enters in `tabshell` mode.
//!
//! One ELF, three entry shapes (the kernel reloads this same staged image for
//! every spawned child — `Spawn` resolves only `/GIT.ELF` today, D-48):
//!
//! * `argc == 0` — the boot process (`load::boot_proof`): **the shell**;
//! * `argv[0] == "app" | "crash"` — a tab's child process;
//! * `argv[0] == "selftest"` — the boot self-test child (packet §7 F7).
//!
//! Anything else is a loud `FATAL` + `exit(1)`; there is no silent fallback.

#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

core::arch::global_asm!(include_str!("../start.S"), options(att_syntax));

mod app;
mod shell;
mod window;

use user_tabshell as model;
use userlib as sys;

/// Bottom of the child's 16 KiB stack page, where the kernel's `Spawn` writes
/// the argv block (`spawn::ARGV_BASE`; the same constants as `user/git`).
const ARGV_BASE: usize = 0x0000_0080_3fff_c100;
/// Where the NUL-separated strings begin inside that block.
const ARGV_STRINGS_OFF: usize = 0x60;
/// Where the spawning pid is written (`u64`).
const ARGV_PARENT_OFF: usize = 0x18;
/// Bytes read from `argv[0]` (bounded; every role name is shorter).
const ARGV0_CAP: usize = 16;

/// `argc == 0` in a process that was loaded but never spawned.
fn argc() -> u64 {
    // SAFETY: `ARGV_BASE` is inside the 16 KiB user-mapped stack page, 8-byte
    // aligned, and the loader zeroes every stack page before the first CPL3
    // entry, so an unspawned process reads exactly zero.
    unsafe { core::ptr::read_volatile(ARGV_BASE as *const u64) }
}

/// Copy `argv[0]` (NUL-terminated) into `out`; returns its length.
fn argv0(out: &mut [u8; ARGV0_CAP]) -> usize {
    let mut at = ARGV_BASE + ARGV_STRINGS_OFF;
    let mut len = 0usize;
    while len < out.len() {
        // SAFETY: every read stays inside the mapped argv block (the kernel
        // caps the blob at 160 bytes and NUL-terminates it).
        let byte = unsafe { core::ptr::read_volatile(at as *const u8) };
        if byte == 0 {
            break;
        }
        out[len] = byte;
        len += 1;
        at += 1;
    }
    len
}

/// The spawning pid the kernel wrote into the argv block.
fn parent_pid() -> u32 {
    // SAFETY: the kernel wrote the spawning pid at `ARGV_BASE + 0x18` before
    // publishing the child PCB; the page is mapped user-RW in this process.
    unsafe { core::ptr::read_volatile((ARGV_BASE + ARGV_PARENT_OFF) as *const u64) as u32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    let argc = argc();
    let mut buffer = [0u8; ARGV0_CAP];
    let len = argv0(&mut buffer);
    match model::classify_startup(argc, &buffer[..len]) {
        model::Startup::Shell => shell::run(),
        model::Startup::Child(role) => app::run(role, parent_pid()),
        model::Startup::Unknown => {
            sys::write_str("FATAL: tabshell: unknown argv role\n");
            sys::exit(1)
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    // A panic in ring 3 is a loud app death (exit 1), indistinguishable from a
    // crash on purpose: the shell closes that tab and survives.
    sys::write_str("FATAL: tabshell: panic\n");
    sys::exit(1)
}
