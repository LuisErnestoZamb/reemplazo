extern crate std;

use super::*;
use std::boxed::Box;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::string::String;
use std::vec;
use std::vec::Vec;

/// A disk whose power goes after `left` more sectors. Within one write the
/// sectors land from either end, as a drive's cache may order them.
struct Ram {
    bytes: RefCell<Vec<u8>>,
    left: Cell<usize>,
    backwards: bool,
    /// Written since the last flush.
    cached: Cell<bool>,
    /// Reads of this sector fail, after so many that work.
    bad: Cell<(u32, usize)>,
}

impl Ram {
    fn new() -> Self {
        Self::with(vec![0; SECTORS as usize * SECTOR], usize::MAX, false)
    }

    fn with(bytes: Vec<u8>, left: usize, backwards: bool) -> Self {
        Self {
            bytes: RefCell::new(bytes),
            left: Cell::new(left),
            backwards,
            cached: Cell::new(false),
            bad: Cell::new((u32::MAX, 0)),
        }
    }
}

impl Disk for Ram {
    fn read(&self, sector: u32, out: &mut [u8]) -> bool {
        let (bad, good) = self.bad.get();
        if sector == bad {
            if good == 0 {
                return false;
            }
            self.bad.set((bad, good - 1));
        }
        let at = sector as usize * SECTOR;
        out.copy_from_slice(&self.bytes.borrow()[at..at + out.len()]);
        true
    }

    fn write(&self, sector: u32, data: &[u8]) -> bool {
        self.cached.set(true);
        let count = data.len() / SECTOR;
        for i in 0..count {
            if self.left.get() == 0 {
                return false;
            }
            self.left.set(self.left.get() - 1);
            let i = if self.backwards { count - 1 - i } else { i };
            let at = (sector as usize + i) * SECTOR;
            self.bytes.borrow_mut()[at..at + SECTOR]
                .copy_from_slice(&data[i * SECTOR..(i + 1) * SECTOR]);
        }
        true
    }

    fn flush(&self) -> bool {
        self.cached.set(false);
        self.left.get() > 0
    }
}

type Files = BTreeMap<String, Vec<u8>>;

fn buffer() -> Box<Buffer> {
    Box::new([0xAA; RECORD_BYTES])
}

fn mount(disk: &Ram) -> (Store, Files) {
    let mut files = Files::new();
    let store = Store::mount(disk, &mut buffer(), |_, record| {
        let path = String::from_utf8(record.path.to_vec()).unwrap();
        let double = files.insert(path, record.data.to_vec());
        assert!(double.is_none(), "one path, two files");
    });
    (store, files)
}

fn put(store: &mut Store, disk: &Ram, slot: usize, path: &str, data: &[u8]) -> bool {
    let mut buf = buffer();
    buf[SECTOR..SECTOR + data.len()].copy_from_slice(data);
    let saved = store.save(
        disk,
        &mut buf,
        slot,
        Kind::File,
        path.as_bytes(),
        data.len(),
    );
    assert!(!saved || !disk.cached.get(), "still in the drive's cache");
    saved
}

fn files(list: &[(&str, &[u8])]) -> Files {
    list.iter()
        .map(|(path, data)| (String::from(*path), data.to_vec()))
        .collect()
}

#[test]
fn what_is_saved_is_there_after_a_restart() {
    let disk = Ram::new();
    let (mut store, found) = mount(&disk);
    assert!(store.is_new() && found.is_empty());
    let full = vec![7u8; DATA_CAP];
    assert!(put(&mut store, &disk, 0, "/A", b"one"));
    assert!(put(&mut store, &disk, 0, "/A", b"two"));
    assert!(put(&mut store, &disk, SLOTS - 1, "/FULL", &full));
    assert!(put(&mut store, &disk, 3, "/EMPTY", b""));
    let (store, found) = mount(&disk);
    assert!(!store.is_new() && store.damaged() == 0);
    assert_eq!(
        found,
        files(&[("/A", b"two"), ("/FULL", &full), ("/EMPTY", b"")])
    );
}

