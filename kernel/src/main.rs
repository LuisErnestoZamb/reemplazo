//! Kernel entry point after the 32→64-bit trampoline in `entry.S`.
//!
//! Flow: init COM1 → validate Multiboot2 magic → range-check + load the
//! boot information through the neutral [`bootinfo`] boundary → reserve every
//! boot-owned range and init the frame allocator (`MEM_OK`) → carve/init the
//! kernel heap and prove it (`ALLOC_OK`) → arm interrupts (IDT, PIC remap,
//! PIT) → prove exception and timer paths → park the CPU. All
//! user/hardware-provided data is treated as untrusted: range-checked against
//! the identity map (the `mbi` crate), parsed by the `multiboot2` crate in
//! **one** adapter (`bootinfo::multiboot2`), `Result`-propagated, no `unwrap`.
//! Everything below that adapter consumes the neutral `BootInfo`.

#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

// The heap exists, so the `alloc` crate's collections are available
// (kernel/src/heap.rs provides the `#[global_allocator]`).
extern crate alloc;

#[macro_use]
mod serial;

mod account;
mod ahci;
mod apps;
mod ata;
mod ata_pci;
mod ath;
mod bigstack;
mod blockcache;
mod bootinfo;
mod e1000;
mod entropy;
mod fs;
mod gfx;
mod git;
mod git_fetch;
mod git_push;
mod git_ssh;
mod git_store;
mod heap;
mod hwdetect;
mod hwtest;
mod idle;
mod idt;
mod install;
mod install_console;
mod keyboard;
mod keyfile;
mod logdisk;
mod memory;
mod mouse;
mod pci;
mod pic;
mod pit;
mod platform;
mod port;
mod power;
mod pstate;
mod rtc;
mod screenshot;
mod second_core;
mod services;
mod setup_console;
mod shell;
mod sky2;
mod ssh;
mod sshd;
mod status_bar;
mod thermal;
mod tls;
mod usb;
mod userland;
mod vga;

// The network chain runs on smoltcp (docs/smoltcp-eval.md — M2):
// e1000 is the phy::Device, the old per-protocol drivers are gone.
#[allow(dead_code)]
// ABI 74–76 (`userland/clip.rs`) wraps set/get/clear; `len`/`is_empty` still have no consumer.
mod clipboard;
mod clock;
mod console;
mod cpu;
mod display;
mod drivers;
mod ehci;
mod fb;
mod netlog;
mod netstack;

use bootinfo::{BootInfo, FramebufferKind, ModuleKind};
use core::panic::PanicInfo;

core::arch::global_asm!(include_str!("entry.S"), options(att_syntax));

/// Multiboot2 module with the command line `sshd`: the hardware
/// bring-up configuration (64 bytes: host seed ‖ authorized key).
/// Copied out of GRUB's memory before the frame allocator exists —
/// module frames are not reserved in the multiboot2 memory map.
const SSHD_MODULE_CAP: usize = 128;
static mut SSHD_MODULE: [u8; SSHD_MODULE_CAP] = [0; SSHD_MODULE_CAP];

fn capture_sshd_module(info: &BootInfo) -> Option<usize> {
    let module = info.modules.find(ModuleKind::Sshd)?;
    let Some((start, end)) = module.loader_bounds() else {
        serial_println!("FATAL: mbi: sshd module range outside the 32-bit loader ABI");
        halt();
    };
    let Ok(len) = mbi::check_module(start, end, SSHD_MODULE_CAP) else {
        serial_println!("FATAL: mbi: sshd module range refused");
        halt();
    };
    let dst = core::ptr::addr_of_mut!(SSHD_MODULE) as *mut u8;
    if let Err(e) = mbi::check_copy(u64::from(start), dst as u64, len as u64) {
        serial_println!("FATAL: mbi: sshd module copy refused: {:?}", e);
        halt();
    }
    // SAFETY: `check_module` proved start != 0, end > start and
    // len <= the destination's length; both addresses are inside
    // the identity map. `check_copy` proved the source and destination
    // ranges disjoint and overflow-free. The destination is this module's
    // single-use static and interrupts are off here.
    unsafe { core::ptr::copy_nonoverlapping(start as *const u8, dst, len) };
    Some(len)
}

/// True when GRUB passed a `demo` module: a hardware demo mode that
/// skips the slirp-only network proofs (their mocks live at 10.0.2.2
/// and do not exist on the real LAN) and runs the userland + shell
/// directly. Intended for Option/C / GRUB demos, never for CI.
fn demo_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::Demo)
}

/// True when GRUB passed a `desktop` module: enter the staged ring-3
/// four-tab desktop directly, with the slirp network ABI registered first.
fn desktop_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::Desktop)
}

/// True when GRUB passed a `shell` module: an unattended interactive
/// bring-up mode. Unlike `demo`, it does **not** hand the CPU to a user
/// ELF, so the prompt stays usable and the built-in keyboard can be
/// exercised on real hardware.
fn shell_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::Shell)
}

/// True when GRUB passed a `tabshell` module: enter the Fase-1 ring-3 tab
/// shell directly. No NIC is required — the shell makes no network call.
fn tabshell_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::TabShell)
}

/// True when GRUB passed a `wm` module: run the kernel-owned pixel/window
/// proof before any internet-dependent proofs. The module's bytes are unused;
/// its exact command line is the opt-in flag, like `desktop` and `shell`.
fn wm_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::Wm)
}

/// True when GRUB passed a `production` module: boot the existing local shell
/// without the QEMU-only installer, outbound-network, or application proofs.
/// The module's bytes are unused; its exact command line is the opt-in flag.
fn production_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::Production)
}

/// True when GRUB passed an `install` module: boot the F0 netinstall path
/// directly (no smoke-proof gauntlet). The module's bytes are unused; its
/// exact command line is the opt-in flag, like `production`/`demo`.
fn install_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::Install)
}

/// True when GRUB passed a `q35` module: boot the q35 chipset test path
/// with AHCI disk staging for the hello ELF.
fn q35_mode(info: &BootInfo) -> bool {
    info.modules.contains(ModuleKind::Q35)
}

