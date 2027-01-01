//! Issue #90: programs may have what is free, but for the kernel's reserve.

use mmpolicy::PAGE_SIZE;
use mmpolicy::budget::{KERNEL_PART, Reserve};

const MIB: u64 = (1 << 20) / PAGE_SIZE;

/// Take frames one by one, as the kernel does, until it is refused.
fn take_all(reserve: Reserve, free: &mut u64) -> u64 {
    let mut taken = 0;
    while reserve.available(*free) > 0 {
        *free -= 1;
        taken += 1;
    }
    taken
}

#[test]
fn one_process_may_have_all_but_the_reserve() {
    for mib in [8, 64, 200, 2900] {
        let boot = mib * MIB;
        let reserve = Reserve::at_boot(boot);
        let mut free = boot;
        assert_eq!(take_all(reserve, &mut free), boot - boot / KERNEL_PART);
        assert_eq!(free, reserve.frames());
        // Refused, and again: nothing of the reserve goes.
        assert_eq!(take_all(reserve, &mut free), 0);
    }
}

/// The limit is what is free now, not a share computed at boot.
#[test]
fn what_one_gives_back_another_may_have() {
    let reserve = Reserve::at_boot(200 * MIB);
    let mut free = 200 * MIB;
    let first = take_all(reserve, &mut free);
    assert_eq!(reserve.available(free), 0);
    free += first / 2;
    assert_eq!(take_all(reserve, &mut free), first / 2);
    free += first;
    assert_eq!(reserve.available(free), first);
}

#[test]
fn the_kernel_may_go_into_its_reserve_and_programs_not() {
    let reserve = Reserve::at_boot(1600);
    assert_eq!(reserve.frames(), 100);
    assert_eq!(reserve.available(101), 1);
    for free in [100, 99, 0] {
        assert_eq!(reserve.available(free), 0);
        assert!(!reserve.admits(free, 1));
    }
    assert!(reserve.admits(105, 5));
    assert!(!reserve.admits(104, 5), "one short is refused whole");
    // Never less than one frame, however little there is.
    assert_eq!(Reserve::at_boot(1).frames(), 1);
}

#[test]
fn before_the_memory_is_known_programs_get_nothing() {
    assert_eq!(Reserve::EVERYTHING.available(u64::MAX), 0);
}
