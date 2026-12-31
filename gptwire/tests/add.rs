//! `add`, and the search for a partition by its name, on a disk that already has
//! another system.

use std::cell::{Cell, RefCell};

use gptwire::{
    BLANK_SECTORS, Device, Error, Existing, Gpt, Guid, Partition, TYPE_BASIC_DATA, TYPE_BIOS_GRUB,
    TYPE_LINUX, Unfit, add, check_add, crc32, empty_named, largest_free, named, numbered, place,
    read, read_into, write,
};

const SECTORS: usize = 65_536;
const LAST: usize = SECTORS - 1;

struct Mem {
    bytes: RefCell<Vec<u8>>,
    /// Writes that still work.
    writes: Cell<usize>,
}

impl Mem {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes: RefCell::new(bytes),
            writes: Cell::new(usize::MAX),
        }
    }
}

impl Device for Mem {
    fn size_bytes(&self) -> u64 {
        self.bytes.borrow().len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), Error> {
        let at = offset as usize;
        let bytes = self.bytes.borrow();
        buf.copy_from_slice(bytes.get(at..at + buf.len()).ok_or(Error::OutOfRange)?);
        Ok(())
    }
    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), Error> {
        let left = self.writes.get().checked_sub(1).ok_or(Error::Write)?;
        self.writes.set(left);
        let at = offset as usize;
        let mut bytes = self.bytes.borrow_mut();
        bytes
            .get_mut(at..at + buf.len())
            .ok_or(Error::OutOfRange)?
            .copy_from_slice(buf);
        Ok(())
    }
}

fn part(id: u8, first: u64, last: u64) -> Partition {
    Partition::new(
        Guid::from_bytes([0xAF; 16]),
        Guid::from_bytes([id; 16]),
        first,
        last,
    )
}

fn new(id: u8, first: u64, last: u64) -> Partition {
    Partition::new(TYPE_BASIC_DATA, Guid::from_bytes([id; 16]), first, last)
        .with_name(b"NEW")
        .unwrap()
}

/// A boot partition, a system and a swap, with free space between and after,
/// and a byte in every sector that says if somebody wrote there.
fn debian() -> Mem {
    let mem = Mem::new((0..SECTORS * 512).map(|at| (at % 251) as u8).collect());
    let parts = [
        Partition::new(TYPE_BIOS_GRUB, Guid::from_bytes([1; 16]), 2048, 4095),
        part(2, 4096, 20_479).with_name(b"debian").unwrap(),
        part(3, 24_576, 28_671),
    ];
    write(&mem, Guid::from_bytes([9; 16]), &parts).unwrap();
    mem
}

/// Mark the entry of partition 3 as unused and repair the checksums, as when
/// somebody deletes it. Its number is free again.
fn delete(mem: &Mem, number: usize) {
    let mut bytes = mem.bytes.borrow_mut();
    for array in [2, LAST - 32] {
        bytes[array * 512 + (number - 1) * 128..][..128].fill(0);
    }
    let crc = crc32(&bytes[1024..1024 + 128 * 128]);
    for header in [512, LAST * 512] {
        bytes[header + 88..header + 92].copy_from_slice(&crc.to_le_bytes());
        bytes[header + 16..header + 20].fill(0);
        let own = crc32(&bytes[header..header + 92]);
        bytes[header + 16..header + 20].copy_from_slice(&own.to_le_bytes());
    }
}

#[test]
fn only_the_new_entries_and_the_checksums_change() {
    let mem = debian();
    let before = mem.bytes.borrow().clone();
    let more = [new(4, 28_672, 40_959), new(5, 40_960, 41_983)];
    assert_eq!(check_add(&mem, &mut Gpt::empty(), &more), Ok([4, 5, 0, 0]));
    assert_eq!(*mem.bytes.borrow(), before, "checking writes nothing");
    assert_eq!(add(&mem, &mut Gpt::empty(), &more), Ok([4, 5, 0, 0]));

    let after = mem.bytes.borrow().clone();
    for (at, (old, new)) in before.iter().zip(&after).enumerate() {
        let (sector, byte) = (at / 512, at % 512);
        // Entry 4 ends the array's first sector, and 5 starts the second.
        let entry =
            |array: usize| sector == array && byte >= 384 || sector == array + 1 && byte < 128;
        let checksum =
            [1, LAST].contains(&sector) && ((16..20).contains(&byte) || (88..92).contains(&byte));
        assert!(
            old == new || checksum || entry(2) || entry(LAST - 32),
            "byte {byte} of sector {sector} changed"
        );
    }
    let gpt = read(&mem).unwrap();
    assert_eq!(gpt.partitions().len(), 5);
    let entry = &after[1024 + 3 * 128..][..128];
    assert_eq!(entry[48..56], [0; 8], "no attributes");
    assert_eq!(entry[56..64], *b"N\0E\0W\0\0\0", "the name is after them");
}

