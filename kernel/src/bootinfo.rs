//! Kernel-owned, neutral boot information (PORT-1).
//!
//! Exactly one module knows the firmware/loader ABI: the adapter in
//! [`multiboot2`]. It range-checks the handoff, validates the memory map and
//! every boot-owned range with the host-tested `mbi` helpers, and normalizes
//! the result into the [`BootInfo`] below. Main, the frame allocator, the
//! framebuffer driver, the installer payload capture and the user-module
//! capture all consume **this** structure — no loader tag types cross the
//! boundary.
//!
//! The contract is deliberately small and fixed-capacity: it is built before
//! `memory::init`, so no heap exists yet.
//!
//! - [`BootInfo::memory`] — the validated memory map (non-empty,
//!   non-overflowing, pairwise non-overlapping areas).
//! - [`BootInfo::kernel_image`] — the running kernel's image, as physical
//!   frames to reserve and as the kernel virtual range it is linked at.
//! - [`BootInfo::modules`] — every boot module with a well-formed range,
//!   classified by its command line instead of by a loader tag type.
//! - [`BootInfo::framebuffer`] — the loader's framebuffer description, or
//!   `None`. Geometry/MMIO validation stays in `fb::init`, unchanged.
//! - [`BootInfo::console`] — the console capabilities of this firmware path.
//! - [`BootInfo::loader`] — the loader's own information structure (a
//!   boot-owned range), its bounded name and legacy basic-memory sizes.
//!
//! [`BootInfo::owned_ranges`] enumerates every range the boot flow owns;
//! `memory::init` reserves all of them before a single frame can be handed
//! out, and `memory::selftest` proves the reservation stuck.

pub(crate) mod multiboot2;

/// A physical address, as reported by the loader or decoded from a register.
/// Never used as a kernel virtual address without an explicit mapping step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PhysAddr(u64);

impl PhysAddr {
    pub(crate) const fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

/// A kernel virtual address. On the BIOS/Multiboot2 path `entry.S`
/// identity-maps the kernel, so it numerically equals the physical address;
/// the types stay distinct so that assumption cannot spread silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VirtAddr(u64);

impl VirtAddr {
    pub(crate) const fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

/// A user-space virtual address. Distinct from both kernel address types so a
/// user pointer can never be passed where a kernel address is expected. The
/// user-space loader owns the values; the type is introduced with this
/// boundary so new user-facing contracts do not take a bare `u64`.
#[allow(dead_code)] // first value consumer is the user-space loader (PORT-2)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UserAddr(u64);

#[allow(dead_code)] // see the type above
impl UserAddr {
    pub(crate) const fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

/// A half-open physical byte range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PhysRange {
    pub start: PhysAddr,
    pub end: PhysAddr,
}

impl PhysRange {
    pub(crate) const fn new(start: PhysAddr, end: PhysAddr) -> Self {
        Self { start, end }
    }

    /// Length in bytes. Saturating: every caller's range is validated
    /// non-empty first, so the saturation only ever converts a hypothetical
    /// reversed range into a loud zero instead of a silent wrap.
    pub fn len(&self) -> u64 {
        self.end.get().saturating_sub(self.start.get())
    }
}

/// A half-open kernel virtual byte range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VirtRange {
    pub start: VirtAddr,
    pub end: VirtAddr,
}

impl VirtRange {
    pub(crate) const fn new(start: VirtAddr, end: VirtAddr) -> Self {
        Self { start, end }
    }
}

/// Most memory areas the adapter records. GRUB reports a handful; the cap is
/// a hard bound, not a guess about firmware (exceeding it refuses the boot).
pub(crate) const MAX_MEMORY_AREAS: usize = 64;
/// Most boot modules the adapter records (payloads, user ELF, mode flags).
pub(crate) const MAX_MODULES: usize = 32;
/// Longest loader name retained for the boot report, in bytes.
const LOADER_NAME_CAP: usize = 64;

/// One validated memory area.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MemoryArea {
    pub base: PhysAddr,
    pub length: u64,
    /// Whether the loader marked the area available for general use. Only
    /// usable areas are freed into the frame pool; every area still accounts
    /// for the boot-owned ranges inside it.
    pub usable: bool,
}

