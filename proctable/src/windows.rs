//! The windows on the screen: the place of each, and which is above which
//! (issue #90).
//!
//! The table has no fixed size: it gets more places when all are taken, as long
//! as there is memory. A window never moves to another place, and a place knows
//! the generation of its next window, so the id of a closed one is never valid
//! again (`mmpolicy::window_id_encode`).

use alloc::vec::Vec;

use mmpolicy::{WINDOW_SLOTS, retire_window_generation, window_generation_is_usable};

use crate::room_for_one;

#[derive(Debug)]
struct Place<W> {
    window: Option<W>,
    /// Of the window here, or of the next one. Past the last one the place is
    /// not used again.
    generation: u64,
}

#[derive(Debug)]
pub struct Windows<W> {
    places: Vec<Place<W>>,
    /// The places with a window, the lowest window first. It has room for every
    /// window that [`free_place`](Self::free_place) gave a place.
    order: Vec<u32>,
}

impl<W> Windows<W> {
    /// Bytes that one window takes in the lists.
    pub const BYTES_EACH: usize = size_of::<Place<W>>() + size_of::<u32>();

    pub const fn new() -> Self {
        Self {
            places: Vec::new(),
            order: Vec::new(),
        }
    }

    /// The lowest place without a window and the generation of the next one
    /// there. When all are taken it is a new one. The place stays free until
    /// [`put`](Self::put). `None`: there is no memory, and no window changed.
    /// `admits` says whether so many bytes may be asked for.
    pub fn free_place(&mut self, admits: impl Fn(usize) -> bool) -> Option<(usize, u64)> {
        if !room_for_one(&mut self.order, &admits) {
            return None;
        }
        let free = self.places.iter().position(|place| {
            place.window.is_none() && window_generation_is_usable(place.generation)
        });
        let slot = match free {
            Some(slot) => slot,
            None => {
                let slot = self.places.len();
                if slot >= WINDOW_SLOTS || !room_for_one(&mut self.places, &admits) {
                    return None;
                }
                self.places.push(Place {
                    window: None,
                    generation: 1,
                });
                slot
            }
        };
        Some((slot, self.places[slot].generation))
    }

    /// `window` has the place `slot` of [`free_place`](Self::free_place) from now
    /// on, above all the others. `false`: that place is not free.
    pub fn put(&mut self, slot: usize, window: W) -> bool {
        let Some(place) = self.places.get_mut(slot) else {
            return false;
        };
        if place.window.is_some() || self.order.len() == self.order.capacity() {
            return false;
        }
        place.window = Some(window);
        self.order.push(slot as u32);
        true
    }

    /// Take away the window in the place `slot`.
    pub fn take(&mut self, slot: usize) -> Option<W> {
        let place = self.places.get_mut(slot)?;
        let window = place.window.take()?;
        place.generation = retire_window_generation(place.generation);
        self.order.retain(|&other| other as usize != slot);
        Some(window)
    }

    /// Take away every window that `is_over`, in one pass.
    pub fn remove_where(&mut self, is_over: impl Fn(&W) -> bool) {
        let Self { places, order } = self;
        order.retain(|&slot| {
            let place = &mut places[slot as usize];
            if !place.window.as_ref().is_some_and(&is_over) {
                return true;
            }
            place.window = None;
            place.generation = retire_window_generation(place.generation);
            false
        });
    }

    /// Put the window in the place `slot` above the others. `false`: there is none.
    pub fn raise(&mut self, slot: usize) -> bool {
        let position = self.order.iter().position(|&other| other as usize == slot);
        let Some(position) = position else {
            return false;
        };
        self.order[position..].rotate_left(1);
        true
    }

    pub fn get(&self, slot: usize) -> Option<&W> {
        self.places.get(slot)?.window.as_ref()
    }

    pub fn get_mut(&mut self, slot: usize) -> Option<&mut W> {
        self.places.get_mut(slot)?.window.as_mut()
    }

    /// The place of the window that has `index` others below it.
    pub fn slot_at(&self, index: usize) -> Option<usize> {
        self.order.get(index).map(|&slot| slot as usize)
    }

    /// The windows and their places, the lowest first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (usize, &W)> {
        self.order.iter().filter_map(|&slot| {
            let slot = slot as usize;
            self.get(slot).map(|window| (slot, window))
        })
    }

    /// The place of the topmost window.
    pub fn topmost(&self) -> Option<usize> {
        self.slot_at(self.order.len().checked_sub(1)?)
    }

    /// How many windows there are.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

