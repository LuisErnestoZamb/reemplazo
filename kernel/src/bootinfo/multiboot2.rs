//! The Multiboot2 adapter: the **only** kernel module that names
//! `multiboot2` types.
//!
//! Two steps, both fail-closed:
//!
//! 1. [`read_mbi`] applies the `mbi` pointer range pre-checks before the
//!    first dereference and hands the structure to the `multiboot2` crate's
//!    tag-walk parser (unchanged from the previous `main.rs::read_mbi`).
//! 2. [`normalize`] validates the memory map, the kernel image, the loader's
//!    own structure and every module range with the host-tested `mbi`
//!    helpers, then produces the neutral [`BootInfo`].
//!
//! No validation moved out of `fb::init`: the framebuffer's geometry,
//! alignment, identity-map bounds and boot-memory provenance are still
//! checked by the driver, against the neutral structure.

use multiboot2::{
    BootInformation, BootInformationHeader, FramebufferTag, FramebufferType, LoadError,
    MemoryAreaType,
};

use mmpolicy::rgb::{Channel, RgbLayout};

use super::{
    BasicMemory, BootInfo, BootModule, ConsoleCaps, FramebufferDesc, FramebufferKind, KernelImage,
    LoaderInfo, MAX_MEMORY_AREAS, MAX_MODULES, MemoryArea, MemoryMap, ModuleKind, ModuleTable,
    PhysAddr, PhysRange, VirtAddr, VirtRange,
};

/// Why the loader's handoff was refused — printed with `{:?}` on the
/// `FATAL: bad multiboot2 info` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BootInfoError {
    /// Our range pre-check rejected the address/size (GRUB data is
    /// untrusted; see [`mbi::RangeError`]).
    Range(mbi::RangeError),
    /// The `multiboot2` crate rejected the structure itself (null,
    /// alignment, malformed tag walk, missing end tag).
    Load(LoadError),
    /// The neutral contract rejected what the loader described.
    Info(InfoError),
}

/// Which neutral-contract rule the handoff violated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InfoError {
    /// Memory-map or boot-owned range arithmetic (overlap, overflow,
    /// reversed, unaccounted).
    Validation(mbi::ValidationError),
    /// More memory areas than the fixed-capacity map can hold.
    TooManyAreas { count: usize },
    /// More boot modules than the fixed-capacity table can hold.
    TooManyModules { count: usize },
    /// A *recognized* boot module had a malformed range. Malformed modules
    /// with no recognized name stay ignored, exactly as before.
    Module(mbi::ModuleError),
}

fn validation(error: mbi::ValidationError) -> BootInfoError {
    BootInfoError::Info(InfoError::Validation(error))
}

/// Load, validate and normalize the Multiboot2 handoff.
///
/// Caller contract (from `kernel_main`/`entry.S`): `addr` is the physical
/// address GRUB passed in EBX, the identity map covers the first 4 GiB, and
/// the boot is single-core with interrupts off, so nothing mutates the
/// structure while it is parsed.
pub(crate) fn load(addr: u64) -> Result<BootInfo, BootInfoError> {
    let info = read_mbi(addr)?;
    normalize(&info, addr)
}

