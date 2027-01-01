//! The table of the processes and what a PID means (issue #93).
//!
//! The table has no fixed size: it gets more places when all are taken, as long
//! as there is memory. A PID has 32 bits, for the place of the process and for
//! the generation, which tells it from those that had the place before. How many
//! are for which follows from how many processes the memory can hold at most
//! ([`Pids::for_places`]), so no number of processes is written anywhere.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

pub mod handles;
pub mod shared;
pub mod windows;

/// The low bits of a PID, which are always the low bits of the place. Programs
/// know this much: [`handle`] puts them apart.
pub const LOW_BITS: u32 = 8;
const LOW_MASK: u32 = (1 << LOW_BITS) - 1;

/// With fewer bits for the generation than this, places would be used up while
/// the system runs. 4096 processes in each place, and then it is not used again.
const LEAST_GENERATION_BITS: u32 = 12;

/// How the 32 bits of a PID are shared out: the low byte of the place, the
/// generation, and the rest of the place on top. So the PIDs of the first 256
/// places are `generation << 8 | place`, no matter how many places there can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pids {
    generation_bits: u32,
}

impl Pids {
    /// For a table that can grow to `places`. It does not compile, in a constant,
    /// when a PID is too narrow for that many.
    pub const fn for_places(places: u64) -> Self {
        assert!(places > 0);
        let mut place_bits = u64::BITS - (places - 1).leading_zeros();
        if place_bits < LOW_BITS {
            place_bits = LOW_BITS;
        }
        assert!(
            place_bits + LEAST_GENERATION_BITS <= u32::BITS,
            "a PID has too few bits for the processes that fit in the memory"
        );
        Self {
            generation_bits: u32::BITS - place_bits,
        }
    }

    /// How many places a PID can tell apart.
    pub const fn places(self) -> usize {
        1 << (u32::BITS - self.generation_bits)
    }

    pub const fn last_generation(self) -> u32 {
        (1 << self.generation_bits) - 1
    }

    /// The PID of a place below [`places`](Self::places) and a generation up to
    /// [`last_generation`](Self::last_generation). [`Table::free_place`] gives no
    /// other ones, and each pair has a PID of its own.
    pub const fn encode(self, place: u32, generation: u32) -> u32 {
        // In 64 bits: without high bits of the place the shift is by 32.
        let high = (place as u64 >> LOW_BITS) << (LOW_BITS + self.generation_bits);
        let generation = generation & self.last_generation();
        high as u32 | generation << LOW_BITS | place & LOW_MASK
    }

    /// The place and the generation. Every number is the PID of one pair.
    pub const fn decode(self, pid: u32) -> (u32, u32) {
        let high = (pid as u64 >> (LOW_BITS + self.generation_bits)) as u32;
        let generation = pid >> LOW_BITS & self.last_generation();
        (high << LOW_BITS | pid & LOW_MASK, generation)
    }
}

/// The IPC handle of a process: its whole PID around `tag`, which has the bits 8
/// to 31. Programs compute it too (`userlib::ipc_handle`).
pub const fn handle(tag: u32, pid: u32) -> u64 {
    ((pid >> LOW_BITS) as u64) << 32 | (tag | pid & LOW_MASK) as u64
}

/// The PID in a handle. `None`: another tag, or more bits than a PID has.
pub const fn pid_of_handle(tag: u32, handle: u64) -> Option<u32> {
    let high = (handle >> 32) as u32;
    let low = handle as u32;
    if low & !LOW_MASK != tag || high > u32::MAX >> LOW_BITS {
        return None;
    }
    Some(high << LOW_BITS | low & LOW_MASK)
}

/// A table that has no memory gets this many places at once, and one that is
/// full as many as it has, so it seldom has to move.
pub const FIRST_PLACES: usize = 64;

/// Make sure that one more fits in `list`. `false`: there is no memory, and
/// nothing changed. `admits` says whether so many bytes may be asked for.
pub fn room_for_one<T>(list: &mut Vec<T>, admits: impl FnOnce(usize) -> bool) -> bool {
    if list.len() < list.capacity() {
        return true;
    }
    let more = list.len().max(FIRST_PLACES);
    // The new list, which is beside the old one until that is copied.
    let bytes = (list.len() + more).saturating_mul(size_of::<T>());
    admits(bytes) && list.try_reserve_exact(more).is_ok()
}

#[derive(Debug)]
struct Place<T> {
    process: Option<T>,
    /// Of the next process here. Past the last one the place is not used again.
    generation: u32,
}

/// The processes by their place. The first one has place 0 and generation 0, and
/// no other one ever gets that place.
#[derive(Debug)]
pub struct Table<T> {
    pids: Pids,
    places: Vec<Place<T>>,
}

impl<T> Table<T> {
    pub const fn new(pids: Pids) -> Self {
        Self {
            pids,
            places: Vec::new(),
        }
    }

    /// Forget every process and every generation. The memory of the table stays.
    pub fn clear(&mut self) {
        self.places.clear();
    }

    fn find(&self, is_over: impl Fn(&T) -> bool) -> Option<usize> {
        let mut places = self.places.iter().enumerate().skip(1);
        let free = places.find(|(_, place)| {
            place.generation <= self.pids.last_generation()
                && place.process.as_ref().is_none_or(&is_over)
        });
        free.map(|(index, _)| index)
    }

    /// The lowest place without a process, or with one that `is_over`, and the
    /// generation of the next one there. In a table that has none it is a new
    /// one. The place stays free until [`put`](Self::put). `None`: there is no
    /// memory, or [`is_used_up`](Self::is_used_up).
    pub fn free_place(
        &mut self,
        is_over: impl Fn(&T) -> bool,
        admits: impl FnOnce(usize) -> bool,
    ) -> Option<(usize, u32)> {
        let index = match self.find(is_over) {
            Some(index) => index,
            None => {
                let index = self.places.len();
                if index >= self.pids.places() || !room_for_one(&mut self.places, admits) {
                    return None;
                }
                self.places.push(Place {
                    process: None,
                    generation: 0,
                });
                index
            }
        };
        Some((index, self.places[index].generation))
    }

    /// Is there no PID for one more process, no matter how much memory is free?
    pub fn is_used_up(&self, is_over: impl Fn(&T) -> bool) -> bool {
        self.places.len() >= self.pids.places() && self.find(is_over).is_none()
    }

    /// `process` has the place `index` of [`free_place`](Self::free_place) from
    /// now on, and the generation that came with it is used.
    pub fn put(&mut self, index: usize, process: T) {
        if let Some(place) = self.places.get_mut(index) {
            place.process = Some(process);
            place.generation = place.generation.saturating_add(1);
        }
    }

    /// The process in the place `index`, which is free after this.
    pub fn take(&mut self, index: usize) -> Option<T> {
        self.places.get_mut(index)?.process.take()
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.places.get(index)?.process.as_ref()
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.places.get_mut(index)?.process.as_mut()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.places
            .iter()
            .filter_map(|place| place.process.as_ref())
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        let places = self.places.iter_mut();
        places.filter_map(|place| place.process.as_mut())
    }

    /// How many places there are now, free ones too.
    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }
}

#[cfg(test)]
mod tests;
