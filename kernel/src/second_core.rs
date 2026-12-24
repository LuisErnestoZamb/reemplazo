//! Put the second core to sleep at its lowest speed.
//!
//! Both cores of a Core 2 Duo share one clock and one voltage, and the higher
//! of their two requests wins. This kernel runs on one core; the firmware left
//! the other one waiting with a request for full speed, so nothing the first
//! core asked for ever took effect: 2.17 GHz at full voltage and the fan at
//! 6200 RPM while idle. Measured on the MacBook2,1 from Debian on 2026-12-23:
//! `IA32_PERF_STATUS` only drops to 1 GHz when *both* cores request it.
//!
//! The core is started with INIT-SIPI-SIPI into [`CODE`], a few real-mode
//! instructions that write its own `IA32_PERF_CTL` and then `mwait` forever. It
//! never enables paging or interrupts and never runs kernel code, so the rest
//! of the kernel is still single-core.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Local APIC registers, at their architectural default address.
const APIC_BASE: u64 = 0xFEE0_0000;
const IA32_APIC_BASE: u32 = 0x1B;
const APIC_SVR: u64 = 0xF0;
const APIC_ICR_LOW: u64 = 0x300;
/// ICR: assert, edge, destination "all excluding self".
const ICR_OTHERS: u32 = 0x000C_4000;
const ICR_INIT: u32 = 0x500;
const ICR_STARTUP: u32 = 0x600;
const ICR_PENDING: u32 = 1 << 12;

static ASLEEP: AtomicBool = AtomicBool::new(false);
/// `mwait` hint for the first core's own idle, 0 = use `hlt`.
static IDLE_HINT: AtomicU32 = AtomicU32::new(0);

core::arch::global_asm!(
    ".pushsection .rodata.second_core, \"a\"",
    ".code16",
    "second_core_start:",
    "cli",
    "movw %cs, %ax",
    "movw %ax, %ds",
    "movl (second_core_target - second_core_start), %eax",
    "testl %eax, %eax",
    "jz 1f",
    "xorl %edx, %edx",
    "movl $0x199, %ecx", // IA32_PERF_CTL
    "wrmsr",
    "1:",
    "movl $1, (second_core_awake - second_core_start)",
    "2:",
    "movl $(second_core_awake - second_core_start), %eax",
    "xorl %ecx, %ecx",
    "xorl %edx, %edx",
    ".byte 0x0f, 0x01, 0xc8", // monitor
    "movl (second_core_hint - second_core_start), %eax",
    ".byte 0x0f, 0x01, 0xc9", // mwait
    "jmp 2b",
    ".balign 4",
    "second_core_target: .long 0",
    "second_core_hint: .long 0",
    // Alone in its cache line, so that no other write wakes the core.
    ".balign 64",
    "second_core_awake: .long 0",
    ".balign 64",
    "second_core_end:",
    ".code64",
    ".popsection",
    options(att_syntax)
);

unsafe extern "C" {
    static second_core_start: u8;
    static second_core_target: u8;
    static second_core_hint: u8;
    static second_core_awake: u8;
    static second_core_end: u8;
}

/// Start the other core, have it request `perf_ctl` (0 = leave its speed
/// alone) and sleep. `page` is a free 4 KiB page of RAM below 640 KiB, which the
/// core keeps for good. False, with one log line, when it did not answer.
///
/// Only for the CPU model whose MSR and `mwait` states are known (the caller
/// checks): a `#GP` on the other core would reset the machine.
pub(crate) fn park(page: Option<u64>, perf_ctl: u16) -> bool {
    let Some(hint) = crate::cpu::deepest_mwait_hint() else {
        serial_println!("core2: no MONITOR/MWAIT - left as the firmware had it");
        return false;
    };
    let Some(page) = page else {
        serial_println!("core2: no free page below 640 KiB - left as the firmware had it");
        return false;
    };
    let base = crate::pstate::read_msr(IA32_APIC_BASE).unwrap_or(0);
    // Bit 11 = enabled, bit 10 = x2APIC; SVR bit 8 = software enable.
    if base & 0xFFFF_FC00 != APIC_BASE | 0x800 || apic_read(APIC_SVR) & 0x100 == 0 {
        serial_println!("core2: local APIC not usable ({base:#x}) - left as the firmware had it");
        return false;
    }

    let start = &raw const second_core_start;
    let offset = |symbol: *const u8| symbol as usize - start as usize;
    let len = offset(&raw const second_core_end);
    let awake = (page as usize + offset(&raw const second_core_awake)) as *const u32;
    // SAFETY: the symbols delimit one read-only object under 4 KiB. `page` is
    // identity-mapped RAM the frame allocator never hands out and no boot
    // structure uses (`memory::free_low_page`), and the other core does not
    // run yet, so these are the only accesses to it.
    unsafe {
        core::ptr::copy_nonoverlapping(start, page as *mut u8, len);
        let word = |symbol| (page as usize + offset(symbol)) as *mut u32;
        word(&raw const second_core_target).write_volatile(u32::from(perf_ctl));
        word(&raw const second_core_hint).write_volatile(hint);
    }

    // SDM Vol.3A 8.4.4.1: INIT, 10 ms, STARTUP, 200 us, STARTUP. The vector is
    // the page number of the code.
    apic_send(ICR_OTHERS | ICR_INIT);
    crate::power::wait_ms(11); // at least 10 ms
    let startup = ICR_OTHERS | ICR_STARTUP | (page >> 12) as u32;
    let answered = (0..2).any(|_| {
        apic_send(startup);
        // About 1 us per port write: up to 10 ms.
        (0..10_000).any(|_| {
            // SAFETY: port 0x80 only latches a POST code.
            unsafe { crate::port::outb(0x80, 0) };
            // SAFETY: `awake` is an aligned word inside `page` (above).
            unsafe { awake.read_volatile() == 1 }
        })
    });
    if answered {
        serial_println!("core2: asleep, requesting IA32_PERF_CTL={perf_ctl:#x}, mwait {hint:#x}");
    } else {
        serial_println!("core2: no answer - this machine has one core, or it stayed at full speed");
    }
    ASLEEP.store(answered, Ordering::Relaxed);
    answered
}

/// Whether the other core answered and went to sleep.
pub(crate) fn asleep() -> bool {
    ASLEEP.load(Ordering::Relaxed)
}

/// Let the first core sleep as deeply as the second one from now on. Alone it
/// would not help: the package only sleeps when both do.
pub(crate) fn enable_deep_idle() {
    IDLE_HINT.store(
        crate::cpu::deepest_mwait_hint().unwrap_or(0),
        Ordering::Relaxed,
    );
}

/// The `mwait` hint idle loops should use, or 0 for `hlt`.
pub(crate) fn idle_hint() -> u32 {
    IDLE_HINT.load(Ordering::Relaxed)
}

fn apic_read(register: u64) -> u32 {
    // SAFETY: `park` verified that the local APIC is at `APIC_BASE`, which the
    // boot page tables identity-map; the registers are aligned 32-bit MMIO.
    unsafe { ((APIC_BASE + register) as *const u32).read_volatile() }
}

fn apic_send(command: u32) {
    // SAFETY: as `apic_read`; writing the low half of the ICR sends the IPI.
    // The shorthand destination makes the high half irrelevant.
    unsafe { ((APIC_BASE + APIC_ICR_LOW) as *mut u32).write_volatile(command) };
    for _ in 0..100_000 {
        if apic_read(APIC_ICR_LOW) & ICR_PENDING == 0 {
            break;
        }
        core::hint::spin_loop();
    }
}
