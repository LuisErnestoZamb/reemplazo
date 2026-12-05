//! Native compositor windows and fail-closed key classification.

use crate::canvas::Canvas;
use crate::element::{Element, PaintContext};
use crate::entity::EntityId;
use crate::geometry::{Bounds, Pixels, Point, Rect, Size};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum WindowError {
    /// The kernel's result is preserved verbatim.
    Refused(i64),
    /// Below 76×34, above 1280×800, non-positive, or overflowing.
    BadGeometry,
    /// Over 24 bytes or outside printable ASCII.
    BadTitle,
    /// The window has no live surface mapping; `draw` called on unmapped window.
    NotOpen,
}

/// Input vocabulary is non-exhaustive so later event variants are additive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum KeyEvent {
    Char(u8),
    Control(u8),
    /// The raw kernel code `0x80..=0x87`, never re-encoded.
    Extended(u8),
}

/// Pure classification of one raw `key_read` result; this function issues no
/// syscall and is the only key logic reached by host tests.
pub fn classify(code: i64) -> Option<KeyEvent> {
    match code {
        0 => None,
        0x20..=0x7E => Some(KeyEvent::Char(code as u8)),
        0x00..=0x1F | 0x7F => Some(KeyEvent::Control(code as u8)),
        0x80..=0x87 => Some(KeyEvent::Extended(code as u8)),
        _ => None,
    }
}

const MIN_CLIENT: Size<Pixels> = Size {
    width: Pixels(76),
    height: Pixels(34),
};
const MAX_SURFACE: Size<Pixels> = Size {
    width: Pixels(1280),
    height: Pixels(800),
};
const TITLE_CAP: usize = 24;

fn valid_title(title: &str) -> bool {
    title.len() <= TITLE_CAP && title.bytes().all(|byte| (0x20..=0x7E).contains(&byte))
}

fn status(result: i64) -> Result<(), WindowError> {
    if result == 0 {
        Ok(())
    } else {
        Err(WindowError::Refused(result))
    }
}

/// One mapped surface registered as a native compositor window.
pub struct Window {
    surface: i64,
    id: i64,
    title: [u8; TITLE_CAP],
    size: Size<Pixels>,
    pixels: *mut u32,
    pixel_len: usize,
}

impl Window {
    /// Pure geometry/title validation precedes every syscall. On every later
    /// refusal, D-27's surface release destroys the created surface whether or
    /// not mapping succeeded; the original kernel result is returned verbatim.
    pub fn open(
        x: Pixels,
        y: Pixels,
        size: Size<Pixels>,
        title: &str,
    ) -> Result<Self, WindowError> {
        if size.width < MIN_CLIENT.width
            || size.height < MIN_CLIENT.height
            || size.width > MAX_SURFACE.width
            || size.height > MAX_SURFACE.height
        {
            return Err(WindowError::BadGeometry);
        }
        let width = usize::try_from(size.width.0).map_err(|_| WindowError::BadGeometry)?;
        let height = usize::try_from(size.height.0).map_err(|_| WindowError::BadGeometry)?;
        let pixel_len = width.checked_mul(height).ok_or(WindowError::BadGeometry)?;
        pixel_len
            .checked_mul(core::mem::size_of::<u32>())
            .ok_or(WindowError::BadGeometry)?;
        if !valid_title(title) {
            return Err(WindowError::BadTitle);
        }

        let surface = userlib::gfx_surface_create(width as u64, height as u64);
        if surface <= 0 {
            return Err(WindowError::Refused(surface));
        }
        let mapped = userlib::gfx_surface_map(surface);
        if mapped <= 0 {
            let _ = userlib::gfx_surface_unmap(surface);
            return Err(WindowError::Refused(mapped));
        }
        let id = userlib::gfx_window_create(surface, x.0, y.0, title.as_bytes());
        if id <= 0 {
            let _ = userlib::gfx_surface_unmap(surface);
            return Err(WindowError::Refused(id));
        }

        let mut stored_title = [0u8; TITLE_CAP];
        stored_title[..title.len()].copy_from_slice(title.as_bytes());
        Ok(Window {
            surface,
            id,
            title: stored_title,
            size,
            pixels: mapped as *mut u32,
            pixel_len,
        })
    }

    pub fn bounds(&self) -> Bounds<Pixels> {
        // The title is fixed at open: there is deliberately no set_title call.
        let _ = &self.title;
        Rect {
            origin: Point {
                x: Pixels(0),
                y: Pixels(0),
            },
            size: self.size,
        }
    }

    /// Paint the retained root into the whole mapped surface.
    pub fn draw(&mut self, root: &dyn Element) -> Result<(), WindowError> {
        if self.surface == 0 || self.pixels.is_null() {
            return Err(WindowError::NotOpen);
        }
        let bounds = self.bounds();
        let window = EntityId(self.id as u64);
        // SAFETY: successful gfx_surface_map returned this process's writable,
        // page-aligned mapping of exactly pixel_len u32 pixels (pixel_len * 4
        // bytes), checked at open. The mapping remains live until close, and
        // &mut self gives this short-lived slice exclusive access to it.
        #[allow(unsafe_code)]
        let pixels = unsafe { core::slice::from_raw_parts_mut(self.pixels, self.pixel_len) };
        let mut cx = PaintContext::new(Canvas::new(pixels, self.size), window);
        root.paint(&mut cx, bounds);
        Ok(())
    }

    /// Present synchronously. The operator lane's timeout is the hang guard;
    /// no vacuous PIT-derived elapsed-time assertion is made here.
    pub fn present(&mut self) -> Result<(), WindowError> {
        status(userlib::gfx_window_present(self.id))
    }

    /// Poll one raw key through the stable event signature. Host tests call
    /// `classify` instead: this wrapper executes a real syscall on the host.
    pub fn poll_event(&mut self) -> Option<KeyEvent> {
        classify(userlib::key_read())
    }

    /// Destroy and release independently. If either release fails its result is
    /// preserved, while the other release is still attempted.
    pub fn close(&mut self) -> Result<(), WindowError> {
        let destroyed = if self.id == 0 {
            0
        } else {
            userlib::gfx_window_destroy(self.id)
        };
        let released = if self.surface == 0 {
            0
        } else {
            userlib::gfx_surface_unmap(self.surface)
        };
        if destroyed == 0 {
            self.id = 0;
        }
        if released == 0 {
            self.surface = 0;
            self.pixels = core::ptr::null_mut();
            self.pixel_len = 0;
        }
        status(destroyed)?;
        status(released)
    }
}

#[cfg(test)]
impl Window {
    pub(crate) fn from_parts(size: Size<Pixels>) -> Self {
        Window {
            surface: 0,
            id: 0,
            title: [0; TITLE_CAP],
            size,
            pixels: core::ptr::null_mut(),
            pixel_len: 0,
        }
    }
}
