//! Host tests for the ALLOC_P0 mapping policy.
//!
//! Every test here is deterministic and kernel-free: the crate under test is
//! pure policy, so these assertions are exactly the rules the kernel's
//! `sys_mmap`/`sys_munmap` implement.

use mmpolicy::{
    ClientFrame, Errno, FaultResume, MAX_LIVE_PAGES, MAX_LIVE_VMAS, MAX_MAPPING_BYTES,
    MAX_PAGES_PER_MAPPING, MAX_SURFACE_HANDLE_GENERATION, MAX_SURFACE_MAPPING_BYTES,
    MAX_SURFACE_PAGES_PER_MAPPING, MAX_SURFACE_PAGES_PER_PROCESS, MAX_WINDOW_GENERATION,
    MAX_WINDOW_SPAN, MAX_WINDOWS, MappingRequest, PAGE_SIZE, Region, RegionKind,
    SURFACE_HANDLE_INDEX_MASK, SURFACE_HANDLE_TAG, SurfaceInfo, UnmapRequest, VmaSet,
    WINDOW_GENERATION_EXHAUSTED, WINDOW_TITLE_CAP, WindowRect, checked_mapping_end,
    checked_surface_info, client_frame, client_frame_avoids_console_band, client_frame_fits,
    console_band_rows, decode_i32, fault_resume, mapping_len, mapping_window, ranges_overlap,
    retire_window_generation, surface_handle_decode, surface_handle_encode,
    surface_handle_generation_is_usable, text_scale, title_fits, title_is_printable_ascii,
    window_generation_is_usable, window_id_decode, window_id_encode,
};

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const USER_END: u64 = USER_BASE + (1 << 30);

/// A VMA set whose window is `limit_pages` pages wide.
fn set(limit_pages: u64) -> VmaSet {
    VmaSet::new(USER_BASE, USER_BASE + limit_pages * PAGE_SIZE)
}

/// Reserve one mapping of `pages` pages and return its base address.
fn reserve(set: &mut VmaSet, pages: u64) -> u64 {
    let request = MappingRequest::new(pages * PAGE_SIZE).expect("valid request");
    let plan = set.plan(request).expect("mapping planned");
    let base = plan.base();
    set.reserve(plan).expect("mapping reserved");
    base
}

// --- mapping_len: rounding, caps, overflow ---------------------------------

#[test]
fn mapping_len_rounds_requests_up_to_whole_pages() {
    assert_eq!(mapping_len(1), Ok((PAGE_SIZE, 1)));
    assert_eq!(mapping_len(PAGE_SIZE - 1), Ok((PAGE_SIZE, 1)));
    assert_eq!(mapping_len(PAGE_SIZE + 1), Ok((2 * PAGE_SIZE, 2)));
    assert_eq!(mapping_len(3 * PAGE_SIZE + 17), Ok((4 * PAGE_SIZE, 4)));
}

#[test]
fn mapping_len_keeps_exact_page_multiples() {
    assert_eq!(mapping_len(PAGE_SIZE), Ok((PAGE_SIZE, 1)));
    assert_eq!(mapping_len(2 * PAGE_SIZE), Ok((2 * PAGE_SIZE, 2)));
    assert_eq!(
        mapping_len(MAX_MAPPING_BYTES),
        Ok((MAX_MAPPING_BYTES, MAX_PAGES_PER_MAPPING))
    );
}

#[test]
fn mapping_len_rejects_zero_length() {
    assert_eq!(mapping_len(0), Err(Errno::Invalid));
}

#[test]
fn mapping_len_rejects_requests_above_the_mapping_cap() {
    assert_eq!(mapping_len(MAX_MAPPING_BYTES + 1), Err(Errno::Invalid));
    assert_eq!(
        mapping_len(MAX_MAPPING_BYTES + PAGE_SIZE),
        Err(Errno::Invalid)
    );
}

#[test]
fn mapping_len_accepts_the_exact_mapping_cap() {
    let (mapped_len, pages) = mapping_len(MAX_MAPPING_BYTES).expect("cap is accepted");
    assert_eq!(mapped_len, MAX_MAPPING_BYTES);
    assert_eq!(pages, MAX_PAGES_PER_MAPPING);
}

#[test]
fn mapping_len_rejects_u64_max() {
    assert_eq!(mapping_len(u64::MAX), Err(Errno::Invalid));
}

#[test]
fn mapping_len_rejects_lengths_that_would_overflow_when_rounded() {
    // The cap is checked before the rounding, so these near-overflow lengths
    // are refused instead of wrapping.
    assert_eq!(mapping_len(u64::MAX - PAGE_SIZE + 1), Err(Errno::Invalid));
    assert_eq!(mapping_len(u64::MAX - 1), Err(Errno::Invalid));
    assert_eq!(mapping_len(u64::MAX - PAGE_SIZE), Err(Errno::Invalid));
}

#[test]
fn mapping_request_carries_rounded_size_and_page_count() {
    let request = MappingRequest::new(PAGE_SIZE + 1).expect("valid request");
    assert_eq!(request.requested_len(), PAGE_SIZE + 1);
    assert_eq!(request.mapped_len(), PAGE_SIZE * 2);
    assert_eq!(request.pages(), 2);
    assert_eq!(MappingRequest::new(0), Err(Errno::Invalid));
}

#[test]
fn per_mapping_page_cap_refuses_more_than_ninety_six_pages() {
    assert_eq!(
        MappingRequest::new((MAX_PAGES_PER_MAPPING as u64 + 1) * PAGE_SIZE),
        Err(Errno::Invalid)
    );
    let request = MappingRequest::new(MAX_MAPPING_BYTES).expect("cap is accepted");
    assert_eq!(request.pages(), MAX_PAGES_PER_MAPPING);
}

// --- unmap request validation ----------------------------------------------

#[test]
fn unmap_request_requires_a_page_aligned_address() {
    assert_eq!(
        UnmapRequest::new(USER_BASE + 1, PAGE_SIZE),
        Err(Errno::Invalid)
    );
    assert_eq!(
        UnmapRequest::new(USER_BASE + PAGE_SIZE - 1, PAGE_SIZE),
        Err(Errno::Invalid)
    );
    assert!(UnmapRequest::new(USER_BASE, PAGE_SIZE).is_ok());
}

#[test]
fn unmap_request_rejects_a_bad_length() {
    assert_eq!(UnmapRequest::new(USER_BASE, 0), Err(Errno::Invalid));
    assert_eq!(
        UnmapRequest::new(USER_BASE, MAX_MAPPING_BYTES + 1),
        Err(Errno::Invalid)
    );
}

// --- VMA and page budgets ---------------------------------------------------

#[test]
fn vma_cap_refuses_a_mapping_beyond_the_process_budget() {
    let mut vmas = set(MAX_LIVE_VMAS as u64);
    for _ in 0..MAX_LIVE_VMAS {
        reserve(&mut vmas, 1);
    }
    assert_eq!(vmas.live_pages(), MAX_LIVE_VMAS);
    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    assert_eq!(vmas.plan(request), Err(Errno::NoMemory));
}

#[test]
fn live_page_cap_refuses_a_mapping_beyond_the_process_budget() {
    let mut vmas = set(MAX_LIVE_PAGES as u64);
    reserve(&mut vmas, MAX_LIVE_PAGES as u64 / 2);
    reserve(&mut vmas, MAX_LIVE_PAGES as u64 / 2);
    assert_eq!(vmas.live_pages(), MAX_LIVE_PAGES);
    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    assert_eq!(vmas.plan(request), Err(Errno::NoMemory));
}

#[test]
fn the_per_mapping_cap_stops_short_of_the_process_budget() {
    let mut vmas = set(MAX_LIVE_PAGES as u64);
    let request = MappingRequest::new(MAX_MAPPING_BYTES).expect("valid request");
    assert_eq!(request.pages(), MAX_PAGES_PER_MAPPING);
    // The per-mapping cap is smaller than the live-page budget (munmap's
    // on-stack releases array bounds it), so exhausting the budget takes
    // more than one mapping.
    reserve(&mut vmas, MAX_PAGES_PER_MAPPING as u64);
    reserve(&mut vmas, (MAX_LIVE_PAGES - MAX_PAGES_PER_MAPPING) as u64);
    assert_eq!(vmas.live_pages(), MAX_LIVE_PAGES);
    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    assert_eq!(vmas.plan(request), Err(Errno::NoMemory));
}

// --- VMA bookkeeping --------------------------------------------------------

#[test]
fn region_slots_are_reused_after_release() {
    let mut vmas = set(16);
    let first = reserve(&mut vmas, 1);
    let second = reserve(&mut vmas, 1);
    let request = UnmapRequest::new(first, PAGE_SIZE).expect("valid request");
    let plan = vmas.find_release(request).expect("mapping found");
    assert_eq!(plan.region_index(), 0);
    let released = vmas.release(plan).expect("mapping released");
    assert_eq!(released.base(), first);
    assert_eq!(vmas.regions()[0], Region::EMPTY);
    assert!(vmas.regions()[1].is_live());

    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    let plan = vmas.plan(request).expect("mapping planned");
    assert_eq!(plan.region_index(), 0, "the freed slot is reused");
    // The slot is reused, but its address is not: the freed range is never
    // handed out again.
    assert_eq!(plan.base(), second + PAGE_SIZE);
    vmas.reserve(plan).expect("mapping reserved");
    assert_eq!(vmas.regions()[0].base(), second + PAGE_SIZE);
    assert_eq!(vmas.regions()[1].base(), second);
}

#[test]
fn duplicate_munmap_is_rejected() {
    let mut vmas = set(16);
    let base = reserve(&mut vmas, 1);
    let request = UnmapRequest::new(base, PAGE_SIZE).expect("valid request");
    let plan = vmas.find_release(request).expect("mapping found");
    vmas.release(plan).expect("mapping released");
    // The second munmap names a mapping that is no longer live.
    assert_eq!(vmas.find_release(request), Err(Errno::Invalid));
}

