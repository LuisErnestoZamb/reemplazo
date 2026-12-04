//! D1: the measured `std` loader charge and the bounded runtime demand model.
//!
//! The linked fixture's allocation probe used D4's map-new/copy/unmap realloc
//! shape. It measured eight concurrent anonymous VMAs/pages at the peak and six
//! additional one-page mappings per later fixture-shaped cycle. The tests below
//! deliberately charge every cycle at that eight-page peak, which is stricter
//! than the measured marginal cycle.

use core::mem::size_of;
use mmpolicy::{
    Errno, KERNEL_STACK_BYTES, MAX_LIVE_PAGES, MAX_LIVE_VMAS, MAX_MAPPING_BYTES,
    MAX_PAGES_PER_MAPPING, MAX_SURFACE_SPAN_BYTES, MAX_TABLE_FRAMES_PER_PROCESS, MAX_WINDOW_SPAN,
    MappingRequest, PAGE_SIZE, RegionKind, UnmapRequest, VmaSet, max_pt_frames_for_span,
    max_table_frames_for_adjacent_spans, table_frame_inventory_admits,
};

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const USER_END: u64 = USER_BASE + (1 << 30);
const STD_BRK_END: u64 = USER_BASE + 9 * PAGE_SIZE;
const STD_STACK_BASE: u64 = USER_END - 4 * PAGE_SIZE;
const STD_LOADER_PAGES: usize = 12;
const STD_LOADER_VMAS: usize = 4;
const STD_PEAK_ANONYMOUS: usize = 8;
const WORKLOAD_CYCLES: u64 = 96;

fn std_vm_set() -> VmaSet {
    let mut vmas = VmaSet::new(STD_BRK_END, STD_BRK_END + MAX_WINDOW_SPAN);
    vmas.insert_fixed(USER_BASE + PAGE_SIZE, 5 * PAGE_SIZE, RegionKind::Loader)
        .expect("five-page text PT_LOAD");
    vmas.insert_fixed(USER_BASE + 6 * PAGE_SIZE, PAGE_SIZE, RegionKind::Loader)
        .expect("one-page rodata PT_LOAD");
    vmas.insert_fixed(USER_BASE + 7 * PAGE_SIZE, 2 * PAGE_SIZE, RegionKind::Loader)
        .expect("two-page data PT_LOAD");
    vmas.insert_fixed(STD_STACK_BASE, 4 * PAGE_SIZE, RegionKind::Stack)
        .expect("four-page stack");
    assert_eq!(vmas.live_pages(), STD_LOADER_PAGES);
    vmas
}

fn reserve(vmas: &mut VmaSet, pages: u64) -> u64 {
    let request = MappingRequest::new(pages * PAGE_SIZE).expect("valid mapping");
    let plan = vmas.plan(request).expect("mapping must be admitted");
    let base = plan.base();
    vmas.reserve(plan).expect("planned mapping must commit");
    base
}

fn release_page(vmas: &mut VmaSet, base: u64) {
    let request = UnmapRequest::new(base, PAGE_SIZE).expect("valid unmap");
    let plan = vmas.find_release(request).expect("live mapping");
    vmas.release(plan).expect("exact release");
}

/// Return `(sum, envelope span, distinct pages)` for `(virtual offset, memsz)`.
fn pt_load_charge(segments: &[(u64, u64)]) -> (usize, usize, usize) {
    let extents: Vec<(u64, u64)> = segments
        .iter()
        .map(|(offset, memsz)| {
            let first = offset / PAGE_SIZE * PAGE_SIZE;
            let last = (offset + memsz).div_ceil(PAGE_SIZE) * PAGE_SIZE;
            (first, last)
        })
        .collect();
    let sum = extents
        .iter()
        .map(|(first, last)| ((last - first) / PAGE_SIZE) as usize)
        .sum();
    let low = extents.iter().map(|(first, _)| *first).min().unwrap();
    let high = extents.iter().map(|(_, last)| *last).max().unwrap();
    let span = ((high - low) / PAGE_SIZE) as usize;
    let mut distinct = 0;
    let mut page = low;
    while page < high {
        if extents
            .iter()
            .any(|(first, last)| *first <= page && page < *last)
        {
            distinct += 1;
        }
        page += PAGE_SIZE;
    }
    (sum, span, distinct)
}

