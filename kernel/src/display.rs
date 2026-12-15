//! Display bring-up diagnostics and the framebuffer cacheability fix.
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

use crate::bootinfo::PhysAddr;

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

// Pipe B / plane B register offsets within BAR0 MMIO (Gen3/945, Intel PRM /
// Linux i915_reg.h v2.6.39). These are READ-ONLY here (M0 probe, no writes).
const REG_DSPBCNTR: u32 = 0x71180;
const REG_DSPBADDR: u32 = 0x71184;
const REG_DSPBSTRIDE: u32 = 0x71188;
const REG_DSPBSIZE: u32 = 0x71190;
const REG_PIPEBCONF: u32 = 0x71008;
const REG_PIPEBSRC: u32 = 0x7101C;
const REG_HTOTAL_B: u32 = 0x61000;
const REG_HBLANK_B: u32 = 0x61004;
const REG_HSYNC_B: u32 = 0x61008;
const REG_VTOTAL_B: u32 = 0x6100C;
const REG_VBLANK_B: u32 = 0x61010;
const REG_VSYNC_B: u32 = 0x61014;

/// The GMA950 BAR0 is 1 MiB (0x100000) of register MMIO window.
const GMA950_BAR0_SIZE: u64 = 0x10_0000;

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
/// leave the BAR0 window: `addr < mmio` (an overflowing addend) or
/// `addr + 4 > mmio + GMA950_BAR0_SIZE`. The bound is a runtime `if` on the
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
    if addr < mmio || access_end > end {
        return None;
    }
    // SAFETY: `addr >= mmio` and `addr + 4 <= mmio + GMA950_BAR0_SIZE` hold
    // (checked above), so the dword lies inside the caller's identity-mapped
    // BAR0 window. Volatile read, no Rust reference to device memory.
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

/// M0 (issue #28): read-only GMA950 probe. NO GPU register writes.
///
/// Finds 8086:27a2(/27a6), reads BAR0 MMIO plane/pipe registers, and
/// self-checks them against the Multiboot2 framebuffer tag. Prints
/// `GMA_PROBE_OK` ONLY when the read-back is self-consistent (plane base/
/// stride == boot framebuffer base/pitch, decoded active size == boot
/// geometry). On any mismatch prints a diagnostic and returns without the
/// marker (fail closed). Prints NOTHING when no GMA950 is present (QEMU /
/// no-device neutrality, like `ata::probe`).
pub fn probe_gma950(scan: &crate::pci::Scan, info: &crate::bootinfo::BootInfo) {
    let Some((dev, name)) = GMA950_IDS
        .iter()
        .find_map(|(vendor, device, name)| scan.find(*vendor, *device).map(|d| (d, *name)))
    else {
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
    // inside the first 4 GiB identity map (checked above). Every register read
    // is bounded against the 1 MiB BAR0 window by `mmio_read32`, which refuses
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
        "gma: boot fb tag: base={:#010x} pitch={} {}x{}x{}",
        fb_base,
        fb_pitch,
        fb_w,
        fb_h,
        fb.bpp
    );

    // Self-consistency gate (issue #28 M0): plane base/stride must equal the
    // boot framebuffer aperture, and decoded active/totals must equal the FB
    // geometry. Any disagreement => no GMA_PROBE_OK (fail closed).
    let base_ok = dspbaddr == fb_base;
    let stride_ok = dspbstride == fb_pitch;
    let size_ok = hactive == fb_w && vactive == fb_h;
    // HTOTAL/VTOTAL encode (total-1); compare to the active geometry the boot
    // tag reports (the mode the firmware actually programmed).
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
            "FATAL: gma: plane {:#010x}/{} {}x{} total {}x{} != fb {:#010x}/{} {}x{}",
            dspbaddr,
            dspbstride,
            hactive,
            vactive,
            ht_active,
            vt_active,
            fb_base,
            fb_pitch,
            fb_w,
            fb_h
        );
        return;
    }

    // Consistent: the plane scans the same aperture/stride/geometry the
    // bootloader reported. Marker is minted only on this path.
    serial_println!("GMA_PROBE_OK");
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
        let pass = back == pat;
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
/// map by setting PCD|PWT on the covering 2 MiB PDEs. Returns the number of
/// PDEs updated. No-op (and logged) for ranges outside the identity-mapped
/// 4 GiB or when a PDE is not a present 2 MiB leaf.
///
/// This is the fix for the GMA950 black-screen symptom: the aperture must not
/// be WB-cached, or the display engine reads stale DRAM.
pub fn remap_range_uc(base: PhysAddr, size_bytes: u64) -> usize {
    let start = base.get();
    if size_bytes == 0 {
        serial_println!("display: remap_uc: empty range — skipped");
        return 0;
    }
    let Some(end) = start.checked_add(size_bytes.saturating_sub(1)) else {
        serial_println!("display: remap_uc: range overflow — skipped");
        return 0;
    };
    if end >= (1u64 << 32) {
        serial_println!(
            "display: remap_uc: range {:#x}..{:#x} outside 4 GiB identity map — skipped",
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
            serial_println!("display: remap_uc: no PD for {:#x} — skipped", page);
            break;
        };
        let entry = pd[idx];
        let present = entry & PDE_P != 0;
        let ps = entry & PDE_PS != 0;
        let addr = entry & PDE_ADDR_MASK_2M;
        let old_flags = entry & !PDE_ADDR_MASK_2M;
        if !present || !ps {
            serial_println!(
                "display: remap_uc: PD{}[{}] not a present 2M leaf (entry={:#018x}) — skipped",
                gib,
                idx,
                entry
            );
        } else if addr != page {
            serial_println!(
                "display: remap_uc: PD{}[{}] maps {:#x} not identity {:#x} — skipped",
                gib,
                idx,
                addr,
                page
            );
        } else {
            let new_entry = (entry | PDE_UC) & !(1u64 << 12); // ensure PAT bit (bit 12 for 2M) is 0
            if new_entry != entry {
                pd[idx] = new_entry;
                changed += 1;
                serial_println!(
                    "display: remap_uc: PD{}[{}] {:#x} flags {:#06x}->{:#06x} (UC)",
                    gib,
                    idx,
                    page,
                    old_flags & 0xFFF,
                    (new_entry & !PDE_ADDR_MASK_2M) & 0xFFF
                );
            } else {
                serial_println!(
                    "display: remap_uc: PD{}[{}] {:#x} already UC (flags {:#06x})",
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
        serial_println!("display: remap_uc: {} PDE(s) updated, TLB flushed", changed);
    } else {
        serial_println!("display: remap_uc: no PDE changes needed");
    }
    changed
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
