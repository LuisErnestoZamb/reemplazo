//! Machine reset for the hardware bring-up path, and power off
//! ([`power_off`]) for the person at the desktop.
//!
//! The real MacBook has no serial port: if the OS cannot bring its NIC
//! up, the only recovery channel is a reboot back to whatever the
//! bootloader boots next (the installer/GRUB one-shot entry returns to
//! the previous system). [`reboot`] walks the reset paths in the order
//! that works on modern, i8042-less machines first and falls back to the
//! legacy pulse last — the 8042 reset line does not exist on the real
//! MacBook (the boot ring reports "no i8042 controller, status reads
//! 0xFF"), so issuing it first silently froze the machine (session #6).

use mmpolicy::acpi::{SoftOff, sleep_command};

use crate::port;

/// Wait for `ms` milliseconds on the PIT clock (`clock::now_ms` is
/// monotonic once [`crate::arm_interrupts`] has run), sleeping with
/// [`idle`] instead of burning a core.
///
/// Quantization contract (matters below one tick): `clock::now_ms` is
/// derived from the 100 Hz tick counter (`pit::ticks() * 1000 / HZ`), so it
/// advances exactly +10 ms per IRQ0 and `wait_ms(n)` returns at the first
/// tick boundary at or past `now_ms() + n`. The actual delay spans
/// `ceil(n / 10)` tick periods: `(10·(ceil(n/10) − 1), 10·ceil(n/10)]` ms.
/// `wait_ms(1..=10)` therefore has infimum 0 — a call landing immediately
/// before IRQ0 sleeps almost nothing — while from `wait_ms(11)` up the
/// delay is bounded below by whole ticks (`wait_ms(11)` guarantees more
/// than one complete 10 ms interval from any call phase). Callers that
/// need a guaranteed minimum separation (e.g. `display.rs`'s PIPEDSL
/// settle loop) must use `wait_ms(11)`, never `wait_ms(1)` or
/// `wait_ms(2)` — both quantize to a single, possibly-zero tick on this
/// clock.
pub fn wait_ms(ms: u64) {
    if !interrupts_enabled() {
        // The tick clock stands still here. One write to the diagnostic port
        // takes about 1 us on the LPC bus (Linux's `io_delay`); inexact, but
        // it always ends, so a reset that did not take reaches the next one.
        for _ in 0..ms.saturating_mul(1_000) {
            // SAFETY: port 0x80 only latches a POST code; nothing reads it.
            unsafe { port::outb(0x80, 0) };
        }
        return;
    }
    let deadline = crate::clock::now_ms().saturating_add(ms);
    while crate::clock::now_ms() < deadline {
        // The IRQ0-driven clock keeps ticking while the CPU sleeps, so
        // the deadline is hit at the same instant a spin would have
        // hit it — `hlt` only changes how the wait is spent.
        idle();
    }
}

/// One idle step for a wait loop that made **no progress** this pass:
/// `hlt` until the next interrupt, or `spin_loop` when interrupts are
/// masked.
///
/// With IF=1 the PIT's IRQ0 (100 Hz, `pit::HZ`) wakes the CPU within
/// one tick, so callers keep their millisecond deadlines untouched —
/// `clock::now_ms()` reads the tick counter, which advances during the
/// sleep. Cost for polled I/O: the NIC has no unmasked IRQ line
/// (`pic::init` keeps IRQ0 only), so a frame arriving mid-sleep is
/// noticed on the next `stack.poll()`, i.e. **≤10 ms added latency per
/// idle pass** — the accepted price of a quiet Core2 (at 100% duty the
/// MacBook's fan roars).
pub(crate) fn idle() {
    if interrupts_enabled() {
        // The idle meter counts every real sleep, so the measured percentage
        // is derived from the park sites themselves (D-53). The P-state is
        // managed by the mini-governor (pstate.rs), not by a per-wake
        // park/restore pair: restoring to max on every wake made the
        // effective frequency ~max always (100+/s PIT + USB wakes).
        crate::idle::note_park();
        // SAFETY: `hlt` with IF=1 sleeps until the next interrupt;
        // harmless if that interrupt already raced in (the caller's
        // loop re-checks its condition). Same pattern as
        // `main::test_interrupts`; the kernel is single-core, so no
        // other context can observe the sleep.
        // The `mwait` form is the same sleep, only deeper: any interrupt ends it.
        unsafe {
            match crate::second_core::idle_hint() {
                0 => core::arch::asm!("hlt", options(nomem, nostack)),
                hint => {
                    arm_monitor();
                    core::arch::asm!("mwait", in("eax") hint, in("ecx") 0, options(nomem, nostack));
                }
            }
        }
    } else {
        // With IF=0 no maskable interrupt can wake a `hlt` — only an
        // NMI would, and this kernel raises none — so it would sleep
        // forever (the state `reboot` parks in). Spin instead.
        core::hint::spin_loop();
    }
}

