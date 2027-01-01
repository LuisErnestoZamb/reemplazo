extern crate std;

use super::volume::{BLOCK, Volume, VolumeError, format};
use super::*;
use crate::tests::Ram;
use std::vec;
use std::vec::Vec;

/// One partition of the smallest size: 768 blocks of 4 KiB.
const SECTORS: u32 = MIN_SECTORS;

fn fresh() -> Ram {
    let disk = Ram::of(SECTORS);
    format(&disk, SECTORS).unwrap();
    disk
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(7).wrapping_add(seed))
        .collect()
}

fn image(disk: &Ram) -> Vec<u8> {
    disk.bytes.borrow().clone()
}

/// The same bytes on a disk that has its power.
fn powered(bytes: Vec<u8>) -> Ram {
    Ram::with(bytes, usize::MAX, false)
}

fn read_all(vol: &Volume<'_, Ram>, path: &[u8]) -> Vec<u8> {
    let size = vol.entry(path).unwrap().size as usize;
    let mut out = vec![0; size];
    assert_eq!(vol.read(path, 0, &mut out).unwrap(), size);
    out
}

#[test]
fn an_empty_partition_mounts_empty() {
    let disk = fresh();
    let vol = Volume::mount(&disk, SECTORS).unwrap();
    assert!(vol.entries().is_empty());
    assert_eq!(vol.seq(), 1);
}

#[test]
fn a_file_of_any_size_reads_back_and_survives_a_remount() {
    let disk = fresh();
    let small = pattern(10, 1);
    let large = pattern(300 * 1024 + 123, 2);
    {
        let mut vol = Volume::mount(&disk, SECTORS).unwrap();
        vol.write(b"/small", &small).unwrap();
        vol.write(b"/large", &large).unwrap();
        assert_eq!(read_all(&vol, b"/small"), small);
        assert_eq!(read_all(&vol, b"/large"), large);
    }
    let vol = Volume::mount(&disk, SECTORS).unwrap();
    assert_eq!(read_all(&vol, b"/small"), small);
    assert_eq!(read_all(&vol, b"/large"), large);
    assert_eq!(vol.seq(), 3);
}

#[test]
fn a_read_from_an_offset_copies_what_is_there() {
    let disk = fresh();
    let data = pattern(3 * BLOCK + 17, 9);
    let mut vol = Volume::mount(&disk, SECTORS).unwrap();
    vol.write(b"/f", &data).unwrap();
    for (offset, len) in [
        (0usize, 10usize),
        (BLOCK - 5, 20),
        (BLOCK, BLOCK),
        (3 * BLOCK, 100),
    ] {
        let mut out = vec![0; len];
        let got = vol.read(b"/f", offset as u64, &mut out).unwrap();
        let end = (offset + len).min(data.len());
        assert_eq!(got, end - offset);
        assert_eq!(&out[..got], &data[offset..end]);
    }
    let mut out = [0; 4];
    assert_eq!(vol.read(b"/f", data.len() as u64, &mut out).unwrap(), 0);
}

#[test]
fn a_save_replaces_the_file_and_frees_what_it_used() {
    let disk = fresh();
    let mut vol = Volume::mount(&disk, SECTORS).unwrap();
    // Fill the partition with files of 600 KiB until it is full.
    let big = pattern(600 * 1024, 3);
    let mut count = 0;
    loop {
        let path = vec![
            b'/',
            b'f',
            b'0' + (count % 10) as u8,
            b'0' + (count / 10) as u8,
        ];
        match vol.write(&path, &big) {
            Ok(()) => count += 1,
            Err(VolumeError::NoSpace) => break,
            Err(other) => panic!("unexpected {other:?}"),
        }
    }
    assert!(count >= 4, "a 3 MiB partition holds several 600 KiB files");
    // Replacing one file with a small one gives back its blocks.
    let small = pattern(5, 4);
    vol.write(b"/f00", &small).unwrap();
    assert_eq!(read_all(&vol, b"/f00"), small);
    vol.write(b"/fresh", &big).unwrap();
    assert_eq!(read_all(&vol, b"/fresh"), big);
}