/// Called from `entry.S` with System V AMD64 args.
///
/// # Safety
/// `mbi_addr` must be the physical address GRUB passed in EBX (boot-time
/// contract from `entry.S`); it is dereferenced only after the range checks
/// below, and the identity map covers the first 4 GiB.
#[unsafe(no_mangle)]
pub extern "C" fn kernel_main(magic: u32, mbi_addr: u64) -> ! {
    serial::SerialPort::COM1.init();
    guard::arm();
    // GRUB i386-pc leaves text mode at 0xb8000 (80×25, pitch 160):
    // mirror every console line there from the very first print — the
    // MacBook exposes no serial port. The multiboot tag re-checks this
    // (`vga::sync`) as soon as the boot information is parsed.
    vga::init(0xB8000, 80, 25, 160);
    // Earliest possible CMOS trace: before the IDT/GDT changes and the
    // whole boot chain. If a hardware boot resets with trace 0x01, the
    // fault happened before kernel_main (entry.S/paging/mbi).
    crate::rtc::trace(0x01);
    crate::logdisk::early(0x11); // kernel_main entered
    serial_println!("reemplazo kernel: long mode, multiboot2 handoff");
    init_logger();

    if magic != 0x36d76289 {
        serial_println!("FATAL: bad multiboot2 magic {:#010x}", magic);
        halt();
    }

    // PORT-1: the Multiboot2 adapter is the only place that sees loader tags.
    // It validates the handoff and every boot-owned range; everything below
    // consumes the neutral `BootInfo`.
    let boot = match bootinfo::multiboot2::load(mbi_addr) {
        Ok(info) => info,
        Err(e) => {
            serial_println!("FATAL: bad multiboot2 info: {:?}", e);
            halt();
        }
    };
    report_boot_info(&boot);
    sync_vga(&boot);
    // I1b: copy the installer's multiboot2 modules (GRUB's
    // boot.img+core.img and the kernel payload) out of GRUB's
    // memory **before** the frame allocator exists — module
    // frames are not reserved in the multiboot2 memory map, so
    // they would otherwise be reused by the heap (see
    // `install::capture_modules`). Silent when a boot carries no
    // modules (the installed system's own boot).
    let payloads = crate::install::capture_modules(&boot);
    // Hardware bring-up: an `sshd` module turns this boot into
    // the network-only service mode (see `crate::hwtest`).
    // Copied before the frame allocator for the same reason as
    // the installer payloads.
    let sshd_len = capture_sshd_module(&boot);
    let install = install_mode(&boot);
    let demo = demo_mode(&boot);
    let desktop = desktop_mode(&boot);
    let shell = shell_mode(&boot);
    let tabshell = tabshell_mode(&boot);
    let wm = wm_mode(&boot);
    let production = production_mode(&boot);
    let q35 = q35_mode(&boot);
    if install {
        serial_println!("netinstall: mode=flag");
    }
    // U1: capture the userland ELF module before the frame
    // allocator exists — GRUB module frames are not in the MBI
    // memory map (same reason as the sshd/payload modules).
    crate::userland::module::capture_hello(&boot);
    // Every boot-owned range (loader data, kernel image, modules) is reserved
    // here, before the first frame can be handed out.
    memory::init(&boot);
    memory::selftest(&boot); // MEM_OK
    heap::init(); // carve a contiguous run, init the global heap
    heap::prove_alloc(); // ALLOC_OK — before the network chain

    crate::rtc::trace(0x02); // MBI + memory + heap OK, about to arm IDT
    crate::logdisk::early(0x12); // MBI + memory + heap OK
    arm_interrupts();
    crate::rtc::trace(0x03); // IDT/GDT/PIT armed
    crate::logdisk::early(0x13); // IDT/GDT/PIT armed
    // CPU power management (the fan fix): probe SpeedStep after the IDT is
    // armed -- the probe's #GP on a CPU without IA32_PERF_CTL is resumed by the
    // guarded-window fixup -- then let the park path clamp the multiplier.
    // Fail-soft: a missing MSR or firmware-disabled EIST only logs.
    crate::pstate::init(memory::free_low_page(&boot));
    // Thermal telemetry (the fan evidence): the DTS MSR and the Apple SMC's
    // fan tachometer. Same fail-soft contract -- the bar renders `--` when a
    // source did not answer.
    crate::thermal::init();
    // Userland boundary (GDT6/TSS + int 0x80 gate already installed by
    // entry.S/idt.rs): register the syscall and scheduler callbacks.
    crate::userland::install_hooks();
    report_rtc(); // pure port I/O: no PCI needed, and RTC_OK precedes PCI_OK
    let scan = crate::pci::scan();
    crate::pci::selftest(scan);
    // Display bring-up (2026-12-17 hardware finding): the firmware leaves
    // pipe B with the previous OS's 1280x800 timing and plane B unprogrammed
    // while the Multiboot2 tag reports the 1024x768 framebuffer GRUB's VBE
    // setup used. The kernel first modesets pipe B + plane B to the panel's
    // native mode, or to the tag's if that fails, via the gma950 crate's
    // transactional modeset — fail-closed: any refusal or readback mismatch
    // rolls back to firmware state. Prints nothing when no GMA950 exists
    // (QEMU), so existing smoke chains stay byte-identical.
    let mut boot = boot;
    if let Some(scanned_out) = crate::display::modeset_to_boot_framebuffer(scan, &boot) {
        let resized = boot
            .framebuffer
            .is_none_or(|tag| (tag.width, tag.height) != (scanned_out.width, scanned_out.height));
        boot.framebuffer = Some(scanned_out);
        if resized {
            // The panel's native mode replaced the boot tag's: every later
            // reader of the screen size goes through `fb`.
            fb::init(&boot, &scanned_out);
        }
    }
    // M0 (issue #28): read-only GMA950 probe. NO GPU register writes — the
    // modeset above and the backlight keys are the only write paths. Prints GMA_PROBE_OK only when
    // plane base/stride/geometry match the boot framebuffer tag; prints
    // nothing when no GMA950 is present (QEMU), so existing smoke chains
    // stay byte-identical.
    crate::display::probe_gma950(scan, &boot);
    crate::display::init_backlight(scan);
    crate::display::combine_framebuffer_writes(scan);
    // USB HID keyboard milestone (USB_KBD_OK, between PCI_OK and
    // E1000_OK): probe the UHCI companion(s), enumerate and configure
    // the boot keyboard, prove one live interrupt-IN poll. Prints
    // nothing at all when no UHCI exists (the QEMU default before
    // xtask added `-usb -device usb-kbd` — the marker chain there is
    // untouched); `FATAL: usb:` + halt when one is present but broken.
    crate::usb::init(scan);
    crate::logdisk::early(0x14); // PCI scan + USB done
    // Installer milestone BLK_OK: prints only when a drive on the legacy
    // primary channel answers IDENTIFY *and* LBA0 carries the installer
    // magic — the main smoke has no disk, so its marker chain is untouched.
    // FS1's FAT_OK stacks on it: mount the volume and read /README.TXT
    // back, byte for byte. FS2's FS_WRITE_OK then writes /RESULT.TXT,
    // re-mounts from scratch and reads it back (plus a README re-check).
    // No drive → `prove` never runs and nothing at all is printed (the
    // diskless neutrality the main smoke requires).
    // The source disk (FS1/FS2's `disk.img`): probed once per transport,
    // kept for the offline proof *and* the network installer at the end
    // of the boot chain (I2 needs the NIC, which is not up yet here).
    // Production has no installer-source fixture requirement: do not even
    // probe for the smoke-only source/target markers. Every pre-existing
    // branch keeps the original fail-closed probe and marker behavior.
    let ide_drive = if production {
        None
    } else {
        crate::ata::probe() // BLK_OK — legacy primary channel
    };
    // AHCI milestone: the same probe on the SATA controller (PCI class
    // 01h/06h/01h). Prints `AHCI_OK` only when an AHCI-attached disk
    // carries the installer magic; silent with no controller (the main
    // smoke) or no marked disk. It is also the fallback source below.
    let ahci_drive = if production {
        None
    } else {
        crate::ahci::probe(scan) // AHCI_OK — SATA/AHCI port
    };
    // The block layer both drivers sit behind (`ata::Disk`): IDE first,
    // byte-identical to the pre-AHCI history; AHCI only when the legacy
    // channel found nothing (the smoke-install VM has both, so its
    // FS/GPT/install proofs keep running on the IDE disk as before).
    // S5's key files are read **here**, before the IDE drive is moved
    // into that enum: a disk carrying a host key seed + authorized_keys
    // turns this boot into an sshd, one carrying only a client seed
    // makes it run the two-VM probe client. Both reads are silent when
    // the files are absent — the installer smoke's disk (README only)
    // and the diskless `smoke` are completely neutral. The keys live on
    // the **IDE** volume (`smoke-ssh` attaches no AHCI disk), so this
    // read stays on the IDE driver.
    //
    // The read must **not** depend on the installer's source magic: the
    // SSH lane's volumes are ordinary volumes (a real MacBook's boot
    // disk has no marker either), and marking them would make the
    // kernel run the installer's git checkout/store/push proofs on both
    // of the lane's VMs — two 1.8 MB pushes against one serial mock.
    // So: the magic-filtered probe first (the install lane's source
    // disk holds no key files, hence silence), then the IDE units
    // without the filter. `ata::list` prints nothing.
    let mut sshd_config = None;
    let mut probe_seed = None;
    // G7: the real SSH push's opt-in (key + repository path on the
    // source volume). Read from **the installer source drive** — the
    // same disk the checkout/store proofs write `.git` to, so a push
    // config always implies the store exists, and every other lane's
    // volumes (no `PUSH.CFG`) stay silent and keep the mock push.
    let mut push_config = None;
    if !production {
        if let Some(drive) = ide_drive.as_ref() {
            sshd_config = crate::keyfile::server_config(drive);
            if sshd_config.is_none() {
                probe_seed = crate::keyfile::client_seed(drive);
            }
            push_config = crate::keyfile::push_config(drive);
        }
        // The SSH lane's volumes are **ordinary** volumes: they carry the
        // key files, not the installer's source magic, so the key read
        // must not depend on `ata::probe`'s magic filter. Scan the IDE
        // units without the filter (the install lane's volumes hold no
        // key files, so that scan is silent there).
        if sshd_config.is_none() && probe_seed.is_none() {
            for drive in crate::ata::list().into_iter().flatten() {
                sshd_config = crate::keyfile::server_config(&drive);
                if sshd_config.is_none() {
                    probe_seed = crate::keyfile::client_seed(&drive);
                }
                if sshd_config.is_some() || probe_seed.is_some() {
                    break;
                }
            }
        }
    }
    let source_disk = ide_drive
        .map(ata::Disk::Ide)
        .or_else(|| ahci_drive.map(ata::Disk::ahci));
    // Persistent bring-up log: the driver stays in ring 0 (no IOMMU on
    // the ICH7), but the formatting/viewing application is userland.
    // Logging is inert unless the disk region was explicitly provisioned.
    // The installer's `probe` above only returns a disk whose LBA0 has
    // the *installer* magic — the MacBook has GRUB there, so that probe
    // finds nothing. For the log we therefore probe by the LOG header
    // instead: `ahci::list`/`ata::list` don't filter on LBA0. The owner
    // stays alive in this stack frame for the whole boot (logdisk only
    // borrows it).
    let mut log_disk_owner: Option<ata::Disk> = None;
    if let Some(disk) = source_disk.as_ref()
        && crate::logdisk::init(disk)
    {
        crate::logdisk::log(0x15, b"disk probed");
    }
    if source_disk.is_none() && !crate::logdisk::enabled() {
        let ahci_disks = crate::ahci::list(scan);
        let ide_disks = crate::ata::list();
        crate::logdisk::note_disks(
            ahci_disks.len() as u32,
            ide_disks.iter().filter(|d| d.is_some()).count() as u32,
        );
        for disk in ahci_disks {
            // In its final place first: the log keeps a pointer to it.
            if crate::logdisk::init(log_disk_owner.insert(ata::Disk::ahci(disk))) {
                crate::logdisk::log(0x16, b"log disk (ahci)");
                break;
            }
        }
        if !crate::logdisk::enabled() {
            for drive in ide_disks.into_iter().flatten() {
                if crate::logdisk::init(log_disk_owner.insert(ata::Disk::Ide(drive))) {
                    crate::logdisk::log(0x17, b"log disk (ide)");
                    break;
                }
            }
        }
        // The MacBook's disk controller is in IDE mode with its own ports, so
        // neither the AHCI nor the ISA probe sees its disk.
        if !crate::logdisk::enabled() {
            for disk in crate::ata_pci::probe_all(scan) {
                if crate::logdisk::init(log_disk_owner.insert(ata::Disk::PciIde(disk))) {
                    crate::logdisk::log(0x18, b"log disk (pci-ide)");
                    break;
                }
            }
        }
    }
    let _ = &log_disk_owner; // keep the borrow alive until kernel_main ends

    // Optional drivers for the devices the first inventory tagged as
    // missing. They run before the inventory so a successful bring-up
    // removes the NEEDS_DRIVER tag. All are silent on QEMU.
    crate::drivers::init(scan);

    // Hardware inventory: every PCI function plus the non-PCI platform
    // devices, with a NEEDS_DRIVER tag for anything this OS cannot yet
    // drive. Runs right after the log is bound so the records survive
    // a reset even on a machine with no serial port.
    crate::hwdetect::run(scan);

    // The install target is probed **once, here** — before either
    // proof runs: the first install rewrites LBA0 (the protective
    // MBR), which is where the `reemplazo-target-v1` wipe marker
    // lives, so re-probing after `INST_OK` could never find it again.
    // No source → never probed; no marked target → `None`, zero
    // output (the diskless/single-disk neutrality both proofs keep).
    // The target is looked for on the *same* transport as the source:
    // a marked disk on the other controller is not silently picked up.
    let target_disk = match source_disk.as_ref() {
        Some(ata::Disk::Ide(drive)) => crate::ata::probe_target(drive.unit()).map(ata::Disk::Ide),
        Some(ata::Disk::Ahci(disk)) => {
            crate::ahci::probe_target(scan, Some(disk.port())).map(ata::Disk::ahci)
        }
        // The boot proofs never take their source from there.
        Some(ata::Disk::PciIde(_)) | None => None,
    };
    // F0 netinstall mode skips the smoke-proof gauntlet (fs/install proofs
    // are not the install path; the install is done explicitly below). So does
    // the desktop, whose ISO is for people: the proofs write without asking.
    if !install
        && !desktop
        && let Some(disk) = source_disk.as_ref()
    {
        crate::fs::prove(disk); // FAT_OK + FS_WRITE_OK — or `FATAL: fs:` + halt
        // Installer I1 (docs/installer.md §8.3): GPT + format p2 +
        // payload copy + byte-exact re-read → INST_OK. Silent when no
        // *marked* target disk is attached (single-disk and diskless
        // boots print nothing extra); with one, every failure is
        // `FATAL: install:` + halt.
        crate::install::prove(disk, target_disk.as_ref(), &payloads);
    }

    // S5 (docs/git-ssh-deps.md §B.4 row S5): the two key-file reads ran
    // above, before the IDE drive entered the block enum.

    if let Some(secret_len) = sshd_len {
        // SAFETY: `SSHD_MODULE` is written once by `capture_sshd_module` before
        // the allocator exists; single core, read-only here, `secret_len` is its
        // initialized length.
        let raw = unsafe {
            core::slice::from_raw_parts(core::ptr::addr_of!(SSHD_MODULE) as *const u8, secret_len)
        };
        entropy::mix_secret(raw);
    }
    // QEMU's e1000 first (byte-identical history: on a machine with
    // an e1000 the sky2 probe never even runs), then the MacBook's
    // sky2 — `sky2::init` prints nothing when the device is absent.
    let nic = crate::e1000::init(scan)
        .map(netstack::Nic::e1000)
        .or_else(|| crate::sky2::init(scan).map(netstack::Nic::sky2));
    if let Some(nic) = nic.as_ref() {
        crate::drivers::nic_is_up(nic.kind());
    }
    let mut stack = nic.map(|dev| {
        // Two draws: smoltcp's random_seed feeds its sPCG32 (TCP ISNs,
        // source ports, DHCP xids) — R1, non-negotiable
        // (docs/smoltcp-eval.md §5).
        let seed = (u64::from(crate::entropy::boot_entropy()) << 32)
            | u64::from(crate::entropy::boot_entropy());
        netstack::Stack::new(dev, seed)
    });

    if install {
        // F0 netinstall (packet 51): focused install path, no smoke-proof
        // gauntlet. NETINSTALL_MODE_OK proves the flag branch ran.
        serial_println!("NETINSTALL_MODE_OK");
        match stack.as_mut() {
            Some(stack) => {
                // Bring up the network (slirp static for QEMU e1000; static
                // hwtest address otherwise). netinstall_run fetches from the
                // slirp gateway by IP (the mock/lab path).
                if stack.dev.kind() == "e1000" {
                    stack.set_static_ipv4();
                } else {
                    stack.set_static_ipv4_at(hwtest::ADDR, hwtest::PREFIX, hwtest::GW);
                }
                serial_println!("netinstall: dhcp=ok (static)");
                crate::install::netinstall_flag_boot(stack, &payloads, scan);
            }
            None => {
                serial_println!("netinstall: target=none");
                serial_println!("FATAL: netinstall: no NIC/stack available");
                crate::power::wait_ms(5_000);
                crate::power::reboot();
            }
        }
    }

    if production {
        // PORT-0's local-only lane: the supported NIC is still required by
        // the existing shell API, but no IP address is assigned and no DHCP
        // request, DNS query, or outbound connection is issued. Skip every SSH/
        // user/application proof and reuse the bare shell rather than cloning it.
        let profile = platform::BootProfile::LocalProduction.definition();
        serial_println!(
            "platform: {} — {}, {}, {}",
            profile.name,
            profile.machine.as_str(),
            profile.firmware.as_str(),
            profile.architecture.as_str()
        );
        serial_println!(
            "platform: optional boot services skipped: outbound network, application mocks, installer fixtures"
        );
        shell::arm_watchdog(600_000);
        match stack.as_mut() {
            Some(stack) => shell::run_bare(stack, &payloads),
            None => {
                serial_println!("FATAL: production mode needs a NIC for its local shell stack");
                crate::power::wait_ms(5_000);
                crate::power::reboot();
            }
        }
    }

    if q35 {
        // PORT-5: q35 chipset test lane.
        // q35 uses ICH9 AHCI (not ICH7) and has no USB keyboard in early boot.
        // Marker order: BOOT_OK → VGA_OK → FB_OK → MEM_OK → ALLOC_OK → RTC_OK → PCI_OK
        // → AHCI_OK → FAT_OK → FS_WRITE_OK → E1000_OK → platform: q35-smoke
        // → INT_OK → SHELL_OK → Q35_SHELL_OK
        // Note: E1000_OK is printed by e1000::init() earlier in main.rs.
        // AHCI_OK / FAT_OK / FS_WRITE_OK also already printed above: the
        // main flow's `ahci::probe` (the q35 disk carries the installer
        // magic) and `fs::prove` ran before e1000 init, so this branch
        // must not probe or prove again — a second AHCI sweep re-pays the
        // empty-port COMRESET cost on every implemented port.
        //
        // `run_bare`, not `run`: `shell::run`'s ring-3 boot proof ends
        // in the no-parent fault refusal (`USER_FAULT_NOPARENT` +
        // `crate::halt()`, issue #29), so a staged user ELF's demo would
        // halt the kernel before the prompt — and therefore the lane's
        // typed i8042 echo — could ever be reached. The ring-3 proof is
        // `smoke-user`'s (same CPU, i440fx); this lane's unique value is
        // the chipset + i8042 path.
        //
        // No `shell::arm_watchdog` here, on purpose: by `shell.rs`'s
        // contract the reset deadline stays zero for QEMU and every boot
        // proof; the lane's external timeout (`Q35_TIMEOUT`) is the bound.
        let profile = platform::BootProfile::Q35Smoke.definition();
        serial_println!("platform: {}", profile.name);

        // Prints INT_OK.
        test_interrupts();

        if let Some(stack) = stack.as_mut() {
            stack.set_static_ipv4();

            // shell::run_bare prints SHELL_OK and parks at the prompt;
            // the lane types `echo Q35_SHELL_OK` over the i8042 path.
            shell::run_bare(stack, &payloads)
        } else {
            serial_println!("FATAL: q35 mode needs a NIC for its local shell stack");
            crate::power::wait_ms(5_000);
            crate::power::reboot()
        }
    }

    // Hardware bring-up mode: an `sshd` module means "serve sshd on
    // the real LAN instead of running the smoke chain" — the only
    // observability channel this machine has (no serial port).
    // A boot carrying **both** flags is the combined tab-shell mode
    // (packet 46): the shell wins and owns the services pump, so this
    // branch is tabshell-exclusive.
    if let Some(len) = sshd_len
        && !tabshell
    {
        // Black-screen diagnosis (MacBook2,1 GMA950): dump MTRR/PAT/PCI-BAR
        // state and run an aperture readback test. The output lands in the
        // netlog ring (captured from the first serial line) so the next
        // hardware cycle answers the cache-vs-pipeline question over TCP.
        crate::display::log_boot_diagnostics(scan);
        // SAFETY: `SSHD_MODULE` is written once by
        // `capture_sshd_module` before the allocator exists; single
        // core, interrupts still off during capture, read-only here.
        let raw = unsafe {
            core::slice::from_raw_parts(core::ptr::addr_of!(SSHD_MODULE) as *const u8, len)
        };
        match crate::keyfile::module_config(raw) {
            Some(cfg) => match stack.as_mut() {
                Some(stack) => crate::hwtest::run(stack, &cfg), // never returns
                None => crate::hwtest::no_nic(),                // never returns
            },
            None => {
                serial_println!("FATAL: hw: sshd module is malformed (want 64 bytes)");
                halt();
            }
        }
    }

    if wm {
        // Dedicated kernel-owned pixel/window proof. This is deliberately
        // before the internet chain: WM_OK needs only the already validated
        // Multiboot2 framebuffer, real polled input and full-frame readback.
        // With no `wm` module this entire path (including mouse init) is absent.
        serial_println!("hw: wm mode — kernel framebuffer + compositor proof");
        keyboard::init();
        mouse::init();
        match gfx::wm::boot_proof() {
            Ok(stats) => {
                serial_println!(
                    "wm: returned ({:?}), queued drops={}, packet drops={}",
                    stats.reason,
                    stats.queued_drops,
                    stats.mouse_packet_drops
                );
                // A successful WM proof leaves the compositor installed. Reusing
                // it here performs no compositor mutation or framebuffer write;
                // any other outcome is a one-shot-state invariant violation.
                match crate::userland::load::install_user_compositor() {
                    outcome @ crate::userland::load::UserCompositorInstall::AlreadyInstalled => {
                        crate::userland::load::report_user_compositor(outcome);
                    }
                    other => {
                        serial_println!(
                            "FATAL: gfx: ring-3 compositor was not already installed after the wm proof: {:?}",
                            other
                        );
                        halt();
                    }
                }
            }
            Err(error) => serial_println!("wm: proof refused/failed: {:?}", error),
        }
        // A bounded proof returns to the ordinary interactive idle state.
        // Use run_bare so a coincidentally staged user ELF cannot replace the
        // just-tested kernel path. The normal shell re-enables the text mirror.
        match stack.as_mut() {
            Some(stack) => {
                stack.set_static_ipv4();
                shell::run_bare(stack, &payloads)
            }
            None => halt(),
        }
    }

    if shell {
        // Interactive hardware bring-up: a real prompt on the VGA, fed
        // by the UHCI keyboard, with the 10-minute self-reset so an
        // unanswered prompt cannot strand the machine.
        if let Some(stack) = stack.as_mut() {
            stack.set_static_ipv4_at(hwtest::ADDR, hwtest::PREFIX, hwtest::GW);
        }
        serial_println!("hw: interactive shell — type help, apps or edit");
        crate::logdisk::log(0xA8, b"shell mode entered");
        shell::arm_watchdog(600_000);
        match stack.as_mut() {
            Some(stack) => shell::run_bare(stack, &payloads),
            None => {
                serial_println!("FATAL: shell mode needs a NIC for its stack");
                crate::power::wait_ms(5_000);
                crate::power::reboot();
            }
        }
    }

    if boot.modules.contains(ModuleKind::Setup) {
        // Before the desktop, so that no program has a disk in use.
        keyboard::init();
        install_console::run(&payloads);
    }

    if desktop {
        crate::userland::storage::mount(ata::inventory(scan));
        // The user ISO and the installed system: skip the internet-only boot
        // proofs and hand the network stack to the real user-desktop ELF. Local test
        // fixtures use IP literals, so no DNS/TLS whitelist changes are needed.
        serial_println!("hw: desktop mode — entering ring-3 user-desktop");
        // Without a supported NIC nothing is registered, and every network
        // call from ring 3 fails while the rest of the desktop works.
        if let Some(stack) = stack.as_mut() {
            crate::userland::net::register(stack);
            crate::userland::socket::register(stack);
            stack.use_dhcp();
        } else {
            serial_println!("hw: desktop: no supported NIC — running without a network");
        }
        keyboard::init();
        if !gfx::available() {
            serial_println!("hw: desktop: no graphics screen it fits on — setup console");
            crate::logdisk::log(0xAB, b"setup console: no graphics screen for the desktop");
            if fb::framebuffer().is_none()
                && boot
                    .framebuffer
                    .is_some_and(|tag| tag.kind != FramebufferKind::Text)
            {
                // The adapter is in a graphics mode `fb` cannot draw in, where
                // text cells do not show either. Leave the reason on record.
                serial_println!("hw: desktop: the console is NOT visible in this graphics mode");
                crate::logdisk::log(0xAC, b"setup console: not visible in this graphics mode");
            }
            setup_console::run(stack.as_mut());
        }
        // Packet 52 I2: the desktop uses the same pointer bring-up as the tab
        // shell. USB HID boot-pointer reports cover the MacBook trackpad; the
        // i8042 AUX path covers an external PS/2 mouse. Both are soft failures:
        // a pointer-less machine still reaches the keyboard-only desktop.
        mouse::init();
        if !mouse::available() && !usb::pointer_available() {
            serial_println!("DESKTOP_MOUSE_UNAVAILABLE");
        }
        // Packet 52 B2: the desktop owns the whole panel — a mirrored console
        // band would repaint the top half over the compositor's frame (the
        // "media pantalla" the operator photographed). `boot_proof(false)`
        // keeps the mirror off at ring-3 entry, so `console_band_rows()` is
        // `None` and the compositor paints the full frame; the VGA cell
        // stream itself stays live in RAM for the lane's text readbacks.
        fb::disable_mirror();
        // With the required module present this never returns here.
        crate::userland::sched::reboot_on_exit();
        crate::userland::boot_proof(false);
        serial_println!("FATAL: desktop: user-desktop module missing");
        halt();
    }

    if tabshell {
        // Fase-1 tab shell (D-40/D-44): a ring-3 process owns the console and
        // the compositor, draws the tab bar and the Home tab, and hosts the
        // app tabs it spawns itself. **No NIC is required** — the shell makes
        // no network call, so this branch precedes the whole network chain
        // and only depends on the paths already proved by BOOT_OK..E1000_OK.
        serial_println!("hw: tabshell mode — entering ring-3 tab shell");
        keyboard::init();
        // F1.5 (D-49): the built-in pointer. The USB HID boot-pointer driver
        // (the MacBook's trackpad path, F1.5b) is already enumerated by
        // `usb::init` during the boot chain; the i8042 AUX bring-up is the
        // secondary path for external PS/2 mice. Both are soft failures — no
        // pointer input must never block the keyboard-only boot.
        mouse::init();
        if !mouse::available() && !usb::pointer_available() {
            serial_println!("TABSHELL_MOUSE_UNAVAILABLE");
        }
        // Combined mode (packet 46): the same boot carrying the 64-byte
        // `sshd` module turns the shell into the remote console — static
        // address, sshd/netlog listeners, lazy DHCP and the service pump
        // that runs from `sys_yield`. Every failure here is one serial line,
        // never a halt: the keyboard-only shell is the fallback.
        if let Some(len) = sshd_len {
            // SAFETY: `SSHD_MODULE` is written once by
            // `capture_sshd_module` before the allocator exists; single
            // core, interrupts still off during capture, read-only here.
            let raw = unsafe {
                core::slice::from_raw_parts(core::ptr::addr_of!(SSHD_MODULE) as *const u8, len)
            };
            match crate::keyfile::module_config(raw) {
                Some(cfg) => match stack.as_mut() {
                    Some(stack) => crate::services::arm(stack, cfg),
                    None => serial_println!(
                        "hw: tabshell: no NIC — network services stay off (keyboard-only shell)"
                    ),
                },
                None => serial_println!(
                    "hw: tabshell: sshd module malformed (want 64 bytes) — network services stay off"
                ),
            }
        }
        // The framebuffer mirror and the compositor are installed here, and
        // console ownership transfers to the spawned shell (load.rs). The
        // mirror stays on: the tabshell's scene keeps the console band.
        crate::userland::sched::reboot_on_exit();
        crate::userland::boot_proof(true);
        serial_println!("FATAL: tabshell: tab-shell module missing");
        halt();
    }

    if demo {
        // Hardware demo: the slirp mocks (10.0.2.2:8099) do not exist on
        // the real LAN, so skip the network proofs and run the staged
        // userland ELF + the interactive shell directly. Still bring up a
        // static address + netlog so a remote operator can watch the
        // markers over TCP (the MacBook has no serial port).
        if let Some(stack) = stack.as_mut() {
            stack.set_static_ipv4_at(hwtest::ADDR, hwtest::PREFIX, hwtest::GW);
            // No netlog in demo mode: with no boot network chain there is
            // no safe place to pump the stack (extra polls corrupt the
            // mock-backed proofs). Use the VGA/serial on hardware and
            // `cargo xtask demo` for a full serial capture in QEMU.
            let _ = stack;
        }
        serial_println!("hw: demo mode — userland + shell, no network proofs");
        crate::rtc::trace(0xA1); // demo entered
        crate::logdisk::log(0xA1, b"demo entered");
        crate::logdisk::log(
            if stack.is_some() { 0xA4 } else { 0xA5 },
            if stack.is_some() {
                b"nic up"
            } else {
                b"no nic"
            },
        );
        crate::userland::boot_proof(true);
        crate::rtc::trace(0xA2); // ELF mapped and user process ran
        crate::logdisk::log(0xA2, b"user process ran");
        match stack.as_mut() {
            Some(stack) => shell::run(stack, &payloads),
            None => halt(),
        }
    }

    // D-57 increment 2: a boot carrying the `sshd3` ELF hands the whole
    // network stack to the ring-3 sshd and never resumes this chain. The
    // ring-0 sshd is deliberately not armed on such a boot (the stack has one
    // server socket), so the two services cannot race, and a broken ring-3
    // path cannot pass by silently falling back to the ring-0 one. Bounded to
    // this module's presence: every other lane is byte-identical.
    if crate::userland::module::sshd3_bytes().is_some() {
        match stack.as_mut() {
            Some(stack) => {
                serial_println!("sshd3: ring-3 sshd mode — handing the stack to CPL3");
                crate::sshd::ring3_boot(stack, sshd_config.as_ref())
            }
            None => {
                serial_println!("FATAL: sshd3: the ring-3 sshd needs a NIC for its stack");
                halt();
            }
        }
    }

    if let Some(stack) = stack.as_mut() {
        // Hito 5: expose the live network stack to user processes via
        // the syscall boundary (opaque handles only).
        crate::userland::net::register(stack);
        // Socket syscalls are registered separately for server-mode.
        // In combined mode (sshd_config), the ring-0 sshd owns the listen_handle
        // and ring-3 processes cannot bind to the same port.
        stack.set_static_ipv4();
        stack.prove_ping(); // NET_OK (ARP sniff) + PING_OK
        stack.wait_lease(); // DHCP_OK — slirp values asserted
        // S5: arm the server before the long DNS/TLS/git chain. The
        // client dials at the mirror position after its own chain, and
        // phase alignment alone is not synchronisation: without an early
        // listener an early SYN is RST'd before `serve_once` can run.
        // The listener's 300 s idle timeout preserves an accepted but
        // not-yet-served connection across the chain. No server config
        // means no listener, no line, and no marker (plain-smoke
        // neutrality). A failure is retried by `serve_once` below.
        if sshd_config.is_some() && !crate::sshd::listen(stack) {
            serial_println!("sshd: early listen failed; the accept window will retry");
        }
        // git's host, per AGENTS.md.
        let Some(github_ip) = stack.resolve("github.com") else {
            serial_println!(
                "FATAL: dns: no answer for github.com (internet up? server reachable?)"
            );
            halt();
        };
        serial_println!("DNS_OK"); // machine-checked by `cargo xtask smoke`
        stack.plain_get_smoke(github_ip, "github.com"); // TCP_OK
        tls::https_smoke(stack, github_ip, "github.com"); // TLS_OK + HTTP_OK
        let head = git::ls_remote(stack, github_ip); // GIT_LSREMOTE_OK
        // G3: the same repo, a second TLS connection: v0 upload-pack
        // want/deepen=1/done → raw pack → `git-pack` decode + tree
        // walk (GIT_FETCH_OK), then — only with a disk attached — the
        // FAT16 checkout + re-mount read-back (GIT_CHECKOUT_OK).
        git_fetch::fetch(stack, github_ip, head, source_disk.as_ref());
        // G6 push (docs/git-ssh-deps.md §A.4): only with an IDE
        // source disk — the push sends the local commit G5 wrote into
        // `.git` (its trees and blobs, read back from the volume), so
        // without a store there is nothing to push and the diskless
        // `smoke` stays exactly 30 markers. Runs **after** `fetch`
        // returns, so the decoded fetch pack is already dropped (peak
        // heap is the push pack + one object). Prints GIT_PUSH_OK only
        // after the mock's `unpack ok` / `ok refs/heads/main` report;
        // every violation is `FATAL: git: push:` + halt. (`git_push`
        // takes the IDE `Drive` — an AHCI-only source skips the store
        // and the push, the documented S5/G-store limitation.)
        //
        // G7 (additive): with a push config on that disk the same
        // store goes out over **SSH to github.com** instead
        // (`git_ssh::receive_pack`, markers GIT_SSH_DIAL_OK …
        // GIT_SSH_REPORT_OK) — the mock path runs only when no config
        // is present, exactly like every other opt-in in this file.
        if let Some(cfg) = push_config.as_ref() {
            let Some(drive) = source_disk.as_ref().and_then(ata::Disk::ide) else {
                serial_println!("FATAL: git: push: SSH push configured without an IDE source disk");
                halt();
            };
            crate::ssh::receive_pack(stack, github_ip, cfg, drive); // GIT_SSH_* …
        } else if let Some(drive) = source_disk.as_ref().and_then(ata::Disk::ide) {
            crate::git_push::push(stack, drive); // GIT_PUSH_OK
        }
        ssh::kex_smoke(stack, github_ip); // SSH_KEXINIT_OK + SSH_KEX_OK
        // S5: serve at the mirror position of the client's dial, but
        // preserve the listener (and possibly established connection)
        // armed above. Window 0 never re-listens; later windows re-arm
        // only after the preceding session closed. `serve_once` also
        // remains self-sufficient for hardware bring-up, which calls it
        // without the early `listen` step.
        if let Some(cfg) = sshd_config.as_ref() {
            crate::sshd::serve_once(stack, cfg); // SSHD_KEXINIT_OK … SSHD_INTEROP_OK
        }
        // S5: the client VM's half of the two-VM proof — connect to the
        // peer sshd through slirp → hostfwd, authenticate, exec.
        if let Some(seed) = probe_seed {
            ssh::probe_server(stack, seed); // SSHD_OK + SSHD_EXEC_OK
        }
    }

    test_interrupts();

    // A1 screen layer: render + read back the first full-screen frame
    // (TUI_OK — between INT_OK and SHELL_OK), then hand a clean text
    // screen to the shell. Serial output is untouched.
    apps::tui::boot_proof();

    // A2 editor: scripted insert/newline/delete/undo/redo proof, frame
    // read back from 0xb8000 (EDITOR_OK — between TUI_OK and SHELL_OK),
    // then another clean text screen for the shell.
    apps::editor::boot_proof();

    // A3 AI chat: one plain-HTTP POST exchange against xtask's mock
    // (10.0.2.2:8099 via slirp), JSON parsed with aiwire, the reply
    // rendered in the chat pane and read back from 0xb8000
    // (AI_CHAT_OK — between EDITOR_OK and SHELL_OK), then another
    // clean text screen for the shell. Like the TLS/git/SSH phases it
    // needs the network stack; without one it is skipped (and the
    // smoke, which always has a NIC, fails on the missing marker).
    if let Some(stack) = stack.as_mut() {
        apps::ai::boot_proof(stack);
    }

    // A5 editor ↔ AI (the "opencode-like" moment): seed the retained
    // editor document, quote its cursor line into one mock exchange
    // (10.0.2.2:8099 via slirp, like A3), apply the sanitized reply at
    // the cursor, prove the undo/redo round-trip and the rendered frame
    // read back from 0xb8000 (AI_EDIT_OK — between AI_CHAT_OK
    // and SHELL_OK), then another clean text screen for the shell. The
    // retained document stays resident with the completion applied,
    // which the shell's `edit` / `ai apply` open afterwards. Like the
    // A3 proof it needs the network stack; without one it is skipped
    // (and the smoke, which always has a NIC, fails on the missing
    // marker).
    if let Some(stack) = stack.as_mut() {
        apps::editor::ai_edit_boot_proof(stack);
    }

    // D-56 (packet 48): opt-in fetch-and-run canary. Staged URL on the
    // source volume => fetch payload.tar, validate manifest (ABI version),
    // load hello.elf from buffer (no disk write). Absent => vendor mode.
    if let (Some(stack), Some(source)) = (stack.as_mut(), source_disk.as_ref()) {
        crate::install::urepo_fetch_run(stack, Some(source));
    }

    // I2 network installer (docs/installer.md §8.4): fetch
    // `payload.tar` over our own stack (smoltcp + `net::http`, the
    // in-container responder on 10.0.2.2:8080), walk the ustar
    // headers, install onto the marked target, read back byte-exact →
    // NETINST_OK. Gated on the target found above (probed only when
    // the source disk exists) — silently skipped otherwise, so the
    // diskless main smoke's marker chain stays untouched.
    if let (Some(stack), Some(target)) = (stack.as_mut(), target_disk.as_ref()) {
        crate::install::netprove(stack, Some(target), &payloads);
    }

    // The shell is the kernel's idle state until a scheduler exists;
    // without a NIC there is nothing to drive, so just park. The
    // installer's captured ISO modules go along: the guided
    // `install`/`netinstall` builtins write GRUB + the kernel from them.
    match stack.as_mut() {
        Some(stack) => shell::run(stack, &payloads),
        None => {
            serial_println!("kernel_main: idle (no scheduler yet)");
            halt()
        }
    }
}