impl MemoryArea {
    const EMPTY: Self = Self {
        base: PhysAddr::new(0),
        length: 0,
        usable: false,
    };

    /// Exclusive end of the area. The adapter proved `base + length` cannot
    /// overflow, so the saturating add is only defensive.
    pub fn end(&self) -> PhysAddr {
        PhysAddr::new(self.base.get().saturating_add(self.length))
    }
}

/// The validated memory map. Fixed capacity: built before the heap exists.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MemoryMap {
    areas: [MemoryArea; MAX_MEMORY_AREAS],
    count: usize,
}

impl MemoryMap {
    pub(crate) const fn empty() -> Self {
        Self {
            areas: [MemoryArea::EMPTY; MAX_MEMORY_AREAS],
            count: 0,
        }
    }

    pub(crate) fn push(&mut self, area: MemoryArea) -> Result<(), usize> {
        if self.count == MAX_MEMORY_AREAS {
            return Err(self.count);
        }
        self.areas[self.count] = area;
        self.count += 1;
        Ok(())
    }

    pub fn iter(&self) -> core::slice::Iter<'_, MemoryArea> {
        self.areas[..self.count].iter()
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// Total bytes the loader marked available, saturated for the report.
    pub fn available_bytes(&self) -> u64 {
        self.iter()
            .filter(|area| area.usable)
            .fold(0u64, |total, area| total.saturating_add(area.length))
    }
}

/// What a boot module is for, decoded once from its command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleKind {
    /// GRUB's `boot.img ‖ core.img` for the offline/network installer.
    GrubPayload,
    /// The running kernel's own ELF, installed as `/KERNEL.ELF`.
    KernelPayload,
    /// The user ELF entered by the userland proof (legacy single-app boot).
    Hello,
    /// The programs of `/APPS` as a ustar archive (issue #42).
    Apps,
    /// The init ELF (UAL-9 multi-ELF init): when present it is booted first
    /// and may spawn other captured ELF modules by name.
    Init,
    /// The ring-3 sshd ELF (D-57 increment 2): when present the kernel hands
    /// the network stack to it and never returns to the boot chain.
    SshdRing3,
    /// Hardware bring-up sshd configuration.
    Sshd,
    /// With `sshd` and `sshd3` beside the desktop: serve the serial output too.
    Netlog,
    /// Opt-in boot-mode flags (their bytes are unused).
    Demo,
    Desktop,
    Shell,
    Wm,
    Production,
    /// Netinstall mode (F0): boot the installer path directly.
    Install,
    /// The install screen of the user ISO (issue #41).
    Setup,
    /// The desktop starts only with a signed-in account (issue #35).
    Account,
    /// q35 chipset test lane: flag module whose cmdline selects the q35
    /// boot branch — `bootinfo` classifies by name and never reads the
    /// payload bytes.
    Q35,
    /// The packages of `driver_host::proof`, for its lane.
    #[cfg(feature = "lane-account")]
    DriverProof,
    /// Any other module. Its range is still reserved; nothing reads it.
    Other,
}

impl ModuleKind {
    /// Classify one module command line. Matching is exact, exactly like the
    /// previous per-consumer string comparisons.
    pub(crate) fn from_name(name: &str) -> Self {
        match name {
            "grubpayload" => Self::GrubPayload,
            "payload" => Self::KernelPayload,
            "hello" => Self::Hello,
            "init" => Self::Init,
            "apps" => Self::Apps,
            "sshd3" => Self::SshdRing3,
            "sshd" => Self::Sshd,
            "netlog" => Self::Netlog,
            "demo" => Self::Demo,
            "desktop" => Self::Desktop,
            "shell" => Self::Shell,
            "wm" => Self::Wm,
            "production" => Self::Production,
            "install" => Self::Install,
            "setup" => Self::Setup,
            "account" => Self::Account,
            "q35" => Self::Q35,
            #[cfg(feature = "lane-account")]
            "driver-proof" => Self::DriverProof,
            _ => Self::Other,
        }
    }
}