/// Read and validate the Multiboot2 information structure.
///
/// # Safety
/// See [`load`]: `addr` is the bootloader-provided physical address,
/// identity-mapped, not aliased mutably (single-core boot, interrupts off).
fn read_mbi(addr: u64) -> Result<BootInformation<'static>, BootInfoError> {
    // The spec places the structure below 4 GiB (EBX is 32-bit); reject
    // anything the identity map or sanity bound wouldn't cover. Runs
    // *before* the first read at `addr` — untrusted pointer first.
    // Audit H2: `check_addr` only bounds the address itself; the first
    // read below covers `addr..addr+4`, so require the full 4 bytes to
    // stay inside the identity map (addr == 0xFFFF_FFFF would reach
    // 0x1_0000_0002 — PML4[1] is absent → #PF before `check_range`).
    if addr > 0xFFFF_FFFF - 4 {
        return Err(BootInfoError::Range(mbi::RangeError::CrossesMap {
            addr,
            total: 4,
        }));
    }
    mbi::check_addr(addr).map_err(BootInfoError::Range)?;

    // SAFETY: the guards above proved `addr..addr+4` lies inside the
    // identity map built in entry.S (≤ 0xFFFF_FFFF); no one mutates it
    // concurrently (single-core boot, interrupts off).
    let total = unsafe { core::ptr::read_unaligned((addr as *const u8).cast::<u32>()) } as usize;

    // `total_size` sanity (8..= mbi::MBI_MAX_BYTES) plus the whole
    // structure inside the map — again before any pointer over it is
    // built (this is the SAFETY contract below, in two steps because the
    // 4-byte read needs the address check first).
    mbi::check_range(addr, total).map_err(BootInfoError::Range)?;

    // SAFETY — the contract with the crate's pointer API: `load` takes a
    // pointer, not a slice, so it cannot know the real buffer length and
    // trusts us that `addr..addr+total` is valid readable memory. The
    // range pre-checks above are exactly that: `total` ≤
    // `mbi::MBI_MAX_BYTES`, `addr+total` ≤ 4 GiB, identity-mapped,
    // single-core, no concurrent mutation. The crate re-reads
    // `total_size` and validates the tag walk within it.
    // Documented trade-off vs the old slice-based parser: a corrupt
    // `total_size` that is still ≤ 1 MiB and holds a valid tag sequence
    // is now *accepted* where `total > buffer len` used to be rejected —
    // reads stay inside the pre-validated in-map range (no safety issue);
    // `total_size()` may then over-reserve ≤ 1 MiB of frames (bounded,
    // acceptable). That case has no pointer-API test equivalent (the
    // crate cannot know the buffer length): it lives on as this contract
    // comment plus `mbi::check_range`'s unit tests.
    unsafe { BootInformation::load(addr as *const BootInformationHeader) }
        .map_err(BootInfoError::Load)
}