/// Route `log` records to the serial console — embedded-tls's handshake
/// diagnostics, most usefully *why* a certificate was refused. Info and
/// above only: the Trace stream (every state transition) stays off.
fn init_logger() {
    struct SerialLogger;

    impl log::Log for SerialLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Info
        }

        fn log(&self, record: &log::Record) {
            if self.enabled(record.metadata()) {
                serial_println!("[{}] {}", record.level(), record.args());
            }
        }

        fn flush(&self) {}
    }

    static LOGGER: SerialLogger = SerialLogger;
    let _ = log::set_logger(&LOGGER); // only the first call wins
    log::set_max_level(log::LevelFilter::Info);
}

/// The stack-guard gap declared in `entry.S` (between the page tables
/// and the stack), armed with a canary before any deep call chain runs
/// and verified by every `serial_print!`.
///
/// Why it exists: the TLS handshake is the deepest stack user so far,
/// and an overflow used to reach `pd3` — the page table for the e1000
/// MMIO window — corrupting a PDE and triple-faulting the machine
/// (no IDT is armed yet during the network chain, so there is no
/// handler to catch it). The gap turns that silent paging corruption
/// into a loud `FATAL` on the next print, and the 128 KiB stack makes
/// reaching the gap unlikely in the first place.
mod guard {
    use core::sync::atomic::{AtomicBool, Ordering};

