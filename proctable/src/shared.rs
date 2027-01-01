//! Open files that several processes share (issue #78, S3).
//!
//! A program has a descriptor, which is an entry of [`Handles`]. What was opened
//! is an object apart from it, with its position and a count of the descriptors
//! that name it. So a child that got a file from its parent moves the position
//! that the parent sees, as in Unix, and the object is gone with the last
//! descriptor, whoever closes it.
//!
//! Neither table has a fixed size: both grow while there is memory. The rule of
//! [`Handles`] about interrupts holds here too.

use alloc::vec::Vec;

use crate::handles::{Handles, Stage};
use crate::room_for_one;

#[derive(Debug)]
struct Object<T> {
    value: T,
    /// How many descriptors name it. One at least, and each takes memory, so the
    /// count cannot overflow.
    descriptors: usize,
}

#[derive(Debug)]
pub struct Shared<T> {
    /// Each has the place of its object in `objects`.
    descriptors: Handles<usize>,
    objects: Vec<Option<Object<T>>>,
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Shared<T> {
    /// Bytes that one descriptor takes, without its object.
    pub const BYTES_EACH: usize = Handles::<usize>::BYTES_EACH;

    pub const fn new() -> Self {
        Self {
            descriptors: Handles::new(),
            objects: Vec::new(),
        }
    }

    fn free_object(&self) -> Option<usize> {
        self.objects.iter().position(Option::is_none)
    }

    /// Make sure that the next [`add`](Self::add) finds its places. `false`: there
    /// is no memory, and no entry changed. `admits` says whether so many bytes may
    /// be asked for.
    pub fn make_room(&mut self, admits: impl Fn(usize) -> bool) -> bool {
        self.descriptors.make_room(&admits)
            && (self.free_object().is_some() || room_for_one(&mut self.objects, &admits))
    }

    /// A new object, and the descriptor of `pid` for it. `None`: there is no
    /// memory, and no entry changed.
    pub fn add(&mut self, pid: u32, value: T, admits: impl Fn(usize) -> bool) -> Option<usize> {
        if !self.make_room(&admits) {
            return None;
        }
        let object = self.free_object().unwrap_or(self.objects.len());
        let index = self.descriptors.add(pid, object, &admits)?;
        let new = Some(Object {
            value,
            descriptors: 1,
        });
        match self.objects.get_mut(object) {
            Some(place) => *place = new,
            None => self.objects.push(new),
        }
        Some(index)
    }

    /// One more descriptor for what `pid` has open at `index`. It is `pid`'s, but
    /// nobody can use it before [`give`](Self::give), and it keeps the object until
    /// [`close`](Self::close). `None`: nothing is open there, or there is no
    /// memory, and no entry changed.
    pub fn hold(
        &mut self,
        index: usize,
        pid: u32,
        admits: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let object = *self.descriptors.open(index, pid)?;
        let held = self.descriptors.reserve(pid, object, admits)?;
        if let Some(Some(object)) = self.objects.get_mut(object) {
            object.descriptors += 1;
        }
        Some(held)
    }

    /// Is `index` a descriptor that `pid` [holds](Self::hold)?
    pub fn is_held(&self, index: usize, pid: u32) -> bool {
        self.descriptors.owner(index) == Some((pid, Stage::Reserved))
    }

    /// The descriptor that `pid` holds is open from now on, and `to`'s. It takes no
    /// memory. `false`: `pid` holds none there.
    pub fn give(&mut self, index: usize, pid: u32, to: u32) -> bool {
        self.is_held(index, pid) && {
            self.descriptors.set_owner(index, to);
            self.descriptors.set_stage(index, Stage::Open);
            true
        }
    }

    /// The object that `pid` has open at `index`.
    pub fn open(&self, index: usize, pid: u32) -> Option<&T> {
        let object = *self.descriptors.open(index, pid)?;
        Some(&self.objects.get(object)?.as_ref()?.value)
    }

    /// The object of the descriptor at `index`, to change it for all who have it.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        let object = *self.descriptors.get(index)?;
        Some(&mut self.objects.get_mut(object)?.as_mut()?.value)
    }

    /// Take the descriptor at `index` away. The answer is how many others its
    /// object still has; with none the object is gone too.
    pub fn close(&mut self, index: usize) -> Option<usize> {
        let object = self.descriptors.take(index)?;
        Some(Self::release(&mut self.objects, object))
    }

    /// [`close`](Self::close) every descriptor of `pid`, held ones too.
    pub fn close_all(&mut self, pid: u32) {
        let objects = &mut self.objects;
        let of_pid = |owner, _| owner == pid;
        self.descriptors.take_all(of_pid, |object| {
            Self::release(objects, object);
        });
    }

    fn release(objects: &mut [Option<Object<T>>], object: usize) -> usize {
        let Some(place) = objects.get_mut(object) else {
            return 0;
        };
        let left = place.as_mut().map_or(0, |object| {
            object.descriptors -= 1;
            object.descriptors
        });
        if left == 0 {
            *place = None;
        }
        left
    }

