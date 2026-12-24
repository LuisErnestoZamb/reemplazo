//! Display bring-up diagnostics, the pipe-B modeset, and the framebuffer
//! cacheability fix.
//!
//! The MacBook2,1's GMA950 (8086:27a2) exposes the scanout aperture at the
//! physical address GRUB reports in the Multiboot2 framebuffer tag (observed:
//! 0xC0000000, 1024x768x32, pitch 4096, DirectRgb). `entry.S` identity-maps
//! the first 4 GiB with 2 MiB pages whose PDEs carry P|RW|PS only — PAT index
//! 0 (PCD=0,PWT=0,PAT=0) which is WB under the default PAT. On real hardware a
//! WB-mapped stolen-memory aperture means CPU stores can sit in cache while
//! the CRTC scans DRAM, so the panel stays black even though a CPU readback of
//! the same pixels matches (the read hits cache). QEMU's TCG has no such
//! cache split, which is why the smoke chain never saw it.
//!
//! Fix: mark the 2 MiB PDEs covering the framebuffer aperture as UC
//! (PCD|PWT, PAT index 3 = UC in the default PAT) and flush the TLB. This is
//! correct for MMIO/aperture ranges and harmless on QEMU. The instrumentation
//! here logs the MTRR/PAT/PCI-BAR state to serial so the next hardware cycle's
//! netlog can confirm the mapping and the display pipeline.
//!
//! ## Pipe/plane state vs the boot framebuffer (2026-12-17 hardware finding)
//!
//! With GRUB entry "reemplazo" (`gfxpayload=text`) the firmware leaves pipe B
//! carrying the previous OS's 1280x800 timing and plane B with base 0, while
//! the Multiboot2 tag reports the 1024x768x32 framebuffer GRUB's VBE setup
//! used. The read-only probe's self-check — plane/pipe state == boot tag —
//! then fails closed and the display path is dead, even though boot continues.
//! [`modeset_to_boot_framebuffer`] now runs FIRST: it programs pipe B + plane
//! B to the tag's documented mode (VESA DMT 1024x768@60) through the gma950
//! crate's transactional modeset (snapshot → Linux-v2.6.39 write order →
//! readback → rollback on mismatch), so [`probe_gma950`]'s self-check passes
//! because the state genuinely matches — never because it got looser. Every
//! refusal leaves the firmware state untouched and the probe's verdict
//! unchanged. Since 2026-12-23 it tries the panel's native 1280x800 first
//! ([`native_panel_mode`]) and falls back to the tag's mode.
//!
//! ## Entry state, DSPBADDR semantics and the quiesce (2026-12-19 hardware
//! finding)
//!
//! The v4 hardware deploy made the modeset failure decidable. At entry the
//! firmware's scanout was RUNNING: pipe B enabled (`PIPEBCONF = 0x80000000`),
//! plane B enabled (`DSPBCNTR` bit 31 with bit 24 = `DISPPLANE_SEL_PIPE_B`),
//! DPLL_B VCO on, pipe timing at the panel's native 1280x800, and
//! `DSPBADDR = 0x00000000` while the Multiboot2 tag's framebuffer sits at the
//! aperture base `0xc0000000` (BAR2/GMADR). The immediate post-write
//! readbacks recorded `FP0_B` written `0x00020b09` read `0x00041507`, `FP1_B`
//! written `0x00020b09` read `0x00031108`, `DPLL_B` written `0x18020000` read
//! `0x98026000`, and the six timing registers `0x61000..0x61014` reading the
//! firmware's native 1280x800 — the FP/DPLL group and the pipe-timing block
//! of an ENABLED pipe ignore writes on 945 silicon. Two consequences:
//!
//! 1. **The scanout must be quiesced first.** The gma950 crate's
//!    transactional modeset now runs the upstream DPMS-off teardown (plane
//!    off → flush → bounded vblank wait → pipe off → bounded PIPEDSL settle
//!    → LVDS port off → DPLL VCO off) with a bounded readback acknowledgment
//!    after every disable, fail-closed on non-convergence. That quiesce
//!    lives in the crate; the pin in `kernel/Cargo.toml` records which rev
//!    carries it.
//! 2. **`DSPBADDR` takes the surface address in graphics/GTT space, not the
//!    CPU aperture address.** The firmware ran the framebuffer (aperture
//!    base = BAR2/GMADR) with `DSPBADDR = 0x00000000` — the surface lives at
//!    graphics address 0, which the aperture maps at its base — and our
//!    write of the CPU aperture address `0xc0000000` was ignored (beyond the
//!    GTT's 256 MiB graphics-address window). The programmed value is the
//!    framebuffer's offset within the aperture (`fb_base - GMADR`, 0 for the
//!    boot fb), and the probe's base check judges the same quantity.
//!
//! [`modeset_to_boot_framebuffer`] prints the entry pipe/plane/DPLL/LVDS
//! state before the modeset — the evidence that made the diagnosis decidable
//! stays in every future log.

use crate::bootinfo::PhysAddr;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use gma950::{
    DPLL_VCO_ENABLE, DSPCNTR_ENABLE, LVDS_PIPE_B_SELECT, LVDS_PORT_EN, Mmio, MmioError, Mode,
    ModeSetResult, PIPEBSTAT_VBLANK_INTERRUPT_STATUS, PIPECONF_ENABLE, PP_CONTROL_BACKLIGHT_ON,
    PP_CONTROL_UNLOCK_REGS, PP_CONTROL_VDD_ON, PanelSync, QuiesceStage, QuiesceTimeout, REG_DPLL_B,
    REG_LVDS, REG_PIPEBDSL, REG_PIPEBSTAT, REG_PP_CONTROL, ReadbackReport, SyncPolarity,
    pipebstat_vblank_pending, pipedsl_line,
};

/// IA32_MTRRCAP: VCNT (bits 7:0) = number of variable MTRRs, bit 8 = fix, bit 10 = WC.
const IA32_MTRRCAP: u32 = 0xFE;
/// IA32_MTRR_DEF_TYPE: bits 7:0 = default type, bit 11 = E (MTRRs enabled), bit 10 = FE.
const IA32_MTRR_DEF_TYPE: u32 = 0x2FF;
/// IA32_PAT.
const IA32_PAT: u32 = 0x277;
/// First variable MTRR base/mask pair.
const IA32_MTRR_PHYSBASE0: u32 = 0x200;
const IA32_MTRR_PHYSMASK0: u32 = 0x201;

/// 2 MiB page size used by entry.S identity map.
const PAGE_2M: u64 = 0x20_0000;
/// 2 MiB page mask (offset bits).
const PAGE_2M_MASK: u64 = PAGE_2M - 1;
/// PDE bits: Present.
const PDE_P: u64 = 1 << 0;
/// PDE bits: Page Size (2 MiB).
const PDE_PS: u64 = 1 << 7;
/// PDE bits: PWT (PAT index bit 0).
const PDE_PWT: u64 = 1 << 3;
/// PDE bits: PCD (PAT index bit 1).
const PDE_PCD: u64 = 1 << 4;
/// The UC combination under the default PAT (PAT=0,PCD=1,PWT=1 -> index 3 = UC).
const PDE_UC: u64 = PDE_PCD | PDE_PWT;
/// Write-combining, as a PAT entry.
const PAT_WC: u64 = 0x01;
/// Mask of the physical address field in a 2 MiB PDE (bits 51:21).
const PDE_ADDR_MASK_2M: u64 = 0x000f_ffff_ffe0_0000;

unsafe extern "C" {
    static mut pd0: [u64; 512];
    static mut pd1: [u64; 512];
    static mut pd2: [u64; 512];
    static mut pd3: [u64; 512];
}

/// Read an MSR through the guarded window; returns `None` on #GP.
fn rd(msr: u32) -> Option<u64> {
    crate::pstate::read_msr(msr)
}

/// Log MTRR and PAT state. All reads are guarded (#GP -> logged, never halt).
pub fn log_mtrrs_and_pat() {
    let mtrrcap = rd(IA32_MTRRCAP);
    let def = rd(IA32_MTRR_DEF_TYPE);
    let pat = rd(IA32_PAT);
    match (mtrrcap, def, pat) {
        (Some(cap), Some(def_type), Some(pat_val)) => {
            let vcnt = cap & 0xFF;
            let fix = (cap >> 8) & 1;
            let wc = (cap >> 10) & 1;
            let def_mem = def_type & 0xFF;
            let e = (def_type >> 11) & 1;
            let fe = (def_type >> 10) & 1;
            serial_println!(
                "display: MTRRCAP={:#x} vcnt={} fix={} wc={}",
                cap,
                vcnt,
                fix,
                wc
            );
            serial_println!(
                "display: MTRR_DEF_TYPE={:#x} default_mem_type={:#x} E={} FE={}",
                def_type,
                def_mem,
                e,
                fe
            );
            serial_println!("display: IA32_PAT={:#018x}", pat_val);
            // Decode PAT entries (8 entries * 8 bits).
            for i in 0..8u32 {
                let entry = ((pat_val >> (i * 8)) & 0xFF) as u8;
                serial_println!("display: PAT[{}]={:#04x} ({})", i, entry, pat_name(entry));
            }
            let max = vcnt.min(16) as u32; // bound the walk
            for i in 0..max {
                let base_msr = IA32_MTRR_PHYSBASE0 + i * 2;
                let mask_msr = IA32_MTRR_PHYSMASK0 + i * 2;
                let (Some(base), Some(mask)) = (rd(base_msr), rd(mask_msr)) else {
                    serial_println!("display: MTRR{}: <#GP>", i);
                    continue;
                };
                let valid = (mask >> 11) & 1;
                let mem_type = base & 0xFF;
                let base_addr = base & 0x000f_ffff_ffff_f000;
                let mask_addr = mask & 0x000f_ffff_ffff_f000;
                serial_println!(
                    "display: MTRR{} base={:#018x} mask={:#018x} valid={} type={:#x}({}) base_addr={:#x} mask_addr={:#x}",
                    i,
                    base,
                    mask,
                    valid,
                    mem_type,
                    mtrr_type_name(mem_type as u8),
                    base_addr,
                    mask_addr
                );
            }
        }
        _ => {
            serial_println!("display: MTRR/PAT MSR read faulted (#GP) — cannot inspect");
        }
    }
}