    unsafe extern "C" {
        static guard_start: u8;
        static guard_end: u8;
    }

    const CANARY: u8 = 0xA5;
    static ARMED: AtomicBool = AtomicBool::new(false);

    fn range() -> (*const u8, usize) {
        let start = core::ptr::addr_of!(guard_start);
        let len = (core::ptr::addr_of!(guard_end) as usize) - (start as usize);
        (start, len)
    }

    /// Fill the gap with the canary; call once, before deep calls.
    pub fn arm() {
        let (start, len) = range();
        // SAFETY: guard_start..guard_end is one `.skip` region in
        // entry.S's .bss, inside the identity map; single-core boot
        // with interrupts still off, so nothing aliases it.
        unsafe { core::ptr::write_bytes(start.cast_mut(), CANARY, len) };
        ARMED.store(true, Ordering::Relaxed);
    }

    /// Verify the canary. Called from `serial_print!`; the failure path
    /// writes through the UART directly (never through the macro) and
    /// clears ARMED first, so it cannot recurse.
    pub fn check() {
        if !ARMED.load(Ordering::Relaxed) {
            return;
        }
        let (start, len) = range();
        // SAFETY: the same region as `arm`; read-only here.
        let smashed = unsafe { core::slice::from_raw_parts(start, len) }
            .iter()
            .any(|&b| b != CANARY);
        if smashed {
            ARMED.store(false, Ordering::Relaxed);
            let mut port = crate::serial::SerialPort::COM1;
            use core::fmt::Write as _;
            let _ = writeln!(port, "FATAL: stack overflow (guard gap smashed)");
            crate::halt();
        }
    }
}