#[test]
fn a_number_in_the_middle_is_used_again_and_the_others_stay() {
    let mem = debian();
    delete(&mem, 2);
    let mut seen = Vec::new();
    numbered(&mem, |number, entry| seen.push((number, entry.first_lba))).unwrap();
    assert_eq!(seen, [(1, 2048), (3, 24_576)]);
    let more = [new(4, 4096, 8191), new(5, 30_720, 32_767)];
    assert_eq!(add(&mem, &mut Gpt::empty(), &more), Ok([2, 4, 0, 0]));
    seen.clear();
    numbered(&mem, |number, entry| seen.push((number, entry.first_lba))).unwrap();
    assert_eq!(seen, [(1, 2048), (2, 4096), (3, 24_576), (4, 30_720)]);
}

#[test]
fn what_does_not_fit_is_refused_and_nothing_is_written() {
    let mem = debian();
    let before = mem.bytes.borrow().clone();
    let cases: [(&[Partition], Error); 8] = [
        (&[], Error::BadPartition),
        (&[new(4, 20_000, 22_000)], Error::Overlap),
        (
            &[new(4, 30_000, 31_000), new(5, 31_000, 32_000)],
            Error::Overlap,
        ),
        (&[new(4, 65_000, 65_535)], Error::BadPartition),
        (&[new(4, 0, 100)], Error::BadPartition),
        (&[new(4, 31_000, 30_000)], Error::BadPartition),
        (&[new(2, 30_000, 31_000)], Error::DuplicateGuid),
        (&[new(4, 30_000, 30_001); 5], Error::TooManyPartitions),
    ];
    for (more, error) in cases {
        assert_eq!(add(&mem, &mut Gpt::empty(), more), Err(error));
        assert_eq!(*mem.bytes.borrow(), before);
    }
    // A table that is already damaged is not touched either.
    mem.bytes.borrow_mut()[LAST * 512 + 60] ^= 1;
    let before = mem.bytes.borrow().clone();
    assert!(add(&mem, &mut Gpt::empty(), &[new(4, 30_000, 31_000)]).is_err());
    assert_eq!(*mem.bytes.borrow(), before);
}

#[test]
fn a_table_without_an_unused_entry_is_refused() {
    let mem = Mem::new(vec![0; SECTORS * 512]);
    let full: Vec<_> = (0..128u64)
        .map(|i| part(i as u8 + 1, 2048 + i, 2048 + i))
        .collect();
    write(&mem, Guid::from_bytes([200; 16]), &full).unwrap();
    let more = [new(201, 30_000, 31_000)];
    assert_eq!(
        add(&mem, &mut Gpt::empty(), &more),
        Err(Error::TooManyPartitions)
    );
}

/// One whole copy of the table, the old or the new, survives a cut anywhere.
#[test]
fn a_cut_leaves_one_good_copy() {
    let whole = |bytes: &[u8], header: usize, array: usize| {
        let mut head = bytes[header * 512..][..92].to_vec();
        let own = u32::from_le_bytes(head[16..20].try_into().unwrap());
        let entries = u32::from_le_bytes(head[88..92].try_into().unwrap());
        head[16..20].fill(0);
        crc32(&head) == own && crc32(&bytes[array * 512..][..128 * 128]) == entries
    };
    let more = [new(4, 28_672, 40_959), new(5, 40_960, 41_983)];
    for writes in 0..6 {
        let mem = debian();
        mem.writes.set(writes);
        assert_eq!(
            add(&mem, &mut Gpt::empty(), &more),
            Err(Error::Write),
            "{writes}"
        );
        let bytes = mem.bytes.borrow();
        assert!(
            whole(&bytes, 1, 2) || whole(&bytes, LAST, LAST - 32),
            "{writes}"
        );
    }
    let mem = debian();
    mem.writes.set(6);
    assert!(add(&mem, &mut Gpt::empty(), &more).is_ok());
}