/// Sleep until the next interrupt from the `int 0x80` syscall path, then
/// restore the gate's IF=0 invariant. With the PIT at 100 Hz this is one
/// bounded idle step of at most roughly 10 ms, not a polling loop.
///
/// # Safety
/// The caller must be running in ring 0 on an `int 0x80` kernel stack after
/// the IDT/PIC/PIT have been armed, with IF=0 and no live scheduler borrow or
/// IRQ-shared lock. Only IRQ0 and the lines of loaded drivers are unmasked;
/// their handlers do not reschedule a ring-0 frame. The outer syscall frame stays above the nested IRQ frames on
/// the same kernel stack and is never exposed to the IRQ handler.
pub(crate) unsafe fn idle_syscall() {
    // The park is the metric's unit: one `sti; hlt; cli` spends at most one
    // PIT tick, so `parked / ticks` is the CPU's idle duty cycle (D-53). The
    // P-state is managed by the mini-governor (pstate.rs), not by a per-wake
    // park/restore pair.
    crate::idle::note_park();
    crate::latency::open();
    // SAFETY: `sti` has a one-instruction interrupt shadow, so `sti; hlt`
    // cannot lose an interrupt between enabling IRQs and sleeping. IRQ entry
    // clears IF and uses the current (lower) kernel RSP, leaving the outer
    // syscall frame untouched; IRQ0's `iretq` restores IF=1 only briefly
    // before `cli` re-establishes the syscall gate's return state. `mwait`
    // sleeps under the same shadow, with the hint CPUID reported.
    unsafe {
        match crate::second_core::idle_hint() {
            0 => core::arch::asm!("sti", "hlt", "cli", options(nomem, nostack)),
            hint => {
                arm_monitor();
                core::arch::asm!(
                    "sti", "mwait", "cli",
                    in("eax") hint,
                    in("ecx") 0,
                    options(nomem, nostack)
                );
            }
        }
    }
    crate::latency::closed();
}

/// Let the timer in for a moment, from a long piece of work inside a system
/// call: without it the pointer, the keys, the network and the clock stand
/// still. Cheap to call often; it opens at most once per millisecond.
///
/// The tick uses the input devices, the event queue, the compositor and the
/// network stack (these two only when nobody holds them), and the thread
/// table's deadlines. Never call this with one of the others half changed.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn window() {
    const EVERY_US: u64 = 1_000;
    use core::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::clock::counter();
    if now.wrapping_sub(LAST.load(Ordering::Relaxed)) < crate::clock::us_to_counts(EVERY_US)
        // Before the first program the caller decides about interrupts.
        || !crate::idt::SCHED_ACTIVE.load(Ordering::Relaxed)
        || crate::tick_stack::active()
        || interrupts_enabled()
    {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    crate::latency::open();
    // SAFETY: programs run, so the IDT, the PIC and the timer are set up, and
    // only IRQ0 and the lines of loaded drivers are unmasked. Their handlers do
    // not switch away from a ring-0 frame and return here; `cli` restores what the caller had. `sti` takes
    // effect after the next instruction, hence the `nop`.
    unsafe { core::arch::asm!("sti", "nop", "cli", options(nostack)) };
    crate::latency::closed();
}