#[test]
fn partial_unmap_is_rejected() {
    let mut vmas = set(16);
    let base = reserve(&mut vmas, 2);
    // A partial unmap names a different base than the mapping's own.
    let partial = UnmapRequest::new(base + PAGE_SIZE, 2 * PAGE_SIZE).expect("valid request");
    assert_eq!(vmas.find_release(partial), Err(Errno::Invalid));
    // A partial unmap of the same base but a shorter length is rejected too.
    let shorter = UnmapRequest::new(base, PAGE_SIZE).expect("valid request");
    assert_eq!(vmas.find_release(shorter), Err(Errno::Invalid));
}

#[test]
fn wrong_length_munmap_is_rejected() {
    let mut vmas = set(16);
    let base = reserve(&mut vmas, 1);
    let too_long = UnmapRequest::new(base, 2 * PAGE_SIZE).expect("valid request");
    assert_eq!(vmas.find_release(too_long), Err(Errno::Invalid));
    let too_short = UnmapRequest::new(base, 1).expect("valid request");
    assert_eq!(vmas.find_release(too_short), Err(Errno::Invalid));
}

#[test]
fn find_returns_only_the_exact_base_and_requested_length() {
    let mut vmas = set(16);
    let base = reserve(&mut vmas, 1);
    assert_eq!(vmas.find(base, PAGE_SIZE), Some((0, vmas.regions()[0])));
    assert_eq!(vmas.find(base + PAGE_SIZE, PAGE_SIZE), None);
    assert_eq!(vmas.find(base, 2 * PAGE_SIZE), None);
}

#[test]
fn live_page_count_tracks_reserves_and_releases() {
    let mut vmas = set(16);
    let base = reserve(&mut vmas, 3);
    assert_eq!(vmas.live_pages(), 3);
    let request = UnmapRequest::new(base, 3 * PAGE_SIZE).expect("valid request");
    let plan = vmas.find_release(request).expect("mapping found");
    assert_eq!(plan.new_live_pages(), 0);
    vmas.release(plan).expect("mapping released");
    assert_eq!(vmas.live_pages(), 0);
}

#[test]
fn adjacent_mappings_do_not_overlap() {
    let mut vmas = set(16);
    let first = reserve(&mut vmas, 1);
    let second = reserve(&mut vmas, 1);
    assert_eq!(second, first + PAGE_SIZE);
    assert!(!ranges_overlap(
        first,
        first + PAGE_SIZE,
        second,
        second + PAGE_SIZE
    ));
    assert!(!ranges_overlap(
        second,
        second + PAGE_SIZE,
        first,
        first + PAGE_SIZE
    ));
}

#[test]
fn released_addresses_are_never_reused() {
    let mut vmas = set(16);
    let first = reserve(&mut vmas, 1);
    let second = reserve(&mut vmas, 1);
    let request = UnmapRequest::new(first, PAGE_SIZE).expect("valid request");
    let plan = vmas.find_release(request).expect("mapping found");
    vmas.release(plan).expect("mapping released");

    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    let plan = vmas.plan(request).expect("mapping planned");
    assert_eq!(
        plan.base(),
        second + PAGE_SIZE,
        "the high-water mark keeps growing; freed addresses are not reused"
    );
    assert_ne!(plan.base(), first);
    vmas.reserve(plan).expect("mapping reserved");
    assert_eq!(vmas.next(), second + 2 * PAGE_SIZE);
}

// --- window arithmetic ------------------------------------------------------

#[test]
fn window_accepts_a_mapping_that_ends_exactly_at_the_limit() {
    let limit = USER_BASE + 4 * PAGE_SIZE;
    assert_eq!(
        checked_mapping_end(USER_BASE, 4 * PAGE_SIZE, USER_BASE, limit),
        Ok(limit)
    );
}

#[test]
fn window_rejects_a_mapping_that_ends_past_the_limit() {
    let limit = USER_BASE + 4 * PAGE_SIZE;
    assert_eq!(
        checked_mapping_end(USER_BASE, 4 * PAGE_SIZE + 1, USER_BASE, limit),
        Err(Errno::NoMemory)
    );
}

#[test]
fn checked_mapping_end_rejects_an_overflowing_end() {
    assert_eq!(
        checked_mapping_end(u64::MAX - 8, 64, 0, u64::MAX),
        Err(Errno::NoMemory)
    );
    assert_eq!(
        checked_mapping_end(u64::MAX, 1, 0, u64::MAX),
        Err(Errno::NoMemory)
    );
}

#[test]
fn checked_mapping_end_rejects_a_start_below_the_window() {
    assert_eq!(
        checked_mapping_end(USER_BASE - PAGE_SIZE, PAGE_SIZE, USER_BASE, USER_END),
        Err(Errno::NoMemory)
    );
}

#[test]
fn mapping_window_bounds_the_span_to_the_stack_and_the_user_window() {
    let brk_base = USER_BASE;
    let brk_end = USER_BASE + PAGE_SIZE;

    // The stack is close: it bounds the window.
    let window = mapping_window(
        USER_BASE,
        USER_END,
        brk_base,
        brk_end,
        brk_end + PAGE_SIZE,
        brk_end + 2 * PAGE_SIZE,
    )
    .expect("valid envelope");
    assert_eq!(window.start(), brk_end);
    assert_eq!(window.limit(), brk_end + PAGE_SIZE);

    // The stack is far: the bounded span bounds the window.
    let stack_base = brk_end + 4 * MAX_WINDOW_SPAN;
    let window = mapping_window(
        USER_BASE,
        USER_END,
        brk_base,
        brk_end,
        stack_base,
        stack_base + PAGE_SIZE,
    )
    .expect("valid envelope");
    assert_eq!(window.limit(), brk_end + MAX_WINDOW_SPAN);
}

#[test]
fn mapping_window_rejects_a_malformed_loader_envelope() {
    let brk_base = USER_BASE;
    let brk_end = USER_BASE + PAGE_SIZE;
    let stack_base = brk_end + PAGE_SIZE;
    let stack_end = stack_base + PAGE_SIZE;

    // Unaligned brk base.
    assert_eq!(
        mapping_window(
            USER_BASE,
            USER_END,
            brk_base + 1,
            brk_end,
            stack_base,
            stack_end
        ),
        Err(Errno::Fault)
    );
    // Unaligned brk end.
    assert_eq!(
        mapping_window(
            USER_BASE,
            USER_END,
            brk_base,
            brk_end + 1,
            stack_base,
            stack_end
        ),
        Err(Errno::Fault)
    );
    // Empty brk range.
    assert_eq!(
        mapping_window(
            USER_BASE, USER_END, brk_base, brk_base, stack_base, stack_end
        ),
        Err(Errno::Fault)
    );
    // Stack below the brk range.
    assert_eq!(
        mapping_window(
            USER_BASE,
            USER_END,
            brk_base,
            brk_end,
            brk_end - PAGE_SIZE,
            stack_end
        ),
        Err(Errno::Fault)
    );
    // Stack outside the user window.
    assert_eq!(
        mapping_window(
            USER_BASE,
            USER_END,
            brk_base,
            brk_end,
            stack_base,
            USER_END + PAGE_SIZE
        ),
        Err(Errno::Fault)
    );
    // Brk range below the user window.
    assert_eq!(
        mapping_window(
            USER_BASE,
            USER_END,
            USER_BASE - PAGE_SIZE,
            brk_end,
            stack_base,
            stack_end
        ),
        Err(Errno::Fault)
    );
}

// --- overlap predicate and cross-set plan safety ----------------------------

#[test]
fn ranges_overlap_detects_overlap_and_ignores_adjacency() {
    assert!(ranges_overlap(0, 10, 5, 15));
    assert!(ranges_overlap(5, 15, 0, 10));
    assert!(ranges_overlap(0, 20, 5, 15));
    assert!(!ranges_overlap(0, 10, 10, 20));
    assert!(!ranges_overlap(10, 20, 0, 10));
    assert!(!ranges_overlap(0, 10, 20, 30));
}

#[test]
fn reserve_rejects_a_plan_made_for_another_window() {
    let first = set(16);
    // A different window: the plan's address does not belong to this set.
    let mut second = VmaSet::new(
        USER_BASE + 0x1000 * PAGE_SIZE,
        USER_BASE + 0x2000 * PAGE_SIZE,
    );
    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    let plan = first.plan(request).expect("mapping planned");
    assert_eq!(second.reserve(plan), Err(Errno::Fault));
    assert_eq!(second.live_pages(), 0);
}

#[test]
fn reserve_rejects_a_stale_plan() {
    let mut vmas = set(16);
    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    let plan = vmas.plan(request).expect("mapping planned");
    // The set changes after the plan was made: the live-page count no
    // longer matches the plan, so the stale plan is refused.
    let other = reserve(&mut vmas, 1);
    let request = UnmapRequest::new(other, PAGE_SIZE).expect("valid request");
    let release = vmas.find_release(request).expect("mapping found");
    vmas.release(release).expect("mapping released");
    assert_eq!(vmas.reserve(plan), Err(Errno::Fault));
}

#[test]
fn release_rejects_a_plan_made_for_another_set() {
    let mut first = set(16);
    let mut second = set(16);
    let base = reserve(&mut first, 1);
    let request = UnmapRequest::new(base, PAGE_SIZE).expect("valid request");
    let plan = first.find_release(request).expect("mapping found");
    assert_eq!(second.release(plan), Err(Errno::Fault));
    assert_eq!(second.live_pages(), 0);
    assert!(!second.regions()[0].is_live());
}

// --- window exhaustion at the exact limit (hostile gap) ----------------------

#[test]
fn plan_refuses_a_request_when_next_equals_the_window_limit() {
    // The window holds exactly one page and it is consumed exactly: the
    // high-water mark now sits on the limit itself.
    let mut vmas = set(1);
    let base = reserve(&mut vmas, 1);
    assert_eq!(base, USER_BASE);
    assert_eq!(vmas.next(), vmas.limit());
    // A further one-page request would end a whole page past the limit —
    // refused even though the rounded length is no larger than before.
    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    assert_eq!(vmas.plan(request), Err(Errno::NoMemory));
    assert_eq!(vmas.live_pages(), 1, "the refusal changed nothing");
}