#[test]
fn std_elf_extents_and_runtime_demand_pin_the_page_and_vma_caps() {
    let measured = [(0x1000, 17_509), (0x6000, 1_803), (0x7000, 6_272)];
    let extents = measured.map(|(offset, memsz)| {
        let first = offset / PAGE_SIZE * PAGE_SIZE;
        let last = (offset + memsz).div_ceil(PAGE_SIZE) * PAGE_SIZE;
        ((last - first) / PAGE_SIZE) as usize
    });
    assert_eq!(extents, [5, 1, 2]);
    assert_eq!(pt_load_charge(&measured), (8, 8, 8));

    // Unaligned starts include the partial first page. Two segments sharing a
    // page cost one distinct page, while the per-segment sum still counts two;
    // the cap uses the worse (larger) of sum and span.
    assert_eq!(pt_load_charge(&[(0x1800, PAGE_SIZE)]), (2, 2, 2));
    assert_eq!(pt_load_charge(&[(0x1000, 100), (0x1080, 100)]), (2, 1, 1));

    // Target measurement: 8 PT_LOAD pages + 4 stack pages = 12. The measured
    // D4-shaped runtime peak is another 8 pages. For the future libc-backed
    // shape, reserve the measured host/target PT_LOAD difference (76 - 8).
    // Finally admit two eight-page workload working sets: retained chat/editor
    // data plus the active format/rewrite peak. Thus 12 + (76 - 8) + 2*8 = 96.
    assert_eq!(STD_LOADER_PAGES, 8 + 4);
    assert_eq!(STD_LOADER_PAGES + STD_PEAK_ANONYMOUS, 20);
    assert_eq!(MAX_LIVE_PAGES, 12 + (76 - 8) + 2 * STD_PEAK_ANONYMOUS);
    assert_eq!(MAX_LIVE_PAGES, 96);
    assert_eq!(MAX_PAGES_PER_MAPPING, 96);
    assert_eq!(MAX_MAPPING_BYTES, 96 * PAGE_SIZE);
    const { assert!(MAX_LIVE_PAGES >= STD_LOADER_PAGES + STD_PEAK_ANONYMOUS) };
    const { assert!(MAX_LIVE_PAGES >= 76 + 4) };

    // Four loader/stack VMAs and two surface VMAs share the array with four
    // times the measured eight-mapping anonymous peak (Vec/String growth,
    // HashMap resize, and format! output, including realloc's old+new peak).
    assert_eq!(MAX_LIVE_VMAS, STD_LOADER_VMAS + 2 + 4 * STD_PEAK_ANONYMOUS);
    assert_eq!(MAX_LIVE_VMAS, 38);
    assert_eq!(MAX_WINDOW_SPAN, 1024 * PAGE_SIZE);
    assert_eq!(MAX_WINDOW_SPAN, 4 * 1024 * 1024);
    assert_eq!(
        MAX_WINDOW_SPAN,
        STD_PEAK_ANONYMOUS as u64 * WORKLOAD_CYCLES * PAGE_SIZE * 4 / 3
    );
}

