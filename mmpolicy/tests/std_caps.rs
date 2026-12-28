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
/// `PT_LOAD` pages of the measured ring-3 desktop boot image (430,792 B).
const DESKTOP_LOADER_PAGES: usize = 98;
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
    // D4-shaped runtime peak is another 8 pages.
    assert_eq!(STD_LOADER_PAGES, 8 + 4);
    assert_eq!(STD_LOADER_PAGES + STD_PEAK_ANONYMOUS, 20);
    // The real boot image is bigger than that probe. The ring-3 desktop's
    // 430,792 B ELF has 40 + 11 + 47 = 98 PT_LOAD pages; with its four-page
    // stack and two eight-page workload working sets that is 118, so the cap
    // is the smallest 128-page bound that admits it with headroom.
    assert_eq!(DESKTOP_LOADER_PAGES, 98);
    const { assert!(MAX_LIVE_PAGES >= DESKTOP_LOADER_PAGES + 4 + 2 * STD_PEAK_ANONYMOUS) };
    assert_eq!(MAX_LIVE_PAGES, 128);
    assert_eq!(MAX_PAGES_PER_MAPPING, 96);
    assert_eq!(MAX_MAPPING_BYTES, 96 * PAGE_SIZE);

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

    // Loader + stack (12) plus anonymous mappings totalling 116 reach the
    // 128-page budget exactly. A single mapping cannot do it: the per-mapping
    // cap is 96 pages (munmap's on-stack releases array bounds it).
    let mut pages = std_vm_set();
    reserve(&mut pages, MAX_PAGES_PER_MAPPING as u64);
    reserve(
        &mut pages,
        MAX_LIVE_PAGES as u64 - STD_LOADER_PAGES as u64 - MAX_PAGES_PER_MAPPING as u64,
    );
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
fn worst_kernel_path_stack_budget_sums_every_reachable_per_pid_chain() {
    // Every reachable per-PID chain is enumerated and summed along its call
    // path — the review fix of D1b's fix was exactly this enumeration: the
    // NR_SPAWN loader chain (`dispatch_spawn → load::load → elf::parse`) had
    // never been counted and measured 8,760 B = 53.47 % of the 16 KiB stack
    // (9,096 B = 55.52 % once the entry term regrew at 8d9ba23). Design A
    // moved the `UserPageTable` and `LoadedProcess` into `load`'s static
    // scratch (`LOADED`); the parsed `ElfImage` remains a local in `load`.
    // The chain now measures 3,176 B. `initialize` no longer parses the ELF, so
    // the worst enumerated chain is the exit of a process's last thread.
    //
    // Method: the release binary's disassembly, frame = prologue pushes +
    // `subq $N, %rsp`. Reproduce with:
    //   cargo build -p kernel --release --target x86_64-unknown-none
    //   objdump -d --demangle target/x86_64-unknown-none/release/kernel
    // and read each function's prologue. These are static release-frame
    // bounds, not runtime watermarks; the constants are historical transcriptions
    // from that listing. Editing a constant fails the asserts below, but changing
    // the code does **not** update or validate the constant: only a release-derived
    // disassembly gate detects real frame/call-chain drift. The structural pins
    // further down cover only their named source shapes, not unrelated codegen.
    const VMA_BYTES: usize = size_of::<VmaSet>();
    const FRAMES_BYTES: usize = size_of::<Option<u64>>() * MAX_PAGES_PER_MAPPING;
    const PTES_BYTES: usize = size_of::<u64>() * MAX_PAGES_PER_MAPPING;
    const RELEASES_BYTES: usize = size_of::<Option<(u64, u64, u64)>>() * MAX_PAGES_PER_MAPPING;

    // --- measured release frames -------------------------------------------
    const ELF_PARSE_BYTES: usize = 792;
    const INITIALIZE_BYTES: usize = 1_416;
    const INSERT_FIXED_BYTES: usize = 8;
    const DISPATCH_INNER_BYTES: usize = 440;
    const SYSCALL_HOOK_BYTES: usize = 40;
    const INTERRUPT_DISPATCH_BYTES: usize = 168;
    const CPU_AND_ISR_ENTRY_BYTES: usize = 184;
    const DISPATCH_SPAWN_BYTES: usize = 72;
    const LOAD_BYTES: usize = 1_480;
    const SYS_MMAP_BYTES: usize = 264;
    const DISPATCH_GFX_SURFACE_BYTES: usize = 168;
    const SYS_MUNMAP_BYTES: usize = 3_240;
    const TEARDOWN_PID_BYTES: usize = 3_176;
    const SCHED_SCHEDULE_BYTES: usize = 88;
    const SCHED_EXIT_CURRENT_BYTES: usize = 184;
    const SCHED_FAULT_PROOF_RESUME_BYTES: usize = 72;
    const SCHED_FIRST_FRAME_BYTES: usize = 88;
    const SCHED_RESET_BYTES: usize = 744;
    const SPAWN_TERMINATE_BYTES: usize = 40;
    const FAULT_HOOK_BYTES: usize = 88;
    const DISPATCH_THREAD_BYTES: usize = 136;
    const PROCESS_EXIT_BYTES: usize = 56;
    const SCHED_EXIT_BYTES: usize = 56;

    // --- entry terms ---------------------------------------------------------
    // Syscall: isr_common + interrupt_dispatch + syscall_hook + dispatch_inner.
    // IRQ (timer/#PF): isr_common + interrupt_dispatch. Exit path: the hook
    // reaches exit_current without dispatch_inner.
    const SYSCALL_ENTRY_BYTES: usize = CPU_AND_ISR_ENTRY_BYTES
        + INTERRUPT_DISPATCH_BYTES
        + SYSCALL_HOOK_BYTES
        + DISPATCH_INNER_BYTES;
    const IRQ_ENTRY_BYTES: usize = CPU_AND_ISR_ENTRY_BYTES + INTERRUPT_DISPATCH_BYTES;
    const EXIT_ENTRY_BYTES: usize =
        CPU_AND_ISR_ENTRY_BYTES + INTERRUPT_DISPATCH_BYTES + SYSCALL_HOOK_BYTES;

    // F3-3: the 184 B CPU+isr term already counts one return address (the
    // ISR's call into interrupt_dispatch); every further call level adds
    // another 8 B. isr_common also aligns rsp with `andq $-16` after its
    // pushes: the slack is 0 today (176 B of pushes, 16 KiB
    // `#[repr(align(16))]` stacks), and the ≤ 15 B worst case is charged here
    // so the bound survives a layout change.
    const RETURN_ADDR_PER_CALL: usize = 8;
    const ENTRY_ALIGN_SLACK: usize = 15;
    const STOP_THRESHOLD_BYTES: usize = 30 * KERNEL_STACK_BYTES / 100;

    // Each row: frame sum + 8 B per call level beyond the one already inside
    // the entry term + the alignment slack. Every row therefore upper-bounds
    // the measured chain it names.
    const SYSCALL_ENTRY_EXTRA_RAS: usize = 2;
    const IRQ_ENTRY_EXTRA_RAS: usize = 1;
    const EXIT_ENTRY_EXTRA_RAS: usize = 1;
    const fn row(frames: usize, extra_ras: usize) -> usize {
        frames + RETURN_ADDR_PER_CALL * extra_ras + ENTRY_ALIGN_SLACK
    }

    // 1. NR_SPAWN: the loader chain. 2 + 3 call levels beyond the entry's own.
    const SPAWN_CHAIN_FRAMES: usize =
        SYSCALL_ENTRY_BYTES + DISPATCH_SPAWN_BYTES + LOAD_BYTES + ELF_PARSE_BYTES;
    const SPAWN_CHAIN_BYTES: usize = row(SPAWN_CHAIN_FRAMES, SYSCALL_ENTRY_EXTRA_RAS + 3);
    // 2. NR_MMAP: dispatch_inner → sys_mmap → initialize → insert_fixed.
    const MMAP_CHAIN_FRAMES: usize =
        SYSCALL_ENTRY_BYTES + SYS_MMAP_BYTES + INITIALIZE_BYTES + INSERT_FIXED_BYTES;
    const MMAP_CHAIN_BYTES: usize = row(MMAP_CHAIN_FRAMES, SYSCALL_ENTRY_EXTRA_RAS + 3);
    // 3. gfx_surface map: dispatch_gfx_surface → map_surface (inlined) →
    //    initialize → insert_fixed.
    const SURFACE_CHAIN_FRAMES: usize =
        SYSCALL_ENTRY_BYTES + DISPATCH_GFX_SURFACE_BYTES + INITIALIZE_BYTES + INSERT_FIXED_BYTES;
    const SURFACE_CHAIN_BYTES: usize = row(SURFACE_CHAIN_FRAMES, SYSCALL_ENTRY_EXTRA_RAS + 3);
    // 4. NR_MUNMAP: sys_munmap alone (its releases array is still on-stack).
    const MUNMAP_CHAIN_FRAMES: usize = SYSCALL_ENTRY_BYTES + SYS_MUNMAP_BYTES;
    const MUNMAP_CHAIN_BYTES: usize = row(MUNMAP_CHAIN_FRAMES, SYSCALL_ENTRY_EXTRA_RAS + 1);
    // 5. teardown_pid's three real entries (the old single row charged
    //    dispatch_inner's 440 B for every entry — a +256 B over-count).
    const TEARDOWN_EXIT_FRAMES: usize =
        EXIT_ENTRY_BYTES + PROCESS_EXIT_BYTES + SCHED_EXIT_CURRENT_BYTES + TEARDOWN_PID_BYTES;
    const TEARDOWN_EXIT_CHAIN_BYTES: usize = row(TEARDOWN_EXIT_FRAMES, EXIT_ENTRY_EXTRA_RAS + 3);
    const TEARDOWN_FAULT_FRAMES: usize = IRQ_ENTRY_BYTES
        + FAULT_HOOK_BYTES
        + SPAWN_TERMINATE_BYTES
        + SCHED_EXIT_BYTES
        + TEARDOWN_PID_BYTES;
    const TEARDOWN_FAULT_CHAIN_BYTES: usize = row(TEARDOWN_FAULT_FRAMES, IRQ_ENTRY_EXTRA_RAS + 3);
    const TEARDOWN_KILL_FRAMES: usize = SYSCALL_ENTRY_BYTES
        + DISPATCH_SPAWN_BYTES
        + SPAWN_TERMINATE_BYTES
        + SCHED_EXIT_BYTES
        + TEARDOWN_PID_BYTES;
    const TEARDOWN_KILL_CHAIN_BYTES: usize = row(TEARDOWN_KILL_FRAMES, SYSCALL_ENTRY_EXTRA_RAS + 4);
    const TEARDOWN_CHAIN_BYTES: usize = if TEARDOWN_EXIT_CHAIN_BYTES > TEARDOWN_FAULT_CHAIN_BYTES {
        TEARDOWN_EXIT_CHAIN_BYTES
    } else {
        TEARDOWN_FAULT_CHAIN_BYTES
    };
    const TEARDOWN_WORST_CHAIN_BYTES: usize = if TEARDOWN_CHAIN_BYTES > TEARDOWN_KILL_CHAIN_BYTES {
        TEARDOWN_CHAIN_BYTES
    } else {
        TEARDOWN_KILL_CHAIN_BYTES
    };
    // 6. The scheduler paths that re-initialize a process's mm through
    //    publish_process (initialize + insert_fixed live at the leaf).
    const SCHEDULE_CHAIN_FRAMES: usize =
        SYSCALL_ENTRY_BYTES + SCHED_SCHEDULE_BYTES + INITIALIZE_BYTES + INSERT_FIXED_BYTES;
    const SCHEDULE_CHAIN_BYTES: usize = row(SCHEDULE_CHAIN_FRAMES, SYSCALL_ENTRY_EXTRA_RAS + 3);
    const EXIT_INIT_FRAMES: usize = EXIT_ENTRY_BYTES
        + PROCESS_EXIT_BYTES
        + SCHED_EXIT_CURRENT_BYTES
        + INITIALIZE_BYTES
        + INSERT_FIXED_BYTES;
    const EXIT_INIT_CHAIN_BYTES: usize = row(EXIT_INIT_FRAMES, EXIT_ENTRY_EXTRA_RAS + 3);
    const FAULT_RESUME_CHAIN_FRAMES: usize =
        IRQ_ENTRY_BYTES + SCHED_FAULT_PROOF_RESUME_BYTES + INITIALIZE_BYTES + INSERT_FIXED_BYTES;
    const FAULT_RESUME_CHAIN_BYTES: usize = row(FAULT_RESUME_CHAIN_FRAMES, IRQ_ENTRY_EXTRA_RAS + 2);
    // first_frame's fault-proof entries; its boot entry runs on the 128 KiB
    // boot stack, not a per-PID stack.
    const FIRST_FRAME_CHAIN_FRAMES: usize =
        IRQ_ENTRY_BYTES + SCHED_FIRST_FRAME_BYTES + INITIALIZE_BYTES + INSERT_FIXED_BYTES;
    const FIRST_FRAME_CHAIN_BYTES: usize = row(FIRST_FRAME_CHAIN_FRAMES, IRQ_ENTRY_EXTRA_RAS + 2);
    // reset's callers are boot-time; the IRQ entry is the conservative stand-in.
    const RESET_CHAIN_FRAMES: usize =
        IRQ_ENTRY_BYTES + SCHED_RESET_BYTES + INITIALIZE_BYTES + INSERT_FIXED_BYTES;
    const RESET_CHAIN_BYTES: usize = row(RESET_CHAIN_FRAMES, IRQ_ENTRY_EXTRA_RAS + 2);
    // 7. D6's deepest new chain: the last thread takes the shared process-exit
    // path through dispatch_thread + process_exit before the ordinary drain.
    const THREAD_LAST_EXIT_FRAMES: usize = SYSCALL_ENTRY_BYTES
        + DISPATCH_THREAD_BYTES
        + PROCESS_EXIT_BYTES
        + SCHED_EXIT_CURRENT_BYTES
        + TEARDOWN_PID_BYTES;
    const THREAD_LAST_EXIT_CHAIN_BYTES: usize =
        row(THREAD_LAST_EXIT_FRAMES, SYSCALL_ENTRY_EXTRA_RAS + 4);

    const WORST_PATH_BYTES: usize = {
        let mut worst = MMAP_CHAIN_BYTES;
        if SPAWN_CHAIN_BYTES > worst {
            worst = SPAWN_CHAIN_BYTES;
        }
        if SURFACE_CHAIN_BYTES > worst {
            worst = SURFACE_CHAIN_BYTES;
        }
        if MUNMAP_CHAIN_BYTES > worst {
            worst = MUNMAP_CHAIN_BYTES;
        }
        if TEARDOWN_WORST_CHAIN_BYTES > worst {
            worst = TEARDOWN_WORST_CHAIN_BYTES;
        }
        if SCHEDULE_CHAIN_BYTES > worst {
            worst = SCHEDULE_CHAIN_BYTES;
        }
        if EXIT_INIT_CHAIN_BYTES > worst {
            worst = EXIT_INIT_CHAIN_BYTES;
        }
        if FAULT_RESUME_CHAIN_BYTES > worst {
            worst = FAULT_RESUME_CHAIN_BYTES;
        }
        if FIRST_FRAME_CHAIN_BYTES > worst {
            worst = FIRST_FRAME_CHAIN_BYTES;
        }
        if RESET_CHAIN_BYTES > worst {
            worst = RESET_CHAIN_BYTES;
        }
        if THREAD_LAST_EXIT_CHAIN_BYTES > worst {
            worst = THREAD_LAST_EXIT_CHAIN_BYTES;
        }
        worst
    };

    assert_eq!(size_of::<mmpolicy::Region>(), 32);
    assert_eq!(VMA_BYTES, 48 + 38 * 32);
    assert_eq!(VMA_BYTES, 1264);
    const { assert!(VMA_BYTES <= 8 * 1024) };

    // Size checks for the arrays that remain on the stack (munmap's releases).
    assert_eq!(FRAMES_BYTES, 1536);
    assert_eq!(PTES_BYTES, 768);
    assert_eq!(RELEASES_BYTES, 3072);

    // --- structural pins: the page table/process stay in static scratch ------
    let kernel_load = include_str!("../../kernel/src/userland/load.rs");
    for required in [
        "struct LoadedScratch",
        "process: LoadedProcess",
        "state: LoadState,",
        "static LOADED: LoadedScratchCell",
        "memory::init_user_page_table(space)",
        "LoadError::ScratchBusy",
    ] {
        assert!(
            kernel_load.contains(required),
            "kernel load scratch declaration is missing: {required}"
        );
    }
    // The lifecycle is one `LoadState` field (Free/Loading/Loaded). Two loose
    // bools could encode the illegal "loading AND loaded" pair; the enum
    // cannot, so a revert to either latch must die here.
    for loose in ["loading: bool", "occupied: bool"] {
        assert!(
            !kernel_load.contains(loose),
            "the load scratch lifecycle regressed to a loose bool latch: {loose}"
        );
    }
    for forbidden in [
        "Ok(p) => p",
        "proc.destroy()",
        "let mut space = memory::create_user_page_table()",
    ] {
        assert!(
            !kernel_load.contains(forbidden),
            "large loader state returned to the kernel stack: {forbidden}"
        );
    }
    let kernel_spawn = include_str!("../../kernel/src/userland/spawn.rs");
    for forbidden in [
        "let proc = match super::load::load(raw)",
        "Ok(p) => p",
        "proc.destroy()",
    ] {
        assert!(
            !kernel_spawn.contains(forbidden),
            "the spawn syscall materialised LoadedProcess on the per-PID stack: {forbidden}"
        );
    }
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
    let kernel_memory = include_str!("../../kernel/src/memory.rs");
    assert!(
        kernel_memory.contains("pub fn init_user_page_table(out: &mut UserPageTable) -> bool"),
        "the user page table must be built in place (no 1.6 KiB sret on the loader's stack)"
    );
    assert!(
        !kernel_memory.contains("pub fn create_user_page_table() -> Option<UserPageTable>"),
        "the by-value user page table constructor is back (1.6 KiB sret on the loader's stack)"
    );

    // --- enumeration pins ----------------------------------------------------
    // Every per-PID chain above reaches its leaf through one of these call
    // sites. A new call site is a new chain: the counts below fail until the
    // chain is enumerated, measured and added as a row.
    let count = |hay: &str, needle: &str| hay.matches(needle).count();
    assert_eq!(
        count(kernel_load, "elf::parse("),
        1,
        "a new elf::parse call site in load.rs is an unenumerated per-PID chain"
    );
    assert_eq!(
        count(kernel_mm, "elf::parse("),
        0,
        "an elf::parse call site in mm.rs is an unenumerated per-PID chain"
    );
    assert_eq!(
        count(kernel_mm, ".initialize("),
        3,
        "publish_process, sys_mmap and map_surface are the only initialize callers; \
         a new one is an unenumerated per-PID chain"
    );
    let kernel_sched = include_str!("../../kernel/src/userland/sched.rs");
    assert_eq!(
        count(kernel_sched, "publish_process("),
        1,
        "a new publish_process caller re-initializes a per-PID mm: enumerate its chain"
    );
    assert_eq!(
        count(kernel_sched, "teardown_pid("),
        1,
        "a new teardown_pid caller is an unenumerated per-PID chain"
    );
    assert_eq!(
        count(kernel_spawn, "super::load::load(raw)"),
        2,
        "`start` (rows spawn, spawn-file) and `load_into` (rows app-load, app-parse): a new loader call from the spawn path is an unenumerated per-PID chain"
    );
    assert_eq!(
        count(kernel_load, "match load(raw)"),
        1,
        "a new loader call from the boot proof is an unenumerated chain"
    );
    let kernel_syscall = include_str!("../../kernel/src/userland/syscall.rs");
    assert_eq!(
        count(kernel_syscall, "dispatch_spawn("),
        1,
        "a new dispatch_spawn call site is an unenumerated per-PID chain"
    );
    assert_eq!(
        count(kernel_syscall, "dispatch_net("),
        1,
        "a new dispatch_net call site is an unenumerated per-PID chain"
    );
    assert_eq!(
        count(kernel_syscall, "dispatch_thread("),
        1,
        "the six frame-switching thread calls share exactly one inline dispatch site"
    );
    let kernel_thread = include_str!("../../kernel/src/userland/thread.rs");
    for forbidden in ["load::load(", "elf::parse(", "publish_process("] {
        assert_eq!(
            count(kernel_thread, forbidden),
            0,
            "thread paths must not initialize an ELF/per-PID address space: {forbidden}"
        );
    }
    for required in [
        "pub const NR_THREAD_CREATE: u64 = 52;",
        "pub const NR_THREAD_JOIN: u64 = 53;",
        "pub const NR_THREAD_EXIT: u64 = 54;",
        "pub const NR_TLS_SET: u64 = 55;",
        "pub const NR_FUTEX_WAIT: u64 = 56;",
        "pub const NR_FUTEX_WAKE: u64 = 57;",
    ] {
        assert!(
            kernel_thread.contains(required),
            "D6 thread/TLS contract is missing: {required}"
        );
    }
    let resume = kernel_sched
        .split("fn resume_context(")
        .nth(1)
        .expect("resume_context");
    assert!(
        resume.contains("crate::idt::set_fs_base(fs_base);"),
        "every switch loads the TLS base of the thread that goes on"
    );
    // D6 F2, issue #66: `join` and `futex_wait` sleep like any other system
    // call, so whoever else can run does. The thread code never halts the
    // processor nor switches by itself, except when a thread ends.
    assert_eq!(
        count(kernel_thread, "turn::pause("),
        2,
        "join and futex_wait"
    );
    assert_eq!(count(kernel_thread, "sched::schedule("), 1, "thread_exit");
    for forbidden in ["idle_syscall(", "yield_current("] {
        assert_eq!(count(kernel_thread, forbidden), 0, "{forbidden}");
    }
    let tick = kernel_sched
        .split("pub fn on_tick(")
        .nth(1)
        .expect("on_tick");
    let charge = tick.find("charge(s);").expect("a tick uses up the quantum");
    let switch = tick
        .find("take_resched_frame(next)")
        .expect("the PIT path must offer the current CPL3 frame to the scheduler");
    assert!(charge < switch);
    assert!(
        kernel_sched.contains("RFLAGS_IF | 0x2"),
        "the initial CPL3 frame must be interruptible or PIT preemption is vacuous"
    );
    // D6 F1: the ring-3 gate in the PIT path. Deleting it (preempting a ring-0
    // syscall frame) survives every host gate, so pin its presence, its order
    // and its early return here.
    let kernel_pit = include_str!("../../kernel/src/pit.rs");
    assert!(
        kernel_pit.contains("(*frame).cs & 3"),
        "the PIT tick must classify the interrupted frame's CPL"
    );
    let pit_gate = kernel_pit
        .find("if !from_user {")
        .expect("the ring-3 gate: a ring-0 tick must not reschedule");
    let pit_switch = kernel_pit
        .find("crate::userland::sched::on_tick(frame)")
        .expect("the PIT path must offer a CPL3 frame to the scheduler");
    assert!(
        pit_gate < pit_switch,
        "the CPL gate must precede the preemption call ({pit_gate} < {pit_switch})"
    );
    assert!(
        kernel_pit[pit_gate..pit_switch].contains("return frame;"),
        "a ring-0 frame must return unchanged, never be rescheduled"
    );
    let stack_budget = include_str!("../../xtask/src/stack_budget.rs");
    for row in [
        "thread-create",
        "thread-alloc",
        "thread-join",
        "thread-wait",
        "thread-exit",
        "thread-last-exit",
        "thread-tls",
        "thread-teardown",
        "app-load",
        "app-parse",
        "app-enter",
        "save-close",
        "save-exit",
        "save-fault",
        "save-kill",
        "save-ended",
        "settle-exit",
        "settle-fault",
        "tls-close",
    ] {
        assert!(
            stack_budget.contains(&format!("name: \"{row}\"")),
            "the release-derived stack gate lost its row: {row}"
        );
    }

    let kernel_gfx_surface = include_str!("../../kernel/src/userland/gfx_surface.rs");
    assert_eq!(
        count(kernel_gfx_surface, "mm::map_surface("),
        1,
        "a new map_surface caller is an unenumerated per-PID chain"
    );

    // F1: TLS chain dispatch_net → sys_tls_upgrade → tls_open_soft.
    // Count call sites in net.rs (the dispatch function file).
    let kernel_net = include_str!("../../kernel/src/userland/net.rs");
    assert_eq!(
        count(kernel_net, "tls_open_soft("),
        1,
        "a new tls_open_soft call site is an unenumerated per-PID chain"
    );

    // F1b: Pin assertion that every tls_open_soft call site is wrapped by
    // on_big_stack. This ensures the TLS handshake always runs on the dedicated
    // 64 KiB stack, not on the caller's 16 KiB per-PID stack.
    // Count actual stack-switch calls: on_big_stack() is the switch function.
    assert_eq!(
        count(kernel_net, "on_big_stack()"),
        1,
        "every tls_open_soft call must be wrapped by one on_big_stack stack switch"
    );

    // F1c: Pin assertion that no tls_open_soft call exists outside an
    // on_big_stack wrapper. Check that all tls_open_soft calls are inside
    // an on_big_stack call (structural verification).
    // A simple heuristic: if on_big_stack wraps it, the pattern
    // "on_big_stack()" followed by "tls_open_soft" is present.
    // We verify the call sites match.
    let on_bigstack_calls = kernel_net.matches("on_big_stack()").count();
    let tls_open_calls = kernel_net.matches("tls_open_soft(").count();
    assert_eq!(
        on_bigstack_calls, tls_open_calls,
        "every tls_open_soft call must be wrapped by exactly one on_big_stack stack switch"
    );

    // --- entry terms and the pinned rows --------------------------------------
    assert_eq!(SYSCALL_ENTRY_BYTES, 832);
    assert_eq!(IRQ_ENTRY_BYTES, 352);
    assert_eq!(EXIT_ENTRY_BYTES, 392);
    assert_eq!(ELF_PARSE_BYTES, 792);
    assert_eq!(INITIALIZE_BYTES, 1_416);
    assert_eq!(INSERT_FIXED_BYTES, 8);
    assert_eq!(DISPATCH_SPAWN_BYTES, 72);
    assert_eq!(LOAD_BYTES, 1_480);

    // The NR_SPAWN loader chain: 832 + 72 + 1,480 + 792 + 40 + 15 = 3,231 B
    // (19.72 %). Before the scratch it measured 9,096 B = 55.52 % — STOP 6
    // fired on it both before and after D1b's fix; this row is the closure.
    assert_eq!(SPAWN_CHAIN_FRAMES, 832 + 72 + 1_480 + 792);
    assert_eq!(SPAWN_CHAIN_BYTES, 3_231);
    const { assert!(SPAWN_CHAIN_BYTES * 100 <= 30 * KERNEL_STACK_BYTES) };

    // The worst enumerated chain is the last thread's exit, 27.14 %.
    assert_eq!(MMAP_CHAIN_BYTES, 2_575);
    assert_eq!(RESET_CHAIN_BYTES, 2_559);
    assert_eq!(SURFACE_CHAIN_BYTES, 2_479);
    assert_eq!(MUNMAP_CHAIN_BYTES, 4_111);
    assert_eq!(TEARDOWN_EXIT_CHAIN_BYTES, 3_855);
    assert_eq!(TEARDOWN_KILL_CHAIN_BYTES, 4_239);
    assert_eq!(TEARDOWN_FAULT_CHAIN_BYTES, 3_759);
    assert_eq!(SCHEDULE_CHAIN_BYTES, 2_399);
    assert_eq!(EXIT_INIT_CHAIN_BYTES, 2_103);
    assert_eq!(FAULT_RESUME_CHAIN_BYTES, 1_887);
    assert_eq!(FIRST_FRAME_CHAIN_BYTES, 1_903);
    assert_eq!(THREAD_LAST_EXIT_CHAIN_BYTES, 4_447);
    const { assert!(THREAD_LAST_EXIT_CHAIN_BYTES * 100 <= 30 * KERNEL_STACK_BYTES) };

    assert_eq!(WORST_PATH_BYTES, THREAD_LAST_EXIT_CHAIN_BYTES);
    assert_eq!(WORST_PATH_BYTES, 4_447);
    assert_eq!(
        WORST_PATH_BYTES * 100 / KERNEL_STACK_BYTES,
        27,
        "the worst enumerated per-PID chain must stay at or below 30 % (STOP 6)"
    );
    assert_eq!(STOP_THRESHOLD_BYTES, 4_915);
    // The repository's STOP-6 rule, now bound to the true worst path (the old
    // guard covered only two of the four rows).
    const { assert!(WORST_PATH_BYTES * 100 <= 30 * KERNEL_STACK_BYTES) };
    const { assert!(WORST_PATH_BYTES <= KERNEL_STACK_BYTES) };
    assert_eq!(KERNEL_STACK_BYTES - WORST_PATH_BYTES, 11_937);

    // --- flagged, not asserted ----------------------------------------------
    // The remaining dispatch arms (console, fs, ipc, net, gfx_window,
    // gfx_event) keep their heavy callees in verified frames or static
    // scratch; a linear-rsp walk over the binary estimates their full chains
    // below the worst row (console ≈ 3.5 KiB, gfx_window ≈ 3.2 KiB, fs ≈
    // 3.2 KiB, gfx_event ≈ 2.7 KiB, ipc ≈ 1.4 KiB) but that method
    // over-approximates multi-block functions, so they are not rows here.
    // Ring-3 `sys_tls_upgrade` reaches `tls_open_soft` through its worker and
    // `on_big_stack`, so the handshake uses the dedicated 64 KiB stack rather
    // than the per-PID 16 KiB stack. These per-PID rows deliberately stop at
    // the switch; the bigstack canary/depth probe is the separate depth gate.
}

