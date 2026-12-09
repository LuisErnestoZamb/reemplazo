//! `fontkit` — a bounded TrueType parser, a software antialiased rasterizer and
//! a fixed-capacity glyph cache. `no_std`, `forbid(unsafe)`, with the `sfnt`
//! table walk and the `glyf` outline decode delegated to `ttf-parser` and
//! re-checked against this crate's caps (see `parse` for the two layers).
//!
//! # Why this crate exists
//!
//! The 8×8 bitmap font the kernel and the ring-3 canvas draw with *is* the DOS
//! look (packet 50 §0(a)). The replacement is scalable text on the existing
//! software path: parse a real `glyf` font, rasterize it with coverage-based
//! antialiasing, and blend the coverage into the frame. No GPU, no allocator,
//! no glyph syscall: the kernel composes its own chrome text and the ring-3
//! apps draw their own through [`Font::rasterize`] over the same crate.
//!
//! # Bounded by construction
//!
//! Every stage has a fixed cap: [`MAX_GLYPH_WIDTH`] × [`MAX_GLYPH_HEIGHT`]
//! pixels per glyph, [`MIN_PX`]..=[`MAX_PX`] em sizes, a fixed outline/segment
//! budget in the rasterizer, and [`CACHE_CAPACITY`] cache entries. A cap that
//! is exceeded is an `Err`; nothing is truncated into plausible-looking data.
//!
//! # The compiled-in font (packet 50 §6.1)
//!
//! The kernel chrome cannot fetch a font — the boot smoke runs with no disk —
//! so a Latin-1 subset of DejaVu Sans is compiled in via `include_bytes!`
//! (`assets/DejaVuSans-latin1.ttf`, 14 KB, `U+0020-007E` + `U+00A0-00FF` plus a
//! few typographic marks, hinting and layout tables stripped). DejaVu is
//! licensed under the Bitstream Vera license; the full text ships beside the
//! asset in `assets/LICENSE-DejaVu.txt`.
//!
//! # Example
//!
//! ```
//! use fontkit::{GlyphBitmap, embedded_font};
//!
//! let font = embedded_font().expect("the compiled-in subset parses");
//! let mut glyph = GlyphBitmap::empty();
//! font.rasterize('A', 16, &mut glyph).expect("A rasterizes at 16px");
//! assert!(glyph.width > 0 && glyph.height > 0);
//! assert!(glyph.coverage.iter().any(|&value| value == 255), "A has solid ink");
//! ```

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

mod blend;
mod cache;
mod parse;
mod raster;

pub use blend::blend_over;
pub use cache::{CACHE_CAPACITY, GlyphCache};
pub use parse::{Font, FontError};

/// Widest glyph bitmap the rasterizer will produce, in pixels.
pub const MAX_GLYPH_WIDTH: usize = 40;
/// Tallest glyph bitmap the rasterizer will produce, in pixels.
pub const MAX_GLYPH_HEIGHT: usize = 40;
/// Size of one coverage buffer; rows are `MAX_GLYPH_WIDTH` apart.
pub const MAX_GLYPH_PIXELS: usize = MAX_GLYPH_WIDTH * MAX_GLYPH_HEIGHT;

/// Smallest em size the parser/rasterizer accept.
pub const MIN_PX: u8 = 8;
/// Largest em size the parser/rasterizer accept.
pub const MAX_PX: u8 = 32;

/// The bundled Latin-1 DejaVu Sans subset (see the crate documentation).
static EMBEDDED_TTF: &[u8] = include_bytes!("../assets/DejaVuSans-latin1.ttf");

/// Parse the compiled-in font. Failure is fail-closed (`Err`), never a
/// substituted or invented bitmap font.
pub fn embedded_font() -> Result<Font<'static>, FontError> {
    Font::parse(EMBEDDED_TTF)
}

/// The raw bundled font bytes (host tests mutate these for the fuzz target).
pub fn embedded_font_bytes() -> &'static [u8] {
    EMBEDDED_TTF
}

/// One rasterized glyph: device-space geometry plus 8-bit coverage.
///
/// `left` is the horizontal pen offset of the bitmap's first column, `top` is
/// the distance from the baseline up to the bitmap's first row, and
/// `advance_q6` is the advance in 26.6 fixed-point pixels (so a text run can
/// accumulate positions without rounding drift).
#[derive(Clone, Copy)]
pub struct GlyphBitmap {
    pub width: u8,
    pub height: u8,
    pub left: i16,
    pub top: i16,
    pub advance_q6: i32,
    /// Row-major coverage, `MAX_GLYPH_WIDTH` pixels per row.
    pub coverage: [u8; MAX_GLYPH_PIXELS],
}

impl GlyphBitmap {
    /// An empty bitmap: no ink, no coverage.
    pub const fn empty() -> Self {
        Self {
            width: 0,
            height: 0,
            left: 0,
            top: 0,
            advance_q6: 0,
            coverage: [0; MAX_GLYPH_PIXELS],
        }
    }

    /// Clear to an empty glyph with `advance_q6` (spaces and control glyphs).
    pub(crate) fn reset(&mut self, advance_q6: i32) {
        *self = Self {
            advance_q6,
            ..Self::empty()
        };
    }

    pub(crate) fn set_geometry(&mut self, width: u8, height: u8, left: i16, top: i16) {
        self.width = width;
        self.height = height;
        self.left = left;
        self.top = top;
    }

    /// Ink coverage of one pixel, `0` (background) to `255` (solid); `0` for
    /// any coordinate outside the bitmap.
    pub const fn coverage_at(&self, x: usize, y: usize) -> u8 {
        if x >= self.width as usize || y >= self.height as usize {
            return 0;
        }
        self.coverage[y * MAX_GLYPH_WIDTH + x]
    }
}

impl core::fmt::Debug for GlyphBitmap {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GlyphBitmap")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("left", &self.left)
            .field("top", &self.top)
            .field("advance_q6", &self.advance_q6)
            .finish_non_exhaustive()
    }
}