#[test]
fn std_demand_is_admitted_and_every_cap_refuses_its_runaway() {
    // Per-mapping requests are checked before rounding: one byte above the
    // 96-page cap is EINVAL, never a successful 96-page rounded request.
    assert_eq!(
        MappingRequest::new(MAX_MAPPING_BYTES + 1),
        Err(Errno::Invalid)
    );
    assert_eq!(Errno::Invalid.code(), -1);

    // Loader + stack (12) plus an 84-page anonymous mapping reaches exactly 96.
    let mut pages = std_vm_set();
    reserve(&mut pages, 84);
    assert_eq!(pages.live_pages(), MAX_LIVE_PAGES);
    let before = pages;
    assert_eq!(
        pages.plan(MappingRequest::new(PAGE_SIZE).unwrap()),
        Err(Errno::NoMemory)
    );
    assert_eq!(pages, before);
    assert_eq!(Errno::NoMemory.code(), -12);

    // Four fixed + two surface + 32 anonymous VMAs fill all 38 slots without
    // confusing the independent surface-page budget with live anonymous pages.
    let mut slots = std_vm_set();
    let surface_base = slots.limit();
    slots.insert_surface(surface_base, PAGE_SIZE).unwrap();
    slots
        .insert_surface(surface_base + PAGE_SIZE, PAGE_SIZE)
        .unwrap();
    for _ in 0..(4 * STD_PEAK_ANONYMOUS) {
        reserve(&mut slots, 1);
    }
    assert_eq!(slots.regions().iter().filter(|r| r.is_live()).count(), 38);
    assert_eq!(slots.live_pages(), 12 + 32);
    assert_eq!(slots.surface_pages(), 2);
    let before = slots;
    assert_eq!(
        slots.plan(MappingRequest::new(PAGE_SIZE).unwrap()),
        Err(Errno::NoMemory)
    );
    assert_eq!(slots, before);

    // A workload cycle conservatively maps eight pages concurrently and then
    // frees them. The 96-cycle policy demand consumes 768 cumulative pages;
    // 4/3 headroom admits 128 cycles (1024 pages). The next cycle must fail at
    // the high-water limit even though only the 12 loader pages remain live.
    let mut window = std_vm_set();
    for cycle in 0..128 {
        let mut bases = [0_u64; STD_PEAK_ANONYMOUS];
        for base in &mut bases {
            *base = reserve(&mut window, 1);
        }
        assert_eq!(window.live_pages(), STD_LOADER_PAGES + STD_PEAK_ANONYMOUS);
        if cycle + 1 == WORKLOAD_CYCLES {
            assert_eq!(window.next(), STD_BRK_END + 768 * PAGE_SIZE);
        }
        for base in bases {
            release_page(&mut window, base);
        }
        assert_eq!(window.live_pages(), STD_LOADER_PAGES);
    }
    assert_eq!(window.next(), STD_BRK_END + MAX_WINDOW_SPAN);
    let before = window;
    assert_eq!(
        window.plan(MappingRequest::new(PAGE_SIZE).unwrap()),
        Err(Errno::NoMemory)
    );
    assert_eq!(window, before);
}

#[test]
fn table_frame_bound_covers_unaligned_window_and_surface_and_fails_beyond_it() {
    const PT_SPAN: u64 = 512 * PAGE_SIZE;
    const SURFACE_BYTES: u64 = MAX_SURFACE_SPAN_BYTES;

    assert_eq!(SURFACE_BYTES, 16 * 1024 * 1024);
    assert_eq!(max_pt_frames_for_span(0), Some(0));
    assert_eq!(max_pt_frames_for_span(1), Some(1));
    assert_eq!(max_pt_frames_for_span(PAGE_SIZE), Some(2));
    assert_eq!(max_pt_frames_for_span(PT_SPAN), Some(2));
    assert_eq!(max_pt_frames_for_span(4 * 1024 * 1024), Some(3));
    assert_eq!(max_pt_frames_for_span(SURFACE_BYTES), Some(9));
    assert_eq!(
        max_pt_frames_for_span(MAX_WINDOW_SPAN + SURFACE_BYTES),
        Some(11)
    );
    assert_eq!(max_pt_frames_for_span(u64::MAX), None);

    // The kernel starts mappings on page boundaries. Put the window's first
    // page in a PT's last page, its worst aligned position. The 4 MiB window
    // touches PT 0,1,2; the adjacent 16 MiB surface band touches PT 2 through
    // PT 10. They share PT 2, so the exact worst case is 3 + 9 - 1 = 11.
    let start = PT_SPAN - PAGE_SIZE;
    let window_last = (start + MAX_WINDOW_SPAN - 1) / PT_SPAN;
    let surface_start = start + MAX_WINDOW_SPAN;
    let surface_last = (surface_start + SURFACE_BYTES - 1) / PT_SPAN;
    assert_eq!((start / PT_SPAN, window_last), (0, 2));
    assert_eq!((surface_start / PT_SPAN, surface_last), (2, 10));
    assert_eq!(MAX_TABLE_FRAMES_PER_PROCESS, 3 + 9 - 1);
    assert_eq!(MAX_TABLE_FRAMES_PER_PROCESS, 11);
    assert_eq!(
        max_table_frames_for_adjacent_spans(MAX_WINDOW_SPAN, SURFACE_BYTES),
        Some(11)
    );
    assert!(table_frame_inventory_admits(MAX_WINDOW_SPAN, SURFACE_BYTES));

    // The conservative any-byte-alignment helper charges a twelfth PT for one
    // page beyond the cumulative band. The predicate also refuses even one byte
    // beyond the policy bound, although that byte alone would not increase the
    // generic worst-alignment PT count. No policy-admitted layout can exhaust
    // the array.
    assert_eq!(
        max_table_frames_for_adjacent_spans(MAX_WINDOW_SPAN, SURFACE_BYTES + PAGE_SIZE),
        Some(12)
    );
    assert!(!table_frame_inventory_admits(
        MAX_WINDOW_SPAN,
        SURFACE_BYTES + PAGE_SIZE
    ));
    assert!(!table_frame_inventory_admits(
        MAX_WINDOW_SPAN,
        SURFACE_BYTES + 1
    ));
    assert!(!table_frame_inventory_admits(u64::MAX, SURFACE_BYTES));

    // The loader owns root + PDPT + PD + low PT + stack PT. If its low PT is
    // also the first PT above, the physical total is 5 + 10 = 15. Budgeting
    // all eleven policy PTs as new gives a conservative 5 + 11 = 16. Both fit
    // the separate 64-table allocator bound.
    assert_eq!(5 + (MAX_TABLE_FRAMES_PER_PROCESS - 1), 15);
    const { assert!(5 + MAX_TABLE_FRAMES_PER_PROCESS <= 64) };
}