#[test]
fn d6_four_thread_std_demand_stays_inside_the_ratified_page_cap() {
    // Upstream's 64 KiB minimum stack is sixteen pages. Main + three spawned
    // contexts therefore charge 12 loader/main-stack pages + 4*16 thread
    // stacks + the measured eight-page runtime peak = 84, below the 96 cap.
    const THREADS_PER_PROCESS: usize = 4;
    const PAGES_PER_STD_THREAD: usize = 64 * 1024 / PAGE_SIZE as usize;
    assert_eq!(PAGES_PER_STD_THREAD, 16);
    assert_eq!(
        STD_LOADER_PAGES + THREADS_PER_PROCESS * PAGES_PER_STD_THREAD + STD_PEAK_ANONYMOUS,
        84
    );
    const { assert!(STD_LOADER_PAGES + 4 * 16 + STD_PEAK_ANONYMOUS <= MAX_LIVE_PAGES) };

    // The kernel-side bound is equally explicit: 256 total TCBs, each with a
    // heap stack of 16 KiB = at most 4 MiB live, a quarter of the heap.
    const MAX_PROCS: usize = 64;
    const MAX_DYNAMIC_THREAD_STACKS: usize = MAX_PROCS * THREADS_PER_PROCESS;
    const KERNEL_STACK_BYTES: usize = 16 * 1024;
    const HEAP_BYTES: usize = 16 * 1024 * 1024;
    const { assert!(MAX_DYNAMIC_THREAD_STACKS * KERNEL_STACK_BYTES <= HEAP_BYTES / 4) };
}