/// Validate everything the boot flow will own, then build the neutral view.
fn normalize(info: &BootInformation, addr: u64) -> Result<BootInfo, BootInfoError> {
    // The loader's own structure is boot-owned memory and stays reserved.
    let structure_end = mbi::checked_end(addr, info.total_size() as u64).map_err(validation)?;
    let structure = PhysRange::new(PhysAddr::new(addr), PhysAddr::new(structure_end));

    // Memory map. `memory_areas()` asserts `entry_size == 24` (GRUB's
    // §3.6.8 value): a bootloader that lied panics into our loud panic path
    // instead of mis-iterating — no UB, the tag walk was already
    // bounds-validated by the crate. Same behavior as the old consumers.
    let mut memory = MemoryMap::empty();
    let mut raw_areas = [mbi::MemoryArea {
        base: 0,
        length: 0,
        usable: false,
    }; MAX_MEMORY_AREAS];
    if let Some(map) = info.memory_map_tag() {
        for area in map.memory_areas() {
            let raw = mbi::MemoryArea {
                base: area.start_address(),
                length: area.size(),
                usable: area.typ() == MemoryAreaType::Available,
            };
            let count = memory.len();
            if count == MAX_MEMORY_AREAS {
                return Err(BootInfoError::Info(InfoError::TooManyAreas {
                    count: count + 1,
                }));
            }
            raw_areas[count] = raw;
            memory
                .push(MemoryArea {
                    base: PhysAddr::new(raw.base),
                    length: raw.length,
                    usable: raw.usable,
                })
                .map_err(|count| BootInfoError::Info(InfoError::TooManyAreas { count }))?;
        }
    }
    let raw_areas = &raw_areas[..memory.len()];
    mbi::validate_memory_map(raw_areas).map_err(validation)?;

    // The kernel image comes from the linker symbols, not from the loader:
    // it is the one range the boot flow knows by construction. Physical and
    // virtual bounds coincide on this identity-mapped boot path.
    let (kernel_start, kernel_end) = crate::memory::kernel_range();
    let kernel_image = KernelImage {
        physical: PhysRange::new(PhysAddr::new(kernel_start), PhysAddr::new(kernel_end)),
        virt: VirtRange::new(VirtAddr::new(kernel_start), VirtAddr::new(kernel_end)),
    };

    // Modules. Shape validation only here (`usize::MAX` = no size cap): the
    // byte cap belongs to whichever consumer copies the module, and it still
    // applies `mbi::check_module` with its own bound before dereferencing.
    let mut modules = ModuleTable::empty();
    for tag in info.module_tags() {
        // An unreadable command line cannot be classified; the module's range
        // is still reserved as `Other` rather than silently dropped.
        let kind = match tag.cmdline() {
            Ok(name) => ModuleKind::from_name(name),
            Err(_) => ModuleKind::Other,
        };
        let (start, end) = (tag.start_address(), tag.end_address());
        if let Err(error) = mbi::check_module(start, end, usize::MAX) {
            if kind == ModuleKind::Other {
                // An unclassifiable module with a malformed range cannot be
                // reserved; nothing ever read it. Recognized names, however,
                // are a broken ISO and stay fatal.
                continue;
            }
            return Err(BootInfoError::Info(InfoError::Module(error)));
        }
        modules
            .push(BootModule {
                kind,
                range: PhysRange::new(
                    PhysAddr::new(u64::from(start)),
                    PhysAddr::new(u64::from(end)),
                ),
            })
            .map_err(|count| BootInfoError::Info(InfoError::TooManyModules { count }))?;
    }

    // Every boot-owned range must be well-formed, pairwise disjoint and
    // accounted for by the memory map *before* the frame allocator exists.
    let mut owned = [(0u64, 0u64); MAX_MODULES + 2];
    let mut owned_count = 0usize;
    owned[owned_count] = (structure.start.get(), structure.end.get());
    owned_count += 1;
    owned[owned_count] = (kernel_start, kernel_end);
    owned_count += 1;
    for module in modules.iter() {
        owned[owned_count] = (module.range.start.get(), module.range.end.get());
        owned_count += 1;
    }
    let owned = &owned[..owned_count];
    mbi::check_disjoint(owned).map_err(validation)?;
    for &(start, end) in owned {
        mbi::check_accounted(start, end, raw_areas).map_err(validation)?;
    }

    // Do not use `BootInformation::framebuffer_tag()` here: its `Err` means
    // "parsed tag with an unknown type" and discards the tag itself. Routing
    // that through the neutral `Unparsable` kind would disable VGA, but the
    // PORT-1 contract keeps the RAM text path (and `VGA_OK`) for a tag that
    // parsed with an unknown *type*: writing to `0xb8000` is safe there, and
    // disabling would break the marker chain on such a boot. `get_tag`
    // preserves the parsed tag so `buffer_type()` can make that distinction.
    // `Unparsable` remains the neutral fail-closed outcome for a loader
    // adapter that cannot obtain any framebuffer description at all.
    let framebuffer = info.get_tag::<FramebufferTag>().map(|tag| {
        let kind = match tag.buffer_type() {
            Ok(FramebufferType::Text) => FramebufferKind::Text,
            Ok(FramebufferType::RGB { .. }) => FramebufferKind::DirectRgb,
            Ok(FramebufferType::Indexed { .. }) => FramebufferKind::Indexed,
            Err(_) => FramebufferKind::Unknown,
        };
        let layout = match tag.buffer_type() {
            Ok(FramebufferType::RGB { red, green, blue }) => {
                let [red, green, blue] = [red, green, blue].map(|field| Channel {
                    position: field.position,
                    size: field.size,
                });
                RgbLayout::new(u32::from(tag.bpp()), red, green, blue)
            }
            _ => None,
        };
        FramebufferDesc {
            base: PhysAddr::new(tag.address()),
            width: tag.width(),
            height: tag.height(),
            pitch: tag.pitch(),
            bpp: u32::from(tag.bpp()),
            kind,
            layout,
        }
    });

    // The BIOS/GRUB i386-pc path always has the polled UART and the legacy
    // VGA text buffer; the pixel mirror depends on the framebuffer's kind.
    let console = ConsoleCaps {
        serial: true,
        vga_text: true,
        pixel_mirror: framebuffer.is_some_and(|desc| {
            matches!(
                desc.kind,
                FramebufferKind::DirectRgb | FramebufferKind::Indexed | FramebufferKind::Unknown
            )
        }),
    };

    let name = info.boot_loader_name_tag().and_then(|tag| tag.name().ok());
    let mut loader = LoaderInfo::new(name, structure);
    loader.basic_memory = info.basic_memory_info_tag().map(|tag| BasicMemory {
        lower_kb: tag.memory_lower(),
        upper_kb: tag.memory_upper(),
    });

    Ok(BootInfo {
        loader,
        memory,
        kernel_image,
        modules,
        framebuffer,
        console,
    })
}
