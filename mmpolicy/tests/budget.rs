//! Issue #90: programs may have what is free, but for the kernel's reserve.

use mmpolicy::PAGE_SIZE;
use mmpolicy::budget::{KERNEL_PART, PACK_CEILING, PackRoom, Reserve};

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

#[test]
fn a_pack_gets_more_room_on_a_larger_machine_up_to_the_ceiling() {
    let mut before = 0;
    for mib in [1, 8, 64, 100, 128] {
        let room = PackRoom::of(mib * MIB).unwrap();
        assert_eq!(room.response + room.output, mib * MIB);
        assert_eq!(room.response, mib * MIB / 4);
        assert!(room.response > before);
        before = room.response;
    }
    let most = PackRoom::of(PACK_CEILING).unwrap();
    assert_eq!(most.response + most.output, PACK_CEILING);
    for available in [PACK_CEILING + 1, 2900 * MIB, u64::MAX] {
        assert_eq!(PackRoom::of(available), Some(most));
    }
}

#[test]
fn a_pack_never_gets_more_than_is_available() {
    for available in 0..4 {
        assert_eq!(PackRoom::of(available), None);
    }
    for available in 4..2000 {
        let room = PackRoom::of(available).unwrap();
        assert!(room.response > 0 && room.output > 0);
        assert_eq!(room.response + room.output, available);
    }
}

/// The reply of 2026-12-31 that the fixed limits refused, on the lanes' 256 MiB.
#[test]
fn the_pack_that_was_refused_fits_in_a_lane_machine() {
    let free = 200 * MIB;
    let room = PackRoom::of(Reserve::at_boot(free).available(free)).unwrap();
    assert!(room.response * PAGE_SIZE > 2_107_117);
    assert!(room.output * PAGE_SIZE > 8 << 20);
}