fn mtrr_type_name(t: u8) -> &'static str {
    match t {
        0 => "UC",
        1 => "WC",
        4 => "WT",
        5 => "WP",
        6 => "WB",
        _ => "?",
    }
}

fn pat_name(t: u8) -> &'static str {
    match t {
        0 => "UC",
        1 => "WC",
        4 => "WT",
        5 => "WP",
        6 => "WB",
        7 => "UC-",
        _ => "reserved",
    }
}

/// Intel GMA950 PCI IDs (945GM/945GME display function).
const GMA950_IDS: [(u16, u16, &str); 2] = [
    (0x8086, 0x27A2, "GMA950"),
    (0x8086, 0x27A6, "GMA950-mobile"),
];

/// First GMA950 function in the PCI scan (device + display name), or `None`
/// when no GMA950 exists (QEMU) — the neutrality rule every display entry
/// point shares.
fn find_gma950(scan: &crate::pci::Scan) -> Option<(&crate::pci::Device, &'static str)> {
    GMA950_IDS
        .iter()
        .find_map(|(vendor, device, name)| scan.find(*vendor, *device).map(|d| (d, *name)))
}

// Pipe B / plane B register offsets within BAR0 MMIO (Gen3/945, Intel PRM /
// Linux i915_reg.h v2.6.39). Apart from the backlight
// ([`change_brightness`]), the ONLY write path is
// [`modeset_to_boot_framebuffer`], which writes the gma950 crate's own
// constants through the bounded [`Bar0Mmio`] adapter below.
const REG_DSPBCNTR: u32 = 0x71180;
const REG_DSPBADDR: u32 = 0x71184;
const REG_DSPBSTRIDE: u32 = 0x71188;
const REG_DSPBSIZE: u32 = 0x71190;
const REG_PIPEBCONF: u32 = 0x71008;
/// PIPESRC pipe B — `0x6101c` (i915_reg.h v2.6.39 `_PIPEBSRC`, the gma950
/// crate's `REG_PIPEBSRC`). The offset previously shipped here was
/// `0x7101C` — an undefined slot between `PIPEBCONF` (`0x71008`) and
/// `PIPEBSTAT` (`0x71024`) that reads as zero on hardware, decoding to the
/// bogus "plane 1x1" in the 2026-12-17 MacBook FATAL. The gma950 crate's
/// probe module documents exactly this correction ("the corrected `0x6101c`
/// constant ... remain[s] in the replacement repository").
const REG_PIPEBSRC: u32 = 0x6101C;
const REG_HTOTAL_B: u32 = 0x61000;
const REG_HBLANK_B: u32 = 0x61004;
const REG_HSYNC_B: u32 = 0x61008;
const REG_VTOTAL_B: u32 = 0x6100C;
const REG_VBLANK_B: u32 = 0x61010;
const REG_VSYNC_B: u32 = 0x61014;
// The other half of the entry-state evidence (2026-12-19 hardware finding):
// the pipe A block and the shared clock/LVDS group, read BEFORE the modeset
// so every hardware log records which pipes/planes the firmware left
// enabled and which pipe the LVDS port selects. Read-only here — the only
// write path is the gma950 crate's transactional modeset. DPLL_B and LVDS
// come from the crate's own register table (REG_DPLL_B, REG_LVDS); the
// pipe A block is not in that table yet, so those offsets are cited from
// i915_reg.h v2.6.39 here (_PIPEACONF 0x70008, _DSPACNTR 0x70180,
// _DPLL_A 0x6014).
const REG_PIPEACONF: u32 = 0x70008;
const REG_DSPACNTR: u32 = 0x70180;
const REG_DPLL_A: u32 = 0x6014;

/// The GMA950 BAR0 is 1 MiB (0x100000) of register MMIO window.
const GMA950_BAR0_SIZE: u64 = 0x10_0000;
/// The kernel identity-maps only the first 4 GiB (entry.S: PDPT[0..3] =
/// PD0..PD3 with 2 MiB leaves). An MMIO access above this limit would
/// dereference memory no page table covers, so every BAR0 access must end at
/// or below it — an access ending exactly at the limit is still mapped and
/// allowed.
const IDENTITY_MAP_LIMIT: u64 = 1u64 << 32;

/// The twelve Gen3 plane/pipe registers the M0 probe reads, in read order.
const PROBE_REGISTERS: [u32; 12] = [
    REG_DSPBCNTR,
    REG_DSPBADDR,
    REG_DSPBSTRIDE,
    REG_DSPBSIZE,
    REG_PIPEBCONF,
    REG_PIPEBSRC,
    REG_HTOTAL_B,
    REG_HBLANK_B,
    REG_HSYNC_B,
    REG_VTOTAL_B,
    REG_VBLANK_B,
    REG_VSYNC_B,
];

/// Read a 32-bit MMIO register from a BAR0 base (identity-mapped).
///
/// Returns `None` — **without touching MMIO** — when the 4-byte access would
/// leave the BAR0 window (`addr < mmio`, an overflowing addend, or
/// `addr + 4 > mmio + GMA950_BAR0_SIZE`) or cross the 4 GiB identity-map
/// limit (`addr + 4 > IDENTITY_MAP_LIMIT`): the kernel identity-maps only the
/// first 4 GiB (entry.S), so a BAR0 base near the top of the 32-bit range
/// would otherwise dereference unmapped memory even though the base itself
/// passed the caller's `base < 4 GiB` check. The bound is a runtime `if` on the
/// production path, not a `debug_assert!` (which compiles out in release): a
/// firmware-assigned BAR with a short window must refuse the read, never
/// wrap around the window or fault the kernel.
///
/// # Safety contract (caller)
/// `mmio` must be the identity-mapped BAR0 base and `mmio + reg` 4-byte
/// aligned (the Gen3 display registers are; the kernel does not remap).
unsafe fn mmio_read32(mmio: u64, reg: u32) -> Option<u32> {
    let addr = mmio.checked_add(u64::from(reg))?;
    let end = mmio.checked_add(GMA950_BAR0_SIZE)?;
    let access_end = addr.checked_add(4)?;
    if addr < mmio || access_end > end || access_end > IDENTITY_MAP_LIMIT {
        return None;
    }
    // SAFETY: `addr >= mmio`, `addr + 4 <= mmio + GMA950_BAR0_SIZE`, and
    // `addr + 4 <= IDENTITY_MAP_LIMIT` all hold (checked above), so the dword
    // lies inside the caller's BAR0 window AND inside the identity-mapped
    // first 4 GiB (entry.S) — the dereference cannot fault on unmapped
    // memory. Volatile read, no Rust reference to device memory.
    unsafe { Some(core::ptr::read_volatile(addr as *const u32)) }
}

/// Read every register in [`PROBE_REGISTERS`]. `None` when any access would
/// leave the BAR0 window; the probe then prints the offending register and
/// fails closed (no `GMA_PROBE_OK`) instead of dereferencing it.
///
/// # Safety
/// `mmio` must be the identity-mapped BAR0 base (checked by `probe_gma950`).
unsafe fn read_probe_registers(mmio: u64) -> Option<[u32; 12]> {
    let mut out = [0u32; 12];
    for (slot, reg) in out.iter_mut().zip(PROBE_REGISTERS) {
        // SAFETY: `mmio` is the identity-mapped BAR0 base from PCI config;
        // `mmio_read32` refuses any offset whose 4 bytes leave the window.
        let Some(value) = (unsafe { mmio_read32(mmio, reg) }) else {
            serial_println!(
                "FATAL: gma: register {:#07x} + 4 exceeds BAR0 window (base {:#010x}, size {:#x})",
                reg,
                mmio,
                GMA950_BAR0_SIZE
            );
            return None;
        };
        *slot = value;
    }
    Some(out)
}

fn decode_timing(regval: u32) -> (u32, u32) {
    // HTOTAL/VTOTAL/HBLANK/HSYNC/VSYNC: (end-1)<<16 | (start-1) (Gen3).
    let end = ((regval >> 16) & 0x1FFF) + 1;
    let start = (regval & 0x1FFF) + 1;
    (start, end)
}

fn decode_pipesrc(regval: u32) -> (u32, u32) {
    // PIPESRC: (hdisplay-1)<<16 | (vdisplay-1).
    let h = ((regval >> 16) & 0x0FFF) + 1;
    let v = (regval & 0x0FFF) + 1;
    (h, v)
}

