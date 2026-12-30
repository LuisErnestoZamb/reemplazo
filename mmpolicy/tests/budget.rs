//! Issue #90: the limits come from the memory of the machine.

use mmpolicy::budget::{Limits, MAX_PROCESS_PAGES, MIN_PROCESS_PAGES, Plan};
use mmpolicy::{Errno, MappingRequest, PAGE_SIZE, VmaSet};

const PLAN: Plan = Plan {
    processes: 64,
    kernel_part: 16,
};
const MIB: u64 = (1 << 20) / PAGE_SIZE;
const USER_BASE: u64 = 0x0000_0080_0000_0000;

#[test]
fn the_share_of_a_process_grows_with_the_memory() {
    let share = |mib: u64| Limits::new(mib * MIB, PLAN).process_pages as u64;
    assert_eq!(share(200), 200 * MIB * 15 / 16 / 64);
    assert_eq!(share(2900), 2900 * MIB * 15 / 16 / 64);
    // More than the 512 KiB that every machine had, where the lanes run too.
    assert!(share(200) > 2 * MIB);
    assert!(share(2900) > 40 * MIB);
    for mib in 0..4096 {
        assert!(share(mib) <= share(mib + 1), "{mib} MiB");
    }
}

#[test]
fn the_share_has_a_floor_and_a_ceiling() {
    for free in [0, 1, 1000, 16 * MIB] {
        assert_eq!(Limits::new(free, PLAN).process_pages, MIN_PROCESS_PAGES);
    }
    assert_eq!(Limits::new(u64::MAX, PLAN).process_pages, MAX_PROCESS_PAGES);
}

#[test]
fn every_planned_process_at_its_limit_leaves_the_reserve() {
    for mib in [50, 64, 200, 1024, 2900, 4096] {
        let free = mib * MIB;
        let limits = Limits::new(free, PLAN);
        if limits.process_pages > MIN_PROCESS_PAGES {
            let taken = limits.process_pages as u64 * PLAN.processes;
            assert!(free - taken >= limits.kernel_reserve, "{mib} MiB");
        }
        assert!(limits.kernel_reserve >= free / 16);
        assert_eq!(limits.available(free), free - limits.kernel_reserve);
        assert_eq!(limits.available(limits.kernel_reserve + 1), 1);
        assert_eq!(limits.available(limits.kernel_reserve), 0);
        assert_eq!(limits.available(0), 0);
    }
}

#[test]
fn without_a_plan_or_before_the_boot_programs_get_nothing() {
    for (processes, kernel_part) in [(0, 16), (64, 0), (0, 0)] {
        let plan = Plan {
            processes,
            kernel_part,
        };
        assert_eq!(Limits::new(1 << 20, plan), Limits::NONE);
    }
    assert_eq!(Limits::NONE.available(u64::MAX - 1), 0);
    assert_eq!(Limits::NONE.process_pages, 0);
}

/// The same request on a machine with memory and on one with little.
#[test]
fn a_set_refuses_what_is_over_its_own_limit() {
    let set = |mib: u64| {
        let limits = Limits::new(mib * MIB, PLAN);
        VmaSet::new(USER_BASE, USER_BASE + (1 << 28), limits.process_pages)
    };
    let request = MappingRequest::new(64 * PAGE_SIZE).unwrap();
    let mapped = |mut set: VmaSet| {
        while let Ok(plan) = set.plan(request) {
            set.reserve(plan).unwrap();
        }
        assert_eq!(set.plan(request), Err(Errno::NoMemory));
        set.live_pages()
    };
    assert_eq!(mapped(set(16)), MIN_PROCESS_PAGES);
    assert!(mapped(set(200)) as u64 * PAGE_SIZE > 512 * 1024);
}
