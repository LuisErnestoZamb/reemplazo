//! What the programs have open in one table of the kernel: their files
//! ([`crate::shared`], for `kernel/src/userland/fs.rs`) or their sockets
//! (`socktable`), issue #87.
//!
//! The table has no fixed size, and no program has a part of its own: it gets
//! more places when all are taken, as long as there is memory. A new entry gets
//! the lowest free place, so the numbers that programs see stay small. An entry
//! never moves to another place while it is there.
//!
//! The kernel uses it with interrupts off on its one processor, so no method is
//! interrupted by another.

use alloc::vec::Vec;

use crate::room_for_one;

/// The handle of an entry has this bit, its place below it, and its generation
/// in the upper half. So no console descriptor and no random small number names
/// one.
pub const TAG: u64 = 0x8000_0000;

/// A handle is an `i64` that is not negative, so a generation has 31 bits. They
/// are counted for the whole table: a stale handle names nothing, unless exactly
/// this many entries were made in between and the last one got the same place.
const LAST_GENERATION: u32 = i32::MAX as u32;

/// What can be done with an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// It has a place and an owner, but no handle is good yet.
    Reserved,
    Open,
    /// Closed. No handle is good any more, but the kernel has to finish something
    /// before the place is free.
    Over,
}

#[derive(Debug)]
struct Entry<T> {
    pid: u32,
    stage: Stage,
    generation: u32,
    value: T,
}

#[derive(Debug)]
pub struct Handles<T> {
    places: Vec<Option<Entry<T>>>,
    /// Of the next entry.
    generation: u32,
}

impl<T> Default for Handles<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Handles<T> {
    /// Bytes that one entry takes in the table.
    pub const BYTES_EACH: usize = size_of::<Option<Entry<T>>>();

    pub const fn new() -> Self {
        Self {
            places: Vec::new(),
            generation: 0,
        }
    }

    fn free_place(&self) -> Option<usize> {
        self.places.iter().position(Option::is_none)
    }

    /// Make sure that the next [`reserve`](Self::reserve) finds a place. `false`:
    /// there is no memory, and nothing changed. `admits` says whether so many
    /// bytes may be asked for.
    pub fn make_room(&mut self, admits: impl FnOnce(usize) -> bool) -> bool {
        self.free_place().is_some() || room_for_one(&mut self.places, admits)
    }

    /// The lowest free place, for `pid` from now on. `None`: there is no memory,
    /// and nothing changed.
    pub fn reserve(
        &mut self,
        pid: u32,
        value: T,
        admits: impl FnOnce(usize) -> bool,
    ) -> Option<usize> {
        if !self.make_room(admits) {
            return None;
        }
        let entry = Some(Entry {
            pid,
            stage: Stage::Reserved,
            generation: self.generation,
            value,
        });
        let index = match self.free_place() {
            Some(index) => {
                self.places[index] = entry;
                index
            }
            None => {
                self.places.push(entry);
                self.places.len() - 1
            }
        };
        self.generation = self.generation.wrapping_add(1) & LAST_GENERATION;
        Some(index)
    }

    /// [`reserve`](Self::reserve) for what is ready at once.
    pub fn add(&mut self, pid: u32, value: T, admits: impl FnOnce(usize) -> bool) -> Option<usize> {
        let index = self.reserve(pid, value, admits)?;
        self.set_stage(index, Stage::Open);
        Some(index)
    }

    pub fn set_stage(&mut self, index: usize, stage: Stage) {
        if let Some(Some(entry)) = self.places.get_mut(index) {
            entry.stage = stage;
        }
    }

    /// The entry is `pid`'s from now on.
    pub fn set_owner(&mut self, index: usize, pid: u32) {
        if let Some(Some(entry)) = self.places.get_mut(index) {
            entry.pid = pid;
        }
    }

    /// Whose the entry in the place `index` is, and its stage.
    pub fn owner(&self, index: usize) -> Option<(u32, Stage)> {
        let entry = self.places.get(index)?.as_ref()?;
        Some((entry.pid, entry.stage))
    }

    /// The number that names the entry until it is closed.
    pub fn handle(&self, index: usize) -> Option<i64> {
        let entry = self.places.get(index)?.as_ref()?;
        Some((u64::from(entry.generation) << 32 | TAG | index as u64) as i64)
    }