#[test]
fn worst_kernel_path_stack_budget_sums_real_call_chains() {
    // Conservative source-level accounting composes every real call chain; it
    // is not a maximum over unrelated per-function sums. `Frame` is a u64
    // newtype without a niche, so these host mirrors have exactly the kernel
    // arrays' element sizes. The release-frame measurements for elf::parse and
    // the syscall entry are explicit terms rather than hidden in a percentage.
    const VMA_BYTES: usize = size_of::<VmaSet>();
    const FRAMES_BYTES: usize = size_of::<Option<u64>>() * MAX_PAGES_PER_MAPPING;
    const PTES_BYTES: usize = size_of::<u64>() * MAX_PAGES_PER_MAPPING;
    const RELEASES_BYTES: usize = size_of::<Option<(u64, u64, u64)>>() * MAX_PAGES_PER_MAPPING;
    const INITIALIZE_BYTES: usize = VMA_BYTES;
    const ELF_PARSE_BYTES: usize = 792;
    const DISPATCH_INNER_BYTES: usize = 440;
    const SYSCALL_HOOK_BYTES: usize = 40;
    const INTERRUPT_DISPATCH_BYTES: usize = 168;
    const CPU_AND_ISR_ENTRY_BYTES: usize = 184;
    const SYSCALL_ENTRY_BYTES: usize = DISPATCH_INNER_BYTES
        + SYSCALL_HOOK_BYTES
        + INTERRUPT_DISPATCH_BYTES
        + CPU_AND_ISR_ENTRY_BYTES;

    // sys_mmap's arrays and map_surface's dry-run snapshot are static scratch
    // under IF=0. Each path still publishes one VmaSet by value. initialize
    // deliberately retains its own stack VmaSet: publishing it only after
    // complete validation is what preserves no-partial-state-on-failure.
    const MMAP_LOCAL_BYTES: usize = VMA_BYTES;
    const SURFACE_MAP_LOCAL_BYTES: usize = VMA_BYTES;
    const MUNMAP_LOCAL_BYTES: usize = VMA_BYTES + RELEASES_BYTES;
    const TEARDOWN_LOCAL_BYTES: usize = VMA_BYTES + RELEASES_BYTES;
    const MMAP_CHAIN_BYTES: usize =
        MMAP_LOCAL_BYTES + INITIALIZE_BYTES + ELF_PARSE_BYTES + SYSCALL_ENTRY_BYTES;
    const SURFACE_CHAIN_BYTES: usize =
        SURFACE_MAP_LOCAL_BYTES + INITIALIZE_BYTES + ELF_PARSE_BYTES + SYSCALL_ENTRY_BYTES;
    const MUNMAP_CHAIN_BYTES: usize = MUNMAP_LOCAL_BYTES + SYSCALL_ENTRY_BYTES;
    const TEARDOWN_CHAIN_BYTES: usize = TEARDOWN_LOCAL_BYTES + SYSCALL_ENTRY_BYTES;
    const WORST_MAP_CHAIN_BYTES: usize = if MMAP_CHAIN_BYTES > SURFACE_CHAIN_BYTES {
        MMAP_CHAIN_BYTES
    } else {
        SURFACE_CHAIN_BYTES
    };
    const WORST_RELEASE_CHAIN_BYTES: usize = if MUNMAP_CHAIN_BYTES > TEARDOWN_CHAIN_BYTES {
        MUNMAP_CHAIN_BYTES
    } else {
        TEARDOWN_CHAIN_BYTES
    };
    const WORST_PATH_BYTES: usize = if WORST_MAP_CHAIN_BYTES > WORST_RELEASE_CHAIN_BYTES {
        WORST_MAP_CHAIN_BYTES
    } else {
        WORST_RELEASE_CHAIN_BYTES
    };

    assert_eq!(size_of::<mmpolicy::Region>(), 32);
    assert_eq!(VMA_BYTES, 48 + 38 * 32);
    assert_eq!(VMA_BYTES, 1264);
    const { assert!(VMA_BYTES <= 8 * 1024) };

    // These are size checks even though the mmap arrays are now static: moving
    // either array back into sys_mmap must not silently invalidate the chain
    // accounting. The source assertions below make that structural mutation
    // fail here rather than relying on an optional objdump installation.
    assert_eq!(FRAMES_BYTES, 1536);
    assert_eq!(PTES_BYTES, 768);
    let kernel_mm = include_str!("../../kernel/src/userland/mm.rs");
    for required in [
        "static MM_SCRATCH: MmScratchCell",
        "mmap_frames: [Option<Frame>; MAX_PAGES_PER_MAPPING]",
        "mmap_ptes: [u64; MAX_PAGES_PER_MAPPING]",
        "surface_policy_check: VmaSet",
    ] {
        assert!(
            kernel_mm.contains(required),
            "kernel mm scratch declaration is missing: {required}"
        );
    }
    for forbidden in [
        "let mut frames = [None; MAX_PAGES_PER_MAPPING];",
        "let mut ptes = [0u64; MAX_PAGES_PER_MAPPING];",
        "let mut policy_check = mm.vmas;",
    ] {
        assert!(
            !kernel_mm.contains(forbidden),
            "large mm scratch returned to the kernel stack: {forbidden}"
        );
    }

    assert_eq!(SYSCALL_ENTRY_BYTES, 832);
    assert_eq!(INITIALIZE_BYTES, 1264);
    assert_eq!(ELF_PARSE_BYTES, 792);
    assert_eq!(MMAP_LOCAL_BYTES, 1264);
    assert_eq!(SURFACE_MAP_LOCAL_BYTES, 1264);
    assert_eq!(MMAP_CHAIN_BYTES, 1264 + 1264 + 792 + 832);
    assert_eq!(SURFACE_CHAIN_BYTES, 1264 + 1264 + 792 + 832);

    // sys_munmap's releases and teardown_pid's captured remain stack arrays.
    // Their conservative chains are therefore the source-level worst case,
    // even though the independently measured LLVM peak is the mmap chain.
    assert_eq!(RELEASES_BYTES, 3072);
    assert_eq!(MUNMAP_CHAIN_BYTES, 4336 + 832);
    assert_eq!(TEARDOWN_CHAIN_BYTES, 4336 + 832);
    assert_eq!(WORST_PATH_BYTES, 5168);
    assert_eq!(WORST_PATH_BYTES * 100 / KERNEL_STACK_BYTES, 31);
    assert_eq!(KERNEL_STACK_BYTES - WORST_PATH_BYTES, 11_216);
    const { assert!(MMAP_CHAIN_BYTES * 100 <= 30 * KERNEL_STACK_BYTES) };
    const { assert!(SURFACE_CHAIN_BYTES * 100 <= 30 * KERNEL_STACK_BYTES) };
    const { assert!(WORST_PATH_BYTES <= KERNEL_STACK_BYTES) };
}