#[test]
fn a_deleted_file_stays_deleted() {
    let disk = Ram::new();
    let (mut store, _) = mount(&disk);
    assert!(put(&mut store, &disk, 0, "/A", b"one"));
    assert!(store.save(&disk, &mut buffer(), 0, Kind::Free, b"", 0));
    let (store, found) = mount(&disk);
    assert!(found.is_empty());
    assert!(!store.is_new(), "an emptied store is not a new one");
}

#[test]
fn a_power_cut_leaves_the_old_file_or_the_new_one() {
    let old = vec![1u8; 5 * SECTOR + 9];
    let new = vec![2u8; 3 * SECTOR + 1];
    let base = Ram::new();
    let (mut store, _) = mount(&base);
    // Twice, so that the save under test overwrites a copy with other bytes.
    assert!(put(&mut store, &base, 4, "/A", &new[..700]));
    assert!(put(&mut store, &base, 4, "/A", &old));
    let base = base.bytes.into_inner();
    for backwards in [false, true] {
        for cut in 0..=6 {
            let disk = Ram::with(base.clone(), usize::MAX, backwards);
            let (mut store, _) = mount(&disk);
            disk.left.set(cut);
            let saved = put(&mut store, &disk, 4, "/A", &new);
            disk.left.set(usize::MAX);
            let (mut store, found) = mount(&disk);
            let want = if cut >= 5 { &new } else { &old };
            assert_eq!(found, files(&[("/A", want)]), "cut {cut} {backwards}");
            assert!(!saved || want == &new);
            // And the disk still works.
            assert!(put(&mut store, &disk, 4, "/A", b"later"));
            assert_eq!(mount(&disk).1, files(&[("/A", b"later")]));
        }
    }
}

#[test]
fn a_cut_in_a_rename_over_a_file_leaves_one_of_them() {
    for (moved, replaced) in [(0, 1), (1, 0)] {
        let base = Ram::new();
        let (mut store, _) = mount(&base);
        assert!(put(&mut store, &base, replaced, "/B", b"replaced"));
        assert!(put(&mut store, &base, moved, "/A", b"moved"));
        let base = base.bytes.into_inner();
        for cut in 0..=5 {
            let disk = Ram::with(base.clone(), usize::MAX, false);
            let (mut store, _) = mount(&disk);
            disk.left.set(cut);
            let _ = put(&mut store, &disk, moved, "/B", b"moved")
                && store.save(&disk, &mut buffer(), replaced, Kind::Free, b"", 0);
            disk.left.set(usize::MAX);
            let (mut store, found) = mount(&disk);
            if cut < 2 {
                assert_eq!(found, files(&[("/A", b"moved"), ("/B", b"replaced")]));
                continue;
            }
            assert_eq!(found, files(&[("/B", b"moved")]), "cut {cut}");
            // The replaced file must not come back when the new one goes.
            assert!(store.save(&disk, &mut buffer(), moved, Kind::Free, b"", 0));
            assert!(mount(&disk).1.is_empty());
        }
    }
}

#[test]
fn a_disk_that_does_not_read_is_not_taken_for_an_empty_one() {
    let disk = Ram::new();
    let (mut store, _) = mount(&disk);
    assert!(put(&mut store, &disk, 0, "/A", b"one"));
    // Never readable: the slot is damaged, and the store is not new.
    disk.bad.set((place(0, 0), 0));
    let (store, found) = mount(&disk);
    assert!(found.is_empty() && !store.is_new() && store.damaged() == 1);
    // Readable once only: known to be there, so its place is kept.
    disk.bad.set((place(0, 0), 1));
    let (store, found) = mount(&disk);
    assert!(found.is_empty() && store.is_unreadable(0) && !store.is_unreadable(1));
    disk.bad.set((u32::MAX, 0));
    let (store, found) = mount(&disk);
    assert!(!store.is_unreadable(0));
    assert_eq!(found, files(&[("/A", b"one")]));
}

