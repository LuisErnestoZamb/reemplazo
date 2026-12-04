//! A small ring-3 widget toolkit with GPUI's vocabulary over this repository's
//! native compositor.
//!
//! **GPUI-shaped, NOT upstream-compatible** (`docs/wm.md:42-45`): no upstream
//! GPUI application compiles against this crate. There is no `wgpu` backend,
//! allocator, or compatibility promise.

#![cfg_attr(not(test), no_std)]
// `forbid` cannot be scoped down. The only unsafe block is the mapped-surface
// slice in `Window::draw`, which carries a scoped allow and a concrete proof.
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod app;
pub mod canvas;
pub mod color;
pub mod element;
pub mod entity;
pub mod font;
pub mod geometry;
pub mod window;

pub use app::{App, AppContext, Application};
pub use canvas::Canvas;
pub use color::Rgba;
pub use element::{Element, ElementId, PaintContext, View};
pub use entity::{Context, Entity, EntityContext, EntityId};
pub use font::{ASCII_8X8, glyph_row};
pub use geometry::{Bounds, Pixels, Point, Rect, Size, px};
pub use window::{KeyEvent, Window, WindowError, classify};

#[cfg(test)]
mod tests;