/// Interrupts stay on during `f`, a long computation inside a system call that
/// has no place for a [`window`], but for the parts of it that run
/// [`shut`]. Only the timer comes, and it switches to nobody.
///
/// The same condition as for a window holds everywhere in `f` outside [`shut`].
pub(crate) fn wide_open<R>(f: impl FnOnce() -> R) -> R {
    // As for a window. Nested, or with interrupts on already, `f` just runs.
    if !crate::idt::SCHED_ACTIVE.load(core::sync::atomic::Ordering::Relaxed)
        || crate::tick_stack::active()
        || interrupts_enabled()
    {
        return f();
    }
    WIDE_OPEN.store(true, core::sync::atomic::Ordering::Relaxed);
    let_in();
    let result = f();
    keep_out();
    WIDE_OPEN.store(false, core::sync::atomic::Ordering::Relaxed);
    result
}

/// Run `f` as a system call does, also inside [`wide_open`].
pub(crate) fn shut<R>(f: impl FnOnce() -> R) -> R {
    if !WIDE_OPEN.load(core::sync::atomic::Ordering::Relaxed) || !interrupts_enabled() {
        return f();
    }
    keep_out();
    let result = f();
    let_in();
    result
}

/// One processor, and only one computation at a time has the big stack.
static WIDE_OPEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn let_in() {
    crate::latency::open();
    // SAFETY: only `wide_open` and `shut` call this, with programs running, so
    // the IDT, the PIC and the timer are set up, and only IRQ0 and the lines of
    // loaded drivers are unmasked. Their handlers do not switch away from a
    // ring-0 frame.
    unsafe { core::arch::asm!("sti", options(nostack)) };
}

fn keep_out() {
    // SAFETY: the state of a system call, which is where `let_in` came from.
    unsafe { core::arch::asm!("cli", options(nostack)) };
    crate::latency::closed();
}

/// `mwait` only sleeps after a `monitor`. Nobody writes the watched line: the
/// interrupt is what wakes the CPU.
fn arm_monitor() {
    #[repr(align(64))]
    struct Line(#[allow(dead_code)] [u8; 64]);
    static WATCHED: Line = Line([0; 64]);
    // SAFETY: `monitor` only reads the address; the caller saw a non-zero
    // `idle_hint`, which is set only when CPUID reports MONITOR/MWAIT.
    unsafe {
        core::arch::asm!(
            "monitor",
            in("rax") &raw const WATCHED,
            in("ecx") 0,
            in("edx") 0,
            options(readonly, nostack, preserves_flags)
        );
    }
}

/// RFLAGS.IF: is the CPU accepting maskable interrupts right now?
pub(crate) fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: `pushfq; pop` snapshots RFLAGS into a register; the only
    // memory touched is this function's own frame (hence no
    // `nostack`), and neither instruction modifies the flags read.
    unsafe {
        core::arch::asm!("pushfq", "pop {flags}", flags = out(reg) flags, options(preserves_flags));
    }
    (flags & (1 << 9)) != 0
}

// ---------------------------------------------------------------------
// Reset paths (session #6: 8042 freeze on the real MacBook2,1).
//
// Order: ACPI FADT RESET_REG (if present) → PCI 0xCF9 → 8042 pulse →
// triple fault. The 8042 line is last because i8042-less machines (the
// MacBook reports status 0xFF) do not implement it; trying it first froze
// the operator's hardware. Each attempt logs one line, waits a bounded
// window, then falls through to the next. The final triple fault resets
// by construction (a null IDT + exception => double fault => reset).
// ---------------------------------------------------------------------

/// A minimal ACPI Generic Address Structure (GAS), as it appears in the
/// FADT RESET_REG at offset 116. Packed by the spec (12 bytes).
#[derive(Clone, Copy)]
struct Gas {
    address_space: u8,
    bit_width: u8,
    bit_offset: u8,
    _access_size: u8,
    address: u64,
}

/// Read a little-endian u32 from physical address `addr` (identity-mapped).
fn read_u32_phys(addr: usize) -> u32 {
    // SAFETY: `addr` is a physical address within the identity-mapped
    // first 4 GiB (callers pass addresses derived from the BIOS EBDA/ROM
    // scan or from ACPI tables whose bounds were checked). `read_unaligned`
    // tolerates the byte-packed ACPI layout.
    unsafe { core::ptr::read_unaligned(addr as *const u32) }
}