/// M0 (issue #28): read-only GMA950 probe. NO GPU register writes here — the
/// write path is [`modeset_to_boot_framebuffer`], which the boot flow runs
/// before this probe so the self-check judges kernel-programmed state.
///
/// Finds 8086:27a2(/27a6), reads BAR0 MMIO plane/pipe registers, and
/// self-checks them against the Multiboot2 framebuffer tag. Prints
/// `GMA_PROBE_OK` ONLY when the read-back is self-consistent (plane base/
/// stride == boot framebuffer base/pitch, decoded active size == boot
/// geometry). On any mismatch prints a diagnostic and returns without the
/// marker (fail closed). Prints NOTHING when no GMA950 is present (QEMU /
/// no-device neutrality, like `ata::probe`).
pub fn probe_gma950(scan: &crate::pci::Scan, info: &crate::bootinfo::BootInfo) {
    let Some((dev, name)) = find_gma950(scan) else {
        // No GMA950 (QEMU stdvga / no controller): neutrality rule — no line.
        return;
    };

    let loc = dev.location;
    let bar0_raw = crate::pci::read32(loc, 0x10);
    let bar1_raw = crate::pci::read32(loc, 0x14);
    let cmd = crate::pci::read32(loc, 0x04);
    serial_println!(
        "gma: {} at {:02x}:{:02x}.{} cmd={:#06x} BAR0={:#010x} BAR1={:#010x}",
        name,
        loc.bus,
        loc.device,
        loc.function,
        cmd & 0xFFFF,
        bar0_raw,
        bar1_raw
    );

    let Some(mmio) = pci::mem_bar_address(bar0_raw, bar1_raw) else {
        serial_println!(
            "FATAL: gma: BAR0 is not a usable memory BAR (raw={:#010x})",
            bar0_raw
        );
        return;
    };
    if mmio == 0 || mmio >= (1u64 << 32) {
        serial_println!("FATAL: gma: BAR0 MMIO {:#x} outside identity map", mmio);
        return;
    }
    // BAR0 is the 1 MiB register MMIO window (issue #28). We only READ it;
    // no remap and NO GPU register writes (M0 contract).
    serial_println!("gma: BAR0 MMIO base={:#010x} (read-only probe)", mmio);

    // SAFETY: `mmio` is the GMA950 BAR0 MMIO base read from PCI config; it is
    // nonzero and below 4 GiB (checked above), and `mmio_read32` additionally
    // refuses every access whose 4 bytes would cross `IDENTITY_MAP_LIMIT`, so
    // `base + reg + 4` — not just the base — is proven inside the
    // identity-mapped first 4 GiB (entry.S). Every register read is also
    // bounded against the 1 MiB BAR0 window by `mmio_read32`, which refuses
    // (rather than dereferencing) an offset whose 4 bytes would leave it. This
    // is a read-only probe (no writes) on the single boot core.
    let Some(
        [
            dspbcntr,
            dspbaddr,
            dspbstride,
            dspbsize,
            pipebconf,
            pipebsrc,
            htotal,
            hblank,
            hsync,
            vtotal,
            vblank,
            vsync,
        ],
    ) = (unsafe { read_probe_registers(mmio) })
    else {
        serial_println!("FATAL: gma: BAR0 read refused — probe fails closed");
        return;
    };

    let (hactive, vactive) = decode_pipesrc(pipebsrc);
    // HTOTAL/VTOTAL: (total-1)<<16 | (active-1) (Gen3) => (active, total).
    let (ht_active, ht_total) = decode_timing(htotal);
    let (vt_active, vt_total) = decode_timing(vtotal);
    let (hb_start, hb_end) = decode_timing(hblank);
    let (hs_start, hs_end) = decode_timing(hsync);
    let (vb_start, vb_end) = decode_timing(vblank);
    let (vs_start, vs_end) = decode_timing(vsync);

    serial_println!(
        "gma: DSPBCNTR={:#010x} DSPBADDR={:#010x} DSPBSTRIDE={:#010x} DSPBSIZE={:#010x}",
        dspbcntr,
        dspbaddr,
        dspbstride,
        dspbsize
    );
    serial_println!(
        "gma: PIPEBCONF={:#010x} PIPEBSRC={:#010x} (active {}x{})",
        pipebconf,
        pipebsrc,
        hactive,
        vactive
    );
    serial_println!(
        "gma: HTOTAL={:#010x} (active {} total {}) HBLANK={:#010x} ({}..{}) HSYNC={:#010x} ({}..{})",
        htotal,
        ht_active,
        ht_total,
        hblank,
        hb_start,
        hb_end,
        hsync,
        hs_start,
        hs_end
    );
    serial_println!(
        "gma: VTOTAL={:#010x} (active {} total {}) VBLANK={:#010x} ({}..{}) VSYNC={:#010x} ({}..{})",
        vtotal,
        vt_active,
        vt_total,
        vblank,
        vb_start,
        vb_end,
        vsync,
        vs_start,
        vs_end
    );

    let Some(fb) = info.framebuffer else {
        serial_println!("FATAL: gma: no Multiboot2 framebuffer tag to self-check against");
        return;
    };
    let fb_base = fb.base.get() as u32;
    let fb_pitch = fb.pitch;
    let fb_w = fb.width;
    let fb_h = fb.height;
    serial_println!(
        "gma: framebuffer: base={:#010x} pitch={} {}x{}x{}",
        fb_base,
        fb_pitch,
        fb_w,
        fb_h,
        fb.bpp
    );

    // DSPBADDR semantics (2026-12-19 hardware finding, see the module doc):
    // the register takes the surface address in graphics/GTT space. The
    // firmware ran the framebuffer (which sits at the aperture base, BAR2 =
    // GMADR) with DSPBADDR = 0x00000000, and a write of the CPU aperture
    // address was ignored — so the expected plane base is the framebuffer's
    // OFFSET WITHIN the aperture (fb_base - GMADR, 0 for the boot fb), and
    // the base check judges that quantity. A GMADR that does not decode is
    // fail-closed: the base relation cannot be judged, so no marker is
    // minted.
    let bar2_raw = crate::pci::read32(loc, 0x18);
    let gmadr = pci::mem_bar_address(bar2_raw, 0);
    let plane_base_expected = match gmadr {
        Some(aperture) if aperture < (1u64 << 32) && (fb_base as u64) >= aperture => {
            let gmadr = aperture as u32;
            serial_println!(
                "gma: GMADR={:#010x} (BAR2 raw={:#010x}) — expected DSPBADDR (graphics address)={:#010x}",
                gmadr,
                bar2_raw,
                fb_base - gmadr
            );
            fb_base - gmadr
        }
        _ => {
            serial_println!(
                "FATAL: gma: BAR2/GMADR not a usable aperture (raw={:#010x}) — the plane-base relation cannot be judged",
                bar2_raw
            );
            return;
        }
    };

    // Self-consistency gate (issue #28 M0): the plane must scan the boot
    // framebuffer's aperture region (base compared in graphics-address
    // space, per the DSPBADDR semantics above) with the tag's stride, and
    // decoded active/totals must equal the FB geometry. Any disagreement =>
    // no GMA_PROBE_OK (fail closed).
    let base_ok = dspbaddr == plane_base_expected;
    let stride_ok = dspbstride == fb_pitch;
    let size_ok = hactive == fb_w && vactive == fb_h;
    // HTOTAL/VTOTAL encode (total-1); compare to the active geometry the boot
    // tag reports (the mode the kernel's modeset programmed — before the
    // 2026-12-17 fix, whatever state the firmware left behind).
    let htotal_ok = ht_active == fb_w;
    let vtotal_ok = vt_active == fb_h;

    if !(base_ok && stride_ok && size_ok && htotal_ok && vtotal_ok) {
        serial_println!(
            "FATAL: gma: self-check failed (base_ok={} stride_ok={} size_ok={} htotal_ok={} vtotal_ok={})",
            base_ok,
            stride_ok,
            size_ok,
            htotal_ok,
            vtotal_ok
        );
        serial_println!(
            "FATAL: gma: plane {:#010x}/{} {}x{} total {}x{} != fb {:#010x}/{} {}x{} (DSPBADDR expect {:#010x} graphics)",
            dspbaddr,
            dspbstride,
            hactive,
            vactive,
            ht_active,
            vt_active,
            fb_base,
            fb_pitch,
            fb_w,
            fb_h,
            plane_base_expected
        );
        return;
    }

    // Consistent: the plane scans the same aperture/stride/geometry the
    // bootloader reported. Marker is minted only on this path.
    serial_println!("GMA_PROBE_OK");
}

// --- Pipe-B modeset to the boot framebuffer (2026-12-17 hardware finding) ---

/// Kernel-side [`gma950::Mmio`] adapter over the identity-mapped BAR0 window.
///
/// Both directions carry the issue #30 bound, extended to the modeset's write
/// path: an access whose 4 bytes would leave the 1 MiB BAR0 window — or cross
/// the 4 GiB identity-map limit — is refused after one log line. Reads
/// return 0 (the crate's transactional readback then mismatches and rolls
/// back); writes surface as `MmioError::WriteRefused`, which aborts the
/// transaction into rollback — a silently dropped write could read back as
/// stale-but-plausible state and fake a success. Every gma950 register offset
/// is a compile-time constant below `0x72000`, so with a validated base the
/// refusals can only fire on a broken BAR.
struct Bar0Mmio {
    /// BAR0 base, validated by [`Bar0Mmio::new`]: nonzero, and the full 1 MiB
    /// window ends at or below [`IDENTITY_MAP_LIMIT`].
    base: u64,
}

impl Bar0Mmio {
    /// `Some(adapter)` when the full BAR0 window
    /// `[base, base + GMA950_BAR0_SIZE)` lies inside the kernel's
    /// identity-mapped first 4 GiB (entry.S) — a base near the top of the
    /// 32-bit range would leave `base + reg + 4` unmapped even though the
    /// base itself passed the caller's `base < 4 GiB` check. `None`
    /// otherwise.
    fn new(base: u64) -> Option<Self> {
        if base == 0 {
            return None;
        }
        let window_end = base.checked_add(GMA950_BAR0_SIZE)?;
        if window_end > IDENTITY_MAP_LIMIT {
            return None;
        }
        Some(Self { base })
    }

    /// `Some(addr)` when the dword at `reg` lies fully inside the BAR0 window
    /// AND at or below the identity-map limit; `None` when the access would
    /// leave either bound. An access ending exactly at the 4 GiB boundary is
    /// still inside the identity map and is allowed.
    fn window(&self, reg: u32) -> Option<u64> {
        let addr = self.base.checked_add(u64::from(reg))?;
        let end = self.base.checked_add(GMA950_BAR0_SIZE)?;
        let access_end = addr.checked_add(4)?;
        if addr < self.base || access_end > end || access_end > IDENTITY_MAP_LIMIT {
            return None;
        }
        Some(addr)
    }

