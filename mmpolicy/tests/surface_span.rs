//! D1b: the surface band's cumulative, no-reuse span bounds parent-frame churn.

use mmpolicy::budget::MIN_PROCESS_PAGES;
use mmpolicy::{
    Errno, MAX_SURFACE_MAPPING_BYTES, MAX_SURFACE_PAGES_PER_MAPPING, MAX_SURFACE_SPAN_BYTES,
    MAX_TABLE_FRAMES_PER_PROCESS, MAX_WINDOW_SPAN, PAGE_SIZE, PT_SPAN_BYTES, VmaSet,
    max_table_frames_for_adjacent_spans, table_frame_inventory_admits,
};

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const FULL_SCREEN_PAGES: u64 = MAX_SURFACE_PAGES_PER_MAPPING as u64;
const FULL_SCREEN_BYTES: u64 = MAX_SURFACE_MAPPING_BYTES;

fn set_at(window_start: u64) -> VmaSet {
    VmaSet::new(
        window_start,
        window_start + MAX_WINDOW_SPAN,
        MIN_PROCESS_PAGES,
    )
}

fn insert_and_release(vmas: &mut VmaSet, mapped_len: u64) -> u64 {
    let base = vmas.surface_next();
    let region = vmas
        .insert_surface(base, mapped_len)
        .expect("this surface lifetime must fit the cumulative band");
    assert_eq!(region.base(), base);
    assert_eq!(vmas.surface_next(), base + mapped_len);
    vmas.release_surface(base, mapped_len)
        .expect("the exact live surface must be released");
    assert_eq!(vmas.surface_pages(), 0);
    assert_eq!(vmas.surface_next(), base + mapped_len);
    base
}

/// Model the kernel's contiguous window+band page-table indexing exactly.
/// Every page is 4 KiB aligned and a PT covers 512 pages, so the first and last
/// page's PT indices determine the distinct-parent count for the whole span.
fn page_aligned_pt_count(window_start: u64, combined_span: u64) -> usize {
    if combined_span == 0 {
        return 0;
    }
    let first = window_start / PT_SPAN_BYTES;
    let last = (window_start + combined_span - 1) / PT_SPAN_BYTES;
    usize::try_from(last - first + 1).expect("the test's PT count fits usize")
}

#[test]
fn cumulative_span_refusal_is_enomem_and_leaves_the_whole_set_unchanged() {
    let mut vmas = set_at(USER_BASE);
    assert_eq!(MAX_SURFACE_SPAN_BYTES, 4096 * PAGE_SIZE);
    assert_eq!(MAX_SURFACE_SPAN_BYTES, 16 * 1024 * 1024);
    assert_eq!(vmas.surface_next(), vmas.limit());

    // Four 1280x800x4 lifetimes are the operator's required workload. Every
    // release restores the live-page budget without restoring band capacity.
    for _ in 0..4 {
        insert_and_release(&mut vmas, FULL_SCREEN_BYTES);
    }
    assert_eq!(vmas.surface_pages(), 0);
    assert_eq!(
        vmas.surface_next() - vmas.limit(),
        4 * FULL_SCREEN_PAGES * PAGE_SIZE
    );

    // A fifth full-screen lifetime has ample live-page capacity but only 96
    // pages of cumulative band left, so it must fail before any state changes.
    let before = vmas;
    assert_eq!(
        vmas.insert_surface(vmas.surface_next(), FULL_SCREEN_BYTES),
        Err(Errno::NoMemory)
    );
    assert_eq!(vmas, before);

    // The remaining 96 pages are usable to the exact byte. One further page is
    // outside the band and is equally atomic.
    insert_and_release(&mut vmas, MAX_SURFACE_SPAN_BYTES - 4 * FULL_SCREEN_BYTES);
    assert_eq!(vmas.surface_next() - vmas.limit(), MAX_SURFACE_SPAN_BYTES);
    let before = vmas;
    assert_eq!(
        vmas.insert_surface(vmas.surface_next(), PAGE_SIZE),
        Err(Errno::NoMemory)
    );
    assert_eq!(vmas, before);
    assert_eq!(vmas.surface_pages(), 0);
}