#[test]
fn the_largest_free_run_is_found_between_and_after() {
    let mem = debian();
    let gpt = read(&mem).unwrap();
    assert_eq!(largest_free(&gpt, 2048, u64::MAX), Some((28_672, 65_502)));
    // What is after the limit does not count.
    assert_eq!(largest_free(&gpt, 2048, 40_000), Some((28_672, 40_000)));
    assert_eq!(largest_free(&gpt, 2048, 30_000), Some((20_480, 24_575)));
    delete(&mem, 2);
    let gpt = read(&mem).unwrap();
    assert_eq!(largest_free(&gpt, 2048, 40_000), Some((4096, 24_575)));

    let full = Mem::new(vec![0; SECTORS * 512]);
    write(&full, Guid::from_bytes([9; 16]), &[part(1, 34, 65_502)]).unwrap();
    assert_eq!(largest_free(&read(&full).unwrap(), 2048, u64::MAX), None);
}

#[test]
fn new_partitions_stay_in_the_free_run_or_are_refused() {
    let free = (28_672, 65_502);
    let room = 65_502 - 28_672 + 1;
    assert_eq!(
        place(free, 2048, (8192, u64::MAX), [6144, 0]),
        Some(((28_672, 57_343), [Some((57_344, 63_487)), None]))
    );
    assert_eq!(
        place(free, 2048, (8192, 10_000), [100, 200]),
        Some((
            (28_672, 36_863),
            [Some((36_864, 36_963)), Some((36_964, 37_163))]
        ))
    );
    assert_eq!(place(free, 2048, (8192, u64::MAX), [room, 0]), None);
    assert_eq!(place(free, 2048, (room, u64::MAX), [0, 0]), None);
    assert_eq!(place(free, 2048, (8192, u64::MAX), [u64::MAX, 2]), None);
    for min in (0..room).step_by(997) {
        for rest in [[0, 0], [6144, 16_384], [1, 7]] {
            let Some((system, rest)) = place(free, 2048, (min, u64::MAX), rest) else {
                continue;
            };
            let all: Vec<_> = [Some(system)].into_iter().chain(rest).flatten().collect();
            assert!(system.1 - system.0 + 1 >= min);
            assert!(all[0].0 == free.0 && all[all.len() - 1].1 <= free.1);
            assert!(all.windows(2).all(|two| two[0].1 + 1 == two[1].0));
        }
    }
}

const NAME: &str = "reemplazo-temp";
const FIRST: u64 = 30_720;

fn temporary(id: u8, name: &str) -> Partition {
    let first = FIRST + u64::from(id - 4) * 8192;
    Partition::new(TYPE_LINUX, Guid::from_bytes([id; 16]), first, first + 8191)
        .with_name(name.as_bytes())
        .unwrap()
}

/// [`debian`] with `parts` more, which start blank.
fn prepared(parts: &[Partition]) -> Mem {
    let mem = debian();
    add(&mem, &mut Gpt::empty(), parts).unwrap();
    for part in parts {
        let from = part.first_lba as usize * 512;
        mem.bytes.borrow_mut()[from..][..BLANK_SECTORS as usize * 512].fill(0);
    }
    mem
}

#[test]
fn the_partition_with_the_name_is_found_and_nothing_is_written() {
    let mem = prepared(&[temporary(4, NAME)]);
    mem.writes.set(0);
    let before = mem.bytes.borrow().clone();
    let found = Existing {
        number: 4,
        type_guid: TYPE_LINUX,
        first_lba: FIRST,
        last_lba: FIRST + 8191,
    };
    assert_eq!(empty_named(&mem, &mut Gpt::empty(), NAME), Ok(found));
    assert_eq!(*mem.bytes.borrow(), before, "all entries are as they were");
    // The number is the one of the entry, not how many there are before it.
    mem.writes.set(usize::MAX);
    delete(&mem, 2);
    assert_eq!(empty_named(&mem, &mut Gpt::empty(), NAME), Ok(found));
    let fifth = prepared(&[temporary(4, "other"), temporary(5, NAME)]);
    assert_eq!(
        empty_named(&fifth, &mut Gpt::empty(), NAME).map(|part| part.number),
        Ok(5)
    );
}