/// Reconcile the early VGA mirror with the bootloader's real framebuffer
/// tag and prove the pipeline: the boot banner must be readable back in
/// the text buffer — the smoke's `VGA_OK`.
fn sync_vga(info: &BootInfo) {
    let text = match info.framebuffer {
        Some(desc) => match desc.kind {
            FramebufferKind::Text => {
                vga::sync(
                    desc.base.get() as usize,
                    desc.width as usize,
                    desc.height as usize,
                    desc.pitch as usize,
                    true,
                );
                true
            }
            // A tag we cannot parse or whose type we don't recognize: fail-safe
            // by keeping the RAM text path. The early boot messages were written
            // to 0xb8000 (initialized by entry.S); restate them in RAM and
            // mirror to pixels if fb::init accepts the geometry. This prevents
            // a black screen on hardware that returns an unexpected tag.
            FramebufferKind::Unparsable | FramebufferKind::Unknown | FramebufferKind::Indexed => {
                // Graphics framebuffer fallback: under VBE the 0xb8000 window
                // does not retain text, so move to RAM and mirror to pixels.
                vga::init_ram();
                // The early banner was written to 0xb8000 before the
                // tag was read (dead memory under VBE): restate it as
                // the FIRST line of the RAM console so VGA_OK proves
                // the same pipeline (emit -> cell buffer -> read-back)
                // as in text mode — holds() checks row 0.
                serial_println!("reemplazo kernel: long mode");
                // Attempt to initialize the pixel mirror with the tag
                // (may fail for indexed/unsupported modes, but RAM path stays).
                fb::init(info, &desc);
                true
            }
            FramebufferKind::DirectRgb => {
                // Graphics framebuffer (entry.S now asks for one):
                // 0xb8000 does not retain text under VBE, so the cell
                // buffer moves to kernel RAM (every smoke still reads
                // it back byte-for-byte) and fb.rs mirrors the cells
                // as pixels. Indexed/unsupported modes keep text.
                vga::init_ram();
                // The early banner was written to 0xb8000 before the
                // tag was read (dead memory under VBE): restate it as
                // the FIRST line of the RAM console so VGA_OK proves
                // the same pipeline (emit -> cell buffer -> read-back)
                // as in text mode — holds() checks row 0.
                serial_println!("reemplazo kernel: long mode");
                fb::init(info, &desc);
                true
            }
        },
        // No tag at all: keep the documented GRUB text-mode defaults
        // and verify them below.
        None => info.console.vga_text,
    };
    if !text {
        return; // no text console to prove — never on our chain
    }
    if !vga::verify("reemplazo kernel: long mode") {
        serial_println!("FATAL: vga: text buffer does not hold the boot banner");
        halt();
    }
    serial_println!("VGA_OK"); // machine-checked by `cargo xtask smoke`
    fb::status_marker(); // FB_OK — always printed, chain-stable
}