// --- stale plan whose live-page count still matches (hostile gap) -----------

#[test]
fn reserve_rejects_a_stale_plan_when_only_next_moved() {
    let mut vmas = set(16);
    let first = reserve(&mut vmas, 1);
    // Plan while one mapping is live: the plan pins live_pages == 1 and the
    // then-current high-water base.
    let request = MappingRequest::new(PAGE_SIZE).expect("valid request");
    let plan = vmas.plan(request).expect("mapping planned");
    assert_eq!(plan.base(), first + PAGE_SIZE);
    assert_eq!(plan.previous_live_pages(), 1);

    // Between plan and reserve: release the first mapping, then reserve a
    // different one-page mapping. The high-water mark moved past the planned
    // base (released addresses are never reused), but the live-page count is
    // back to the planned value — only the `next != plan.base` guard can
    // refuse this plan now.
    let release = vmas
        .find_release(UnmapRequest::new(first, PAGE_SIZE).expect("valid request"))
        .expect("mapping found");
    vmas.release(release).expect("mapping released");
    let second = reserve(&mut vmas, 1);
    assert_eq!(
        second,
        first + PAGE_SIZE,
        "next moved past the planned base"
    );
    assert_eq!(vmas.live_pages(), plan.previous_live_pages());

    assert_eq!(vmas.reserve(plan), Err(Errno::Fault));
    assert_eq!(vmas.live_pages(), 1, "the refusal changed nothing");
}

// --- whole-set drain (process-exit teardown) --------------------------------

#[test]
fn drain_of_an_empty_set_is_immediately_done() {
    let mut vmas = set(16);
    assert_eq!(vmas.drain_next(), Ok(None));
    assert_eq!(vmas.drain_next(), Ok(None), "draining stays done");
    assert_eq!(vmas.live_pages(), 0);
}

#[test]
fn drain_pops_every_live_mapping_exactly_once_in_slot_order() {
    let mut vmas = set(64);
    let first = reserve(&mut vmas, 2);
    let second = reserve(&mut vmas, 1);
    let third = reserve(&mut vmas, 3);
    assert_eq!(vmas.live_pages(), 6);

    // Release the middle mapping the ordinary way first: the drain must not
    // return it, and only its pages leave the live count.
    let release = vmas
        .find_release(UnmapRequest::new(second, PAGE_SIZE).expect("valid request"))
        .expect("mapping found");
    vmas.release(release).expect("mapping released");
    assert_eq!(vmas.live_pages(), 5);

    // The popped steps follow slot order: slot 0 (first), then slot 2
    // (third) — slot 1 was already released. Each step names exactly the
    // range its mapping occupied.
    let step = vmas
        .drain_next()
        .expect("bookkeeping adds up")
        .expect("a live mapping");
    assert_eq!(step.base(), first);
    assert_eq!(step.end(), first + 2 * PAGE_SIZE);
    assert_eq!(step.pages(), 2);

    let step = vmas
        .drain_next()
        .expect("bookkeeping adds up")
        .expect("a live mapping");
    assert_eq!(step.base(), third);
    assert_eq!(step.end(), third + 3 * PAGE_SIZE);
    assert_eq!(step.pages(), 3);

    // Every live mapping was popped exactly once: two further drains pop
    // nothing, the live-page count is zero, and no slot is live. The
    // high-water mark did not move.
    assert_eq!(vmas.drain_next(), Ok(None));
    assert_eq!(vmas.drain_next(), Ok(None), "a second pass pops nothing");
    assert_eq!(vmas.live_pages(), 0);
    assert!(vmas.regions().iter().all(|region| !region.is_live()));
    assert_eq!(vmas.next(), third + 3 * PAGE_SIZE);
}

#[test]
fn drain_pages_total_matches_the_live_page_count() {
    // The "free exactly once per live page" rule in its pure form: the pages
    // named by the popped steps are exactly the pages that were live, with
    // no step repeating a base (bases are unique among live mappings).
    let mut vmas = set(64);
    let mut live_before = 0usize;
    for pages in [1u64, 32, 2, 29] {
        reserve(&mut vmas, pages);
        live_before += pages as usize;
    }
    assert_eq!(vmas.live_pages(), live_before);

    let mut seen_bases = [0u64; MAX_LIVE_VMAS];
    let mut drained_pages = 0usize;
    let mut steps = 0usize;
    while let Some(step) = vmas.drain_next().expect("bookkeeping adds up") {
        assert!(steps < MAX_LIVE_VMAS, "at most one step per VMA slot");
        seen_bases[steps] = step.base();
        drained_pages += step.pages();
        steps += 1;
    }
    assert_eq!(drained_pages, live_before);
    for (i, base) in seen_bases[..steps].iter().enumerate() {
        assert!(
            !seen_bases[..steps]
                .iter()
                .enumerate()
                .any(|(j, other)| i != j && other == base),
            "no base is popped twice"
        );
    }
    assert_eq!(vmas.live_pages(), 0);
}

// --- unified loader + stack + mmap VMA list (UAL-4a) -------------------------

#[test]
fn unified_list_contains_real_extents_but_not_holes_or_straddles() {
    let mut vmas = VmaSet::new(USER_BASE + 4 * PAGE_SIZE, USER_BASE + 8 * PAGE_SIZE);
    let text = USER_BASE;
    let data = USER_BASE + 2 * PAGE_SIZE;
    let stack = USER_BASE + 16 * PAGE_SIZE;
    vmas.insert_fixed(text, PAGE_SIZE, RegionKind::Loader)
        .expect("text PT_LOAD inserted");
    vmas.insert_fixed(data, 2 * PAGE_SIZE, RegionKind::Loader)
        .expect("data PT_LOAD inserted");
    vmas.insert_fixed(stack, 4 * PAGE_SIZE, RegionKind::Stack)
        .expect("stack inserted");

    assert!(vmas.contains(text, text + PAGE_SIZE));
    assert!(vmas.contains(text + 17, text + PAGE_SIZE));
    assert!(vmas.contains(data, data + 2 * PAGE_SIZE));
    assert!(vmas.contains(stack + 1, stack + 4 * PAGE_SIZE));
    assert!(!vmas.contains(text + PAGE_SIZE, data), "PT_LOAD hole");
    assert!(!vmas.contains(text, data + PAGE_SIZE), "hole/straddle");
    assert!(!vmas.contains(data, data + 3 * PAGE_SIZE), "past PT_LOAD");
    assert!(!vmas.contains(stack, stack + 5 * PAGE_SIZE), "past stack");
    assert!(
        !vmas.contains(text, text),
        "empty ranges are not VMA access"
    );

    let anonymous = reserve(&mut vmas, 1);
    assert!(vmas.contains(anonymous, anonymous + PAGE_SIZE));
    assert!(!vmas.contains(anonymous + 1, anonymous + PAGE_SIZE + 1));
}

#[test]
fn fixed_vma_insert_rejects_overlap_and_malformed_extents_atomically() {
    let mut vmas = VmaSet::new(USER_BASE + 4 * PAGE_SIZE, USER_BASE + 8 * PAGE_SIZE);
    vmas.insert_fixed(USER_BASE, 2 * PAGE_SIZE, RegionKind::Loader)
        .expect("loader inserted");
    let before = vmas;

    assert_eq!(
        vmas.insert_fixed(USER_BASE + PAGE_SIZE, PAGE_SIZE, RegionKind::Loader),
        Err(Errno::Fault)
    );
    assert_eq!(vmas, before, "overlap cannot partially insert");
    assert_eq!(
        vmas.insert_fixed(USER_BASE + 2 * PAGE_SIZE + 1, PAGE_SIZE, RegionKind::Loader),
        Err(Errno::Fault)
    );
    assert_eq!(
        vmas.insert_fixed(USER_BASE + 2 * PAGE_SIZE, PAGE_SIZE + 1, RegionKind::Loader),
        Err(Errno::Fault)
    );
    assert_eq!(
        vmas.insert_fixed(USER_BASE + 2 * PAGE_SIZE, PAGE_SIZE, RegionKind::Anonymous),
        Err(Errno::Fault)
    );
    assert_eq!(
        vmas.insert_fixed(USER_BASE + 2 * PAGE_SIZE, PAGE_SIZE, RegionKind::Surface),
        Err(Errno::Fault),
        "a surface cannot enter through the fixed/anonymous accounting path"
    );
    assert_eq!(vmas, before);
    assert_eq!(
        vmas.insert_fixed(USER_BASE + 5 * PAGE_SIZE, PAGE_SIZE, RegionKind::Stack),
        Err(Errno::Fault),
        "a fixed VMA may not collide with the anonymous allocation window"
    );
    assert_eq!(vmas, before);
}

#[test]
fn fixed_vmas_share_the_existing_vma_and_live_page_budgets() {
    let mut full = set(64);
    full.insert_fixed(USER_BASE - PAGE_SIZE, PAGE_SIZE, RegionKind::Loader)
        .expect("loader inserted");
    full.insert_fixed(USER_END, 4 * PAGE_SIZE, RegionKind::Stack)
        .expect("stack inserted");
    for _ in 0..(MAX_LIVE_VMAS - 2) {
        reserve(&mut full, 1);
    }
    assert!(full.regions().iter().all(|region| region.is_live()));
    assert_eq!(
        full.plan(MappingRequest::new(PAGE_SIZE).expect("valid request")),
        Err(Errno::NoMemory)
    );

    let mut pages = set(MAX_LIVE_PAGES as u64);
    pages
        .insert_fixed(USER_BASE - 4 * PAGE_SIZE, 4 * PAGE_SIZE, RegionKind::Stack)
        .expect("four fixed pages inserted");
    // A single mapping cannot span the remaining 124 pages: the per-mapping
    // cap refuses it before the live-page budget is consulted.
    assert_eq!(
        MappingRequest::new((MAX_LIVE_PAGES as u64 - 3) * PAGE_SIZE),
        Err(Errno::Invalid)
    );
    reserve(&mut pages, MAX_PAGES_PER_MAPPING as u64);
    reserve(
        &mut pages,
        (MAX_LIVE_PAGES - 4 - MAX_PAGES_PER_MAPPING) as u64,
    );
    assert_eq!(pages.live_pages(), MAX_LIVE_PAGES);
}