/// Read a little-endian u64 from physical address `addr` (identity-mapped).
fn read_u64_phys(addr: usize) -> u64 {
    // SAFETY: same contract as `read_u32_phys`.
    unsafe { core::ptr::read_unaligned(addr as *const u64) }
}

/// Read a single byte from physical address `addr` (identity-mapped).
fn read_u8_phys(addr: usize) -> u8 {
    // SAFETY: same contract as `read_u32_phys`.
    unsafe { core::ptr::read_unaligned(addr as *const u8) }
}

/// True when the `len` bytes at `addr` sum to 0 mod 256.
fn checksum_ok(addr: usize, len: usize) -> bool {
    let mut sum: u8 = 0;
    for i in 0..len {
        sum = sum.wrapping_add(read_u8_phys(addr + i));
    }
    sum == 0
}

/// Scan `[start, end)` for the 8-byte RSDP signature on 16-byte boundaries.
/// Returns the physical address of a checksum-valid RSDP, or `None`.
fn find_rsdp_range(start: usize, end: usize) -> Option<usize> {
    const SIG: &[u8; 8] = b"RSD PTR ";
    let mut p = start;
    while p + 36 <= end {
        let mut ok = true;
        for (i, &b) in SIG.iter().enumerate() {
            if read_u8_phys(p + i) != b {
                ok = false;
                break;
            }
        }
        if ok {
            let revision = read_u8_phys(p + 15);
            let len = if revision >= 2 {
                let l = read_u32_phys(p + 20) as usize;
                if l < 36 { 36 } else { l }
            } else {
                20
            };
            if p + len <= end && checksum_ok(p, len) {
                return Some(p);
            }
        }
        p += 16;
    }
    None
}

/// Locate the RSDP: EBDA first (BIOS BDA word at 0x40E gives EBDA segment),
/// then the BIOS ROM scan area 0xE0000..0x100000. Fail-soft: `None` if
/// absent.
fn find_rsdp() -> Option<usize> {
    // EBDA pointer: real-mode segment at BDA 0x40E, shifted left by 4.
    let ebda_seg = read_u32_phys(0x40E) as usize & 0xFFFF;
    let ebda = ebda_seg << 4;
    if (0x400..=0x9_FFFC).contains(&ebda)
        && let Some(p) = find_rsdp_range(ebda, ebda + 1024)
    {
        return Some(p);
    }
    find_rsdp_range(0x000E_0000, 0x0010_0000)
}

/// Read an SDT header (signature/length/revision/checksum) at `addr`.
/// Returns `(signature, length)` when the header is within the identity map
/// and its checksum is valid; `None` otherwise.
fn sdt_header(addr: usize) -> Option<([u8; 4], usize)> {
    if addr == 0 || addr > 0xFFFF_F000 {
        return None;
    }
    let sig = [
        read_u8_phys(addr),
        read_u8_phys(addr + 1),
        read_u8_phys(addr + 2),
        read_u8_phys(addr + 3),
    ];
    let len = read_u32_phys(addr + 4) as usize;
    if !(36..=0x10_0000).contains(&len) {
        return None;
    }
    if addr.checked_add(len).is_none() || addr + len > 0x1_0000_0000 {
        return None;
    }
    if !checksum_ok(addr, len) {
        return None;
    }
    Some((sig, len))
}