    /// One inter-poll delay for [`Bar0Mmio::wait_vblank`]'s bounded poll
    /// loop: [`crate::power::wait_ms`]`(1)` — the kernel's canonical
    /// millisecond wait.
    ///
    /// The waits run on the boot path after `arm_interrupts` (main.rs arms
    /// the IDT/PIC/PIT before `modeset_to_boot_framebuffer`), so the tick
    /// counter advances and `wait_ms` hlt-sleeps until the next PIT tick —
    /// bounded by construction. On the 100 Hz PIT the call quantizes to
    /// (0, 10] ms: `clock::now_ms` advances in whole +10 ms tick steps, so
    /// a deadline one "millisecond" out is crossed by the very next tick,
    /// and a call landing immediately before IRQ0 delays almost nothing.
    /// That is safe for the vblank wait's predicate — a latched EVENT the
    /// W1C clear provably resets, so a too-short delay can only re-poll,
    /// never fake an `Ok` (see `wait_vblank`) — and unsafe for
    /// `wait_pipe_off`'s state comparison, which is why the settle loop
    /// uses [`Bar0Mmio::pipe_off_settle_delay`] instead.
    fn inter_poll_delay() {
        crate::power::wait_ms(1);
    }

    /// The pipe-off settle delay: [`crate::power::wait_ms`]`(11)`, chosen
    /// so two PIPEDSL samples cannot land in the same active scanline.
    ///
    /// Why not `wait_ms(1)` (the defect the round-3 review caught): the
    /// kernel's millisecond clock is tick-quantized (`pit::ticks() * 10`),
    /// so a `wait_ms(1)` deadline one millisecond out is crossed by the
    /// very next +10 ms tick step — the actual delay is (0, 10] ms and its
    /// infimum is 0 when the call lands immediately before IRQ0. Two MMIO
    /// reads less than one scanline apart can then read the same
    /// (still-advancing) line and fake a settle on the first iteration.
    ///
    /// Why not `wait_ms(2)` either: on this clock it quantizes exactly
    /// like `wait_ms(1)` — a deadline two milliseconds out is still
    /// crossed by the next +10 ms tick step (delay (0, 10] ms). The first
    /// `wait_ms` argument that guarantees a full tick period of
    /// separation is 11: its deadline is only satisfied two tick
    /// boundaries out, so the delay is (10, 20] ms — more than one
    /// complete 10 ms PIT interval from any call phase (see
    /// `power::wait_ms`'s quantization contract).
    ///
    /// Why that closes the same-scanline race: DMT 1024x768@60 — the
    /// documented mode (htotal 1344 at a 65 MHz dot clock) — scans one
    /// line in 1344 / 65_000_000 s ≈ 20.68 µs, so a 10 ms floor spans
    /// ≈ 483 lines: two samples ≥ 10 ms apart cannot both land in the same
    /// still-scanning line. The honest residual of the crate-mandated
    /// two-sample settle heuristic (upstream's pre-Gen4 line-settle check
    /// has the same shape): a still-scanning pipe can alias two samples a
    /// whole frame apart (~16.67 ms at vtotal 806), which can land inside
    /// the (10, 20] ms band — mode-dependent, and not the same-line race
    /// this floor closes.
    fn pipe_off_settle_delay() {
        crate::power::wait_ms(11);
    }
}

/// The bounded quiescence waits the gma950 crate's `Mmio` trait REQUIRES
/// (rev `00f558e`), expressed as iteration caps.
///
/// Conversion assumption (documented, not invented): the trait leaves the
/// cap's unit and the inter-poll delay to the implementor — its own tests
/// model a cap expiry as an immediate error, so only "bounded, real status
/// register, `Err` on exhaustion" is normative — and pins the upstream
/// bounds at 50 ms (vblank) / 100 ms (pipe-off). This backend converts each
/// upstream millisecond bound into poll counts and charges every poll to a
/// real `crate::power::wait_ms` call: the vblank wait spends
/// [`Bar0Mmio::inter_poll_delay`] (`wait_ms(1)`, (0, 10] ms on the 100 Hz
/// PIT) per poll, the pipe-off wait spends
/// [`Bar0Mmio::pipe_off_settle_delay`] (`wait_ms(11)`, (10, 20] ms — the
/// guaranteed-minimum settle floor). The caps bound the vblank wait at
/// ≤ 50 × 10 ms ≈ 500 ms and the pipe-off wait at ≤ 100 × 20 ms ≈ 2 s
/// (> 1 s when the pipe never settles) — strictly bounded, and many
/// vblank periods wide either way.
const VBLANK_POLL_CAP: u32 = 50;
/// See [`VBLANK_POLL_CAP`]: 100 polls model upstream's 100 ms pipe-off
/// bound the same way.
const PIPE_OFF_POLL_CAP: u32 = 100;

impl Mmio for Bar0Mmio {
    fn read32(&mut self, reg: u32) -> u32 {
        let Some(addr) = self.window(reg) else {
            serial_println!(
                "FATAL: gma: modeset: register {:#07x} + 4 exceeds BAR0 window (base {:#010x}) — read refused",
                reg,
                self.base
            );
            return 0;
        };
        // SAFETY: `window` proved `addr..addr+4` lies inside the BAR0 MMIO
        // window AND at or below `IDENTITY_MAP_LIMIT`; `Bar0Mmio::new` proved
        // `base + GMA950_BAR0_SIZE <= IDENTITY_MAP_LIMIT`, so the dword is
        // inside the identity-mapped first 4 GiB (entry.S) — the dereference
        // cannot fault on unmapped memory. Volatile read, no Rust reference
        // to device memory.
        unsafe { core::ptr::read_volatile(addr as *const u32) }
    }

    fn write32(&mut self, reg: u32, value: u32) -> Result<(), MmioError> {
        let Some(addr) = self.window(reg) else {
            serial_println!(
                "FATAL: gma: modeset: register {:#07x} + 4 exceeds BAR0 window (base {:#010x}) — write refused",
                reg,
                self.base
            );
            return Err(MmioError::WriteRefused { reg });
        };
        // SAFETY: as in `read32` — `window` proved the dword lies inside the
        // BAR0 MMIO window and at or below the identity-map limit. Volatile
        // write, no Rust reference to device memory.
        unsafe { core::ptr::write_volatile(addr as *mut u32, value) };
        Ok(())
    }

    /// Bounded vblank wait — one of the two quiescence waits the crate's
    /// `Mmio` trait makes REQUIRED (rev `00f558e`).
    ///
    /// Per the trait contract (upstream `intel_wait_for_vblank`, Linux
    /// v2.6.39): clear the sticky vblank status FIRST — PIPEBSTAT is
    /// write-1-to-clear, so the clear writes the read value OR the vblank
    /// bit back, and a stale bit latched BEFORE the preceding plane-disable
    /// write cannot satisfy this wait — then poll the bit until a real
    /// vblank sets it again.
    ///
    /// Why this wait keeps [`Bar0Mmio::inter_poll_delay`] (`wait_ms(1)`,
    /// (0, 10] ms on the 100 Hz PIT, infimum ~0) while `wait_pipe_off`
    /// needs a guaranteed floor: the predicate here is a latched EVENT, not
    /// a state comparison. After the W1C clear the sticky bit reads 0, and
    /// the only thing that sets it again is a real vblank start — a bit set
    /// from BEFORE the clear cannot satisfy the poll (the clear wiped it),
    /// and a vblank racing between the status read and the clear write is
    /// merely swallowed (one frame's delay, never a false `Ok`). A ~0 first
    /// poll therefore just re-polls; the [`VBLANK_POLL_CAP`] polls span
    /// ≈ 500 ms, dozens of frame periods, so a running pipe's next vblank
    /// (≈ 16.67 ms away at the documented mode) is always caught.
    ///
    /// Fail-closed: a PIPEBSTAT outside the BAR0 window (no read could ever
    /// see the bit) and a refused clear (the sticky bit would stay set, so
    /// the poll could be satisfied by the stale bit) both return the
    /// timeout immediately; cap exhaustion returns it after
    /// [`VBLANK_POLL_CAP`] polls. Every register access goes through the
    /// bounded adapter path (`window()`/`read32`/`write32` — the
    /// `IDENTITY_MAP_LIMIT` bound lives inside them); no raw derefs here.
    /// The restore maps this timeout to `RestoreError::Quiesce` and STOPS.
    fn wait_vblank(&mut self) -> Result<(), QuiesceTimeout> {
        if self.window(REG_PIPEBSTAT).is_none() {
            serial_println!(
                "FATAL: gma: modeset: register {:#07x} + 4 exceeds BAR0 window (base {:#010x}) — vblank wait cannot run",
                REG_PIPEBSTAT,
                self.base
            );
            return Err(QuiesceTimeout {
                stage: QuiesceStage::Vblank,
            });
        }
        let stat = self.read32(REG_PIPEBSTAT);
        // W1C: writing the read value OR the vblank bit clears the sticky
        // status.
        let cleared = self.write32(REG_PIPEBSTAT, stat | PIPEBSTAT_VBLANK_INTERRUPT_STATUS);
        if cleared.is_err() {
            return Err(QuiesceTimeout {
                stage: QuiesceStage::Vblank,
            });
        }
        for _ in 0..VBLANK_POLL_CAP {
            if pipebstat_vblank_pending(self.read32(REG_PIPEBSTAT)) {
                return Ok(());
            }
            Self::inter_poll_delay();
        }
        Err(QuiesceTimeout {
            stage: QuiesceStage::Vblank,
        })
    }

    /// Bounded pipe-off wait — the second REQUIRED quiescence wait (rev
    /// `00f558e`).
    ///
    /// Per the trait contract (upstream `intel_wait_for_pipe_off` on this
    /// pre-Gen4 part): a disabled pipe produces no more vblanks, so the
    /// wait polls PIPEDSL and treats a SETTLED scanline — two samples one
    /// [`Bar0Mmio::pipe_off_settle_delay`] apart (`wait_ms(11)`, a
    /// guaranteed > one full 10 ms PIT interval) reading the same line — as
    /// the pipe stopped. [`Bar0Mmio::inter_poll_delay`]'s possibly-zero
    /// tick would let two samples land in the same still-scanning line and
    /// fake the settle, so the settle loop must never use it.
    ///
    /// Fail-closed: a PIPEDSL outside the BAR0 window refuses immediately —
    /// a refused read returns the neutral 0, so two refusals would
    /// otherwise "settle" at 0 with no hardware condition behind them;
    /// cap exhaustion returns the timeout after [`PIPE_OFF_POLL_CAP`]
    /// polls. Every read goes through the bounded adapter path — no raw
    /// derefs here. The restore maps this timeout to
    /// `RestoreError::Quiesce` and STOPS.
    fn wait_pipe_off(&mut self) -> Result<(), QuiesceTimeout> {
        if self.window(REG_PIPEBDSL).is_none() {
            serial_println!(
                "FATAL: gma: modeset: register {:#07x} + 4 exceeds BAR0 window (base {:#010x}) — pipe-off wait cannot run",
                REG_PIPEBDSL,
                self.base
            );
            return Err(QuiesceTimeout {
                stage: QuiesceStage::PipeOff,
            });
        }
        let mut last = pipedsl_line(self.read32(REG_PIPEBDSL));
        for _ in 0..PIPE_OFF_POLL_CAP {
            Self::pipe_off_settle_delay();
            let line = pipedsl_line(self.read32(REG_PIPEBDSL));
            if line == last {
                return Ok(());
            }
            last = line;
        }
        Err(QuiesceTimeout {
            stage: QuiesceStage::PipeOff,
        })
    }
}