#[test]
fn directories_hold_files_and_refuse_to_go_while_full() {
    let disk = fresh();
    let mut vol = Volume::mount(&disk, SECTORS).unwrap();
    vol.mkdir(b"/d").unwrap();
    vol.write(b"/d/x", b"inside").unwrap();
    assert_eq!(vol.write(b"/nope/x", b"y"), Err(VolumeError::NotFound));
    assert_eq!(vol.write(b"/d/x/y", b"y"), Err(VolumeError::NotADir));
    assert_eq!(vol.write(b"/d", b"y"), Err(VolumeError::IsDir));
    assert_eq!(vol.remove(b"/d"), Err(VolumeError::NotEmpty));
    vol.remove(b"/d/x").unwrap();
    vol.remove(b"/d").unwrap();
    assert!(vol.entries().is_empty());
    assert_eq!(vol.remove(b"/d"), Err(VolumeError::NotFound));
    assert_eq!(vol.write(b"/../x", b"y"), Err(VolumeError::BadPath));
    assert_eq!(vol.write(b"/a/", b"y"), Err(VolumeError::BadPath));
}

#[test]
fn an_older_layout_is_refused_and_nothing_is_written() {
    let disk = Ram::of(SECTORS);
    let mut sector = [0u8; SECTOR];
    sector[..8].copy_from_slice(b"RZFILE2\0");
    assert!(disk.write(0, &sector));
    let before = image(&disk);
    assert_eq!(
        Volume::mount(&disk, SECTORS).err(),
        Some(VolumeError::OtherVersion)
    );
    assert_eq!(image(&disk), before);
}

#[test]
fn an_unformatted_partition_is_not_mounted() {
    let disk = Ram::of(SECTORS);
    assert_eq!(
        Volume::mount(&disk, SECTORS).err(),
        Some(VolumeError::Unformatted)
    );
}

#[test]
fn a_torn_superblock_falls_back_to_the_other_copy() {
    let disk = fresh();
    {
        let mut vol = Volume::mount(&disk, SECTORS).unwrap();
        vol.write(b"/f", b"old").unwrap();
        vol.write(b"/f", b"new").unwrap();
    }
    // The newest copy is the one with the higher sequence number; damage it.
    let mut bytes = image(&disk);
    let seq = |at: usize| u64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap());
    let newest = if seq(0) > seq(SECTOR) { 0 } else { SECTOR };
    bytes[newest + 100] ^= 0xFF;
    let disk = powered(bytes);
    let vol = Volume::mount(&disk, SECTORS).unwrap();
    assert_eq!(vol.seq(), 2);
    assert_eq!(read_all(&vol, b"/f"), b"old".to_vec());
}

/// Every power cut of one save, in the order the sectors are written and in
/// reverse. After each cut the volume must mount, and the file must be the old
/// content or the new one, byte for byte, and never a mix.
#[test]
fn a_power_cut_at_any_step_leaves_the_old_file_or_the_new_one() {
    let old = pattern(9000, 5);
    let new = pattern(70 * 1024 + 3, 6);
    let base = {
        let disk = fresh();
        let mut vol = Volume::mount(&disk, SECTORS).unwrap();
        vol.mkdir(b"/d").unwrap();
        vol.write(b"/d/f", &old).unwrap();
        image(&disk)
    };
    for backwards in [false, true] {
        let mut cut = 0;
        loop {
            let disk = Ram::with(base.clone(), cut, backwards);
            let mut vol = Volume::mount(&disk, SECTORS).unwrap();
            let result = vol.write(b"/d/f", &new);
            drop(vol);
            let after = powered(image(&disk));
            let recovered = Volume::mount(&after, SECTORS).unwrap();
            let got = read_all(&recovered, b"/d/f");
            assert!(
                got == old || got == new,
                "cut {cut} backwards {backwards}: a mix of the two versions"
            );
            // A save that reported success is on disk. One that failed may still
            // be: its superblock can land before the flush that reports it.
            if result.is_ok() {
                assert_eq!(got, new, "cut {cut}: a saved file was lost");
            }
            // The base state is sequence 3 (mkdir, then the first write).
            assert_eq!(recovered.seq(), if got == new { 4 } else { 3 });
            if result.is_ok() {
                break;
            }
            assert!(cut < 400, "a save that never completes");
            cut += 1;
        }
        assert!(cut > 10, "a save is more than a handful of sectors");
    }
}