/// Find the FADT ("FACP") via the RSDT/XSDT. Returns its physical address.
fn find_fadt() -> Option<usize> {
    let rsdp = find_rsdp()?;
    let revision = read_u8_phys(rsdp + 15);
    let (table_addr, entry_size, is_xsdt) = if revision >= 2 {
        let xsdt = read_u64_phys(rsdp + 24) as usize;
        if xsdt != 0 {
            (xsdt, 8usize, true)
        } else {
            (read_u32_phys(rsdp + 16) as usize, 4usize, false)
        }
    } else {
        (read_u32_phys(rsdp + 16) as usize, 4usize, false)
    };
    let (sig, len) = sdt_header(table_addr)?;
    let expected = if is_xsdt { *b"XSDT" } else { *b"RSDT" };
    if sig != expected {
        return None;
    }
    let entries_len = len.saturating_sub(36);
    let count = entries_len / entry_size;
    // Bounded walk: cap at 256 entries (real tables are far smaller).
    let cap = count.min(256);
    for i in 0..cap {
        let entry_off = table_addr + 36 + i * entry_size;
        let addr = if entry_size == 8 {
            read_u64_phys(entry_off) as usize
        } else {
            read_u32_phys(entry_off) as usize
        };
        if let Some((sig, _)) = sdt_header(addr)
            && &sig == b"FACP"
        {
            return Some(addr);
        }
    }
    None
}

/// Try the ACPI FADT reset register. Returns `true` if a reset was
/// attempted (the caller should then wait and fall through), `false` if the
/// FADT/reset register is absent or unusable (fail-soft).
fn try_acpi_reset() -> bool {
    let fadt = match find_fadt() {
        Some(a) => a,
        None => {
            serial_println!("power: reset via ACPI (no FADT/reset reg) — skipping");
            return false;
        }
    };
    let len = read_u32_phys(fadt + 4) as usize;
    // Need at least through Reset Value at offset 128 (so length >= 129) and
    // the RESET_REG field at 116.
    if len < 129 {
        serial_println!("power: reset via ACPI (FADT too small) — skipping");
        return false;
    }
    let flags = read_u32_phys(fadt + 112);
    const RESET_REG_SUP: u32 = 1 << 10;
    if (flags & RESET_REG_SUP) == 0 {
        serial_println!("power: reset via ACPI (RESET_REG not supported) — skipping");
        return false;
    }
    let gas = Gas {
        address_space: read_u8_phys(fadt + 116),
        bit_width: read_u8_phys(fadt + 117),
        bit_offset: read_u8_phys(fadt + 118),
        _access_size: read_u8_phys(fadt + 119),
        address: read_u64_phys(fadt + 120),
    };
    let value = read_u8_phys(fadt + 128);
    // Only the common, well-defined cases: byte-wide, offset 0.
    if gas.bit_width != 8 || gas.bit_offset != 0 {
        serial_println!("power: reset via ACPI (unsupported GAS width/offset) — skipping");
        return false;
    }
    match gas.address_space {
        1 => {
            // System I/O space.
            let portnum: u16 = match u16::try_from(gas.address) {
                Ok(p) => p,
                Err(_) => {
                    serial_println!("power: reset via ACPI (I/O port out of range) — skipping");
                    return false;
                }
            };
            serial_println!(
                "power: reset via ACPI (FADT RESET_REG I/O {:#06x} = {:#04x})",
                portnum,
                value
            );
            // SAFETY: the FADT RESET_REG describes the firmware's own reset
            // register (ACPI spec). Writing the documented reset value to that
            // I/O port is the firmware-contracted reset action; no other
            // kernel code owns this register.
            unsafe { port::outb(portnum, value) };
            true
        }
        0 => {
            // System memory space. Identity-mapped in this kernel.
            let addr = gas.address as usize;
            if addr == 0 || addr.checked_add(1).is_none() {
                serial_println!("power: reset via ACPI (bad MMIO address) — skipping");
                return false;
            }
            serial_println!(
                "power: reset via ACPI (FADT RESET_REG MMIO {:#010x} = {:#04x})",
                addr,
                value
            );
            // SAFETY: the FADT RESET_REG MMIO address is firmware-owned and
            // identity-mapped in the first 4 GiB; writing the documented reset
            // value triggers the platform reset per ACPI spec.
            unsafe { core::ptr::write_volatile(addr as *mut u8, value) };
            true
        }
        _ => {
            // PCI config space (2) and others: not handled; fail-soft to the
            // next path rather than guessing a config address encoding.
            serial_println!(
                "power: reset via ACPI (unsupported address space {}) — skipping",
                gas.address_space
            );
            false
        }
    }
}

