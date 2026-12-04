//! Elements, retained views, and their paint context.

use crate::canvas::Canvas;
use crate::entity::EntityId;
use crate::geometry::{Bounds, Pixels};

/// A stable identity for a view. One concrete type keeps `&dyn Element`
/// possible without an allocator or a generic, type-erased view tree.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ElementId {
    Index(u64),
    Named(&'static str),
}

/// A paintable node. Shaped after upstream GPUI's `Element`.
pub trait Element {
    fn id(&self) -> ElementId;

    /// Paint into signed client-coordinate bounds. A negative origin clips.
    fn paint(&self, cx: &mut PaintContext<'_>, bounds: Bounds<Pixels>);
}

/// Marker for a retained element whose state can live in an `Entity<T>`.
pub trait View: Element {}
impl<T: Element> View for T {}

/// The software canvas and window identity supplied to an element's paint pass.
pub struct PaintContext<'a> {
    canvas: Canvas<'a>,
    window: EntityId,
}

impl<'a> PaintContext<'a> {
    pub(crate) fn new(canvas: Canvas<'a>, window: EntityId) -> Self {
        PaintContext { canvas, window }
    }

    pub fn canvas(&self) -> &Canvas<'a> {
        &self.canvas
    }

    pub fn canvas_mut(&mut self) -> &mut Canvas<'a> {
        &mut self.canvas
    }

    pub fn window_id(&self) -> EntityId {
        self.window
    }
}
