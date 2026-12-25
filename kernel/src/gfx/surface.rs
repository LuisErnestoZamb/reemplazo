//! Bounds-checked, allocator-free 32-bit pixel surfaces.
//!
//! A surface owns no memory: it borrows a caller-provided pixel slice and a
//! stride (in pixels). All drawing coordinates are signed so partially
//! off-screen windows can be represented without wrapping. Every primitive
//! clips through the same checked rectangle intersection before indexing.

/// Native framebuffer/text-mirror colour: `0x00RRGGBB` in a little-endian
/// 32-bit pixel. Channel remapping is deliberately not hidden in this layer.
pub type Color = u32;

/// A rectangle with signed origin and unsigned extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// Right edge in a wide type: `x + w` cannot overflow.
    pub fn right(self) -> i64 {
        i64::from(self.x) + i64::from(self.w)
    }

    /// Bottom edge in a wide type: `y + h` cannot overflow.
    pub fn bottom(self) -> i64 {
        i64::from(self.y) + i64::from(self.h)
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        i64::from(x) >= i64::from(self.x)
            && i64::from(x) < self.right()
            && i64::from(y) >= i64::from(self.y)
            && i64::from(y) < self.bottom()
    }

    /// Remove an equal border from all four sides. Too-small rectangles
    /// collapse to an empty rectangle at the original origin.
    pub fn inset(self, amount: u32) -> Self {
        let twice = amount.saturating_mul(2);
        if self.w <= twice || self.h <= twice {
            return Self::new(self.x, self.y, 0, 0);
        }
        let origin_delta = i32::try_from(amount).unwrap_or(i32::MAX);
        Self::new(
            self.x.saturating_add(origin_delta),
            self.y.saturating_add(origin_delta),
            self.w - twice,
            self.h - twice,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceError {
    Empty,
    GeometryTooLarge,
    StrideTooSmall,
    LengthOverflow,
    BackingSliceTooShort,
}

/// A borrowed, strided 32-bpp canvas.
///
/// `stride` is measured in pixels, not bytes. The backing slice may be larger
/// than the visible surface (the WM uses one fixed 1280x800 allocation for
/// smaller modes), but it must cover `stride * (height - 1) + width` pixels.
pub struct Surface<'a> {
    pixels: &'a mut [u32],
    width: usize,
    height: usize,
    stride: usize,
}

#[derive(Debug, Clone, Copy)]
struct Clip {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl<'a> Surface<'a> {
    pub fn new(
        pixels: &'a mut [u32],
        width: usize,
        height: usize,
        stride: usize,
    ) -> Result<Self, SurfaceError> {
        if width == 0 || height == 0 {
            return Err(SurfaceError::Empty);
        }
        if width > i32::MAX as usize || height > i32::MAX as usize || stride > i32::MAX as usize {
            return Err(SurfaceError::GeometryTooLarge);
        }
        if stride < width {
            return Err(SurfaceError::StrideTooSmall);
        }
        let required = (height - 1)
            .checked_mul(stride)
            .and_then(|rows| rows.checked_add(width))
            .ok_or(SurfaceError::LengthOverflow)?;
        if pixels.len() < required {
            return Err(SurfaceError::BackingSliceTooShort);
        }
        Ok(Self {
            pixels,
            width,
            height,
            stride,
        })
    }

    pub const fn width(&self) -> usize {
        self.width
    }

    pub const fn height(&self) -> usize {
        self.height
    }

    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// Intersect a signed rectangle with the surface. All arithmetic before
    /// conversion to `usize` is `i64`, so extreme hostile inputs cannot wrap.
    fn clip(&self, rect: Rect) -> Option<Clip> {
        if rect.w == 0 || rect.h == 0 {
            return None;
        }
        let left = i64::from(rect.x).clamp(0, self.width as i64);
        let top = i64::from(rect.y).clamp(0, self.height as i64);
        let right = rect.right().clamp(0, self.width as i64);
        let bottom = rect.bottom().clamp(0, self.height as i64);
        if right <= left || bottom <= top {
            return None;
        }
        Some(Clip {
            x: left as usize,
            y: top as usize,
            w: (right - left) as usize,
            h: (bottom - top) as usize,
        })
    }

    #[inline]
    fn index(&self, x: usize, y: usize) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        // Constructor established the complete strided range.
        Some(y * self.stride + x)
    }

    /// Checked single-pixel read for primitives, proof checks and tests.
    pub fn pixel(&self, x: usize, y: usize) -> Option<Color> {
        self.index(x, y).map(|index| self.pixels[index])
    }

    pub fn put_pixel(&mut self, x: i32, y: i32, color: Color) -> bool {
        if x < 0 || y < 0 {
            return false;
        }
        let (x, y) = (x as usize, y as usize);
        let Some(index) = self.index(x, y) else {
            return false;
        };
        self.pixels[index] = color;
        true
    }

    /// Fill a clipped rectangle. Loop bounds are the clipped extent, never the
    /// caller's potentially enormous original extent.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let Some(clip) = self.clip(rect) else {
            return;
        };
        for y in clip.y..clip.y + clip.h {
            // The timer tick draws only when nobody holds the compositor.
            crate::power::window();
            let start = y * self.stride + clip.x;
            self.pixels[start..start + clip.w].fill(color);
        }
    }

    pub fn clear(&mut self, color: Color) {
        self.fill_rect(
            Rect::new(0, 0, self.width as u32, self.height as u32),
            color,
        );
    }

    pub fn hline(&mut self, x: i32, y: i32, len: u32, color: Color) {
        self.fill_rect(Rect::new(x, y, len, 1), color);
    }

    pub fn vline(&mut self, x: i32, y: i32, len: u32, color: Color) {
        self.fill_rect(Rect::new(x, y, 1, len), color);
    }

    pub fn rect_outline(&mut self, rect: Rect, color: Color) {
        if rect.w == 0 || rect.h == 0 {
            return;
        }
        self.hline(rect.x, rect.y, rect.w, color);
        if rect.h > 1 {
            self.hline(
                rect.x,
                rect.y
                    .saturating_add(i32::try_from(rect.h - 1).unwrap_or(i32::MAX)),
                rect.w,
                color,
            );
        }
        self.vline(rect.x, rect.y, rect.h, color);
        if rect.w > 1 {
            self.vline(
                rect.x
                    .saturating_add(i32::try_from(rect.w - 1).unwrap_or(i32::MAX)),
                rect.y,
                rect.h,
                color,
            );
        }
    }

    /// One visible row, excluding stride padding. Used by the pitch-aware
    /// framebuffer flush and by pixel readback verification.
    pub fn row(&self, y: usize) -> Option<&[Color]> {
        if y >= self.height {
            return None;
        }
        let start = y * self.stride;
        Some(&self.pixels[start..start + self.width])
    }

    /// Mutable counterpart to [`Self::row`], still excluding stride padding.
    /// User-pixel resolvers use it only after clipping their destination rect.
    pub fn row_mut(&mut self, y: usize) -> Option<&mut [Color]> {
        if y >= self.height {
            return None;
        }
        let start = y * self.stride;
        Some(&mut self.pixels[start..start + self.width])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_checks_strided_length() {
        let mut pixels = [0; 10];
        assert!(matches!(
            Surface::new(&mut pixels, 4, 3, 4),
            Err(SurfaceError::BackingSliceTooShort)
        ));
        let mut pixels = [0; 12];
        assert!(Surface::new(&mut pixels, 4, 3, 4).is_ok());
        let mut pixels = [0; 16];
        assert!(matches!(
            Surface::new(&mut pixels, 4, 2, 3),
            Err(SurfaceError::StrideTooSmall)
        ));
    }

    #[test]
    fn clipping_handles_negative_and_extreme_rectangles() {
        let mut pixels = [0; 16];
        let mut surface = Surface::new(&mut pixels, 4, 4, 4).expect("valid surface");
        surface.fill_rect(Rect::new(-2, -1, 4, 3), 0xAABBCC);
        assert_eq!(surface.pixel(0, 0), Some(0xAABBCC));
        assert_eq!(surface.pixel(1, 1), Some(0xAABBCC));
        assert_eq!(surface.pixel(2, 1), Some(0));
        surface.fill_rect(Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX), 7);
        assert!(surface.row(0).expect("row").iter().all(|&pixel| pixel == 7));
        surface.fill_rect(Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX), 9);
        assert!(surface.row(0).expect("row").iter().all(|&pixel| pixel == 7));
    }

    #[test]
    fn stride_padding_is_never_drawn() {
        let mut pixels = [0x55; 24];
        {
            let mut surface = Surface::new(&mut pixels, 4, 4, 6).expect("valid surface");
            surface.clear(0x112233);
            assert_eq!(surface.row(2).expect("row"), &[0x112233; 4]);
        }
        assert_eq!(&pixels[4..6], &[0x55; 2]);
        assert_eq!(&pixels[10..12], &[0x55; 2]);
        assert_eq!(&pixels[16..18], &[0x55; 2]);
    }

    #[test]
    fn outlines_and_runs_stay_in_bounds() {
        let mut pixels = [0; 25];
        let mut surface = Surface::new(&mut pixels, 5, 5, 5).expect("valid surface");
        surface.rect_outline(Rect::new(-1, -1, 4, 4), 3);
        surface.hline(-10, 2, 100, 4);
        surface.vline(4, -10, 100, 5);
        assert_eq!(surface.pixel(2, 0), Some(3));
        assert!(
            surface.row(2).expect("row")[..4]
                .iter()
                .all(|&pixel| pixel == 4)
        );
        assert_eq!(surface.pixel(4, 2), Some(5));
        assert_eq!(surface.pixel(4, 4), Some(5));
        assert!(!surface.put_pixel(-1, 0, 1));
        assert!(!surface.put_pixel(5, 0, 1));
    }
}