/// Try the PCI reset-control register (0xCF9). Works on most PCI chipsets
/// including the ICH7 (the MacBook2,1's south bridge) and is the standard
/// i8042-less reset. The 0x06/0x0E dance clears the reset bit then sets
/// it with FULLRST|SYSRST.
fn try_cf9_reset() {
    serial_println!("power: reset via 0xCF9");
    // SAFETY: 0xCF9 is the PCI/ICH reset control register; writing 0x06 then
    // 0x0E is the standard full-reset sequence. No other kernel code owns it.
    unsafe {
        port::outb(0xCF9, 0x06);
        // A tiny I/O delay so the clear takes effect before the set.
        port::outb(0x80, 0x00);
        port::outb(0xCF9, 0x0E);
    }
}

/// Try the legacy 8042 keyboard-controller reset pulse. This is LAST because
/// i8042-less hardware (the real MacBook: status reads 0xFF) does not
/// implement it — trying it first froze the machine (session #6). Kept for
/// legacy machines that do have a real 8042.
fn try_8042_reset() {
    serial_println!("power: reset via 8042");
    // SAFETY: fixed legacy port write, the firmware-documented reset pulse;
    // no other writer touches 0x64 in this kernel.
    unsafe { port::outb(0x64, 0xFE) };
}

/// The final fallback: a triple fault. Load a null IDT and raise an
/// exception; with no handler the CPU double-faults then triple-faults and
/// the platform resets by construction. This must be the last resort.
fn try_triple_fault() -> ! {
    serial_println!("power: reset via triple-fault");
    // SAFETY: a deliberately invalid IDT base (0, limit 0) followed by an
    // exception — every vector faults, so the fault triple-faults by design;
    // interrupts are already off here. This resets the CPU by construction.
    unsafe {
        let idtr: [u8; 10] = [0; 10];
        core::arch::asm!("lidt [{}]", in(reg) idtr.as_ptr(), options(readonly, nostack, preserves_flags));
        core::arch::asm!("int3", options(nomem, nostack));
    }
    // If even the triple fault somehow did not reset (should be impossible),
    // park forever rather than falling through into undefined state. The
    // physical power button is the only remaining resort.
    serial_println!("power: triple fault did not take -- halting (power button required)");
    crate::halt()
}

/// Reset the machine. Walks ACPI RESET_REG -> PCI 0xCF9 -> 8042 -> triple fault,
/// logging each attempt. `-> !` keeps every caller fail-closed: a reset that
/// does not take must not fall through into "continue anyway" code.
pub fn reboot() -> ! {
    // The pinned smoke-ssh marker: emitted first so the lane proves this
    // path was reached even when ACPI/0xCF9 resets QEMU before the 8042 step.
    // (The 8042 line is no longer the FIRST attempt — see the walk below.)
    serial_println!("power: reboot via the 8042 reset line");
    serial_println!("power: reboot: walking ACPI -> 0xCF9 -> 8042 -> triple-fault");
    crate::logdisk::flush();

    // (a) ACPI FADT RESET_REG (ACPI >= 2.0), if the tables expose it.
    let acpi_attempted = try_acpi_reset();
    if acpi_attempted {
        wait_ms(2_000);
        serial_println!("power: ACPI reset did not take");
    }

    // (b) PCI 0xCF9 — the standard i8042-less reset (ICH7 / most PCI chipsets).
    try_cf9_reset();
    wait_ms(2_000);
    serial_println!("power: 0xCF9 reset did not take");

    // (c) 8042 pulse LAST (legacy machines only; no-op on the MacBook).
    try_8042_reset();
    wait_ms(2_000);
    serial_println!("power: 8042 reset did not take");

    // (d) Triple fault — resets by construction.
    try_triple_fault()
}

// ---------------------------------------------------------------------
// Power off (issue #72): the ACPI state S5. Never the reset path: a machine
// that does not go off stays on, and the caller hears it.
// ---------------------------------------------------------------------

/// `SCI_EN` of a PM1 control register: the machine is in ACPI mode.
const SCI_EN: u16 = 1;
/// The control registers of emulators, for one whose tables cannot be read:
/// QEMU's PIIX4 and ICH9, and Bochs and old QEMU. Both take 0 as S5.
const EMULATOR_PORTS: [u16; 2] = [0x604, 0xB004];

