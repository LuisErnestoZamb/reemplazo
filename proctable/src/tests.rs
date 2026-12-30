use super::*;
use std::collections::BTreeSet;

const TAG: u32 = 0x5000_0000;

fn never(_: &u32) -> bool {
    false
}

/// Every split that compiles, and one place less and more than its limit.
fn splits() -> impl Iterator<Item = Pids> {
    (LOW_BITS..=u32::BITS - LEAST_GENERATION_BITS).map(|bits| Pids::for_places(1 << bits))
}

#[test]
fn the_split_follows_from_the_number_of_places() {
    for (places, bits) in [(1, 8), (64, 8), (256, 8), (257, 9), (150_000, 18)] {
        let pids = Pids::for_places(places);
        assert_eq!(pids.places(), 1 << bits, "{places}");
        assert!(pids.places() as u64 >= places);
        assert_eq!(pids.last_generation(), u32::MAX >> bits);
    }
}

#[test]
#[should_panic(expected = "too few bits")]
fn more_places_than_a_pid_can_tell_apart_are_refused() {
    let _ = Pids::for_places((1 << (u32::BITS - LEAST_GENERATION_BITS)) + 1);
}

#[test]
fn every_pid_is_one_pair_and_every_pair_one_pid() {
    for pids in splits() {
        for n in 0..100_000u32 {
            let pid = n.wrapping_mul(0x9E37_79B1);
            let (place, generation) = pids.decode(pid);
            assert!((place as usize) < pids.places());
            assert!(generation <= pids.last_generation());
            assert_eq!(pids.encode(place, generation), pid);
        }
        let last = pids.places() as u32 - 1;
        assert_eq!(pids.encode(last, pids.last_generation()), u32::MAX);
        assert_eq!(pids.encode(0, 0), 0);
        assert_eq!(pids.decode(pids.encode(last, 0)), (last, 0));
        // The generation never gets into the place.
        let past = pids.encode(3, pids.last_generation() + 1);
        assert_eq!(pids.decode(past), (3, 0));
    }
}

#[test]
fn the_first_places_have_the_same_pids_in_every_split() {
    for pids in splits() {
        for place in 0..=LOW_MASK {
            assert_eq!(pids.encode(place, 511), 511 << LOW_BITS | place);
        }
    }
}

#[test]
fn a_handle_has_the_whole_pid() {
    for n in 0..100_000u32 {
        let pid = n.wrapping_mul(0x9E37_79B1);
        assert_eq!(pid_of_handle(TAG, handle(TAG, pid)), Some(pid));
    }
    assert_eq!(handle(TAG, 0x0001_0243), 0x0000_0102_5000_0043);
    assert_eq!(pid_of_handle(TAG, handle(TAG, u32::MAX)), Some(u32::MAX));
}

#[test]
fn a_handle_that_is_no_pid_is_refused() {
    let good = handle(TAG, 0x0001_0243);
    for bit in (8..32).chain(56..64) {
        assert_eq!(pid_of_handle(TAG, good ^ 1 << bit), None, "bit {bit}");
    }
}

fn add(table: &mut Table<u32>, admits: bool) -> Option<u32> {
    let (place, generation) = table.free_place(never, |_| admits)?;
    let pid = table.pids.encode(place as u32, generation);
    table.put(place, pid);
    Some(pid)
}

#[test]
fn the_table_grows_past_every_size_it_had() {
    let mut table = Table::new(Pids::for_places(150_000));
    let count = 20 * FIRST_PLACES;
    let pids: BTreeSet<u32> = (0..=count).filter_map(|_| add(&mut table, true)).collect();
    // The first call makes the place of the idle process, and leaves it to it.
    assert_eq!(pids.len(), count + 1);
    assert_eq!(table.len(), count + 1);
    for (index, pid) in table.iter().enumerate() {
        assert_eq!(table.pids.decode(*pid), (index as u32, 0));
    }
}

#[test]
fn without_memory_nothing_changes_and_free_places_are_still_used() {
    let mut table = Table::new(Pids::for_places(150_000));
    assert_eq!(add(&mut table, false), None);
    for _ in 0..FIRST_PLACES {
        add(&mut table, true).unwrap();
    }
    assert_eq!(add(&mut table, false), None);
    assert_eq!(table.len(), FIRST_PLACES);
    assert_eq!(table.iter().count(), FIRST_PLACES);
    assert!(!table.is_used_up(never), "it is the memory");

    // What one leaves another gets, with another PID.
    let old = table.take(7).unwrap();
    let new = add(&mut table, false).unwrap();
    assert_eq!(table.pids.decode(new), (7, 1));
    assert_ne!(new, old);
    assert_eq!(table.get(7), Some(&new));
}

#[test]
fn a_place_is_taken_from_a_process_that_is_over() {
    let mut table = Table::new(Pids::for_places(256));
    for _ in 0..4 {
        add(&mut table, true).unwrap();
    }
    let is_over = |pid: &u32| *pid == 2;
    assert_eq!(table.free_place(is_over, |_| false), Some((2, 1)));
    // Not that of the idle process, whatever becomes of it.
    assert_eq!(table.free_place(|pid| *pid == 0, |_| true), Some((4, 0)));
    // A failure in between used no generation.
    assert_eq!(table.free_place(is_over, |_| false), Some((2, 1)));
}

#[test]
fn a_place_without_generations_is_never_used_again() {
    // The most places, and so the fewest generations.
    let pids = Pids::for_places(1 << (u32::BITS - LEAST_GENERATION_BITS));
    let mut table = Table::new(pids);
    add(&mut table, true).unwrap();
    let mut seen = BTreeSet::new();
    for _ in 0..=pids.last_generation() {
        assert!(seen.insert(add(&mut table, true).unwrap()));
        assert!(table.take(1).is_some());
    }
    let next = add(&mut table, true).unwrap();
    assert_eq!(pids.decode(next), (2, 0));
    assert!(seen.insert(next));
}

#[test]
fn without_numbers_it_says_so() {
    let pids = Pids::for_places(256);
    let mut table = Table::new(pids);
    for _ in 0..pids.places() {
        assert!(!table.is_used_up(never));
        add(&mut table, true).unwrap();
    }
    assert_eq!(add(&mut table, true), None);
    assert!(table.is_used_up(never));
    table.take(200).unwrap();
    assert!(!table.is_used_up(never));
}

#[test]
fn it_asks_for_what_it_takes() {
    let mut list: Vec<u64> = Vec::new();
    let mut asked = Vec::new();
    for n in 0..1000 {
        assert!(room_for_one(&mut list, |bytes| {
            asked.push(bytes);
            true
        }));
        list.push(n);
    }
    let first = FIRST_PLACES * size_of::<u64>();
    assert_eq!(asked, [first, 2 * first, 4 * first, 8 * first, 16 * first]);
    list.truncate(3);
    assert!(room_for_one(&mut list, |_| false), "there is room already");
}