/// Serial report of what the bootloader told us — the boot milestone's
/// human-readable proof (line formats kept human-equivalent to the old
/// `bootinfo` report; the smoke asserts the flow, not the text).
fn report_boot_info(info: &BootInfo) {
    match info.loader.name() {
        Some(name) => serial_println!("mbi: bootloader '{}'", name),
        None => serial_println!("mbi: bootloader name missing"),
    }
    if let Some(mem) = info.loader.basic_memory {
        serial_println!(
            "mbi: memory lower={}K upper={}K",
            mem.lower_kb,
            mem.upper_kb
        );
    }
    if info.memory.len() == 0 {
        serial_println!("mbi: no memory map provided");
    } else {
        serial_println!(
            "mbi: {} mmap regions, {} MiB available RAM",
            info.memory.len(),
            info.memory.available_bytes() / (1024 * 1024)
        );
    }
    // Kind as the old raw byte carried it: 0 indexed, 1 direct RGB,
    // 2 EGA text (§3.6.12); a parsed tag with an unknown type is reported
    // as kind 3, an unparsable tag as "unknown type".
    if let Some(desc) = info.framebuffer {
        match desc.kind {
            FramebufferKind::Unparsable => serial_println!("mbi: framebuffer unknown type"),
            kind => {
                let kind = match kind {
                    FramebufferKind::Indexed => 0,
                    FramebufferKind::DirectRgb => 1,
                    FramebufferKind::Text => 2,
                    FramebufferKind::Unknown => 3,
                    FramebufferKind::Unparsable => 4, // handled above
                };
                serial_println!(
                    "mbi: framebuffer {:#x} {}x{}x{} pitch={} kind={}",
                    desc.base.get(),
                    desc.width,
                    desc.height,
                    desc.bpp,
                    desc.pitch,
                    kind
                );
            }
        }
    }
    serial_println!(
        "mbi: console serial={} vga_text={} pixel_mirror={}",
        info.console.serial,
        info.console.vga_text,
        info.console.pixel_mirror
    );
    serial_println!("mbi: total_size={} bytes", info.loader.structure_size());
    serial_println!("BOOT_OK"); // machine-checked by `cargo xtask smoke`
}