/// VESA DMT 1024x768@60 — the mode GRUB's VBE setup used for the boot
/// framebuffer on the MacBook2,1 (the Multiboot2 tag reports 1024x768x32,
/// pitch 4096 = 1024 * 4). Timings are the standard DMT table values
/// (VESA Display Monitor Timing, DMT ID 0x10):
///
/// - pixel clock 65.000 MHz
/// - horizontal: active 1024, front porch 24, sync 136, back porch 160
///   (hsync 1048→1184, htotal 1344)
/// - vertical: active 768, front porch 3, sync 6, back porch 29
///   (vsync 771→777, vtotal 806)
/// - flags: -HSync -VSync
///
/// The crate solves the achievable dot clock for the 65 MHz target
/// (n=2, m1=11, m2=9, p1=2, p2=14 → 65_142 kHz, 0.22 % off — inside LVDS
/// tolerance and identical in shape to the crate's worked 1280x800 example);
/// single-channel LVDS (p2 = 14), so the crate's `compose_lvds` keeps the
/// B0-B3/CLKB pairs off. Driving 1024x768 timing directly on the fixed 1280x800-native
/// panel is what the firmware itself did for this tag (the VBIOS set VBE
/// 1024x768x32 to produce it); no panel fitter is modeled (crate scope), and
/// the panel-power sequencing stays issue #7 — the panel is assumed to be
/// powered by firmware, which the live pipe/plane state confirms.
const MODE_1024X768_60: Mode = Mode {
    hdisplay: 1024,
    hsync_start: 1048,
    hsync_end: 1184,
    htotal: 1344,
    vdisplay: 768,
    vsync_start: 771,
    vsync_end: 777,
    vtotal: 806,
    dot_khz: 65_000,
    sync: PanelSync {
        h: SyncPolarity::Negative,
        v: SyncPolarity::Negative,
    },
};

/// The documented mode for a boot framebuffer geometry, or `None` when the
/// tag reports a mode this bring-up has no documented timing for (fail
/// closed: the modeset is skipped and the probe's self-check then fails
/// exactly as strictly as before).
fn mode_for_framebuffer(width: u32, height: u32) -> Option<Mode> {
    match (width, height) {
        (1024, 768) => Some(MODE_1024X768_60),
        _ => None,
    }
}

/// The MacBook2,1 panel. The kernel's graphics surfaces are sized for it too.
const PANEL_WIDTH: u32 = 1280;
const PANEL_HEIGHT: u32 = 800;

/// The panel's own mode, read from the pipe the firmware left running.
///
/// GRUB can only offer the video BIOS's modes and 1280x800 is not one of
/// them, so the boot tag says 1024x768 while the pipe still carries the
/// panel's native timing (2026-12-19 entry state, module doc). Driving the
/// tag's timing instead left the right and bottom of the panel unscanned
/// (2026-12-23 photo). `None` — and the caller keeps the tag's mode — unless
/// the live pipe is running exactly the panel's size.
fn native_panel_mode(bar0: &mut Bar0Mmio) -> Option<Mode> {
    if bar0.read32(REG_PIPEBCONF) & PIPECONF_ENABLE == 0 {
        return None;
    }
    let (hdisplay, htotal) = decode_timing(bar0.read32(REG_HTOTAL_B));
    let (vdisplay, vtotal) = decode_timing(bar0.read32(REG_VTOTAL_B));
    let (hsync_start, hsync_end) = decode_timing(bar0.read32(REG_HSYNC_B));
    let (vsync_start, vsync_end) = decode_timing(bar0.read32(REG_VSYNC_B));
    serial_println!(
        "gma: modeset: entry timing: h {hdisplay} {hsync_start} {hsync_end} {htotal}, v {vdisplay} {vsync_start} {vsync_end} {vtotal}, PIPESRC={:#010x} PFIT_CONTROL={:#010x} FP0={:#010x} FP1={:#010x}",
        bar0.read32(REG_PIPEBSRC),
        bar0.read32(gma950::REG_PFIT_CONTROL),
        bar0.read32(gma950::REG_FP0_B),
        bar0.read32(gma950::REG_FP1_B)
    );
    if (hdisplay, vdisplay) != (PANEL_WIDTH, PANEL_HEIGHT) {
        return None;
    }
    // Same polarity the port already drives the panel with.
    let lvds = bar0.read32(REG_LVDS);
    let polarity = |bit: u32| {
        if lvds & bit != 0 {
            SyncPolarity::Negative
        } else {
            SyncPolarity::Positive
        }
    };
    Some(Mode {
        hdisplay,
        hsync_start,
        hsync_end,
        htotal,
        vdisplay,
        vsync_start,
        vsync_end,
        vtotal,
        // 60 Hz: total pixels per frame * 60 / 1000. Both totals are 16-bit
        // register halves, so u64 cannot overflow.
        dot_khz: u32::try_from(u64::from(htotal) * u64::from(vtotal) * 60 / 1000).ok()?,
        sync: PanelSync {
            h: polarity(gma950::LVDS_HSYNC_POLARITY),
            v: polarity(gma950::LVDS_VSYNC_POLARITY),
        },
    })
}

/// Whether the graphics translation table backs `bytes` bytes from graphics
/// address `plane_base` with one contiguous physical range outside usable RAM
/// and boot-owned memory. The firmware only had to map its own smaller mode:
/// clearing a larger one through stray entries would overwrite RAM.
fn gtt_backs(
    loc: pci::Location,
    info: &crate::bootinfo::BootInfo,
    plane_base: u32,
    bytes: u32,
) -> bool {
    /// Gen3 GTT window (BAR3): 64 Ki 32-bit entries, bit 0 = valid.
    const GTT_BYTES: u64 = 256 * 1024;
    const PTE_VALID: u32 = 1;
    /// Physical address bits 35:32, never set on this 32-bit-DMA machine.
    const PTE_HIGH_ADDRESS: u32 = 0xF0;
    let Some(gtt) = pci::mem_bar_address(crate::pci::read32(loc, 0x1c), 0) else {
        return false;
    };
    let first = u64::from(plane_base / 4096);
    let last = (u64::from(plane_base) + u64::from(bytes)).div_ceil(4096);
    if gtt == 0 || gtt + GTT_BYTES > IDENTITY_MAP_LIMIT || last * 4 > GTT_BYTES {
        return false;
    }
    let entry = |page: u64| {
        // SAFETY: `page * 4 + 4 <= GTT_BYTES`, so the aligned dword lies in
        // the GMA950's own GTT BAR, whose whole window was checked to be
        // nonzero and inside the identity-mapped first 4 GiB. Read-only.
        let pte = unsafe { core::ptr::read_volatile((gtt + page * 4) as *const u32) };
        (pte & PTE_VALID != 0 && pte & PTE_HIGH_ADDRESS == 0).then_some(u64::from(pte & !0xFFF))
    };
    let Some(start) = entry(first) else {
        return false;
    };
    let end = start + (last - first) * 4096;
    serial_println!("gma: modeset: video memory {start:#x}..{end:#x}");
    (first..last).all(|page| entry(page) == Some(start + (page - first) * 4096))
        && !info.overlaps_boot_memory(PhysAddr::new(start), PhysAddr::new(end))
}

/// Report the full readback-divergence data of a failed modeset.
///
/// The crate collects EVERY diverging register before it rolls back (reads
/// are side-effect-free; the rollback itself is unchanged), so the kernel
/// prints the full set instead of only the first register — the 2026-12-18
/// MacBook FATAL stopped at FP0_B (the readback table's first entry) and
/// the state of the other sixteen registers was never learned. It also
/// records what each PLL-group register read back DIRECTLY after its
/// write, which lets the next hardware log separate "write ignored or
/// clamped at write time" (`match=false` here, the same stale value at the
/// final readback) from "changed later" (`match=true` here, divergent
/// value at the final readback) without another code change.
fn report_readback_divergences(report: &ReadbackReport) {
    for divergence in report.iter() {
        serial_println!(
            "gma: modeset: readback divergence reg={:#07x} expected={:#010x} actual={:#010x}",
            divergence.reg,
            divergence.expected,
            divergence.actual
        );
    }
    for immediate in report.pll_immediate.iter().flatten() {
        serial_println!(
            "gma: modeset: pll immediate readback reg={:#07x} written={:#010x} read={:#010x} match={}",
            immediate.reg,
            immediate.written,
            immediate.read_back,
            immediate.written == immediate.read_back
        );
    }
}