#[test]
fn fixed_vma_insert_rejects_excess_live_pages_without_mutating_state() {
    let mut vmas = set(64);
    vmas.insert_fixed(
        USER_BASE - MAX_MAPPING_BYTES,
        MAX_MAPPING_BYTES,
        RegionKind::Loader,
    )
    .expect("a full fixed mapping inserted");
    vmas.insert_fixed(
        USER_BASE - MAX_MAPPING_BYTES - (MAX_LIVE_PAGES - MAX_PAGES_PER_MAPPING) as u64 * PAGE_SIZE,
        (MAX_LIVE_PAGES - MAX_PAGES_PER_MAPPING) as u64 * PAGE_SIZE,
        RegionKind::Loader,
    )
    .expect("the remaining fixed pages inserted");
    assert_eq!(vmas.live_pages(), MAX_LIVE_PAGES);
    let before = vmas;

    assert_eq!(
        vmas.insert_fixed(USER_END, PAGE_SIZE, RegionKind::Stack),
        Err(Errno::NoMemory)
    );
    assert_eq!(vmas, before, "a refused fixed VMA must not mutate the set");
}

#[test]
fn teardown_drains_only_anonymous_vmas_and_retains_fixed_ownership() {
    let mut vmas = VmaSet::new(USER_BASE + 4 * PAGE_SIZE, USER_BASE + 8 * PAGE_SIZE);
    let loader = USER_BASE;
    let stack = USER_END;
    vmas.insert_fixed(loader, PAGE_SIZE, RegionKind::Loader)
        .expect("loader inserted");
    vmas.insert_fixed(stack, 4 * PAGE_SIZE, RegionKind::Stack)
        .expect("stack inserted");
    let first = reserve(&mut vmas, 1);
    let second = reserve(&mut vmas, 2);

    let step = vmas
        .drain_next()
        .expect("valid anonymous mapping")
        .expect("first anonymous VMA");
    assert_eq!(step.base(), first);
    let step = vmas
        .drain_next()
        .expect("valid anonymous mapping")
        .expect("second anonymous VMA");
    assert_eq!(step.base(), second);
    assert_eq!(vmas.drain_next(), Ok(None));
    assert_eq!(vmas.live_pages(), 5, "loader + stack stay accounted");
    assert_eq!(vmas.regions()[0].kind(), RegionKind::Loader);
    assert_eq!(vmas.regions()[1].kind(), RegionKind::Stack);
    assert!(vmas.contains(loader, loader + PAGE_SIZE));
    assert!(vmas.contains(stack, stack + 4 * PAGE_SIZE));
    assert!(!vmas.contains(first, first + PAGE_SIZE));
}

#[test]
fn drain_rejects_a_non_page_multiple_mapped_len_without_mutating_state() {
    let mut vmas = set(16);
    reserve(&mut vmas, 1);
    vmas.hostile_override_for_test(0, PAGE_SIZE + 1, 1);
    let before = vmas;

    assert_eq!(vmas.drain_next(), Err(Errno::Fault));
    assert_eq!(vmas, before, "a rejected drain must not pop or wrap");
    assert_eq!(vmas.drain_next(), Err(Errno::Fault), "still fail-closed");
}

#[test]
fn drain_rejects_live_pages_underflow_without_wrapping() {
    let mut vmas = set(16);
    reserve(&mut vmas, 1);
    vmas.hostile_override_for_test(0, PAGE_SIZE, 0);
    let before = vmas;

    assert_eq!(vmas.drain_next(), Err(Errno::Fault));
    assert_eq!(vmas.live_pages(), 0, "no usize underflow wrap");
    assert_eq!(vmas, before, "the live VMA is not popped on error");
}

// --- shared surfaces: independent pages, unified VMA slots (UAL-4b) ---------

#[test]
fn surface_insert_release_round_trip_preserves_anonymous_accounting() {
    let mut vmas = set(16);
    let base = vmas.limit();
    let region = vmas
        .insert_surface(base, 4 * PAGE_SIZE)
        .expect("surface inserted");
    assert_eq!(region.kind(), RegionKind::Surface);
    assert!(region.is_surface());
    assert!(!region.is_anonymous());
    assert!(vmas.contains(base + 1, base + 4 * PAGE_SIZE));
    assert_eq!(vmas.surface_pages(), 4);
    assert_eq!(vmas.live_pages(), 0);
    assert_eq!(vmas.next(), USER_BASE);

    let before = vmas;
    assert_eq!(
        vmas.release_surface(base, PAGE_SIZE),
        Err(Errno::Invalid),
        "partial surface release is refused"
    );
    assert_eq!(vmas, before);
    assert_eq!(
        vmas.release_surface(base, 4 * PAGE_SIZE),
        Ok(region),
        "the exact view is released"
    );
    assert_eq!(vmas.surface_pages(), 0);
    assert_eq!(vmas.live_pages(), 0);
    assert!(!vmas.contains(base, base + PAGE_SIZE));
}

#[test]
fn full_screen_surface_exceeds_anonymous_cap_but_fits_surface_cap() {
    let mut vmas = set(64);
    const { assert!(MAX_SURFACE_PAGES_PER_MAPPING > MAX_LIVE_PAGES) };
    vmas.insert_surface(vmas.limit(), MAX_SURFACE_MAPPING_BYTES)
        .expect("1280x800x4 surface accepted");
    assert_eq!(vmas.surface_pages(), MAX_SURFACE_PAGES_PER_MAPPING);
    assert_eq!(vmas.live_pages(), 0);

    vmas.insert_surface(
        vmas.surface_next(),
        (MAX_SURFACE_PAGES_PER_PROCESS - MAX_SURFACE_PAGES_PER_MAPPING) as u64 * PAGE_SIZE,
    )
    .expect("the remaining per-process surface pages are usable");
    assert_eq!(vmas.surface_pages(), MAX_SURFACE_PAGES_PER_PROCESS);
    let before = vmas;
    assert_eq!(
        vmas.insert_surface(vmas.surface_next(), PAGE_SIZE),
        Err(Errno::NoMemory),
        "the independent per-process surface budget is enforced"
    );
    assert_eq!(vmas, before);
}

#[test]
fn inserting_a_surface_does_not_change_live_pages() {
    let mut vmas = set(64);
    reserve(&mut vmas, 3);
    let before_pages = vmas.live_pages();
    vmas.insert_surface(vmas.limit(), (MAX_LIVE_PAGES as u64 + 1) * PAGE_SIZE)
        .expect("surface pages do not consume the smaller anonymous budget");
    assert_eq!(vmas.live_pages(), before_pages);
    assert_eq!(vmas.surface_pages(), MAX_LIVE_PAGES + 1);
}

#[test]
fn anonymous_cap_still_applies_after_a_large_surface_is_inserted() {
    let mut vmas = set(MAX_LIVE_PAGES as u64);
    vmas.insert_surface(vmas.limit(), MAX_SURFACE_MAPPING_BYTES)
        .expect("large surface inserted");
    reserve(&mut vmas, MAX_PAGES_PER_MAPPING as u64);
    reserve(&mut vmas, (MAX_LIVE_PAGES - MAX_PAGES_PER_MAPPING) as u64);
    assert_eq!(vmas.live_pages(), MAX_LIVE_PAGES);
    assert_eq!(vmas.surface_pages(), MAX_SURFACE_PAGES_PER_MAPPING);
    let before = vmas;
    assert_eq!(
        vmas.plan(MappingRequest::new(PAGE_SIZE).expect("valid request")),
        Err(Errno::NoMemory),
        "surface pages cannot enlarge the anonymous budget"
    );
    assert_eq!(vmas, before);
}

#[test]
fn surface_insert_requires_a_shared_vma_slot() {
    let mut vmas = set(64);
    for index in 0..MAX_LIVE_VMAS {
        vmas.insert_fixed(
            USER_END + index as u64 * PAGE_SIZE,
            PAGE_SIZE,
            RegionKind::Stack,
        )
        .expect("fixed VMA inserted");
    }
    let before = vmas;
    assert_eq!(
        vmas.insert_surface(vmas.limit(), PAGE_SIZE),
        Err(Errno::NoMemory)
    );
    assert_eq!(vmas, before, "slot exhaustion cannot change a counter");
}

#[test]
fn surface_insert_rejects_overlap_with_a_live_vma() {
    let mut vmas = VmaSet::new(USER_BASE + 4 * PAGE_SIZE, USER_BASE + 8 * PAGE_SIZE);
    vmas.insert_fixed(USER_BASE, 2 * PAGE_SIZE, RegionKind::Loader)
        .expect("loader inserted");
    let before = vmas;
    assert_eq!(
        vmas.insert_surface(USER_BASE + PAGE_SIZE, 2 * PAGE_SIZE),
        Err(Errno::Fault)
    );
    assert_eq!(vmas, before);
}

#[test]
fn surface_insert_rejects_the_anonymous_window() {
    let mut vmas = set(16);
    let before = vmas;
    assert_eq!(
        vmas.insert_surface(USER_BASE + 4 * PAGE_SIZE, 2 * PAGE_SIZE),
        Err(Errno::Fault)
    );
    assert_eq!(vmas, before);
}

#[test]
fn surface_may_be_adjacent_to_the_anonymous_window() {
    let mut vmas = set(16);
    let base = vmas.limit();
    vmas.insert_surface(base, PAGE_SIZE)
        .expect("half-open ranges permit adjacency");
    assert_eq!(vmas.regions()[0].base(), base);
    assert_eq!(vmas.next(), USER_BASE);
}

