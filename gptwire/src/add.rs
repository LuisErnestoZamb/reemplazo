//! Add partitions to a table that already has some, without changing a byte
//! of the entries that are there. [`crate::write`] makes a whole new table.

use super::*;

/// Most partitions that one [`add`] takes.
pub const MAX_NEW: usize = 4;

const SECTOR_BYTES: usize = SECTOR as usize;
pub(crate) const PER_SECTOR: usize = SECTOR_BYTES / ENTRY_BYTES;

/// The numbers that new partitions get, in their order: what Linux and GRUB
/// call them (`sda4`, `gpt4`). The unused ones are 0.
pub type Numbers = [u32; MAX_NEW];

/// The first and the last sector of a run of them.
pub type Run = (u64, u64);

/// The largest run of sectors in no partition, as first and last sector. The
/// first is a multiple of `align`; the last is not after `limit`.
pub fn largest_free(gpt: &Gpt, align: u64, limit: u64) -> Option<Run> {
    let limit = limit.min(gpt.last_usable);
    let mut best: Option<Run> = None;
    let mut from = gpt.first_usable;
    loop {
        // `read` refuses partitions that overlap, so the next one starts at or
        // after `from`.
        let next = gpt
            .partitions()
            .iter()
            .filter(|part| part.last_lba >= from)
            .min_by_key(|part| part.first_lba);
        let last = next.map_or(limit, |part| part.first_lba.saturating_sub(1).min(limit));
        if let Some(first) = from.checked_next_multiple_of(align)
            && first <= last
            && best.is_none_or(|(a, b)| last - first > b - a)
        {
            best = Some((first, last));
        }
        match next {
            Some(part) => from = part.last_lba.checked_add(1)?,
            None => return best,
        }
    }
}

/// Divide `free`: a first partition of `min` to `max` sectors that ends on a
/// multiple of `align`, and right after it one of each size in `rest`, where 0
/// is none. Returns the first and last sector of each. `None` without room.
pub fn place<const N: usize>(
    free: Run,
    align: u64,
    (min, max): (u64, u64),
    rest: [u64; N],
) -> Option<(Run, [Option<Run>; N])> {
    let (first, last) = free;
    let room = last.checked_sub(first)?.checked_add(1)?;
    let after: u64 = rest
        .iter()
        .try_fold(0u64, |sum, size| sum.checked_add(*size))?;
    let end = first.checked_add(room.checked_sub(after)?.min(max))? / align * align;
    if end.checked_sub(first)? < min.max(1) {
        return None;
    }
    let mut next = end;
    let rest = rest.map(|size| {
        let at = (size > 0).then(|| (next, next + size - 1));
        next += size;
        at
    });
    Some(((first, end - 1), rest))
}

/// Call `each` with the number and the entry of every partition on `dev`.
pub fn numbered<D: Device + ?Sized>(
    dev: &D,
    mut each: impl FnMut(u32, &Partition),
) -> Result<(), Error> {
    let header = read_header(dev, 1)?;
    check_entries_region(&header, last_lba(dev)?, false)?;
    for_sectors(dev, &header, |index, sector, used| {
        for (at, slot) in sector[..used]
            .as_chunks::<ENTRY_BYTES>()
            .0
            .iter()
            .enumerate()
        {
            let entry = parse_entry(slot, header.first_usable, header.last_usable)?;
            if !entry.is_empty() {
                each((index * PER_SECTOR + at + 1) as u32, &entry);
            }
        }
        Ok(())
    })
}

/// The numbers that [`add`] would give `new`. Writes nothing, and refuses what
/// `add` refuses. `gpt` is the place for the table, as in [`read_into`].
pub fn check_add<D: Device + ?Sized>(
    dev: &D,
    gpt: &mut Gpt,
    new: &[Partition],
) -> Result<Numbers, Error> {
    prepare(dev, gpt, new).map(|(numbers, _)| numbers)
}

/// Put `new` in the first unused entries. What was there stays as it is:
/// entries, sizes, GUIDs, and the boot sector too. Returns the numbers.
///
/// The backup copy goes first, then the primary one, so one of the two is right
/// at any moment. Then everything is read again, into `gpt`.
pub fn add<D: Device + ?Sized>(
    dev: &D,
    gpt: &mut Gpt,
    new: &[Partition],
) -> Result<Numbers, Error> {
    let (numbers, crc) = prepare(dev, gpt, new)?;
    for lba in [last_lba(dev)?, 1] {
        let header = read_header(dev, lba)?;
        for_sectors(dev, &header, |index, sector, _| {
            if put(index, sector, new, &numbers) {
                dev.write_at(lba_bytes(header.entries_start + index as u64)?, sector)?;
            }
            Ok(())
        })?;
        let mut sector = [0u8; SECTOR_BYTES];
        dev.read_at(lba_bytes(lba)?, &mut sector)?;
        sector[88..92].copy_from_slice(&crc.to_le_bytes());
        sector[16..20].fill(0);
        let size = usize::from(u16::from_le_bytes([sector[12], sector[13]]));
        let own = crc32::crc32(sector.get(..size).ok_or(Error::BadHeaderSize)?);
        sector[16..20].copy_from_slice(&own.to_le_bytes());
        dev.write_at(lba_bytes(lba)?, &sector)?;
    }
    read_into(dev, gpt)?;
    let mut found = 0;
    numbered(dev, |number, entry| {
        found += new
            .iter()
            .zip(&numbers)
            .filter(|(part, at)| {
                **at == number
                    && part.unique_guid == entry.unique_guid
                    && (part.first_lba, part.last_lba) == (entry.first_lba, entry.last_lba)
            })
            .count();
    })?;
    if found != new.len() {
        return Err(Error::Write);
    }
    Ok(numbers)
}

