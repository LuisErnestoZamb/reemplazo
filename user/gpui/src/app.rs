//! Application/entity context and the single-window run loop.

use crate::element::Element;
use crate::entity::{Entity, EntityContext, EntityId};
use crate::window::Window;

/// Factory for entities over caller-supplied storage. Shaped after upstream
/// GPUI's `AppContext`.
pub trait AppContext {
    /// The upstream-shaped name is deliberate: this factory takes `&mut self`
    /// and returns an entity handle rather than `Self`.
    #[allow(clippy::wrong_self_convention, clippy::new_ret_no_self)]
    fn new<'a, T>(
        &mut self,
        slot: &'a core::cell::RefCell<T>,
        seed: impl FnOnce(&mut EntityContext<'a, T>),
    ) -> Entity<'a, T>;
}

/// Concrete application context handing out identities starting at one.
pub struct App {
    next_entity_id: u64,
}

impl App {
    pub fn new() -> Self {
        App { next_entity_id: 1 }
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl AppContext for App {
    fn new<'a, T>(
        &mut self,
        slot: &'a core::cell::RefCell<T>,
        seed: impl FnOnce(&mut EntityContext<'a, T>),
    ) -> Entity<'a, T> {
        let id = EntityId(self.next_entity_id);
        self.next_entity_id = self
            .next_entity_id
            .checked_add(1)
            .expect("entity id space exhausted");
        seed(&mut EntityContext { id, state: slot });
        Entity { id, state: slot }
    }
}

/// Single-window application entry point. Shaped after, not compatible with,
/// upstream GPUI's `Application`.
pub struct Application;

impl Default for Application {
    fn default() -> Self {
        Application
    }
}

impl Application {
    pub fn new() -> Self {
        Application
    }

    /// Paint once, repaint after each input event, and yield when no event is
    /// waiting. A syscall refusal terminates loudly through the ring-3 runtime.
    ///
    /// The `_cx` context parameter is reserved for a future context API and is
    /// not consumed yet; it is kept so the signature stays upstream-shaped.
    pub fn run(self, mut window: Window, root: &dyn Element, _cx: &mut App) -> ! {
        if window.draw(root).is_err() || window.present().is_err() {
            let _ = window.close();
            userlib::exit(1);
        }
        loop {
            if window.poll_event().is_some() {
                if window.draw(root).is_err() || window.present().is_err() {
                    let _ = window.close();
                    userlib::exit(1);
                }
            } else {
                let _ = userlib::yield_now();
            }
        }
    }
}