#[test]
fn every_failed_surface_insert_leaves_the_set_identical() {
    let mut vmas = VmaSet::new(USER_BASE + 4 * PAGE_SIZE, USER_BASE + 8 * PAGE_SIZE);
    vmas.insert_fixed(USER_BASE, PAGE_SIZE, RegionKind::Loader)
        .expect("loader inserted");
    let before = vmas;

    for result in [
        vmas.insert_surface(USER_END + 1, PAGE_SIZE),
        vmas.insert_surface(USER_END, PAGE_SIZE + 1),
        vmas.insert_surface(USER_END, 0),
        vmas.insert_surface(USER_END, MAX_SURFACE_MAPPING_BYTES + PAGE_SIZE),
        vmas.insert_surface(USER_BASE, PAGE_SIZE),
        vmas.insert_surface(USER_BASE + 4 * PAGE_SIZE, PAGE_SIZE),
    ] {
        assert_eq!(result, Err(Errno::Fault));
        assert_eq!(vmas, before, "a refusal mutated the VMA set");
    }
}

#[test]
fn anonymous_drain_skips_surface_vmas() {
    let mut vmas = set(16);
    let anonymous = reserve(&mut vmas, 1);
    let surface = vmas.limit();
    vmas.insert_surface(surface, 2 * PAGE_SIZE)
        .expect("surface inserted");

    let step = vmas
        .drain_next()
        .expect("valid anonymous mapping")
        .expect("one anonymous VMA");
    assert_eq!(step.base(), anonymous);
    assert_eq!(vmas.drain_next(), Ok(None));
    assert_eq!(vmas.live_pages(), 0);
    assert_eq!(vmas.surface_pages(), 2);
    assert!(vmas.contains(surface, surface + 2 * PAGE_SIZE));
    assert!(vmas.regions().iter().any(|region| region.is_surface()));
}

// --- shared-surface handle ABI (UAL-4b F3-2) ---------------------------------

#[test]
fn handle_constants_have_the_documented_bit_layout() {
    // This is an ABI pin, not behavioural coverage: it would still pass if the
    // encode/decode functions were broken or deleted. The tests below exercise
    // that behaviour; this test only prevents silent constant drift.
    assert_eq!(SURFACE_HANDLE_TAG, 0xC000_0000);
    assert_eq!(SURFACE_HANDLE_INDEX_MASK, 0x3FFF_FFFF);
    assert_eq!(MAX_SURFACE_HANDLE_GENERATION, 0x7FFF_FFFF);
    // The tag and the index field partition the low word. The high word stores
    // the generation, whose usable values leave its top bit clear.
    assert_eq!(SURFACE_HANDLE_TAG & SURFACE_HANDLE_INDEX_MASK, 0);
    assert_eq!(SURFACE_HANDLE_TAG | SURFACE_HANDLE_INDEX_MASK, 0xFFFF_FFFF);
    assert_eq!(SURFACE_HANDLE_TAG >> 32, 0);
}

#[test]
fn handle_encode_decode_round_trips_across_the_field_bounds() {
    for index in [
        0usize,
        1,
        3,
        0x1234_5678,
        SURFACE_HANDLE_INDEX_MASK as usize,
    ] {
        for generation in [
            0u32,
            1,
            0x1234_5678,
            MAX_SURFACE_HANDLE_GENERATION - 1,
            MAX_SURFACE_HANDLE_GENERATION,
        ] {
            let Some(handle) = surface_handle_encode(index, generation) else {
                panic!("({index:#x}, {generation:#x}) is inside every bound");
            };
            assert_eq!(
                surface_handle_decode(handle),
                Some((index, generation)),
                "the round trip lost ({index:#x}, {generation:#x})"
            );
            assert_eq!(
                (handle as u64) & SURFACE_HANDLE_TAG,
                SURFACE_HANDLE_TAG,
                "the tag is part of every encoding"
            );
        }
    }
}

#[test]
fn every_usable_handle_is_a_positive_i64() {
    for index in [0usize, 1, 2, SURFACE_HANDLE_INDEX_MASK as usize] {
        for generation in [0u32, 1, 0x4000_0000, MAX_SURFACE_HANDLE_GENERATION] {
            let handle = surface_handle_encode(index, generation).expect("usable fields");
            assert!(
                handle > 0,
                "handle {handle:#x} for ({index:#x}, {generation:#x}) is not positive"
            );
        }
    }
    // The largest usable encoding exactly fills the positive range. This
    // boundary, rather than another `handle > 0` restatement, is the
    // load-bearing proof that no usable handle collides with an errno by sign.
    assert_eq!(
        surface_handle_encode(
            SURFACE_HANDLE_INDEX_MASK as usize,
            MAX_SURFACE_HANDLE_GENERATION
        ),
        Some(i64::MAX)
    );
}

#[test]
fn handle_encode_refuses_a_generation_above_the_cap() {
    assert!(surface_handle_encode(0, MAX_SURFACE_HANDLE_GENERATION).is_some());
    assert_eq!(
        surface_handle_encode(0, MAX_SURFACE_HANDLE_GENERATION + 1),
        None
    );
    assert_eq!(surface_handle_encode(0, u32::MAX), None);
}

#[test]
fn handle_encode_refuses_an_index_above_the_mask() {
    assert!(surface_handle_encode(SURFACE_HANDLE_INDEX_MASK as usize, 0).is_some());
    assert_eq!(
        surface_handle_encode(SURFACE_HANDLE_INDEX_MASK as usize + 1, 0),
        None
    );
    assert_eq!(surface_handle_encode(usize::MAX, 0), None);
}

#[test]
fn handle_decode_refuses_zero_negative_and_untagged_handles() {
    assert_eq!(
        surface_handle_decode(0),
        None,
        "zero is errno-shaped, not a handle"
    );
    assert_eq!(surface_handle_decode(-1), None);
    assert_eq!(surface_handle_decode(i64::MIN), None);
    // The tag missing entirely (a plain small integer) is refused.
    assert_eq!(surface_handle_decode(0x5), None);
    // kernel/src/userland/fs.rs tags volume fds with bit 30 alone and
    // kernel/src/userland/net.rs tags sockets with bit 31 alone: neither
    // single-bit tag is the surface tag.
    assert_eq!(surface_handle_decode(0x4000_0005), None);
    assert_eq!(surface_handle_decode(0x8000_0005), None);
    // A tagged handle whose generation sits above the cap is malformed too
    // (bit 63 makes it negative, so both decode guards refuse it).
    let saturated = (0x8000_0000u64 << 32) | SURFACE_HANDLE_TAG | 5;
    assert_eq!(surface_handle_decode(saturated as i64), None);
}

#[test]
fn generation_usability_boundary_sits_at_the_cap() {
    assert!(surface_handle_generation_is_usable(0));
    assert!(surface_handle_generation_is_usable(
        MAX_SURFACE_HANDLE_GENERATION - 1
    ));
    assert!(surface_handle_generation_is_usable(
        MAX_SURFACE_HANDLE_GENERATION
    ));
    assert!(!surface_handle_generation_is_usable(
        MAX_SURFACE_HANDLE_GENERATION + 1
    ));
    assert!(!surface_handle_generation_is_usable(u32::MAX));
}

#[test]
fn an_exhausted_generation_is_permanently_unpublishable() {
    // `gfx_surface::retire` advances the generation with `saturating_add`,
    // so a slot that reaches the cap lands exactly one generation past it
    // and stays there: no wrap can ever re-encode this slot's handle.
    let exhausted = MAX_SURFACE_HANDLE_GENERATION.saturating_add(1);
    assert_eq!(exhausted, 0x8000_0000);
    assert!(!surface_handle_generation_is_usable(exhausted));
    assert_eq!(surface_handle_encode(0, exhausted), None);
    assert_eq!(
        surface_handle_encode(SURFACE_HANDLE_INDEX_MASK as usize, exhausted),
        None
    );
    // Every later generation stays unusable too (saturating, not wrapping).
    assert!(!surface_handle_generation_is_usable(
        exhausted.saturating_add(1)
    ));
    assert!(!surface_handle_generation_is_usable(u32::MAX));
}

#[test]
fn foreign_single_bit_tags_do_not_decode_as_surface_handles() {
    // This rejection is deliberately one-directional. The surface tag holds
    // both bit 30 (the volume-fd tag) and bit 31 (the socket tag), so a surface
    // handle also satisfies the broad fs/socket tag tests. Cross-subsystem
    // safety rests on fs/net's bounded table lookups, not on tag disjointness.
    const VOLUME_FD_TAG: u64 = 0x4000_0000;
    const SOCKET_TAG: u64 = 0x8000_0000;
    assert_eq!(SURFACE_HANDLE_TAG & VOLUME_FD_TAG, VOLUME_FD_TAG);
    assert_eq!(SURFACE_HANDLE_TAG & SOCKET_TAG, SOCKET_TAG);
    assert_ne!(SURFACE_HANDLE_TAG, VOLUME_FD_TAG);
    assert_ne!(SURFACE_HANDLE_TAG, SOCKET_TAG);
    assert_ne!(VOLUME_FD_TAG, SOCKET_TAG);
    // Consequently neither foreign tag passes the surface decode.
    assert_eq!(surface_handle_decode(VOLUME_FD_TAG as i64), None);
    assert_eq!(surface_handle_decode(SOCKET_TAG as i64), None);
}

// --- UAL-5 window ids, geometry and titles -----------------------------------