/// Modeset pipe B + plane B to the boot framebuffer's documented mode.
///
/// Runs BEFORE [`probe_gma950`] in the boot flow so the probe's fail-closed
/// self-check compares live hardware state against the Multiboot2 tag that
/// the kernel itself programmed — the state matches because the modeset made
/// it match, not because the check got looser.
///
/// Fail-closed contract: every refusal (no fb tag, unknown geometry, non-32bpp
/// tag, padded pitch, out-of-window base, unusable BAR0) logs one line and
/// returns with the firmware display state untouched. The modeset itself is
/// the gma950 crate's transactional sequence — snapshot before the first
/// write, Linux v2.6.39 `intel_crtc_mode_set()` write order, readback of
/// every programmed register, rollback to the snapshot on any mismatch or
/// refused write — and every result variant gets its own honest report line
/// (a failed rollback is never described as a completed one). Prints
/// nothing when no GMA950 exists (QEMU) — the neutrality rule keeps every
/// smoke chain byte-identical.
///
/// Returns the framebuffer that is now being scanned out, or `None` when the
/// boot tag still describes it. The panel's native mode is tried first and
/// the tag's own mode is the fallback, so the caller must rebind to the
/// returned geometry.
#[must_use]
pub fn modeset_to_boot_framebuffer(
    scan: &crate::pci::Scan,
    info: &crate::bootinfo::BootInfo,
) -> Option<crate::bootinfo::FramebufferDesc> {
    let Some((dev, name)) = find_gma950(scan) else {
        // No GMA950 (QEMU stdvga / no controller): neutrality rule — no line,
        // no write.
        return None;
    };
    let loc = dev.location;

    let Some(fb) = info.framebuffer else {
        serial_println!(
            "gma: modeset: no Multiboot2 framebuffer tag — firmware display state left untouched"
        );
        return None;
    };
    let Some(mode) = mode_for_framebuffer(fb.width, fb.height) else {
        serial_println!(
            "gma: modeset: no documented mode for fb {}x{} — firmware display state left untouched",
            fb.width,
            fb.height
        );
        return None;
    };
    // The crate derives the plane stride from the mode (hdisplay * 4); a
    // padded-pitch tag can never match it, so refuse before touching any
    // register instead of programming a stride the fb does not have.
    if fb.pitch != fb.width * 4 {
        serial_println!(
            "gma: modeset: fb pitch {} != {}x4 — firmware display state left untouched",
            fb.pitch,
            fb.width
        );
        return None;
    }
    if fb.bpp != 32 {
        serial_println!(
            "gma: modeset: fb bpp {} not 32 — firmware display state left untouched",
            fb.bpp
        );
        return None;
    }
    // DSPBADDR is a 32-bit register on Gen3; the base must be expressible
    // (and non-null — a zero base is not a real aperture).
    if fb.base.get() == 0 || fb.base.get() >= (1u64 << 32) {
        serial_println!(
            "FATAL: gma: modeset: fb base {:#x} not a usable 32-bit aperture",
            fb.base.get()
        );
        return None;
    }
    let fb_base = fb.base.get() as u32;

    // The value DSPBADDR must receive is the framebuffer's surface address
    // in GRAPHICS/GTT space (2026-12-19 hardware finding, module doc): the
    // framebuffer's offset within the aperture BAR2/GMADR — 0 for the boot
    // fb, whose CPU address IS the aperture base. The 2026-12-19 run wrote
    // the CPU aperture address instead and the hardware ignored it (the
    // register kept the firmware's 0x00000000). Fail-closed: an unusable
    // GMADR means the graphics address cannot be derived, so no register is
    // written at all.
    let bar2_raw = crate::pci::read32(loc, 0x18);
    let Some(aperture) = pci::mem_bar_address(bar2_raw, 0) else {
        serial_println!(
            "FATAL: gma: modeset: BAR2/GMADR is not a usable memory BAR (raw={:#010x}) — cannot derive the DSPBADDR graphics address",
            bar2_raw
        );
        return None;
    };
    if aperture == 0 || aperture >= (1u64 << 32) {
        serial_println!(
            "FATAL: gma: modeset: BAR2/GMADR {:#x} outside the 32-bit graphics-address space",
            aperture
        );
        return None;
    }
    let gmadr = aperture as u32;
    if fb_base < gmadr {
        serial_println!(
            "FATAL: gma: modeset: fb base {:#010x} below GMADR {:#010x} — not an aperture offset",
            fb_base,
            gmadr
        );
        return None;
    }
    let plane_base = fb_base - gmadr;

    let bar0_raw = crate::pci::read32(loc, 0x10);
    let bar1_raw = crate::pci::read32(loc, 0x14);
    let Some(mmio) = pci::mem_bar_address(bar0_raw, bar1_raw) else {
        serial_println!(
            "FATAL: gma: modeset: BAR0 is not a usable memory BAR (raw={:#010x})",
            bar0_raw
        );
        return None;
    };
    if mmio == 0 || mmio >= (1u64 << 32) {
        serial_println!(
            "FATAL: gma: modeset: BAR0 MMIO {:#x} outside identity map",
            mmio
        );
        return None;
    }
    // A base below 4 GiB is not enough on its own: the FULL 1 MiB window must
    // end at or below the identity-map limit (entry.S maps only the first
    // 4 GiB), or a late register (`base + 0x71000`) would dereference memory
    // no page table covers. `Bar0Mmio::new` also re-checks the nonzero base.
    let Some(mut bar0) = Bar0Mmio::new(mmio) else {
        serial_println!(
            "FATAL: gma: modeset: BAR0 window {:#x}..{:#x} not fully inside the 4 GiB identity map",
            mmio,
            mmio + GMA950_BAR0_SIZE
        );
        return None;
    };

    serial_println!(
        "gma: modeset: {} at {:02x}:{:02x}.{} — boot tag {}x{}, fb aperture {:#010x} → DSPBADDR graphics base {:#010x} (GMADR {:#010x})",
        name,
        loc.bus,
        loc.device,
        loc.function,
        fb.width,
        fb.height,
        fb_base,
        plane_base,
        gmadr
    );
    // Entry evidence (the read that made the 2026-12-19 diagnosis
    // decidable, now in every log): BOTH pipe-conf registers, both planes,
    // both DPLLs, the LVDS port and PP_CONTROL, read BEFORE the modeset
    // touches anything. Reads are side-effect-free. The facts these values
    // carry: which pipes/planes the firmware left enabled (the scanout the
    // crate's quiesce must stop), whether either DPLL's VCO runs, which
    // pipe the LVDS port selects (bit 30) — the 2026-12-19 log proved the
    // panel was on pipe B (PIPEBCONF enabled, DSPBCNTR bit 24 =
    // DISPPLANE_SEL_PIPE_B), the same pipe this modeset programs, so the
    // readback table's pipe-B block (0x61000..0x61014 = HTOTAL_B..VSYNC_B)
    // needs no pipe correction — and whether the firmware left the PP
    // mode-set unlock key set (PANEL_UNLOCK_REGS, bits 31:16) plus the
    // panel VDD/backlight bits: upstream ORs that key into PP_CONTROL
    // before every mode-set write (intel_lvds_prepare), and the key state
    // firmware hands over is the baseline the gma950 crate's new unlock
    // prologue starts from.
    //
    // EVIDENCE-ONLY (fail-closed-neutral): this dump is never a gate. No
    // branch consumes any of these values as a pass/fail condition — the
    // modeset transaction's own readback gates are the only fail-closed
    // judges; a "bad-looking" value here must change nothing but the log.
    let (pipeaconf, dspacntr) = (bar0.read32(REG_PIPEACONF), bar0.read32(REG_DSPACNTR));
    let (pipebconf, dspbcntr) = (bar0.read32(REG_PIPEBCONF), bar0.read32(REG_DSPBCNTR));
    let (dpll_a, dpll_b, lvds, pp_control) = (
        bar0.read32(REG_DPLL_A),
        bar0.read32(REG_DPLL_B),
        bar0.read32(REG_LVDS),
        bar0.read32(REG_PP_CONTROL),
    );
    serial_println!(
        "gma: modeset: entry: PIPEACONF={:#010x} DSPACNTR={:#010x} PIPEBCONF={:#010x} DSPBCNTR={:#010x} DPLL_A={:#010x} DPLL_B={:#010x} LVDS={:#010x} PP_CONTROL={:#010x} (pipe A {}, plane A {}, pipe B {}, plane B {}, DPLL A VCO {}, DPLL B VCO {}, LVDS selects pipe {}, unlock key {}, panel VDD {}, backlight {})",
        pipeaconf,
        dspacntr,
        pipebconf,
        dspbcntr,
        dpll_a,
        dpll_b,
        lvds,
        pp_control,
        if pipeaconf & PIPECONF_ENABLE != 0 {
            "enabled"
        } else {
            "disabled"
        },
        if dspacntr & DSPCNTR_ENABLE != 0 {
            "enabled"
        } else {
            "disabled"
        },
        if pipebconf & PIPECONF_ENABLE != 0 {
            "enabled"
        } else {
            "disabled"
        },
        if dspbcntr & DSPCNTR_ENABLE != 0 {
            "enabled"
        } else {
            "disabled"
        },
        if dpll_a & DPLL_VCO_ENABLE != 0 {
            "on"
        } else {
            "off"
        },
        if dpll_b & DPLL_VCO_ENABLE != 0 {
            "on"
        } else {
            "off"
        },
        if lvds & LVDS_PIPE_B_SELECT != 0 {
            "B"
        } else {
            "A"
        },
        if pp_control & PP_CONTROL_UNLOCK_REGS == PP_CONTROL_UNLOCK_REGS {
            "present"
        } else {
            "absent"
        },
        if pp_control & PP_CONTROL_VDD_ON != 0 {
            "on"
        } else {
            "off"
        },
        if pp_control & PP_CONTROL_BACKLIGHT_ON != 0 {
            "on"
        } else {
            "off"
        }
    );
    if lvds & LVDS_PORT_EN != 0 && lvds & LVDS_PIPE_B_SELECT == 0 {
        serial_println!(
            "gma: modeset: entry: LVDS port ENABLED selecting pipe A — the crate's compose_lvds switches ownership to pipe B (the programmed pipe); the mode program rewrites the port as part of its LVDS RMW (the quiesce never touches REG_LVDS)"
        );
    }
    let native = native_panel_mode(&mut bar0).filter(|native| {
        let bytes = native.hdisplay * 4 * native.vdisplay;
        let end = PhysAddr::new(fb.base.get() + u64::from(bytes));
        let usable = end.get() <= IDENTITY_MAP_LIMIT
            && !info.overlaps_boot_memory(fb.base, end)
            && gtt_backs(loc, info, plane_base, bytes);
        if !usable {
            serial_println!(
                "gma: modeset: video memory does not cover the native panel mode — keeping the boot tag's"
            );
        }
        usable
    });
    for mode in [native, Some(mode)].into_iter().flatten() {
        serial_println!(
            "gma: modeset: programming {}x{} ({} kHz)",
            mode.hdisplay,
            mode.vdisplay,
            mode.dot_khz
        );
        let result = gma950::modeset_transactional(&mut bar0, &mode, plane_base, 32);
        report_modeset(&result, plane_base, fb_base);
        match result {
            ModeSetResult::Success(regs) => {
                return Some(crate::bootinfo::FramebufferDesc {
                    width: mode.hdisplay,
                    height: mode.vdisplay,
                    pitch: regs.dspstride_bytes,
                    // The modeset programs this plane format itself.
                    layout: Some(mmpolicy::rgb::RgbLayout::NATIVE),
                    ..fb
                });
            }
            // Half-restored hardware: do not program anything else over it.
            ModeSetResult::RestoreFailed(_) => return None,
            _ => {}
        }
    }
    None
}

