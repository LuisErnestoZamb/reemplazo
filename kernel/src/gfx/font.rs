//! Bitmap glyph rendering over the checked 2D surface.

use font8x8::UnicodeFonts;

use super::psf::PsfFont;
use super::surface::{Color, Surface};

/// Hard bound for one text call. Window titles and terminal lines are much
/// shorter; a corrupt length can therefore never turn rendering into an
/// unbounded walk over a string.
pub const MAX_TEXT_CHARS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    X1,
    X2,
}

impl Scale {
    pub const fn factor(self) -> u32 {
        match self {
            Self::X1 => 1,
            Self::X2 => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextStyle {
    pub fg: Color,
    pub bg: Color,
    pub scale: Scale,
}

/// Common renderer for the built-in 8x8 font and a validated PSF v2 font.
#[derive(Debug, Clone, Copy)]
pub enum BitmapFont<'a> {
    Builtin8x8,
    Psf(PsfFont<'a>),
}

const PSF_PROBE_BYTES: usize = 32 + 128 * 8;

/// A tiny valid PSF v2 image used by the WM's real renderer. All 128 ASCII
/// glyph slots exist; space and most glyphs are blank, while `?` has the eight
/// rows below. The normal UI uses the complete `font8x8` font above.
const fn make_psf_probe() -> [u8; PSF_PROBE_BYTES] {
    let mut bytes = [0; PSF_PROBE_BYTES];
    // magic 0x864ab572, version 0, header size 32, flags 0.
    bytes[0] = 0x72;
    bytes[1] = 0xB5;
    bytes[2] = 0x4A;
    bytes[3] = 0x86;
    bytes[8] = 32;
    bytes[16] = 128; // glyph count
    bytes[20] = 8; // bytes per glyph
    bytes[24] = 8; // height
    bytes[28] = 8; // width
    let question = 32 + (b'?' as usize) * 8;
    let rows = [0x3C, 0x42, 0x02, 0x04, 0x08, 0x00, 0x08, 0x00];
    let mut row = 0;
    while row < rows.len() {
        bytes[question + row] = rows[row];
        row += 1;
    }
    bytes
}

static PSF_PROBE: [u8; PSF_PROBE_BYTES] = make_psf_probe();

/// Parse and return the real PSF probe font. Failure is fail-closed (`None`),
/// never a fallback to invented glyph data.
pub fn psf_probe_font() -> Option<BitmapFont<'static>> {
    let font = PsfFont::parse(&PSF_PROBE).ok()?;
    if font.glyph_count() < 128 {
        return None;
    }
    Some(BitmapFont::Psf(font))
}

impl BitmapFont<'_> {
    pub const fn width(&self) -> u8 {
        match self {
            Self::Builtin8x8 => 8,
            Self::Psf(font) => font.width(),
        }
    }

    pub const fn height(&self) -> u8 {
        match self {
            Self::Builtin8x8 => 8,
            Self::Psf(font) => font.height(),
        }
    }

    /// One glyph row, normalized so bit 7 is the leftmost pixel.
    fn row_msb(&self, ascii: u8, row: u8) -> u8 {
        match self {
            Self::Builtin8x8 => {
                let glyph = font8x8::BASIC_FONTS
                    .get(char::from(ascii))
                    .unwrap_or([0; 8]);
                glyph
                    .get(usize::from(row))
                    .copied()
                    .unwrap_or(0)
                    // font8x8 uses bit 0 for the leftmost column.
                    .reverse_bits()
            }
            Self::Psf(font) => font.glyph_row_msb(ascii, row).unwrap_or(0),
        }
    }

    /// Draw one codepoint with opaque foreground/background. Unsupported or
    /// control codepoints become `?`; no font lookup can index out of bounds.
    pub fn draw_char(
        &self,
        surface: &mut Surface<'_>,
        x: i32,
        y: i32,
        codepoint: char,
        style: TextStyle,
    ) {
        let ascii = if codepoint.is_ascii() && !codepoint.is_ascii_control() {
            codepoint as u8
        } else {
            b'?'
        };
        let factor = style.scale.factor();
        let glyph_width = u32::from(self.width());
        for row in 0..self.height() {
            let bits = self.row_msb(ascii, row);
            for col in 0..glyph_width {
                let color = if bits & (0x80 >> col) != 0 {
                    style.fg
                } else {
                    style.bg
                };
                let px = x.saturating_add((col * factor) as i32);
                let py = y.saturating_add((u32::from(row) * factor) as i32);
                surface.fill_rect(super::surface::Rect::new(px, py, factor, factor), color);
            }
        }
    }

    /// Draw at most [`MAX_TEXT_CHARS`] codepoints on one baseline. Newlines
    /// are deliberately not interpreted here; the terminal client owns line
    /// breaking and scrolling.
    pub fn draw_text(
        &self,
        surface: &mut Surface<'_>,
        x: i32,
        y: i32,
        text: &str,
        style: TextStyle,
    ) {
        let advance = (u32::from(self.width()) * style.scale.factor()) as i32;
        for (index, codepoint) in text.chars().take(MAX_TEXT_CHARS).enumerate() {
            let offset = i32::try_from(index)
                .unwrap_or(MAX_TEXT_CHARS as i32)
                .saturating_mul(advance);
            self.draw_char(surface, x.saturating_add(offset), y, codepoint, style);
        }
    }
}
