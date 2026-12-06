//! One client pane: a mapped compositor surface plus (optionally) its window.
//!
//! The pane owns the surface for its whole life and creates/destroys only the
//! **window**, which is what makes the D-44 "one content window at a time"
//! rule auditable: a hidden app keeps its pixels but contributes nothing to
//! the scene. `Window::open`/`close` from `user-gpui` releases both objects
//! together, which is the wrong lifetime here; the drawing still goes through
//! `user-gpui`'s `Canvas`.

use user_gpui::{Canvas, Pixels, Size};
use user_tabshell as model;
use userlib as sys;

pub struct Pane {
    surface: i64,
    mapped: *mut u32,
    pixel_len: usize,
    window: i64,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    title: &'static str,
}

impl Pane {
    /// Create and map the surface. The window is created by [`Pane::present`].
    /// Every refusal returns the kernel's errno unchanged (fail-closed).
    pub fn open(x: i32, y: i32, width: u32, height: u32, title: &'static str) -> Result<Self, i64> {
        let surface = sys::gfx_surface_create(width as u64, height as u64);
        if surface <= 0 {
            return Err(if surface == 0 { sys::EINVAL } else { surface });
        }
        let mapped = sys::gfx_surface_map(surface);
        if mapped <= 0 {
            let _ = sys::gfx_surface_unmap(surface);
            return Err(if mapped == 0 { sys::EINVAL } else { mapped });
        }
        let Some(pixel_len) = (width as usize).checked_mul(height as usize) else {
            let _ = sys::gfx_surface_unmap(surface);
            return Err(sys::EINVAL);
        };
        if pixel_len == 0 {
            let _ = sys::gfx_surface_unmap(surface);
            return Err(sys::EINVAL);
        }
        Ok(Self {
            surface,
            mapped: mapped as *mut u32,
            pixel_len,
            window: 0,
            x,
            y,
            width,
            height,
            title,
        })
    }

    /// Paint the whole client area. The closure receives the bounded canvas.
    pub fn paint(&mut self, paint: impl FnOnce(&mut Canvas<'_>)) {
        // SAFETY: `gfx_surface_map` returned this process's writable,
        // page-aligned mapping of exactly `width * height` u32 pixels (checked
        // at open, and the surface registry revalidates the mapping and its
        // page list on every window syscall). The mapping lives until this
        // process dies; `&mut self` gives this short-lived slice exclusive
        // access.
        let pixels = unsafe { core::slice::from_raw_parts_mut(self.mapped, self.pixel_len) };
        let size = Size {
            width: Pixels(self.width as i32),
            height: Pixels(self.height as i32),
        };
        paint(&mut Canvas::new(pixels, size));
    }

    /// Create the window on first use, then present the whole scene. On any
    /// refusal the window is destroyed again so a later retry starts clean.
    pub fn present(&mut self) -> Result<(), i64> {
        if self.window == 0 {
            let id = sys::gfx_window_create(self.surface, self.x, self.y, self.title.as_bytes());
            if id <= 0 {
                return Err(if id == 0 { sys::EINVAL } else { id });
            }
            self.window = id;
        }
        let status = sys::gfx_window_present(self.window);
        if status < 0 {
            let _ = sys::gfx_window_destroy(self.window);
            self.window = 0;
            return Err(status);
        }
        Ok(())
    }

    /// Destroy the window and keep the surface (the hide half of the contract).
    pub fn hide(&mut self) -> Result<(), i64> {
        if self.window == 0 {
            return Ok(());
        }
        let status = sys::gfx_window_destroy(self.window);
        if status < 0 {
            return Err(status);
        }
        self.window = 0;
        Ok(())
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        // Best effort on the way down; process death reclaims everything
        // through the registry's dead-owner prune (`prune_dead`).
        let _ = self.hide();
        if self.surface != 0 {
            let _ = sys::gfx_surface_unmap(self.surface);
            self.surface = 0;
        }
    }
}

/// A client-space rectangle, for `Canvas::fill_rect`.
pub fn rect(x: i32, y: i32, width: i32, height: i32) -> user_gpui::Rect<Pixels> {
    user_gpui::Rect {
        origin: user_gpui::Point {
            x: Pixels(x),
            y: Pixels(y),
        },
        size: Size {
            width: Pixels(width),
            height: Pixels(height),
        },
    }
}

/// Client-space point, for `Canvas::draw_text`.
pub fn point(x: i32, y: i32) -> user_gpui::Point<Pixels> {
    user_gpui::Point {
        x: Pixels(x),
        y: Pixels(y),
    }
}

/// The content frame's client size, the one every tab (Home and apps) uses.
pub const fn content_size() -> (u32, u32) {
    (model::CLIENT_W, model::CONTENT_CLIENT_H)
}