/// Read the CMOS clock and report it — the smoke test's `RTC_OK`.
///
/// An unavailable clock is loud but not fatal: boot continues, TLS
/// skips certificate dates (documented in `crate::tls`), and the smoke
/// test fails on the missing marker so a broken RTC cannot pass
/// unnoticed.
fn report_rtc() {
    match rtc::now_epoch() {
        Some(epoch) => {
            let t = rtc::from_epoch(epoch);
            serial_println!(
                "rtc: {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC (epoch {epoch})",
                t.year,
                t.month,
                t.day,
                t.hour,
                t.minute,
                t.second
            );
            serial_println!("RTC_OK"); // machine-checked by `cargo xtask smoke`
        }
        None => serial_println!("rtc: unavailable — certificate dates will not be checked"),
    }
}

/// Arm interrupts and prove both delivery paths before parking.
/// Arm IDT, PIC and PIT and enable interrupts **before** anything
/// hardware-facing runs: smoltcp's timers (DHCP/DNS/TCP
/// retransmission) read [`crate::pit::ticks`], interrupt-arrival
/// timing perturbs the entropy pool's jitter sources, and any fault
/// from here on prints a loud `EXC:` line instead of triple-faulting
/// into a silent reboot (the IDT used to load only after the network
/// chain). The delivery tests and the `INT_OK` marker stay after the
/// network chain ([`test_interrupts`]) so the smoke's marker order
/// still reflects the boot flow.
fn arm_interrupts() {
    idt::init(); // build + lidt (needs the GDT64 from entry.S)
    pic::init(); // remap IRQs to 32..=47, mask all but IRQ0
    pit::init(); // PIT channel 0 at HZ
    serial_println!("interrupts: IDT loaded, PIC remapped, PIT {} Hz", pit::HZ);

    // Enable maskable interrupts (IF was off since the trampoline).
    // SAFETY: `sti` is the documented way to enable interrupts after the
    // IDT/PIC are armed; single-core, no races possible yet.
    unsafe { core::arch::asm!("sti", options(nomem, nostack)) }
}