    /// Every descriptor: its owner and its object, which comes once for each.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &T)> {
        self.descriptors.iter().filter_map(|(_, pid, _, object)| {
            let object = self.objects.get(*object)?.as_ref()?;
            Some((pid, &object.value))
        })
    }

    /// Give the memory of a table without entries back. Not in an interrupt
    /// handler.
    pub fn trim(&mut self) {
        self.descriptors.trim();
        if self.objects.iter().all(Option::is_none) {
            self.objects = Vec::new();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARENT: u32 = 0x101;
    const CHILD: u32 = 0x102;

    fn yes(_: usize) -> bool {
        true
    }

    /// The values are positions. The parent's descriptor, and the child's.
    fn shared(table: &mut Shared<usize>) -> (usize, usize) {
        let mine = table.add(PARENT, 0, yes).unwrap();
        let held = table.hold(mine, PARENT, yes).unwrap();
        assert!(table.give(held, PARENT, CHILD));
        (mine, held)
    }

    fn objects(table: &Shared<usize>) -> usize {
        table.objects.iter().flatten().count()
    }

    #[test]
    fn both_owners_move_one_position() {
        let mut table = Shared::new();
        let (mine, theirs) = shared(&mut table);
        assert_ne!(mine, theirs);
        *table.get_mut(theirs).unwrap() += 7;
        assert_eq!(table.open(mine, PARENT), Some(&7));
        *table.get_mut(mine).unwrap() += 3;
        assert_eq!(table.open(theirs, CHILD), Some(&10));
        // Each has its own descriptor only.
        assert_eq!(table.open(mine, CHILD), None);
        assert_eq!(table.open(theirs, PARENT), None);
        // The same file opened again is another object.
        let other = table.add(PARENT, 0, yes).unwrap();
        assert_eq!(table.open(other, PARENT), Some(&0));
        assert_eq!(objects(&table), 2);
    }

    #[test]
    fn either_side_closes_first_and_the_last_one_frees_the_object() {
        for parent_first in [true, false] {
            let mut table = Shared::new();
            let (mine, theirs) = shared(&mut table);
            *table.get_mut(mine).unwrap() = 5;
            let (first, last, owner) = if parent_first {
                (mine, theirs, CHILD)
            } else {
                (theirs, mine, PARENT)
            };
            assert_eq!(table.close(first), Some(1));
            assert_eq!(table.close(first), None, "closed twice");
            assert_eq!(table.open(last, owner), Some(&5));
            assert_eq!(objects(&table), 1);
            assert_eq!(table.close(last), Some(0));
            assert_eq!(objects(&table), 0);
            table.trim();
            assert_eq!(table.objects.capacity(), 0);
        }
    }

    #[test]
    fn the_end_of_a_process_drops_only_its_descriptors() {
        let mut table = Shared::new();
        let (mine, theirs) = shared(&mut table);
        let held = table.hold(mine, PARENT, yes).unwrap();
        table.close_all(PARENT);
        assert!(!table.is_held(held, PARENT));
        assert_eq!(table.open(theirs, CHILD), Some(&0));
        assert_eq!(table.iter().collect::<Vec<_>>(), [(CHILD, &0)]);
        table.close_all(CHILD);
        assert_eq!((objects(&table), table.iter().count()), (0, 0));
    }

    #[test]
    fn a_held_descriptor_is_good_for_nobody_and_keeps_the_object() {
        let mut table = Shared::new();
        let mine = table.add(PARENT, 4, yes).unwrap();
        let held = table.hold(mine, PARENT, yes).unwrap();
        assert!(table.is_held(held, PARENT) && !table.is_held(mine, PARENT));
        assert_eq!(table.open(held, PARENT), None);
        assert_eq!(table.hold(held, PARENT, yes), None);
        // Another thread of the parent closes the file during the spawn.
        assert_eq!(table.close(mine), Some(1));
        assert!(!table.give(held, CHILD, CHILD), "it is the parent's");
        assert!(table.give(held, PARENT, CHILD));
        assert!(!table.give(held, PARENT, CHILD), "given twice");
        assert_eq!(table.open(held, CHILD), Some(&4));
    }

    #[test]
    fn only_an_open_descriptor_of_the_caller_is_held() {
        let mut table = Shared::new();
        let mine = table.add(PARENT, 0, yes).unwrap();
        assert_eq!(table.hold(mine, CHILD, yes), None);
        assert_eq!(table.hold(mine + 1, PARENT, yes), None);
        assert_eq!(table.close(mine), Some(0));
        assert_eq!(table.hold(mine, PARENT, yes), None);
    }

    #[test]
    fn it_grows_until_the_memory_refuses_and_then_nothing_changed() {
        let mut table = Shared::new();
        let limit = 5_000 * Shared::<usize>::BYTES_EACH;
        let admits = |bytes| bytes <= limit;
        let first = table.add(PARENT, 9, admits).unwrap();
        let mut count = 1;
        while table.hold(first, PARENT, admits).is_some() {
            count += 1;
        }
        // No number of descriptors is written anywhere.
        assert!(count > 2_000, "{count}");
        assert!(!table.make_room(admits));
        assert_eq!(table.add(PARENT, 1, admits), None);
        assert_eq!((objects(&table), table.iter().count()), (1, count));
        assert_eq!(table.open(first, PARENT), Some(&9));
        // The refused ones were not counted: it is gone with the last real one.
        assert_eq!(table.close(first), Some(count - 1));
        assert!(table.add(PARENT, 1, admits).is_some());
        table.close_all(PARENT);
        assert_eq!(objects(&table), 0);
    }

    #[test]
    fn a_place_for_the_descriptor_alone_makes_no_file() {
        let mut table: Shared<[u64; 64]> = Shared::new();
        // Enough for the first descriptors, and not for the first objects.
        let limit = crate::FIRST_PLACES * Shared::<[u64; 64]>::BYTES_EACH;
        assert_eq!(table.add(PARENT, [0; 64], |bytes| bytes <= limit), None);
        assert_eq!(table.iter().count(), 0);
        assert!(table.add(PARENT, [0; 64], yes).is_some());
    }
}