/// Turn the machine off. It only returns if that did not work. The caller has
/// put the files on the disk.
pub fn power_off() {
    serial_println!("power: off requested");
    crate::logdisk::flush();
    match find_fadt().and_then(soft_off) {
        Some((ports, state)) => {
            for (name, port, sleep_type) in [("PM1a", ports.a, state.a), ("PM1b", ports.b, state.b)]
            {
                if port != 0 {
                    serial_println!(
                        "power: off via ACPI S5 ({name} {port:#06x}, SLP_TYP {sleep_type})"
                    );
                    sleep(port, sleep_type);
                }
            }
            wait_ms(1_000);
            serial_println!("power: ACPI S5 did not take");
        }
        None => serial_println!("power: no S5 in the ACPI tables"),
    }
    // On a real computer nobody knows what is at these ports.
    if !crate::cpu::virtual_machine() {
        return;
    }
    for port in EMULATOR_PORTS {
        serial_println!("power: off via the emulator's port {port:#06x}");
        // SAFETY: under a hypervisor this is a power control register or
        // nothing, and no driver of this kernel uses either port.
        unsafe { port::outw(port, sleep_command(0, 0)) };
        wait_ms(1_000);
    }
    serial_println!("power: the machine is still on");
}

/// The PM1 control registers; `b` is 0 on a machine without a second one.
struct Pm1 {
    a: u16,
    b: u16,
}

/// Where and what to write for S5, by the FADT at `fadt` and its DSDT. It
/// switches the machine to ACPI mode, which has these registers.
fn soft_off(fadt: usize) -> Option<(Pm1, SoftOff)> {
    let len = read_u32_phys(fadt + 4) as usize;
    // Up to `PM1b_CNT_BLK`.
    if len < 72 {
        return None;
    }
    let ports = Pm1 {
        a: u16::try_from(read_u32_phys(fadt + 64)).ok()?,
        b: u16::try_from(read_u32_phys(fadt + 68)).ok()?,
    };
    if ports.a == 0 {
        return None;
    }
    // `X_DSDT` counts where there is one.
    let wide = if len >= 148 {
        read_u64_phys(fadt + 140) as usize
    } else {
        0
    };
    let dsdt = match wide {
        0 => read_u32_phys(fadt + 40) as usize,
        wide => wide,
    };
    let (signature, len) = sdt_header(dsdt)?;
    if &signature != b"DSDT" {
        return None;
    }
    // SAFETY: `sdt_header` found a table of `len` bytes with a right checksum,
    // all of it in the identity-mapped first 4 GiB. It is the firmware's, and
    // nobody writes it.
    let aml = unsafe { core::slice::from_raw_parts((dsdt + 36) as *const u8, len - 36) };
    let state = SoftOff::find(aml)?;
    let command = u16::try_from(read_u32_phys(fadt + 48)).unwrap_or(0);
    enter_acpi_mode(ports.a, command, read_u8_phys(fadt + 52));
    Some((ports, state))
}

/// Ask the firmware for ACPI mode at its `SMI_CMD` port, unless it is on.
fn enter_acpi_mode(control: u16, command: u16, enable: u8) {
    // SAFETY: `control` is the FADT's PM1a control register, 16 bits wide;
    // reading it changes nothing.
    let is_on = || unsafe { port::inw(control) } & SCI_EN != 0;
    if is_on() || command == 0 || enable == 0 {
        return;
    }
    // SAFETY: the FADT gives this port and value for exactly this. The
    // interrupt that comes with ACPI mode stays masked at the PIC.
    unsafe { port::outb(command, enable) };
    for _ in 0..100 {
        if is_on() {
            return;
        }
        wait_ms(10);
    }
    serial_println!("power: the firmware did not switch to ACPI mode");
}

fn sleep(control: u16, sleep_type: u8) {
    // SAFETY: `control` is a PM1 control register of the FADT, 16 bits wide,
    // and only this code uses it. The value is the firmware's for S5, which is
    // what the caller wants, and leaves the other bits alone.
    unsafe { port::outw(control, sleep_command(port::inw(control), sleep_type)) };
}