/// Prove both delivery paths — the smoke's `INT_OK`, kept after the
/// network chain so marker order matches the flow (RTC_OK … HTTP_OK
/// happen with interrupts already armed; see [`arm_interrupts`]).
fn test_interrupts() {
    // Prove the exception path: int3 must hit our handler and return here.
    unsafe { core::arch::asm!("int3", options(nomem, nostack)) }
    serial_println!("interrupts: int3 returned to caller");

    // Prove the IRQ path: wait for three timer ticks (hlt sleeps until one).
    let deadline = pit::ticks() + 3;
    while pit::ticks() < deadline {
        // SAFETY: hlt with IF=1 sleeps until the next interrupt; harmless
        // if a tick already raced in (loop re-checks).
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) }
    }
    serial_println!("interrupts: {} PIT ticks received", pit::ticks());
    serial_println!("INT_OK"); // machine-checked by `cargo xtask smoke`
}

/// Park the CPU forever (interrupts off; nothing can wake us).
pub(crate) fn halt() -> ! {
    // A fault dump or a final park must never hold a low P-state: put the
    // firmware's multiplier back first (idempotent, fail-soft).
    crate::pstate::restore();
    loop {
        // SAFETY: `hlt` with interrupts disabled is the canonical idle; it
        // cannot violate memory safety.
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // Re-init is idempotent; the panic may fire before kernel_main did.
    serial::SerialPort::COM1.init();
    // Restore before the dump: the machine must never print a fault at a low
    // multiplier (halt restores again as the final backstop).
    crate::pstate::restore();
    vga::set_owned(false);
    serial_println!("PANIC: {}", info);
    halt()
}