/// One honest line per modeset outcome (see [`modeset_to_boot_framebuffer`]).
fn report_modeset(result: &ModeSetResult, plane_base: u32, fb_base: u32) {
    match result {
        ModeSetResult::Success(regs) => serial_println!(
            "gma: modeset: ok HTOTAL={:#010x} VTOTAL={:#010x} PIPESRC={:#010x} DSPBSTRIDE={} DSPBADDR={:#010x} (graphics; fb aperture {:#010x})",
            regs.htotal,
            regs.vtotal,
            regs.pipesrc,
            regs.dspstride_bytes,
            plane_base,
            fb_base
        ),
        ModeSetResult::ValidationRefused => serial_println!(
            "gma: modeset: validation refused (mode/PLL unsolvable) — no register written, firmware display state untouched"
        ),
        ModeSetResult::DpllWrite => serial_println!(
            "FATAL: gma: modeset: DPLL write failed — display state rolled back to firmware values; the probe's self-check will judge it"
        ),
        ModeSetResult::LvdsWrite => serial_println!(
            "FATAL: gma: modeset: LVDS write failed — display state rolled back to firmware values; the probe's self-check will judge it"
        ),
        ModeSetResult::PipeTimingWrite => serial_println!(
            "FATAL: gma: modeset: pipe timing write failed — display state rolled back to firmware values; the probe's self-check will judge it"
        ),
        ModeSetResult::DpllReadbackMismatch(report) => {
            report_readback_divergences(report);
            let first = report.first();
            serial_println!(
                "FATAL: gma: modeset: DPLL readback mismatch (reg={:#07x} expected={:#010x} actual={:#010x}) — display state rolled back to firmware values; the probe's self-check will judge it",
                first.reg,
                first.expected,
                first.actual
            );
        }
        ModeSetResult::PipeReadbackMismatch(report) => {
            report_readback_divergences(report);
            let first = report.first();
            serial_println!(
                "FATAL: gma: modeset: PIPEBCONF readback mismatch (reg={:#07x} expected={:#010x} actual={:#010x}) — display state rolled back to firmware values; the probe's self-check will judge it",
                first.reg,
                first.expected,
                first.actual
            );
        }
        ModeSetResult::PlaneReadbackMismatch(report) => {
            report_readback_divergences(report);
            let first = report.first();
            serial_println!(
                "FATAL: gma: modeset: plane readback mismatch (reg={:#07x} expected={:#010x} actual={:#010x}) — display state rolled back to firmware values; the probe's self-check will judge it",
                first.reg,
                first.expected,
                first.actual
            );
        }
        ModeSetResult::RegReadbackMismatch(report) => {
            report_readback_divergences(report);
            let first = report.first();
            serial_println!(
                "FATAL: gma: modeset: register {:#07x} read back different from the written value (expected={:#010x} actual={:#010x}) — display state rolled back to firmware values; the probe's self-check will judge it",
                first.reg,
                first.expected,
                first.actual
            );
        }
        ModeSetResult::WriteRefused { reg } => serial_println!(
            "FATAL: gma: modeset: write to register {:#07x} refused — no value written; display state rolled back to firmware values; the probe's self-check will judge it",
            reg
        ),
        ModeSetResult::RestoreFailed(error) => serial_println!(
            "FATAL: gma: modeset: ROLLBACK FAILED ({:?}) — display state NOT restored to firmware values; the machine is half-restored, do not trust the display",
            error
        ),
        ModeSetResult::Timeout => serial_println!(
            "FATAL: gma: modeset: timed out waiting for the hardware — display state rolled back to firmware values; the probe's self-check will judge it"
        ),
    }
}

/// Log the GMA950 (8086:27a2) PCI BARs and the framebuffer's PCI location.
/// Read-only config-space reads.
pub fn log_gma_bars(scan: &crate::pci::Scan) {
    // GMA 950 / 945GM integrated graphics: 8086:27a2 (MacBook2,1).
    // Also check 27a6 (mobile) just in case.
    let mut found = false;
    for (vendor, device, name) in GMA950_IDS {
        if let Some(dev) = scan.find(vendor, device) {
            found = true;
            let loc = dev.location;
            let bar0 = crate::pci::read32(loc, 0x10);
            let bar1 = crate::pci::read32(loc, 0x14);
            let bar2 = crate::pci::read32(loc, 0x18);
            let bar3 = crate::pci::read32(loc, 0x1C);
            let bar4 = crate::pci::read32(loc, 0x20);
            let bar5 = crate::pci::read32(loc, 0x24);
            let cmd = crate::pci::read32(loc, 0x04);
            serial_println!(
                "display: {} PCI {:02x}:{:02x}.{} vendor={:#06x} device={:#06x} cmd={:#06x}",
                name,
                loc.bus,
                loc.device,
                loc.function,
                vendor,
                device,
                cmd & 0xFFFF
            );
            serial_println!(
                "display:   BAR0={:#010x} BAR1={:#010x} BAR2={:#010x} BAR3={:#010x} BAR4={:#010x} BAR5={:#010x}",
                bar0,
                bar1,
                bar2,
                bar3,
                bar4,
                bar5
            );
            // Decode BAR0 base (mem BAR: low 4 bits are flags).
            let bar0_base = bar0 & 0xFFFF_FFF0;
            serial_println!("display:   BAR0(aperture/base)={:#010x}", bar0_base);
        }
    }
    if !found {
        serial_println!("display: no GMA950 (8086:27a2/27a6) found in PCI scan");
    }
}

/// Log the framebuffer descriptor the kernel bound to.
pub fn log_fb_binding() {
    let Some(fb) = crate::fb::framebuffer() else {
        serial_println!("display: fb binding: <no framebuffer>");
        return;
    };
    let info = fb.info();
    serial_println!(
        "display: fb binding: {}x{} pitch={} format={:?} (bytes_per_row={})",
        info.width,
        info.height,
        info.pitch,
        info.format,
        info.pitch
    );
}

/// Aperture readback test: write a small pattern at a few locations and read
/// back. This proves the CPU-side mapping is live (a cache-hit readback is
/// still informative — we log it as such). Never touches more than 4 pixels.
pub fn aperture_readback_test() {
    let Some(mut fb) = crate::fb::framebuffer() else {
        serial_println!("display: aperture test: skipped (no framebuffer)");
        return;
    };
    let info = fb.info();
    let w = info.width;
    let h = info.height;
    // (x,y,pattern)
    let points: [(usize, usize, u32); 4] = [
        (0, 0, 0x00A5_5A01),
        (w.saturating_sub(1), 0, 0x005A_A502),
        (0, h.saturating_sub(1), 0x0012_3403),
        (w.saturating_sub(1), h.saturating_sub(1), 0x00DE_AD04),
    ];
    let mut ok = 0u32;
    for (x, y, pat) in points {
        if x >= w || y >= h {
            continue;
        }
        let _ = fb.write_pixel(x, y, pat);
        let back = fb.read_pixel(x, y).unwrap_or(0xFFFF_FFFF);
        let pass = back == fb.shown(pat);
        if pass {
            ok += 1;
        }
        serial_println!(
            "display: aperture[{},{ }] write={:#010x} readback={:#010x} {}",
            x,
            y,
            pat,
            back,
            if pass { "OK" } else { "MISMATCH" }
        );
        // restore black
        let _ = fb.write_pixel(x, y, 0);
    }
    serial_println!(
        "display: aperture readback {}/{} (CPU-side; WB cache can make this pass while display is black)",
        ok,
        points.len()
    );
}

/// Return a mutable reference to the 2 MiB PDE table covering the given
/// physical address (identity-mapped first 4 GiB, as installed by entry.S).
///
/// # Safety
/// Must be called on the single boot core with paging active and the
/// identity-map PDs intact (entry.S contract). The returned reference aliases
/// the static page-table storage; callers must not create overlapping mutable
/// references to the same PD.
unsafe fn pd_for_addr(addr: u64) -> Option<&'static mut [u64; 512]> {
    let gib = (addr >> 30) as usize; // 0..3 for the first 4 GiB
    // SAFETY: caller upholds the single-core/identity-map contract; we hand out
    // one PD per 1 GiB region and callers touch distinct entries.
    unsafe {
        match gib {
            0 => Some(&mut *core::ptr::addr_of_mut!(pd0)),
            1 => Some(&mut *core::ptr::addr_of_mut!(pd1)),
            2 => Some(&mut *core::ptr::addr_of_mut!(pd2)),
            3 => Some(&mut *core::ptr::addr_of_mut!(pd3)),
            _ => None,
        }
    }
}

fn flush_tlb() {
    // SAFETY: reloading CR3 flushes the TLB on this CPU (single core, ring 0).
    // We read and write back the same CR3 value.
    unsafe {
        let cr3: u64;
        core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack, preserves_flags));
    }
}