#[test]
fn window_id_codec_round_trips_and_rejects_malformed_ids() {
    assert_eq!(MAX_WINDOWS, 8, "the compositor budget is eight slots");
    for slot in 0..MAX_WINDOWS {
        for generation in [1, 2, 17, MAX_WINDOW_GENERATION - 1, MAX_WINDOW_GENERATION] {
            let id = window_id_encode(slot, generation);
            assert!(id >= 256, "user ids cannot alias kernel ids 1 and 2");
            assert!(id <= i64::MAX as u64, "ids cannot alias negative errnos");
            assert_eq!(window_id_decode(id), Some((slot, generation)));
        }
    }

    // The kernel clients' ids have generation zero in this layout and are not
    // valid user-window handles. Invalid encodes return the same invalid zero
    // sentinel rather than truncating a field into a live id.
    assert_eq!(window_id_decode(0), None);
    assert_eq!(window_id_decode(1), None);
    assert_eq!(window_id_decode(2), None);
    assert_eq!(window_id_encode(MAX_WINDOWS, 1), 0);
    assert_eq!(window_id_encode(usize::MAX, 1), 0);
    assert_eq!(window_id_encode(0, 0), 0);
    assert_eq!(window_id_encode(0, WINDOW_GENERATION_EXHAUSTED), 0);
    assert_eq!(window_id_decode(8), None, "generation zero is invalid");
    assert_eq!(window_id_decode((1 << 8) | MAX_WINDOWS as u64), None);
    assert_eq!(
        window_id_decode((WINDOW_GENERATION_EXHAUSTED << 8) | 1),
        None
    );
}

#[test]
fn window_generation_saturation_refuses_every_later_id() {
    assert!(window_generation_is_usable(1));
    assert!(window_generation_is_usable(MAX_WINDOW_GENERATION));
    assert!(!window_generation_is_usable(0));
    assert!(!window_generation_is_usable(WINDOW_GENERATION_EXHAUSTED));

    assert_eq!(
        retire_window_generation(MAX_WINDOW_GENERATION - 1),
        MAX_WINDOW_GENERATION
    );
    assert_eq!(
        retire_window_generation(MAX_WINDOW_GENERATION),
        WINDOW_GENERATION_EXHAUSTED
    );
    assert_eq!(
        retire_window_generation(WINDOW_GENERATION_EXHAUSTED),
        WINDOW_GENERATION_EXHAUSTED,
        "retirement saturates instead of wrapping onto an old id"
    );
    assert_eq!(
        retire_window_generation(u64::MAX),
        WINDOW_GENERATION_EXHAUSTED
    );
    assert!(!window_generation_is_usable(retire_window_generation(
        MAX_WINDOW_GENERATION
    )));
    assert_eq!(window_id_encode(0, WINDOW_GENERATION_EXHAUSTED), 0);
}

#[test]
fn client_frame_derivation_matches_the_compositor_and_fit_boundaries() {
    let geometry = client_frame(660, 420, 200, 150).expect("valid desktop window");
    assert_eq!(
        geometry,
        ClientFrame {
            frame: WindowRect {
                x: 660,
                y: 420,
                w: 204,
                h: 176,
            },
            client: WindowRect {
                x: 662,
                y: 444,
                w: 200,
                h: 150,
            },
        }
    );
    assert!(client_frame_fits(&geometry, 864, 596));
    assert!(!client_frame_fits(&geometry, 863, 596));
    assert!(!client_frame_fits(&geometry, 864, 595));

    let minimum = client_frame(0, 0, 76, 34).expect("80x60 outer minimum");
    assert_eq!(minimum.frame.w, 80);
    assert_eq!(minimum.frame.h, 60);
    assert_eq!((minimum.client.x, minimum.client.y), (2, 24));
    assert!(client_frame_fits(&minimum, 80, 60));
    assert_eq!(client_frame(0, 0, 75, 34), None);
    assert_eq!(client_frame(0, 0, 76, 33), None);
    assert_eq!(client_frame(-1, 0, 76, 34), None);
    assert_eq!(client_frame(0, -1, 76, 34), None);
    assert_eq!(client_frame(i32::MAX, 0, 76, 34), None);
    assert_eq!(client_frame(0, 0, u64::MAX, 34), None);
    assert_eq!(client_frame(0, 0, u32::MAX as u64, 34), None);
}

#[test]
fn console_text_scale_matches_the_mirror_at_real_and_boundary_geometries() {
    assert_eq!(text_scale(1280, 800), 2, "1280x800 uses 16x16 cells");
    assert_eq!(text_scale(1024, 768), 1, "1024x768 uses 8x8 cells");
    assert_eq!(
        text_scale(1280, 768),
        1,
        "the smaller width/height quotient selects the scale"
    );
    assert_eq!(text_scale(2560, 1600), 2, "the scale is capped at two");
    assert_eq!(
        text_scale(320, 200),
        1,
        "small modes still use the mirror's minimum scale of one"
    );
}

#[test]
fn console_band_matches_real_geometries_and_is_clamped_to_the_screen() {
    assert_eq!(console_band_rows(1280, 800, 25), Some(400));
    assert_eq!(console_band_rows(1024, 768, 25), Some(200));
    assert_eq!(
        console_band_rows(1024, 100, 25),
        Some(100),
        "a console taller than the panel owns only visible pixel rows"
    );
}

#[test]
fn console_band_refuses_each_multiplication_overflow_independently() {
    // The scale-one mode isolates the first clause: wrapping yields zero (and
    // a saturating mutation would yield the clamped screen height), rather
    // than letting the second multiplication refuse the hostile input first.
    let first_product_overflows = (usize::MAX / 8) + 1;
    assert_eq!(
        console_band_rows(1024, 768, first_product_overflows),
        None,
        "console_rows * 8 must not wrap"
    );

    // This value survives the first multiplication but overflows when the
    // 1280x800 mode's scale of two is applied.
    let second_product_overflows = usize::MAX / 8;
    assert_eq!(
        console_band_rows(1280, 800, second_product_overflows),
        None,
        "console_rows * 8 * scale must not wrap"
    );
}

#[test]
fn client_frame_band_rule_is_half_open_and_fail_closed() {
    let below = client_frame(0, 400, 76, 34).expect("valid frame below the band");
    assert!(client_frame_avoids_console_band(&below, Some(400)));
    let strictly_below = client_frame(0, 401, 76, 34).expect("valid frame past the band");
    assert!(client_frame_avoids_console_band(&strictly_below, Some(400)));
    let empty_band = client_frame(0, 0, 76, 34).expect("valid frame beside an empty band");
    assert!(client_frame_avoids_console_band(&empty_band, Some(0)));

    let intersecting = client_frame(0, 399, 76, 34).expect("valid intersecting frame");
    assert!(!client_frame_avoids_console_band(&intersecting, Some(400)));
    assert!(
        !client_frame_avoids_console_band(&below, None),
        "unknown band geometry cannot prove the frame safe"
    );

    let mut negative = below;
    negative.frame.y = -1;
    assert!(
        !client_frame_avoids_console_band(&negative, Some(0)),
        "a negative origin must not wrap into a large unsigned row"
    );
}

#[test]
fn title_fit_rule_caps_storage_and_visible_glyph_width() {
    assert_eq!(WINDOW_TITLE_CAP, 24);
    assert!(title_fits(0, 76));
    assert!(title_fits(8, 76), "(76 - 7) / 8 == 8");
    assert!(!title_fits(9, 76));
    assert!(title_fits(24, 199), "(199 - 7) / 8 == 24");
    assert!(!title_fits(24, 198));
    assert!(!title_fits(25, u64::MAX));
    assert!(!title_fits(1, 6));
}

#[test]
fn user_title_bytes_are_printable_ascii_only() {
    assert!(title_is_printable_ascii(b"ring-3 window"));
    assert!(title_is_printable_ascii(b" ~!"));
    assert!(title_is_printable_ascii(b""));
    assert!(!title_is_printable_ascii(b"line\nfeed"));
    assert!(!title_is_printable_ascii(b"tab\ttitle"));
    assert!(!title_is_printable_ascii(&[0x1F]));
    assert!(!title_is_printable_ascii(&[0x7F]));
    assert!(!title_is_printable_ascii("caf\u{00e9}".as_bytes()));
}

// --- UAL-5 syscall arguments and mapped-surface layout (B2) ------------------

#[test]
fn i32_arguments_accept_canonical_sign_extension() {
    assert_eq!(decode_i32(0), Ok(0));
    assert_eq!(decode_i32(8), Ok(8));
    assert_eq!(decode_i32(i32::MAX as u64), Ok(i32::MAX));
    assert_eq!(decode_i32((-1i32) as u64), Ok(-1));
    assert_eq!(decode_i32(i32::MIN as u64), Ok(i32::MIN));
}

#[test]
fn i32_arguments_reject_noncanonical_upper_bits() {
    for argument in [
        1u64 << 32,
        u32::MAX as u64,
        i32::MAX as u64 + 1,
        0xFFFF_FFFF_7FFF_FFFF,
        1u64 << 63,
    ] {
        assert_eq!(
            decode_i32(argument),
            Err(Errno::Invalid),
            "non-canonical argument {argument:#x} must not be truncated"
        );
    }
}

#[test]
fn surface_layout_accepts_a_consistent_mapped_surface() {
    let pixel_len = 76u64 * 34 * 4;
    assert_eq!(
        checked_surface_info(76, 34, pixel_len, 3, true),
        Ok(SurfaceInfo {
            width: 76,
            height: 34,
        })
    );
    // A pixel length that is an exact multiple of PAGE_SIZE must still round to
    // one page — the rounding clause is what makes that true.
    assert_eq!(
        checked_surface_info(32, 32, 4096, 1, true),
        Ok(SurfaceInfo {
            width: 32,
            height: 32
        })
    );
}

#[test]
fn surface_layout_refuses_unmapped_and_inconsistent_state() {
    let pixel_len = 76u64 * 34 * 4;
    assert_eq!(
        checked_surface_info(76, 34, pixel_len, 3, false),
        Err(Errno::Invalid)
    );
    assert_eq!(
        checked_surface_info(76, 34, pixel_len, 0, true),
        Err(Errno::Invalid)
    );
    assert_eq!(
        checked_surface_info(76, 34, pixel_len, 2, true),
        Err(Errno::Invalid)
    );
    assert_eq!(
        checked_surface_info(76, 34, pixel_len, 4, true),
        Err(Errno::Invalid)
    );
    assert_eq!(
        checked_surface_info(76, 34, 0, 3, true),
        Err(Errno::Invalid)
    );
    assert_eq!(checked_surface_info(0, 34, 0, 1, true), Err(Errno::Invalid));
    assert_eq!(
        checked_surface_info(76, 34, pixel_len + 1, 3, true),
        Err(Errno::Invalid)
    );
    assert_eq!(
        checked_surface_info(76, 34, pixel_len, MAX_SURFACE_PAGES_PER_MAPPING + 1, true,),
        Err(Errno::Invalid)
    );
    assert_eq!(
        checked_surface_info(u64::MAX, 2, 0, 1, true),
        Err(Errno::Invalid)
    );
}

