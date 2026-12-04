//! Bounds-checked software rasterization over a mapped `0x00RRGGBB` surface.

use crate::color::Rgba;
use crate::font::glyph_row;
use crate::geometry::{Pixels, Point, Rect, Size};

/// A bounded software canvas. Primitives clip to the declared extent and every
/// write is also checked against the backing slice.
pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    size: Size<Pixels>,
}

impl<'a> Canvas<'a> {
    /// A non-positive extent makes an empty canvas. A longer backing slice is
    /// ignored outside the extent; a shorter one fails closed on each write.
    pub fn new(pixels: &'a mut [u32], size: Size<Pixels>) -> Self {
        Canvas { pixels, size }
    }

    pub fn size(&self) -> Size<Pixels> {
        self.size
    }

    fn width(&self) -> i32 {
        self.size.width.0.max(0)
    }

    fn height(&self) -> i32 {
        self.size.height.0.max(0)
    }

    fn clip_rect(&self) -> Rect<Pixels> {
        Rect {
            origin: Point {
                x: Pixels(0),
                y: Pixels(0),
            },
            size: Size {
                width: Pixels(self.width()),
                height: Pixels(self.height()),
            },
        }
    }

    /// Check only the backing allocation. Geometric clipping is deliberately
    /// separate so a test can prove that removing it paints outside the extent.
    fn slice_index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 {
            return None;
        }
        let index = (y as usize)
            .checked_mul(self.width() as usize)?
            .checked_add(x as usize)?;
        (index < self.pixels.len()).then_some(index)
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x >= self.width() || y >= self.height() {
            return None;
        }
        self.slice_index(x, y)
    }

    pub fn clear(&mut self, color: Rgba) {
        self.fill_rect(self.clip_rect(), color);
    }

    pub fn fill_rect(&mut self, rect: Rect<Pixels>, color: Rgba) {
        let Some(clip) = rect.intersection(self.clip_rect()) else {
            return;
        };
        let word = color.to_rgb();
        for y in clip.origin.y.0..clip.bottom().0 {
            for x in clip.origin.x.0..clip.right().0 {
                if let Some(index) = self.slice_index(x, y) {
                    self.pixels[index] = word;
                }
            }
        }
    }

    /// Draw the original rectangle's one-pixel outline, clipped to the canvas.
    /// Clipping does not invent a new edge where the original edge was outside.
    pub fn stroke_rect(&mut self, rect: Rect<Pixels>, color: Rgba) {
        if rect.intersection(self.clip_rect()).is_none() {
            return;
        }
        let right = rect.right().0.saturating_sub(1);
        let bottom = rect.bottom().0.saturating_sub(1);
        self.fill_rect(
            Rect {
                origin: rect.origin,
                size: Size {
                    width: rect.size.width,
                    height: Pixels(1),
                },
            },
            color,
        );
        self.fill_rect(
            Rect {
                origin: Point {
                    x: rect.origin.x,
                    y: Pixels(bottom),
                },
                size: Size {
                    width: rect.size.width,
                    height: Pixels(1),
                },
            },
            color,
        );
        self.fill_rect(
            Rect {
                origin: rect.origin,
                size: Size {
                    width: Pixels(1),
                    height: rect.size.height,
                },
            },
            color,
        );
        self.fill_rect(
            Rect {
                origin: Point {
                    x: Pixels(right),
                    y: rect.origin.y,
                },
                size: Size {
                    width: Pixels(1),
                    height: rect.size.height,
                },
            },
            color,
        );
    }

    /// Draw opaque 8×8 cells. Non-ASCII and control characters become `?`;
    /// scale clamps to 1..=2. The run stops at the first wholly clipped cell.
    pub fn draw_text(
        &mut self,
        origin: Point<Pixels>,
        text: &str,
        fg: Rgba,
        bg: Rgba,
        scale: u32,
    ) -> u32 {
        let scale = scale.clamp(1, 2) as i32;
        let cell_size = 8 * scale;
        let mut advance = 0u32;
        for (char_index, character) in text.chars().enumerate() {
            let offset = i32::try_from(char_index)
                .unwrap_or(i32::MAX)
                .saturating_mul(cell_size);
            let cell_x = origin.x.0.saturating_add(offset);
            let cell = Rect {
                origin: Point {
                    x: Pixels(cell_x),
                    y: origin.y,
                },
                size: Size {
                    width: Pixels(cell_size),
                    height: Pixels(cell_size),
                },
            };
            if cell.intersection(self.clip_rect()).is_none() {
                break;
            }
            let byte = if character.is_ascii() && !character.is_ascii_control() {
                character as u8
            } else {
                b'?'
            };
            for row in 0..8u8 {
                let bits = glyph_row(byte, row);
                for column in 0..8u8 {
                    let color = if bits & (0x80 >> column) != 0 { fg } else { bg };
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = cell_x
                                .saturating_add(i32::from(column).saturating_mul(scale))
                                .saturating_add(dx);
                            let y = origin
                                .y
                                .0
                                .saturating_add(i32::from(row).saturating_mul(scale))
                                .saturating_add(dy);
                            if let Some(index) = self.index(x, y) {
                                self.pixels[index] = color.to_rgb();
                            }
                        }
                    }
                }
            }
            advance += cell_size as u32;
        }
        advance
    }

    pub fn pixel(&self, x: Pixels, y: Pixels) -> Option<u32> {
        let index = self.index(x.0, y.0)?;
        Some(self.pixels[index])
    }
}