/// One boot module: its purpose and its validated physical byte range.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BootModule {
    pub kind: ModuleKind,
    pub range: PhysRange,
}

impl BootModule {
    const EMPTY: Self = Self {
        kind: ModuleKind::Other,
        range: PhysRange::new(PhysAddr::new(0), PhysAddr::new(0)),
    };

    /// The module bounds as the loader's 32-bit ABI reported them, or `None`
    /// if a future loader hands over a range above 4 GiB. Consumers that copy
    /// through the identity map must refuse that case rather than truncate.
    pub fn loader_bounds(&self) -> Option<(u32, u32)> {
        let start = u32::try_from(self.range.start.get()).ok()?;
        let end = u32::try_from(self.range.end.get()).ok()?;
        Some((start, end))
    }
}

/// All boot modules, in the order the loader reported them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModuleTable {
    entries: [BootModule; MAX_MODULES],
    count: usize,
}

impl ModuleTable {
    pub(crate) const fn empty() -> Self {
        Self {
            entries: [BootModule::EMPTY; MAX_MODULES],
            count: 0,
        }
    }

    pub(crate) fn push(&mut self, module: BootModule) -> Result<(), usize> {
        if self.count == MAX_MODULES {
            return Err(self.count);
        }
        self.entries[self.count] = module;
        self.count += 1;
        Ok(())
    }

    pub fn iter(&self) -> core::slice::Iter<'_, BootModule> {
        self.entries[..self.count].iter()
    }

    /// First module of a kind. Duplicate *recognized* names are refused by the
    /// consumer that copies them, exactly as before.
    pub fn find(&self, kind: ModuleKind) -> Option<&BootModule> {
        self.iter().find(|module| module.kind == kind)
    }

    pub fn contains(&self, kind: ModuleKind) -> bool {
        self.find(kind).is_some()
    }
}

/// The running kernel image, from the linker symbols.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KernelImage {
    /// Physical frames the image occupies (including `.bss`: stack, page
    /// tables, the frame bitmap and every early-capture static).
    pub physical: PhysRange,
    /// The same image as a kernel virtual range. Identical to `physical` on
    /// the identity-mapped BIOS path; kept separate so consumers state which
    /// address space they mean.
    pub virt: VirtRange,
}

/// The loader's framebuffer kind, as far as the kernel cares about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FramebufferKind {
    /// EGA text cells (the classic `0xb8000` buffer).
    Text,
    /// Indexed colour. Unsupported by the pixel mirror: text path is kept.
    Indexed,
    /// Direct RGB pixels.
    DirectRgb,
    /// A framebuffer tag that parsed, but whose *type* is unknown. The pixel
    /// driver refuses it, so the RAM text path is kept — the PORT-1 contract
    /// for a tag whose geometry is real but whose type byte is unrecognized.
    Unknown,
    /// A framebuffer tag that could not be parsed at all. The RAM text path
    /// is kept (VGA_OK passes from the RAM buffer) but pixel mirroring is
    /// skipped; the screen may stay black while the marker path succeeds.
    /// No Multiboot2 adapter can produce it (`get_tag` yields every tag the
    /// tag walk validated, so a present tag is always "parsed"); it is
    /// `sync_vga`'s defensive path for loader adapters that cannot obtain
    /// any framebuffer description.
    #[allow(dead_code)] // first consumer is a non-Multiboot2 loader adapter
    Unparsable,
}

/// Neutral framebuffer description. Validation of the geometry, alignment,
/// identity-map bounds and boot-memory provenance stays in `fb::init`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FramebufferDesc {
    pub base: PhysAddr,
    pub width: u32,
    pub height: u32,
    /// Distance between row starts, in bytes.
    pub pitch: u32,
    pub bpp: u32,
    pub kind: FramebufferKind,
    /// Where the colour channels sit in a direct-RGB pixel. `None` when the
    /// loader gave none, or gave a set that makes no sense.
    pub layout: Option<mmpolicy::rgb::RgbLayout>,
}