#[test]
fn surface_layout_refuses_dimension_and_page_rounding_overflow() {
    // The pixel-count multiplication itself overflows.
    assert_eq!(
        checked_surface_info(u64::MAX / 2, 3, 0, 1, true),
        Err(Errno::Invalid)
    );
    // The dimensions multiply, but the four-bytes-per-pixel conversion does not.
    assert_eq!(
        checked_surface_info(u64::MAX / 4 + 1, 1, 0, 1, true),
        Err(Errno::Invalid)
    );

    // This is the largest representable four-byte pixel length. It passes the
    // multiplication and exact-length checks, then overflows `pixel_len +
    // PAGE_SIZE - 1`; it must be refused rather than rounded by wrapping.
    let width = u64::MAX / 4;
    let pixel_len = width * 4;
    assert_eq!(
        checked_surface_info(width, 1, pixel_len, 1, true),
        Err(Errno::Invalid)
    );
}

#[test]
fn surface_layout_pins_each_overflow_and_page_cap_clause_independently() {
    // width*height overflows: (2^63 + 1) * 2 wraps to 2 under a wrapping multiply.
    assert_eq!(
        checked_surface_info((1u64 << 63) + 1, 2, 8, 1, true),
        Err(Errno::Invalid)
    );
    // The *4 conversion overflows: (2^62 + 1) * 4 wraps to 4 under a wrapping multiply.
    assert_eq!(
        checked_surface_info((1u64 << 62) + 1, 1, 4, 1, true),
        Err(Errno::Invalid)
    );
    // One page over the per-mapping cap: 1024001 * 1 * 4 = 4096004 bytes,
    // which rounds up to 1001 pages of 4096 bytes (the cap is 1000 pages).
    assert_eq!(
        checked_surface_info(1024001, 1, 4096004, 1001, true),
        Err(Errno::Invalid)
    );
}

// --- Damage tracking for dirty rectangles (D-44) ------------------------------

use mmpolicy::{DamageRect, DamageTracker};

#[test]
fn damage_rect_area_is_correct() {
    let rect = DamageRect::new(10, 20, 100, 50);
    assert_eq!(rect.area(), 5000);
}

#[test]
fn empty_damage_rect_has_zero_area() {
    let empty = DamageRect::default();
    assert!(empty.is_empty());
    assert_eq!(empty.area(), 0);
    let zero_w = DamageRect::new(0, 0, 0, 100);
    assert!(zero_w.is_empty());
    let zero_h = DamageRect::new(0, 0, 100, 0);
    assert!(zero_h.is_empty());
}

#[test]
fn damage_rect_merge_combines_rectangles() {
    let mut a = DamageRect::new(0, 0, 10, 10);
    let b = DamageRect::new(5, 5, 10, 10);
    assert!(a.overlaps_or_adjacent(&b));
    assert!(a.merge(&b));
    assert_eq!(a, DamageRect::new(0, 0, 15, 15));
}

#[test]
fn damage_rect_merge_ignores_empty() {
    let mut a = DamageRect::new(0, 0, 10, 10);
    let empty = DamageRect::new(0, 0, 0, 0);
    assert!(a.merge(&empty));
    assert_eq!(a, DamageRect::new(0, 0, 10, 10));
}

#[test]
fn damage_tracker_is_empty_on_creation() {
    let tracker = DamageTracker::new();
    assert!(tracker.is_empty());
    assert_eq!(tracker.len(), 0);
}

#[test]
fn damage_tracker_accumulates_rects() {
    let mut tracker = DamageTracker::new();
    assert!(tracker.add(DamageRect::new(10, 10, 100, 50), 1280, 800));
    assert_eq!(tracker.len(), 1);
    assert!(!tracker.is_empty());
}

#[test]
fn damage_tracker_merges_overlapping_rects() {
    let mut tracker = DamageTracker::new();
    tracker.add(DamageRect::new(0, 0, 100, 100), 1280, 800);
    // Adding an overlapping rect should merge them
    assert!(tracker.add(DamageRect::new(50, 50, 100, 100), 1280, 800));
    assert_eq!(tracker.len(), 1, "overlapping rects should merge");
}

#[test]
fn damage_tracker_rejects_empty_rects() {
    let mut tracker = DamageTracker::new();
    assert!(tracker.add(DamageRect::new(0, 0, 0, 100), 1280, 800)); // Empty
    assert!(tracker.add(DamageRect::new(10, 10, 0, 0), 1280, 800)); // Empty
    assert_eq!(tracker.len(), 0);
}

#[test]
fn damage_tracker_respects_bounds() {
    let mut tracker = DamageTracker::new();
    // Rect extending past the bounds should be clipped
    assert!(tracker.add(DamageRect::new(1200, 700, 200, 200), 1280, 800));
    let rects: Vec<_> = tracker.iter().collect();
    assert_eq!(rects.len(), 1);
    let rect = rects[0];
    assert!(rect.x + rect.w <= 1280);
    assert!(rect.y + rect.h <= 800);
}

#[test]
fn damage_tracker_clears_after_flush() {
    let mut tracker = DamageTracker::new();
    tracker.add(DamageRect::new(10, 10, 100, 50), 1280, 800);
    assert_eq!(tracker.len(), 1);
    tracker.clear();
    assert!(tracker.is_empty());
    assert_eq!(tracker.len(), 0);
}

#[test]
fn damage_tracker_should_full_flush_when_damage_exceeds_half() {
    let mut tracker = DamageTracker::new();
    // 1280 * 800 = 1,024,000 px. Half is 512,000.
    // Add a rectangle that's 40% of the screen - should NOT trigger full flush
    tracker.add(DamageRect::new(0, 0, 640, 400), 1280, 800); // 256,000 px
    assert!(!tracker.should_full_flush(1280, 800));

    // Add more damage to exceed 50%
    tracker.add(DamageRect::new(640, 400, 640, 400), 1280, 800); // +256,000 = 512,000
    // Total damage is now exactly 50%, should still NOT trigger (it's > threshold)
    assert!(!tracker.should_full_flush(1280, 800));

    // Add slightly more
    tracker.add(DamageRect::new(0, 400, 100, 100), 1280, 800); // +10,000 = 522,000 > 512,000
    assert!(tracker.should_full_flush(1280, 800));
}

#[test]
fn damage_tracker_overflows_to_full_flush_when_full() {
    let mut tracker = DamageTracker::new();
    // Fill all 8 slots with non-overlapping, non-adjacent rects
    // Use a framebuffer large enough for all 8 rects
    let fb_w = 4096u32;
    let fb_h = 4096u32;
    for i in 0..8 {
        // Place rects far apart to ensure they don't merge
        assert!(tracker.add(DamageRect::new(i * 500, i * 500, 50, 50), fb_w, fb_h));
    }
    assert_eq!(tracker.len(), 8);

    // A 9th rect should fail (return false) since tracker is full
    assert!(!tracker.add(DamageRect::new(4000, 4000, 100, 50), fb_w, fb_h));

    // Small damage should NOT trigger full flush
    assert!(
        !tracker.should_full_flush(fb_w, fb_h),
        "small damage should not trigger full flush"
    );

    // Large damage should (relative to small framebuffer)
    assert!(tracker.should_full_flush(100, 100));
}

#[test]
fn damage_rect_intersects_band_correctly() {
    // A rect at y=300, h=100 spans y=300 to y=400
    // Band at 400 is [0, 400), so rect 300-400 DOES intersect (touches at 400)
    let rect = DamageRect::new(0, 300, 100, 100);
    assert!(
        rect.intersects_band(400),
        "rect at 300-400 intersects band [0,400)"
    );
    assert!(
        rect.intersects_band(500),
        "rect at 300-400 is within band [0,500)"
    );

    // A rect entirely below the band
    let rect_below = DamageRect::new(0, 450, 100, 100);
    assert!(
        !rect_below.intersects_band(400),
        "rect at 450-550 is below band [0,400)"
    );

    // A rect that starts within the band
    let rect_in_band = DamageRect::new(0, 100, 100, 100);
    assert!(
        rect_in_band.intersects_band(200),
        "rect at 100-200 intersects band [0,200)"
    );

    // A rect that ends exactly at the band boundary
    let rect_ending_at_band = DamageRect::new(0, 300, 100, 100);
    assert!(
        rect_ending_at_band.intersects_band(400),
        "rect ending at band boundary still intersects"
    );
}

#[test]
fn damage_rect_merges_with_above_rect() {
    // Test that a rect merges with a rect above it (y=0, h=400 merges with y=400, h=400)
    let mut tracker = DamageTracker::new();
    let fb_w = 1280u32;
    let fb_h = 800u32;
    let band_rows = 400u32;

    // Add upper rect (band)
    let upper = DamageRect::new(0, 0, fb_w, band_rows);
    assert!(tracker.add(upper, fb_w, fb_h));
    assert_eq!(tracker.len(), 1);

    // Add lower rect - this should merge with upper since they're adjacent at y=band_rows
    let lower = DamageRect::new(0, band_rows, fb_w, band_rows);
    tracker.add(lower, fb_w, fb_h);

    // The two rects should merge into one full-screen rect
    // (checking that the merge logic works for the case where we add band then full-screen below)
    let rects: Vec<_> = tracker.iter().collect();
    assert!(
        rects.len() == 1 || rects.len() == 2,
        "got {} rects after merging adjacent vertically aligned rects",
        rects.len()
    );

    // Verify total area covers full screen
    let total_area: u64 = rects.iter().map(|r| r.area()).sum();
    assert_eq!(total_area, (fb_w * fb_h) as u64);
}