impl<W> Default for Windows<W> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use mmpolicy::{MAX_WINDOW_GENERATION, window_id_decode, window_id_encode};
    use std::collections::BTreeSet;

    const FRAME: usize = 4096;

    /// Opens a window as the compositor does, and gives its id.
    fn open(windows: &mut Windows<u64>, admits: impl Fn(usize) -> bool) -> Option<u64> {
        let (slot, generation) = windows.free_place(admits)?;
        let id = window_id_encode(slot, generation);
        assert!(windows.put(slot, id));
        Some(id)
    }

    fn slot(id: u64) -> usize {
        window_id_decode(id).expect("a window id").0
    }

    fn from_the_top(windows: &Windows<u64>) -> Vec<u64> {
        windows.iter().rev().map(|(_, id)| *id).collect()
    }

    #[test]
    fn many_windows_are_open_at_once() {
        const MANY: usize = 10_000;
        let mut windows = Windows::new();
        let ids: Vec<u64> = (0..MANY)
            .map(|_| open(&mut windows, |_| true).expect("there is memory"))
            .collect();
        assert_eq!(windows.len(), MANY);
        assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), MANY);
        for (index, id) in ids.iter().enumerate() {
            assert_eq!(slot(*id), index, "the lowest free place");
            assert_eq!(windows.get(index), Some(id));
            assert_eq!(windows.slot_at(index), Some(index));
        }
        let mut newest_first = ids;
        newest_first.reverse();
        assert_eq!(from_the_top(&windows), newest_first);
        // Past the eight places of before and the 256 of the old id.
        for low in [8, 255, 256, MANY - 1] {
            assert!(windows.raise(low));
            assert_eq!(windows.topmost(), Some(low));
        }
        assert_eq!(windows.len(), MANY);
    }

    #[test]
    fn without_free_frames_there_is_no_window_and_nothing_changes() {
        // What a machine has left. A list that grows takes its frames.
        let free = Cell::new(12usize);
        let taken = |bytes: usize| {
            let frames = bytes.div_ceil(FRAME);
            let admitted = frames <= free.get();
            if admitted {
                free.set(free.get() - frames);
            }
            admitted
        };
        let mut windows = Windows::new();
        let mut ids = Vec::new();
        while let Some(id) = open(&mut windows, taken) {
            ids.push(id);
            assert!(ids.len() < 100_000, "the memory never ends");
        }
        assert!(ids.len() > 8, "{} windows", ids.len());
        free.set(0);

        // Refused as often as it is asked, and every window is as it was.
        ids.reverse();
        for _ in 0..3 {
            assert_eq!(open(&mut windows, taken), None);
            assert_eq!(from_the_top(&windows), ids);
        }
        // A closed one makes room for exactly one, without any frame.
        let closed = ids[ids.len() / 2];
        assert_eq!(windows.take(slot(closed)), Some(closed));
        let next = open(&mut windows, taken).expect("the place of the closed one");
        assert_eq!(slot(next), slot(closed));
        assert_ne!(next, closed, "the old id stays dead");
        assert_eq!(open(&mut windows, taken), None);
        // And with frames again it goes on.
        free.set(1000);
        assert!(open(&mut windows, taken).is_some());
    }

    #[test]
    fn the_first_window_without_memory_is_refused() {
        let mut windows = Windows::new();
        assert_eq!(open(&mut windows, |_| false), None);
        assert!(windows.is_empty());
        assert_eq!(windows.topmost(), None);
        assert!(open(&mut windows, |_| true).is_some());
    }

    #[test]
    fn a_place_that_is_not_free_takes_no_window() {
        let mut windows = Windows::new();
        assert!(!windows.put(0, 1u64));
        let id = open(&mut windows, |_| true).unwrap();
        assert!(!windows.put(0, 7));
        assert!(!windows.put(1, 7));
        assert_eq!(from_the_top(&windows), [id]);
    }

    #[test]
    fn closing_and_raising_keep_the_order_of_the_others() {
        let mut windows = Windows::new();
        let ids: Vec<u64> = (0..12)
            .map(|_| open(&mut windows, |_| true).unwrap())
            .collect();
        assert!(windows.raise(3));
        assert_eq!(windows.take(5), Some(ids[5]));
        assert_eq!(windows.take(5), None);
        assert!(!windows.raise(5));
        let order = |slots: &[usize]| slots.iter().map(|&s| ids[s]).collect::<Vec<_>>();
        assert_eq!(
            from_the_top(&windows),
            order(&[3, 11, 10, 9, 8, 7, 6, 4, 2, 1, 0])
        );
        windows.remove_where(|id| slot(*id) % 2 == 1);
        assert_eq!(from_the_top(&windows), order(&[10, 8, 6, 4, 2, 0]));
        // The lowest free place is next, with an id that nobody had.
        let next = open(&mut windows, |_| true).unwrap();
        assert_eq!(slot(next), 1);
        assert!(!ids.contains(&next));
        assert_eq!(windows.topmost(), Some(1));
    }

    #[test]
    fn a_place_without_generations_left_is_passed_over() {
        let mut windows = Windows::new();
        open(&mut windows, |_| true).unwrap();
        windows.places[0].generation = MAX_WINDOW_GENERATION;
        assert!(windows.take(0).is_some());
        for expected in 1..=9 {
            assert_eq!(slot(open(&mut windows, |_| true).unwrap()), expected);
        }
    }
}