/// Console capabilities of the firmware path that was actually booted.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConsoleCaps {
    /// A polled 16550 UART on COM1 carries the early serial console.
    pub serial: bool,
    /// The legacy VGA text buffer at `0xb8000` exists.
    pub vga_text: bool,
    /// The loader described a non-text framebuffer, so the pixel text mirror
    /// is attempted (`fb::init` decides whether it is actually usable).
    pub pixel_mirror: bool,
}

/// Legacy basic-memory sizes, when the loader reports them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BasicMemory {
    pub lower_kb: u32,
    pub upper_kb: u32,
}

/// Provenance of the boot: the loader, its name and its own data range.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LoaderInfo {
    name: [u8; LOADER_NAME_CAP],
    name_len: usize,
    /// The loader's information structure itself. Reserved like every other
    /// boot-owned range, so the report below stays readable for the whole
    /// kernel lifetime.
    pub structure: PhysRange,
    pub basic_memory: Option<BasicMemory>,
}

impl LoaderInfo {
    pub(crate) fn new(name: Option<&str>, structure: PhysRange) -> Self {
        let mut buffer = [0u8; LOADER_NAME_CAP];
        let mut len = 0usize;
        // Copy whole UTF-8 characters only: a hostile multi-byte name is
        // truncated at a character boundary, never inside one.
        for ch in name.unwrap_or("").chars() {
            let width = ch.len_utf8();
            if len + width > LOADER_NAME_CAP {
                break;
            }
            ch.encode_utf8(&mut buffer[len..]);
            len += width;
        }
        Self {
            name: buffer,
            name_len: len,
            structure,
            basic_memory: None,
        }
    }

    /// The loader's name, or `None` when it did not provide one.
    pub fn name(&self) -> Option<&str> {
        if self.name_len == 0 {
            return None;
        }
        core::str::from_utf8(&self.name[..self.name_len]).ok()
    }

    /// Declared size of the loader's information structure, in bytes.
    pub fn structure_size(&self) -> u64 {
        self.structure.len()
    }
}

/// The complete, validated, loader-independent boot contract.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BootInfo {
    pub loader: LoaderInfo,
    pub memory: MemoryMap,
    pub kernel_image: KernelImage,
    pub modules: ModuleTable,
    pub framebuffer: Option<FramebufferDesc>,
    pub console: ConsoleCaps,
}

impl BootInfo {
    /// Every range the boot flow owns: the loader's own data, the kernel
    /// image and each boot module. `memory::init` reserves all of them before
    /// frame allocation and `memory::selftest` re-checks the reservation.
    pub fn owned_ranges(&self) -> impl Iterator<Item = PhysRange> + '_ {
        core::iter::once(self.loader.structure)
            .chain(core::iter::once(self.kernel_image.physical))
            .chain(self.modules.iter().map(|module| module.range))
    }

    /// Whether `[start, end)` aliases usable RAM or any boot-owned range.
    ///
    /// This is the framebuffer MMIO eligibility rule, unchanged: a memory map
    /// cannot positively identify MMIO, but it can rule out usable RAM and
    /// memory the boot flow owns. No address-range heuristic is applied, so
    /// QEMU's `0xfd000000` window and the GMA950's assigned MMIO both stay
    /// eligible when they overlap none of these ranges.
    pub fn overlaps_boot_memory(&self, start: PhysAddr, end: PhysAddr) -> bool {
        let (start, end) = (start.get(), end.get());
        self.memory
            .iter()
            .filter(|area| area.usable)
            .any(|area| mbi::ranges_overlap(start, end, area.base.get(), area.end().get()))
            || self
                .owned_ranges()
                .any(|range| mbi::ranges_overlap(start, end, range.start.get(), range.end.get()))
    }
}