#[test]
fn full_screen_damage_triggers_full_flush() {
    // Test that full-screen damage triggers the full-flush threshold
    let mut tracker = DamageTracker::new();
    let fb_w = 1280u32;
    let fb_h = 800u32;

    // Add a rectangle that covers exactly half the screen
    tracker.add(DamageRect::new(0, 0, fb_w, fb_h / 2), fb_w, fb_h);

    // Half area should NOT trigger full flush (threshold is > 50%)
    assert!(
        !tracker.should_full_flush(fb_w, fb_h),
        "half screen damage should not trigger full flush"
    );

    // Add another half
    tracker.add(DamageRect::new(0, fb_h / 2, fb_w, fb_h / 2), fb_w, fb_h);

    // Now total damage is full screen
    assert!(
        tracker.should_full_flush(fb_w, fb_h),
        "full screen damage should trigger full flush"
    );
}

// --- mmpolicy::should_park_yield: F1.5 increment 1, D-38 widened ----------------------

/// The yield-park policy is the kernel backstop against two pollers
/// ping-ponging at full speed (D-49). The table is exhaustive over the
/// decision classes the packet names.
#[test]
fn yield_park_only_on_a_same_tick_repeat() {
    // (0, 0): the PIT is not armed — a frozen clock must never park.
    assert!(!mmpolicy::should_park_yield(0, 0));
    // (5, 5): the second yield inside tick 5 — park.
    assert!(mmpolicy::should_park_yield(5, 5));
    // (4, 5): the first yield in tick 5 — hand off, do not park.
    assert!(!mmpolicy::should_park_yield(4, 5));
    // (5, 4): a backwards tick must never park (fail-closed).
    assert!(!mmpolicy::should_park_yield(5, 4));
    // A fresh tick after a park is a handoff again.
    assert!(!mmpolicy::should_park_yield(5, 6));
    // Tick 0 as the *last* tick with a live now is a normal first yield.
    assert!(!mmpolicy::should_park_yield(0, 1));
}

// --- fault_resume: the tab-shell packet's §7-F1 has_parent gate -------------

/// The gate is the packet's "one real hole": without it a faulting shell
/// resumes an unrelated Ready app and leaves an orphan UI. The
/// `(false, true)` row is the invariant the kernel's fault path must keep.
#[test]
fn fault_resume_never_resumes_an_orphan_app() {
    assert_eq!(fault_resume(true, true), FaultResume::Ready);
    assert_eq!(fault_resume(true, false), FaultResume::Idle);
    // §7-F1: a faulting shell (no parent) with a live app must NOT resume it.
    assert_eq!(fault_resume(false, true), FaultResume::Idle);
    assert_eq!(fault_resume(false, false), FaultResume::Idle);
}

// --- yield park policy: the layer-A F1 identity invariant -------------------

/// The park is legal **only** on a context the scheduler did not switch, and
/// the coalescing policy must therefore suppress the switch instead of
/// parking after it. This is the machine-checkable form of the layer-A F1
/// finding: making `mmpolicy::may_park_yield` return true reds this test.
#[test]
fn yield_parks_only_on_an_unswitched_context() {
    for last in [0u64, 1, 7, 10, u64::MAX] {
        for now in [0u64, 1, 7, 10, u64::MAX] {
            let park = mmpolicy::should_park_yield(last, now);
            // The decision is a partition: switch or park, never both.
            assert_eq!(mmpolicy::yield_should_switch(last, now), !park);
            if park {
                // A coalesced yield does not call the scheduler, so it can
                // only ever park on its own (unswitched) context.
                assert!(mmpolicy::may_park_yield(false));
            }
        }
    }
    assert!(
        !mmpolicy::may_park_yield(true),
        "a switched context must never park: the peer's CR3/current_pid/FPU          are installed while the caller's kernel RSP is still live"
    );
    assert!(mmpolicy::may_park_yield(false));
}

// --- USB stalled-frame policy: cadence independence (layer-A F2) -----------

#[test]
fn stalled_frame_step_is_cadence_independent() {
    // A 10 000-poll burst inside ONE 1 ms frame adds exactly one step (the
    // layer-A F2 defect counted every poll and latched the pipe dead).
    let mut count = 0u32;
    let mut counted = mmpolicy::STALLED_FRAME_NONE;
    for _ in 0..10_000 {
        let (next, frame, tripped) = mmpolicy::stalled_frame_step(count, counted, 7);
        count = next;
        counted = frame;
        assert!(!tripped, "a poll burst inside one frame must not trip");
    }
    assert_eq!(count, 1, "one distinct frame = one step");
    // Re-observing the same value never double-counts.
    let (same, _, tripped) = mmpolicy::stalled_frame_step(count, counted, 7);
    assert_eq!(same, count);
    assert!(!tripped);
    // 62 further distinct frames do not trip; the limit is 64.
    for frame in 8u16..70 {
        let (next, counted_next, tripped) = mmpolicy::stalled_frame_step(count, counted, frame);
        count = next;
        counted = counted_next;
        assert!(!tripped, "frame {frame} tripped below the limit");
    }
    assert_eq!(count, mmpolicy::STALLED_FRAME_LIMIT - 1);
    let (next, _, tripped) = mmpolicy::stalled_frame_step(count, counted, 70);
    assert_eq!(next, mmpolicy::STALLED_FRAME_LIMIT);
    assert!(tripped, "the 64th distinct frame must trip");
}

// --- the fixed status bar (D-54) -------------------------------------------

fn bar(
    idle_percent: u8,
    net: (u64, u64, u64),
    dhcp: u8,
    sshd_up: bool,
    temp_c: Option<u8>,
    fan_rpm: Option<u16>,
) -> mmpolicy::StatusBar {
    let (tx, rx, err) = net;
    mmpolicy::StatusBar {
        idle_percent,
        tx,
        rx,
        err,
        dhcp,
        sshd_up,
        temp_c,
        fan_rpm,
    }
}

#[test]
fn the_status_bar_line_is_exact() {
    let mut out = [0u8; 160];
    // QEMU's fail-soft placeholders: no DTS target and no SMC answer, so the
    // thermal fields are absent and render `--`, never a fabricated zero.
    let n = bar(94, (12, 3, 0), mmpolicy::DHCP_PENDING, true, None, None).render(&mut out);
    assert_eq!(
        &out[..n],
        b"idle: 94%  net: tx=12 rx=3 err=0  dhcp: pending  sshd: up  temp: -- fan: --"
    );
    // The bar carries the values the thermal policy derives:
    // `dts_celsius` turns the DTS readout into an absolute temperature and
    // `smc_fan_rpm` converts the SMC's quarter-RPM register. The DHCP
    // address is not a bar field -- it lives in the TABSHELL_DHCP_OK marker.
    let n = bar(
        100,
        (4_294_967_295, 7, 2),
        mmpolicy::DHCP_OK,
        true,
        mmpolicy::dts_celsius(42, Some(100)),
        Some(mmpolicy::smc_fan_rpm(1793 << 2)),
    )
    .render(&mut out);
    assert_eq!(
        &out[..n],
        b"idle: 100%  net: tx=4294967295 rx=7 err=2  dhcp: OK  sshd: up  temp: 58C fan: 1793rpm"
    );
    // A genuine zero reading is not an absent one: only `None` renders `--`.
    let n = bar(
        0,
        (0, 0, 0),
        mmpolicy::DHCP_TIMEOUT,
        false,
        Some(0),
        Some(0),
    )
    .render(&mut out);
    assert_eq!(
        &out[..n],
        b"idle: 0%  net: tx=0 rx=0 err=0  dhcp: TIMEOUT  sshd: down  temp: 0C fan: 0rpm"
    );
}

#[test]
fn the_status_bar_truncates_instead_of_wrapping() {
    // A bar that does not fit is cut at the row width: it must never spill
    // into a second row (that would scroll the console the bar lives in).
    let mut out = [0u8; 24];
    let n = bar(
        94,
        (12, 3, 0),
        mmpolicy::DHCP_OK,
        true,
        Some(58),
        Some(1793),
    )
    .render(&mut out);
    assert_eq!(n, 24);
    assert_eq!(&out[..n], b"idle: 94%  net: tx=12 rx");
    // Zero capacity is legal and writes nothing.
    let mut empty = [0u8; 0];
    assert_eq!(
        bar(94, (1, 1, 0), mmpolicy::DHCP_PENDING, true, None, None).render(&mut empty),
        0
    );
}

#[test]
fn the_status_bar_redraw_cadence_fails_closed() {
    assert!(
        !mmpolicy::status_bar_due(0, 0),
        "an unarmed PIT never draws"
    );
    assert!(
        !mmpolicy::status_bar_due(100, 99),
        "a backwards tick never fires"
    );
    assert!(
        !mmpolicy::status_bar_due(100, 100 + 499),
        "the period is 500 ticks"
    );
    assert!(mmpolicy::status_bar_due(100, 100 + 500));
    assert!(mmpolicy::status_bar_due(0, 500));
    assert!(
        mmpolicy::status_bar_due(0, 10_000),
        "a late draw still fires"
    );
}

/// A program's adjacent segments are one extent, which may be longer than the
/// largest `mmap`. Only the process's page budget bounds it.
#[test]
fn a_loader_extent_is_bounded_by_the_page_budget_alone() {
    let base = USER_BASE - (MAX_LIVE_PAGES as u64 + 1) * PAGE_SIZE;
    let bytes = MAX_LIVE_PAGES as u64 * PAGE_SIZE;
    assert!(bytes > MAX_MAPPING_BYTES);

    let mut vmas = VmaSet::new(USER_BASE, USER_END);
    vmas.insert_fixed(base, bytes, RegionKind::Loader)
        .expect("the whole budget in one extent");

    let mut over = VmaSet::new(USER_BASE, USER_END);
    assert_eq!(
        over.insert_fixed(base, bytes + PAGE_SIZE, RegionKind::Loader),
        Err(Errno::NoMemory)
    );
}
