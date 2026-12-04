//! Entities borrow caller-supplied `RefCell` storage; no arena or allocator is
//! involved. In a ring-3 application that storage belongs on `main`'s stack.

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct EntityId(pub u64);

/// The per-entity context. Shaped after upstream GPUI's `Context<T>`, narrowed
/// to the entity's own state.
pub trait Context<'a> {
    type State: 'a;

    fn entity_id(&self) -> EntityId;
    fn state(&self) -> core::cell::Ref<'a, Self::State>;
    fn state_mut(&self) -> core::cell::RefMut<'a, Self::State>;
}

/// Concrete context passed to an entity's seed closure.
pub struct EntityContext<'a, T> {
    pub(crate) id: EntityId,
    pub(crate) state: &'a core::cell::RefCell<T>,
}

impl<'a, T: 'a> Context<'a> for EntityContext<'a, T> {
    type State = T;

    fn entity_id(&self) -> EntityId {
        self.id
    }

    fn state(&self) -> core::cell::Ref<'a, Self::State> {
        self.state.borrow()
    }

    fn state_mut(&self) -> core::cell::RefMut<'a, Self::State> {
        self.state.borrow_mut()
    }
}

/// A handle to shared mutable state. Shaped after upstream GPUI's `Entity<T>`,
/// but borrowing caller-owned storage rather than indexing an allocated arena.
pub struct Entity<'a, T> {
    pub(crate) id: EntityId,
    pub(crate) state: &'a core::cell::RefCell<T>,
}

// Manual impls keep the handle Copy for every T, including non-Copy state.
impl<'a, T> Clone for Entity<'a, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<'a, T> Copy for Entity<'a, T> {}

impl<'a, T> Entity<'a, T> {
    pub fn id(&self) -> EntityId {
        self.id
    }

    pub fn read(&self) -> core::cell::Ref<'a, T> {
        self.state.borrow()
    }

    /// Mutate the state in place. A conflicting `RefCell` borrow panics loudly;
    /// state is never silently overwritten.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.state.borrow_mut())
    }
}