#[test]
fn a_damaged_copy_falls_back_and_is_reported() {
    let disk = Ram::new();
    let (mut store, _) = mount(&disk);
    assert!(put(&mut store, &disk, 0, "/A", b"one"));
    assert!(put(&mut store, &disk, 0, "/A", b"two"));
    for at in [0, 8, KIND, PATH_LEN + 1, DATA_LEN + 3, CRC, PATH, SECTOR] {
        let mut bytes = disk.bytes.borrow().clone();
        bytes[place(0, 1) as usize * SECTOR + at] ^= 0xFF;
        let hurt = Ram::with(bytes, usize::MAX, false);
        let (store, found) = mount(&hurt);
        assert_eq!(found, files(&[("/A", b"one")]), "byte {at}");
        assert_eq!(store.damaged(), 1);
    }
}

#[test]
fn formatting_forgets_everything_and_limits_hold() {
    let disk = Ram::new();
    let (mut store, _) = mount(&disk);
    assert!(put(&mut store, &disk, 0, "/A", b"one"));
    assert!(Store::format(&disk));
    let (mut store, found) = mount(&disk);
    assert!(store.is_new() && found.is_empty());
    let mut buf = buffer();
    assert!(!store.save(&disk, &mut buf, SLOTS, Kind::File, b"/A", 0));
    assert!(!store.save(&disk, &mut buf, 0, Kind::File, &[b'a'; PATH_CAP + 1], 0));
    assert!(!store.save(&disk, &mut buf, 0, Kind::File, b"/A", DATA_CAP + 1));
    assert!(mount(&disk).0.is_new());
}

#[test]
fn only_a_partition_with_nothing_of_ours_is_foreign() {
    assert!(!is_foreign(&Ram::new()), "blank");
    let swap: Vec<u8> = (0..SECTORS as usize * SECTOR)
        .map(|i| (i % 253) as u8)
        .collect();
    let disk = Ram::with(swap.clone(), usize::MAX, false);
    assert!(is_foreign(&disk));
    disk.bad.set((place(SESSION, 1), 0));
    assert!(!is_foreign(&disk), "part of it does not read");

    // One saved file or session among the garbage, damaged or not.
    for sector in [place(0, 0), place(7, 1), place(SESSION, 0)] {
        let mut bytes = swap.clone();
        let at = sector as usize * SECTOR;
        for magic in [&MAGIC, b"RZFILE2\0", b"RZFILE\x5A\x5A"] {
            bytes[at..at + 8].copy_from_slice(magic);
            assert!(!is_foreign(&Ram::with(bytes.clone(), usize::MAX, false)));
        }
        bytes[at + 5] = b'F';
        assert!(is_foreign(&Ram::with(bytes, usize::MAX, false)));
    }
}

#[test]
fn a_foreign_partition_becomes_an_empty_store_also_after_a_power_cut() {
    let swap = vec![0x5A; SECTORS as usize * SECTOR];
    for left in (0..2 * SLOTS + 2 * RECORD_SECTORS as usize).step_by(5) {
        let disk = Ram::with(swap.clone(), left, false);
        assert!(!Store::format(&disk));
        let disk = Ram::with(disk.bytes.into_inner(), usize::MAX, false);
        // The next start goes on, unless all that is looked at is blank.
        if is_foreign(&disk) {
            assert!(Store::format(&disk) && !is_foreign(&disk));
        }
        assert!(mount(&disk).0.is_new() && session(&disk).is_none());
    }
}

#[test]
fn files_are_saved_in_an_order_a_power_cut_can_stop_anywhere() {
    let pending = Pending {
        changed: 0b1_1111,
        used: 0b0_1111,
        written: 0b0_0110,
        renamed: 0b0_0100,
    };
    // The one at hand, then the rename although it is being written, then the
    // rest, and the deletion last. Slot 1 waits until its program closes it.
    let mut left = pending;
    let mut order = Vec::new();
    let mut first = Some(3);
    while let Some(slot) = left.next(first.take()) {
        order.push(slot);
        left.changed &= !(1 << slot);
    }
    assert_eq!(order, [3, 2, 0, 4]);
    assert_eq!(left.changed, 0b0_0010);
    // Not even the deletion at hand goes before a rename.
    assert_eq!(pending.next(Some(4)), Some(2));
    let no_rename = Pending {
        renamed: 0,
        ..pending
    };
    assert_eq!(no_rename.next(Some(4)), Some(4));
    // A renamed file that was deleted since holds nothing up.
    let deleted = Pending {
        changed: 0b11,
        renamed: 0b01,
        ..Pending::default()
    };
    assert_eq!(deleted.next(Some(1)), Some(1));
    assert_eq!(deleted.next(None), Some(0));
    assert_eq!(Pending::default().next(Some(usize::MAX)), None);
}