#[test]
fn only_the_exact_name_counts() {
    assert_eq!(
        empty_named(&debian(), &mut Gpt::empty(), NAME),
        Err(Unfit::Missing)
    );
    for name in [
        "",
        "reemplazo",
        "reemplazo-temp2",
        "Reemplazo-temp",
        " reemplazo-temp",
    ] {
        let mem = prepared(&[temporary(4, name)]);
        assert_eq!(
            empty_named(&mem, &mut Gpt::empty(), NAME),
            Err(Unfit::Missing),
            "{name:?}"
        );
    }
    let mem = prepared(&[temporary(4, NAME), temporary(5, NAME)]);
    assert_eq!(
        empty_named(&mem, &mut Gpt::empty(), NAME),
        Err(Unfit::Repeated)
    );
    let mut other = temporary(4, NAME);
    other.type_guid = TYPE_BASIC_DATA;
    assert_eq!(
        empty_named(&prepared(&[other]), &mut Gpt::empty(), NAME),
        Err(Unfit::Type)
    );
    // The name of an unused entry is not a name.
    let mem = prepared(&[temporary(4, NAME)]);
    delete(&mem, 4);
    assert_eq!(named(&mem, &mut Gpt::empty(), NAME), Err(Unfit::Missing));
}

#[test]
fn a_partition_with_a_filesystem_or_with_anything_is_refused() {
    let with = |at: usize, bytes: &[u8]| {
        let mem = prepared(&[temporary(4, NAME)]);
        mem.bytes.borrow_mut()[FIRST as usize * 512 + at..][..bytes.len()].copy_from_slice(bytes);
        empty_named(&mem, &mut Gpt::empty(), NAME)
    };
    let filesystems: [(usize, &[u8], &str); 7] = [
        (0, b"LUKS\xBA\xBE", "LUKS"),
        (0, b"XFSB", "XFS"),
        (510, &[0x55, 0xAA], "FAT, NTFS or a boot sector"),
        (512, b"LABELONE", "LVM"),
        (1080, &[0x53, 0xEF], "ext2, ext3 or ext4"),
        (4086, b"SWAPSPACE2", "swap"),
        (65_600, b"_BHRfS_M", "btrfs"),
    ];
    for (at, bytes, kind) in filesystems {
        assert_eq!(with(at, bytes), Err(Unfit::Filesystem(kind)));
    }
    let end = BLANK_SECTORS as usize * 512;
    assert_eq!(with(0, &[1]), Err(Unfit::NotEmpty(0)));
    assert_eq!(with(5000, &[1]), Err(Unfit::NotEmpty(9)));
    assert_eq!(with(end - 1, &[1]), Err(Unfit::NotEmpty(BLANK_SECTORS - 1)));
    assert!(
        with(end, &[1]).is_ok(),
        "old bytes further on do not matter"
    );
    // With other bytes before it, it is still named.
    assert_eq!(with(1000, &[7; 82]), Err(Unfit::NotEmpty(1)));
    let mut ext = [7; 82];
    ext[80..].copy_from_slice(&[0x53, 0xEF]);
    assert_eq!(
        with(1000, &ext),
        Err(Unfit::Filesystem("ext2, ext3 or ext4"))
    );
}

#[test]
fn a_damaged_table_gives_no_partition() {
    let mem = prepared(&[temporary(4, NAME)]);
    mem.bytes.borrow_mut()[LAST * 512 + 60] ^= 1;
    assert!(matches!(
        empty_named(&mem, &mut Gpt::empty(), NAME),
        Err(Unfit::Disk(_))
    ));
}

/// The partition of the MacBook, with the sizes that the installer uses.
#[test]
fn a_partition_of_two_gib_holds_the_system_the_files_and_the_drivers() {
    let (first, last) = (229_527_552, 233_721_855);
    let (system, rest) = place((first, last), 2048, (70_000, 4_000_000), [6144, 16_384]).unwrap();
    assert_eq!(system, (first, 233_527_295));
    assert_eq!(
        rest,
        [
            Some((233_527_296, 233_533_439)),
            Some((233_533_440, 233_549_823))
        ]
    );
    assert!(rest[1].unwrap().1 <= last);
}

/// The caller's place is used again, so nothing of the last table may stay.
#[test]
fn a_table_that_does_not_read_leaves_none_of_the_last_one() {
    let mem = debian();
    let mut gpt = Gpt::empty();
    assert!(gpt.partitions().is_empty());
    read_into(&mem, &mut gpt).unwrap();
    assert_eq!(gpt, read(&mem).unwrap());
    assert_eq!(gpt.partitions().len(), 3);
    mem.bytes.borrow_mut()[LAST * 512 + 60] ^= 1;
    assert_eq!(read_into(&mem, &mut gpt), read(&mem).map(drop));
    assert!(gpt.partitions().is_empty());
}