/// Remap the physical range [base, base+size) as UC in the kernel's identity
/// map by setting PCD|PWT on the covering 2 MiB PDEs. No-op (and logged) for ranges outside the identity-mapped
/// 4 GiB or when a PDE is not a present 2 MiB leaf.
///
/// This is the fix for the GMA950 black-screen symptom: the aperture must not
/// be WB-cached, or the display engine reads stale DRAM.
pub fn remap_range_uc(base: PhysAddr, size_bytes: u64) -> usize {
    remap_range(base, size_bytes, PDE_UC, "UC")
}

/// Give the 2 MiB pages covering the range the memory type `kind`, a
/// combination of PWT and PCD. Returns the number of PDEs updated.
fn remap_range(base: PhysAddr, size_bytes: u64, kind: u64, name: &str) -> usize {
    let start = base.get();
    if size_bytes == 0 {
        serial_println!("display: remap: empty range — skipped");
        return 0;
    }
    let Some(end) = start.checked_add(size_bytes.saturating_sub(1)) else {
        serial_println!("display: remap: range overflow — skipped");
        return 0;
    };
    if end >= (1u64 << 32) {
        serial_println!(
            "display: remap: range {:#x}..{:#x} outside 4 GiB identity map — skipped",
            start,
            start.saturating_add(size_bytes)
        );
        return 0;
    }
    let first_page = start & !PAGE_2M_MASK;
    let last_page = end & !PAGE_2M_MASK;
    let mut changed = 0usize;
    let mut page = first_page;
    loop {
        let gib = (page >> 30) as usize;
        let idx = ((page >> 21) & 0x1FF) as usize;
        // SAFETY: single core, paging active, identity-map PDs are the
        // entry.S statics; we take one PD at a time and touch one entry.
        let Some(pd) = (unsafe { pd_for_addr(page) }) else {
            serial_println!("display: remap: no PD for {:#x} — skipped", page);
            break;
        };
        let entry = pd[idx];
        let present = entry & PDE_P != 0;
        let ps = entry & PDE_PS != 0;
        let addr = entry & PDE_ADDR_MASK_2M;
        let old_flags = entry & !PDE_ADDR_MASK_2M;
        if !present || !ps {
            serial_println!(
                "display: remap: PD{}[{}] not a present 2M leaf (entry={:#018x}) — skipped",
                gib,
                idx,
                entry
            );
        } else if addr != page {
            serial_println!(
                "display: remap: PD{}[{}] maps {:#x} not identity {:#x} — skipped",
                gib,
                idx,
                addr,
                page
            );
        } else {
            // The PAT bit (bit 12 for 2M) stays 0: entries 0 to 3 are used.
            let new_entry = (entry & !(PDE_UC | (1 << 12))) | kind;
            if new_entry != entry {
                pd[idx] = new_entry;
                changed += 1;
                serial_println!(
                    "display: remap: PD{}[{}] {:#x} flags {:#06x}->{:#06x} ({name})",
                    gib,
                    idx,
                    page,
                    old_flags & 0xFFF,
                    (new_entry & !PDE_ADDR_MASK_2M) & 0xFFF
                );
            } else {
                serial_println!(
                    "display: remap: PD{}[{}] {:#x} already {name} (flags {:#06x})",
                    gib,
                    idx,
                    page,
                    old_flags & 0xFFF
                );
            }
        }
        if page == last_page {
            break;
        }
        let Some(next) = page.checked_add(PAGE_2M) else {
            break;
        };
        page = next;
    }
    if changed > 0 {
        flush_tlb();
        serial_println!("display: remap: {} PDE(s) updated, TLB flushed", changed);
    } else {
        serial_println!("display: remap: no PDE changes needed");
    }
    changed
}

/// Let the CPU gather writes to video memory (write-combining) instead of
/// sending every pixel on its own. Call it once the final framebuffer is
/// bound; without it the pages stay uncached, which is correct but slow.
///
/// The gathered writes leave the CPU at the latest with the next interrupt or
/// port access, so the panel is never more than a timer tick behind.
pub fn combine_framebuffer_writes(scan: &crate::pci::Scan) {
    let Some((base, bytes)) = crate::fb::physical_range() else {
        return;
    };
    let first = base & !PAGE_2M_MASK;
    let last = (base + bytes - 1) | PAGE_2M_MASK;
    if other_device_in(scan, base, first, last) {
        serial_println!("display: another device shares the framebuffer's pages - left uncached");
        return;
    }
    if !crate::cpu::has_pat() {
        return;
    }
    let Some(pat) = rd(IA32_PAT) else {
        return;
    };
    let before = time_writes();
    // Entry 1 (PWT alone) is write-through by default and no mapping uses it.
    let pat = (pat & !0xFF00) | (PAT_WC << 8);
    // SAFETY: ring 0, single core; the CPU has the PAT, and the value only
    // changes entry 1, to a type that is valid there.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") IA32_PAT,
            in("eax") pat as u32,
            in("edx") (pat >> 32) as u32,
            options(nostack, preserves_flags)
        );
    }
    remap_range(PhysAddr::new(base), bytes, PDE_PWT, "WC");
    let text = alloc::format!("video writes: {before} -> {} cycles/row", time_writes());
    serial_println!("display: {text}");
    crate::logdisk::log(0xE8, text.as_bytes());
}

/// Cycles to write one row of pixels to video memory. It rewrites what the
/// first row already shows.
fn time_writes() -> u64 {
    const TIMES: u64 = 64;
    let mut row = [0u32; 1280];
    let Some(mut screen) = crate::fb::framebuffer() else {
        return 0;
    };
    let len = screen.read_row(0, 0, &mut row);
    // SAFETY: `rdtsc` only reads the time-stamp counter.
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    for _ in 0..TIMES {
        screen.write_row(0, 0, &row[..len]);
    }
    // SAFETY: as above.
    (unsafe { core::arch::x86_64::_rdtsc() } - start) / TIMES
}

/// Does a device other than the display have registers in `first..=last`?
/// Combining writes to registers would break them.
fn other_device_in(scan: &crate::pci::Scan, base: u64, first: u64, last: u64) -> bool {
    let bars = || {
        scan.devices.iter().flatten().flat_map(|device| {
            // A bridge (header type 1) has two BARs, a device six.
            let header = crate::pci::read32(device.location, 0x0C) >> 16 & 0x7F;
            let count = if header == 0 { 6 } else { 2 };
            (0..count)
                .map(|i| crate::pci::read32(device.location, 0x10 + 4 * i))
                .filter(|bar| bar & 1 == 0)
                .map(|bar| u64::from(bar & !0xF))
                .filter(|&bar| bar != 0)
        })
    };
    // The framebuffer lies in the closest BAR at or below it.
    let own = bars().filter(|&bar| bar <= base).max();
    bars().any(|bar| (first..=last).contains(&bar) && Some(bar) != own)
}

/// Full diagnostic dump for the next hardware cycle. Safe to call multiple
/// times; read-only except for nothing (no remap here).
pub fn log_boot_diagnostics(scan: &crate::pci::Scan) {
    serial_println!("display: --- boot diagnostics (GMA950 black-screen investigation) ---");
    log_gma_bars(scan);
    log_fb_binding();
    log_mtrrs_and_pat();
    aperture_readback_test();
    serial_println!("display: --- end diagnostics ---");
}

/// Remap the framebuffer described by base/size as UC. Logs before state via
/// the PDE dump.
pub fn remap_framebuffer_uc(base: PhysAddr, size_bytes: u64) {
    serial_println!(
        "display: remap framebuffer UC: base={:#x} size={:#x} ({} bytes)",
        base.get(),
        size_bytes,
        size_bytes
    );
    remap_range_uc(base, size_bytes);
}

/// BAR0 of the GMA950 whose backlight answered at boot; 0 = no brightness
/// control on this machine. Written once by [`init_backlight`].
static BACKLIGHT_BAR0: AtomicU64 = AtomicU64::new(0);

/// How many brightness changes still go to the disk log. A few prove the keys
/// work on hardware; one per press would keep waking the disk.
static BRIGHTNESS_LOG_LEFT: AtomicU32 = AtomicU32::new(8);

/// Find out whether this machine's panel brightness can be controlled
/// (issue #33). Read-only. Prints nothing when no GMA950 exists (QEMU).
pub fn init_backlight(scan: &crate::pci::Scan) {
    let Some((dev, _)) = find_gma950(scan) else {
        return;
    };
    let bar0_raw = crate::pci::read32(dev.location, 0x10);
    let bar1_raw = crate::pci::read32(dev.location, 0x14);
    let Some(base) = pci::mem_bar_address(bar0_raw, bar1_raw) else {
        return;
    };
    let Some(mut bar0) = Bar0Mmio::new(base) else {
        return;
    };
    let line = match gma950::read_backlight(&mut bar0) {
        Ok(light) => {
            BACKLIGHT_BAR0.store(base, Ordering::Relaxed);
            alloc::format!("backlight {}/{}", light.level, light.max)
        }
        Err(why) => alloc::format!("backlight off: {why:?}"),
    };
    serial_println!("gma: {line}");
    crate::logdisk::log(0xC1, line.as_bytes());
}

/// Make the panel one step brighter or darker. A no-op without a backlight.
pub fn change_brightness(brighter: bool) {
    let Some(mut bar0) = Bar0Mmio::new(BACKLIGHT_BAR0.load(Ordering::Relaxed)) else {
        return;
    };
    let result = gma950::read_backlight(&mut bar0).and_then(|light| {
        let level = if brighter {
            light.brighter()
        } else {
            light.darker()
        };
        gma950::set_backlight(&mut bar0, level)
    });
    let left = BRIGHTNESS_LOG_LEFT.load(Ordering::Relaxed);
    if left == 0 {
        return;
    }
    BRIGHTNESS_LOG_LEFT.store(left - 1, Ordering::Relaxed);
    // Disk log only: a console line would scroll over a full-screen program.
    let line = match result {
        Ok(light) => alloc::format!("backlight {}/{}", light.level, light.max),
        Err(why) => alloc::format!("backlight failed: {why:?}"),
    };
    crate::logdisk::log(0xC1, line.as_bytes());
}
