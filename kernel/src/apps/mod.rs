//! Full-screen application layer (milestone A1).
//!
//! Everything an app draws goes through [`screen`] — the off-screen
//! cell buffer diffed into the VGA text buffer — and [`tui`] wraps
//! that layer in a ratatui `Backend` (official no_std, probed in the
//! A1 commit) plus the first full-screen frame.
//!
//! These modules move to userland behind syscalls when that milestone
//! lands (deliberate, not an accident).

pub mod launcher;
pub mod screen;
pub mod tui;