    /// The place of the entry that `handle` names, if it is open and of `pid`.
    pub fn find(&self, handle: i64, pid: u32) -> Option<usize> {
        let low = handle as u64 & u64::from(u32::MAX);
        let index = low.checked_sub(TAG)? as usize;
        self.open(index, pid)?;
        (self.handle(index) == Some(handle)).then_some(index)
    }

    /// The entry in the place `index`, if it is open and of `pid`.
    pub fn open(&self, index: usize, pid: u32) -> Option<&T> {
        let entry = self.places.get(index)?.as_ref()?;
        (entry.stage == Stage::Open && entry.pid == pid).then_some(&entry.value)
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        Some(&self.places.get(index)?.as_ref()?.value)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        Some(&mut self.places.get_mut(index)?.as_mut()?.value)
    }

    /// The entry in the place `index`, which is free after this. The table keeps
    /// its memory: [`trim`](Self::trim).
    pub fn take(&mut self, index: usize) -> Option<T> {
        Some(self.places.get_mut(index)?.take()?.value)
    }

    /// [`take`](Self::take) every entry for which `which` holds, in one pass, and
    /// give it to `end`.
    pub fn take_all(&mut self, which: impl Fn(u32, Stage) -> bool, mut end: impl FnMut(T)) {
        for place in &mut self.places {
            if let Some(entry) = place.take_if(|entry| which(entry.pid, entry.stage)) {
                end(entry.value);
            }
        }
    }

    /// Change every entry of `pid` that is not over, in one pass.
    pub fn end_all(&mut self, pid: u32, mut end: impl FnMut(&mut T)) {
        for entry in self.places.iter_mut().flatten() {
            if entry.pid == pid && entry.stage != Stage::Over {
                entry.stage = Stage::Over;
                end(&mut entry.value);
            }
        }
    }

    /// Every entry with its place, its owner and its stage.
    pub fn iter(&self) -> impl Iterator<Item = (usize, u32, Stage, &T)> {
        let places = self.places.iter().enumerate();
        places.filter_map(|(index, place)| {
            let entry = place.as_ref()?;
            Some((index, entry.pid, entry.stage, &entry.value))
        })
    }

    /// The first place of an entry for which `which` holds.
    pub fn position(&self, which: impl Fn(u32, Stage, &T) -> bool) -> Option<usize> {
        let mut entries = self.iter();
        let found = entries.find(|(_, pid, stage, value)| which(*pid, *stage, value));
        found.map(|(index, ..)| index)
    }