fn session(disk: &Ram) -> Option<Vec<u8>> {
    load_session(disk, &mut buffer()).map(<[u8]>::to_vec)
}

/// `bytes` is nowhere on the disk.
fn is_gone(disk: &Ram, bytes: &[u8]) -> bool {
    let all = disk.bytes.borrow();
    !all.windows(bytes.len()).any(|window| window == bytes)
}

#[test]
fn the_session_is_kept_apart_from_the_files() {
    let disk = Ram::new();
    assert_eq!(session(&disk), None);
    assert!(save_session(&disk, &mut buffer(), b"secret-1"));
    assert!(!disk.cached.get(), "still in the drive's cache");
    assert_eq!(session(&disk).as_deref(), Some(&b"secret-1"[..]));
    // Nobody finds it among the files, and they are still new.
    let (mut store, found) = mount(&disk);
    assert!(store.is_new() && found.is_empty());
    let full = vec![7u8; DATA_CAP];
    for slot in 0..SLOTS {
        for _ in 0..2 {
            assert!(put(
                &mut store,
                &disk,
                slot,
                &std::format!("/{slot}"),
                &full
            ));
        }
    }
    assert_eq!(session(&disk).as_deref(), Some(&b"secret-1"[..]));
    // Either copy is enough, also when the other stops reading.
    for (copy, good_reads) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        disk.bad.set((place(SESSION, copy), good_reads));
        assert_eq!(session(&disk).as_deref(), Some(&b"secret-1"[..]));
    }
    disk.bad.set((u32::MAX, 0));
    assert!(!save_session(&disk, &mut buffer(), b""));
    assert!(!save_session(&disk, &mut buffer(), &[1; DATA_CAP + 1]));
    assert!(Store::format(&disk));
    assert!(session(&disk).is_none() && is_gone(&disk, b"secret"));
}

#[test]
fn a_new_session_replaces_every_trace_of_the_old_one() {
    let old = [b"old".repeat(400), b"tail".to_vec()].concat();
    let base = Ram::new();
    assert!(save_session(&base, &mut buffer(), &old));
    let base = base.bytes.into_inner();
    let sectors = 2 * (RECORD_SECTORS as usize - 1 + 2);
    for backwards in [false, true] {
        // One more than it writes, so that the last one is not cut.
        for cut in 0..=sectors + 1 {
            let disk = Ram::with(base.clone(), cut, backwards);
            let saved = save_session(&disk, &mut buffer(), b"new");
            disk.left.set(usize::MAX);
            let found = session(&disk).unwrap();
            assert!(found == old || found == b"new", "cut {cut} {backwards}");
            assert_eq!(saved, cut > sectors, "cut {cut} {backwards}");
            if saved {
                assert!(found == b"new" && is_gone(&disk, b"old") && is_gone(&disk, b"tail"));
            }
            assert!(save_session(&disk, &mut buffer(), b"later"));
            assert_eq!(session(&disk).as_deref(), Some(&b"later"[..]));
        }
    }
}

#[test]
fn a_directory_comes_back_until_it_is_removed() {
    let disk = Ram::new();
    let (mut store, _) = mount(&disk);
    let kinds = || {
        let mut found = Vec::new();
        Store::mount(&disk, &mut buffer(), |slot, record| {
            found.push((slot, record.kind, record.path.to_vec()));
        });
        found
    };
    assert!(store.save(&disk, &mut buffer(), 3, Kind::Dir, b"/NEW", 0));
    assert_eq!(kinds(), [(3, Kind::Dir, b"/NEW".to_vec())]);
    assert!(store.save(&disk, &mut buffer(), 3, Kind::Free, b"", 0));
    assert_eq!(kinds(), []);
}