#[test]
fn unmapping_does_not_rewind_the_band_or_allow_address_reuse() {
    let mut control = set_at(USER_BASE);

    // Leave exactly one full-screen surface's worth of cumulative span. These
    // earlier map/unmap cycles are history in both counterfactual sets.
    for mapped_len in [
        FULL_SCREEN_BYTES,
        FULL_SCREEN_BYTES,
        FULL_SCREEN_BYTES,
        96 * PAGE_SIZE,
    ] {
        insert_and_release(&mut control, mapped_len);
    }
    assert_eq!(
        control.limit() + MAX_SURFACE_SPAN_BYTES - control.surface_next(),
        FULL_SCREEN_BYTES
    );

    // Control: with no intervening first surface, the second full-screen insert
    // is admitted and lands exactly on the cumulative boundary.
    let second_base = control.surface_next();
    control
        .insert_surface(second_base, FULL_SCREEN_BYTES)
        .expect("the second insert fits when the first never happened");
    assert_eq!(
        control.surface_next() - control.limit(),
        MAX_SURFACE_SPAN_BYTES
    );

    // Regression: insert a 96-page first surface and release it. Its live pages
    // return, but its 96 pages of band history do not. The same second insert
    // that succeeded in control must now fail even with zero live surface pages.
    let mut after_release = set_at(USER_BASE);
    for mapped_len in [
        FULL_SCREEN_BYTES,
        FULL_SCREEN_BYTES,
        FULL_SCREEN_BYTES,
        96 * PAGE_SIZE,
    ] {
        insert_and_release(&mut after_release, mapped_len);
    }
    let first_base = after_release.surface_next();
    insert_and_release(&mut after_release, 96 * PAGE_SIZE);
    assert_ne!(after_release.surface_next(), first_base);
    assert_eq!(after_release.surface_pages(), 0);
    let before = after_release;
    assert_eq!(
        after_release.insert_surface(after_release.surface_next(), FULL_SCREEN_BYTES),
        Err(Errno::NoMemory)
    );
    assert_eq!(after_release, before);

    // Rewinding to the released first surface's base is not an escape hatch:
    // the no-address-reuse rule rejects it without mutating the set.
    assert_eq!(
        after_release.insert_surface(first_base, PAGE_SIZE),
        Err(Errno::Fault)
    );
    assert_eq!(after_release, before);
}

#[test]
fn inventory_covers_every_page_alignment_of_the_full_window_and_band() {
    // Enumerate every possible page-aligned position of the window within a PT.
    // The combined anonymous+surface extent is contiguous, exactly as in mm.rs.
    let mut worst = 0;
    for start_page in 0..512_u64 {
        let window_start = USER_BASE + start_page * PAGE_SIZE;
        let required =
            page_aligned_pt_count(window_start, MAX_WINDOW_SPAN + MAX_SURFACE_SPAN_BYTES);
        worst = worst.max(required);
        assert!(
            required <= MAX_TABLE_FRAMES_PER_PROCESS,
            "start page {start_page}: {required} PTs exceeds the inventory"
        );
    }
    // All the tables of the 1 GiB region.
    assert_eq!(worst, 512);
    assert_eq!(MAX_TABLE_FRAMES_PER_PROCESS, 512);
    assert_eq!(
        max_table_frames_for_adjacent_spans(MAX_WINDOW_SPAN, MAX_SURFACE_SPAN_BYTES),
        Some(worst)
    );
    assert!(table_frame_inventory_admits(
        MAX_WINDOW_SPAN,
        MAX_SURFACE_SPAN_BYTES
    ));

    // At the worst page alignment the exact band ends one page before a PT
    // boundary: one excess page still fits that PT, and the second needs one
    // parent more. The policy refuses either excess before PTE preparation.
    let worst_start = USER_BASE + PT_SPAN_BYTES - PAGE_SIZE;
    assert_eq!(
        page_aligned_pt_count(
            worst_start,
            MAX_WINDOW_SPAN + MAX_SURFACE_SPAN_BYTES + 2 * PAGE_SIZE,
        ),
        513
    );
    assert!(!table_frame_inventory_admits(
        MAX_WINDOW_SPAN,
        MAX_SURFACE_SPAN_BYTES + 1
    ));
}

#[test]
fn full_screen_churn_is_refused_before_the_parent_inventory_can_be_exhausted() {
    // Replay the reviewer's permanent-wedge scenario at the worst page-aligned
    // window position. A successful map may create only parents already covered
    // by the 512-frame inventory; the policy refusal happens before any PTE
    // preparation and therefore before another parent can be burned.
    let window_start = USER_BASE + PT_SPAN_BYTES - PAGE_SIZE;
    let mut vmas = set_at(window_start);
    let mut admitted_lifetimes = 0;
    loop {
        let before = vmas;
        match vmas.insert_surface(vmas.surface_next(), FULL_SCREEN_BYTES) {
            Ok(region) => {
                admitted_lifetimes += 1;
                let surface_span = vmas.surface_next() - vmas.limit();
                assert!(
                    page_aligned_pt_count(window_start, MAX_WINDOW_SPAN + surface_span)
                        <= MAX_TABLE_FRAMES_PER_PROCESS
                );
                vmas.release_surface(region.base(), FULL_SCREEN_BYTES)
                    .expect("release the admitted full-screen surface");
                assert_eq!(vmas.surface_pages(), 0);
            }
            Err(errno) => {
                assert_eq!(errno, Errno::NoMemory);
                assert_eq!(vmas, before, "the refusal burned no policy state");
                break;
            }
        }
    }
    assert_eq!(admitted_lifetimes, 4);
    assert_eq!(vmas.surface_next() - vmas.limit(), 4 * FULL_SCREEN_BYTES);

    // Had the fifth request been admitted, this alignment would have required
    // 514 distinct PTs. ENOMEM at the policy boundary prevents that
    // unreclaimable allocation and the later permanent TableLimit wedge.
    assert_eq!(
        page_aligned_pt_count(window_start, MAX_WINDOW_SPAN + 5 * FULL_SCREEN_BYTES),
        514
    );
    assert!(!table_frame_inventory_admits(
        MAX_WINDOW_SPAN,
        5 * FULL_SCREEN_BYTES
    ));
}