    /// Give the memory of a table without entries back. Not in an interrupt
    /// handler, unlike [`take`](Self::take): the kernel's heap is not for those.
    pub fn trim(&mut self) {
        if self.places.iter().all(Option::is_none) {
            self.places = Vec::new();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u32 = 0x101;
    const OTHER: u32 = 0x102;

    fn yes(_: usize) -> bool {
        true
    }

    #[test]
    fn it_grows_until_the_memory_refuses_and_then_nothing_changed() {
        let mut table = Handles::new();
        let limit = 5_000 * Handles::<usize>::BYTES_EACH;
        let mut handles = Vec::new();
        while let Some(index) = table.add(ME, handles.len(), |bytes| bytes <= limit) {
            assert_eq!(index, handles.len());
            handles.push(table.handle(index).unwrap());
        }
        // Many times the sixteen that there were.
        assert!(handles.len() > 2_000, "{}", handles.len());
        assert!(!table.make_room(|bytes| bytes <= limit));
        // Every handle is good, no matter how often the table moved.
        for (index, handle) in handles.iter().enumerate() {
            assert!(*handle > 0);
            assert_eq!(table.find(*handle, ME), Some(index));
            assert_eq!(table.get(index), Some(&index));
        }
        // One that is closed makes room for one, without more memory.
        assert_eq!(table.take(77), Some(77));
        assert_eq!(table.add(OTHER, 0, |_| false), Some(77));
        assert_eq!(table.add(OTHER, 0, |_| false), None);
        assert_eq!(table.find(handles[77], ME), None);
        assert_eq!(table.find(handles[77], OTHER), None);
    }

    #[test]
    fn the_lowest_place_is_used_again_with_another_handle() {
        let mut table = Handles::new();
        let handles = [0, 1, 2].map(|n| {
            let index = table.add(ME, n, yes).unwrap();
            table.handle(index).unwrap()
        });
        table.take(2);
        table.take(0);
        assert_eq!(table.add(ME, 7, yes), Some(0));
        assert_ne!(table.handle(0), Some(handles[0]));
        assert_eq!(table.find(handles[0], ME), None);
        assert_eq!(table.find(handles[1], ME), Some(1));
        assert_eq!(table.add(ME, 8, yes), Some(2));
    }

    #[test]
    fn ten_thousand_entries_leave_no_memory_behind() {
        let mut table = Handles::new();
        let mut last = None;
        for n in 0..10_000 {
            let index = table.add(ME, n, yes).unwrap();
            assert_eq!(index, 0);
            let handle = table.handle(index);
            assert_ne!(handle, last);
            last = handle;
            assert_eq!(table.take(index), Some(n));
            assert_eq!(table.places.capacity(), crate::FIRST_PLACES);
        }
        table.trim();
        assert_eq!(table.places.capacity(), 0);
        // Not even an emptied table forgets which handles it gave.
        table.add(ME, 0, yes);
        assert_eq!(table.find(last.unwrap(), ME), None);
    }

    #[test]
    fn a_table_with_an_entry_is_not_trimmed() {
        let mut table = Handles::new();
        table.add(ME, 1, yes);
        let index = table.reserve(ME, 2, yes).unwrap();
        table.take(0);
        table.trim();
        assert_eq!(table.get(index), Some(&2));
    }

    #[test]
    fn nobody_reaches_an_entry_that_is_not_open() {
        let mut table = Handles::new();
        let index = table.reserve(ME, (), yes).unwrap();
        // Another thread can guess the number, but not use it, nor get the place.
        let guess = table.handle(index).unwrap();
        assert_eq!(table.find(guess, ME), None);
        assert_ne!(table.reserve(ME, (), yes), Some(index));
        table.set_stage(index, Stage::Open);
        assert_eq!(table.find(guess, ME), Some(index));
        table.set_stage(index, Stage::Over);
        assert_eq!(table.find(guess, ME), None);
        assert_ne!(table.reserve(ME, (), yes), Some(index));
    }

    #[test]
    fn the_end_of_a_process_takes_all_that_it_has_and_nothing_else() {
        let mut table = Handles::new();
        for n in 0..6 {
            table.reserve(if n % 2 == 0 { ME } else { OTHER }, n, yes);
        }
        table.set_stage(2, Stage::Open);
        let mut ended = Vec::new();
        table.end_all(ME, |n| ended.push(*n));
        assert_eq!(ended, [0, 2, 4]);
        assert_eq!(table.open(2, ME), None);
        // Only once, however often it is asked.
        table.end_all(ME, |_| panic!("ended twice"));
        table.take_all(|pid, stage| pid == ME && stage == Stage::Over, |_| ());
        let left: Vec<_> = table.iter().map(|(index, ..)| index).collect();
        assert_eq!(left, [1, 3, 5]);
    }

    #[test]
    fn a_foreign_or_made_up_handle_is_refused() {
        let mut table = Handles::new();
        let index = table.add(ME, (), yes).unwrap();
        let handle = table.handle(index).unwrap();
        assert_eq!(table.find(handle, OTHER), None);
        assert_eq!(table.open(index, OTHER), None);
        for made_up in [
            0,
            1,
            -1,
            i64::MIN,
            handle | 1,
            handle | 1 << 32,
            handle | i64::MIN,
            handle & !(TAG as i64),
        ] {
            assert_eq!(table.find(made_up, ME), None, "{made_up:#x}");
        }
    }

    #[test]
    fn the_generations_start_again_without_a_negative_handle() {
        let mut table = Handles::new();
        table.generation = LAST_GENERATION;
        let last = table.add(ME, (), yes).unwrap();
        let first = table.add(ME, (), yes).unwrap();
        assert!(table.handle(last).unwrap() > 0);
        assert_eq!(table.handle(first), Some((TAG | first as u64) as i64));
    }
}