/// Every check of [`add`], the numbers, and the checksum of the new array.
fn prepare<D: Device + ?Sized>(
    dev: &D,
    gpt: &mut Gpt,
    new: &[Partition],
) -> Result<(Numbers, u32), Error> {
    read_into(dev, gpt)?;
    if new.is_empty() {
        return Err(Error::BadPartition);
    }
    if new.len() > MAX_NEW {
        return Err(Error::TooManyPartitions);
    }
    for (at, part) in new.iter().enumerate() {
        if part.is_empty()
            || part.unique_guid.is_zero()
            || part.first_lba > part.last_lba
            || part.first_lba < gpt.first_usable
            || part.last_lba > gpt.last_usable
        {
            return Err(Error::BadPartition);
        }
        for other in gpt.partitions().iter().chain(&new[..at]) {
            if part.first_lba <= other.last_lba && other.first_lba <= part.last_lba {
                return Err(Error::Overlap);
            }
            if part.unique_guid == other.unique_guid {
                return Err(Error::DuplicateGuid);
            }
        }
    }
    let header = read_header(dev, 1)?;
    let mut numbers = Numbers::default();
    let mut given = 0;
    for_sectors(dev, &header, |index, sector, used| {
        for (at, slot) in sector[..used]
            .as_chunks::<ENTRY_BYTES>()
            .0
            .iter()
            .enumerate()
        {
            if given < new.len() && slot[..16] == [0; 16] {
                numbers[given] = (index * PER_SECTOR + at + 1) as u32;
                given += 1;
            }
        }
        Ok(())
    })?;
    if given < new.len() {
        return Err(Error::TooManyPartitions);
    }
    let mut crc = crc32::Crc32::new();
    for_sectors(dev, &header, |index, sector, used| {
        put(index, sector, new, &numbers);
        crc.update(&sector[..used]);
        Ok(())
    })?;
    Ok((numbers, crc.finish()))
}

/// Write the entries of `new` that are in sector `index` of the array into
/// `sector`. Returns whether there were any.
fn put(index: usize, sector: &mut [u8; SECTOR_BYTES], new: &[Partition], to: &Numbers) -> bool {
    let mut changed = false;
    for (part, number) in new.iter().zip(to) {
        let slot = *number as usize - 1;
        if slot / PER_SECTOR != index {
            continue;
        }
        let entry = &mut sector[slot % PER_SECTOR * ENTRY_BYTES..][..ENTRY_BYTES];
        entry.fill(0);
        entry[..16].copy_from_slice(&part.type_guid.0);
        entry[16..32].copy_from_slice(&part.unique_guid.0);
        entry[32..40].copy_from_slice(&part.first_lba.to_le_bytes());
        entry[40..48].copy_from_slice(&part.last_lba.to_le_bytes());
        // 48..56 are the attributes: none. The name comes after them.
        for (unit, out) in part.name.iter().zip(entry[56..].as_chunks_mut::<2>().0) {
            out.copy_from_slice(&unit.to_le_bytes());
        }
        changed = true;
    }
    changed
}

/// Read the array of `header` sector by sector. `each` gets the index of the
/// sector, its bytes, and how many of them are entries.
pub(crate) fn for_sectors<D: Device + ?Sized>(
    dev: &D,
    header: &Header,
    mut each: impl FnMut(usize, &mut [u8; SECTOR_BYTES], usize) -> Result<(), Error>,
) -> Result<(), Error> {
    let bytes = header.num_entries as usize * ENTRY_BYTES;
    for index in 0..bytes.div_ceil(SECTOR_BYTES) {
        let lba = header
            .entries_start
            .checked_add(index as u64)
            .ok_or(Error::OutOfRange)?;
        let mut sector = [0u8; SECTOR_BYTES];
        dev.read_at(lba_bytes(lba)?, &mut sector)?;
        let used = (bytes - index * SECTOR_BYTES).min(SECTOR_BYTES);
        each(index, &mut sector, used)?;
    }
    Ok(())
}

fn last_lba<D: Device + ?Sized>(dev: &D) -> Result<u64, Error> {
    (dev.size_bytes() / SECTOR)
        .checked_sub(1)
        .ok_or(Error::TooSmall)
}
