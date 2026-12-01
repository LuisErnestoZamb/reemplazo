//! Bounded PSF v2 bitmap-font parser (no allocation, no unsafe code).
//!
//! Only the format subset the renderer can actually draw is accepted: 8-pixel
//! wide glyphs, 1..=32 rows, 128..=512 glyphs and one byte per glyph row.
//! ASCII codepoints map directly to glyphs 0..=127; a trailing Unicode table
//! is permitted but is not needed for that mapping and is never traversed.

const PSF2_MAGIC: u32 = 0x864A_B572;
const HEADER_SIZE: usize = 32;
const MAX_HEADER_SIZE: usize = 64;
const MAX_GLYPHS: usize = 512;
const MAX_HEIGHT: usize = 32;
const PSF2_HAS_UNICODE_TABLE: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsfError {
    TruncatedHeader,
    BadMagic,
    UnsupportedVersion,
    InvalidHeaderSize,
    UnknownFlags,
    MissingAsciiGlyphs,
    TooManyGlyphs,
    UnsupportedWidth,
    UnsupportedHeight,
    GlyphSizeMismatch,
    GlyphBytesOverflow,
    TruncatedGlyphs,
}

/// A validated borrowed PSF v2 font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsfFont<'a> {
    glyphs: &'a [u8],
    count: u16,
    height: u8,
}

fn u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(raw))
}

impl<'a> PsfFont<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, PsfError> {
        if bytes.len() < HEADER_SIZE {
            return Err(PsfError::TruncatedHeader);
        }
        if u32_le(bytes, 0) != Some(PSF2_MAGIC) {
            return Err(PsfError::BadMagic);
        }
        if u32_le(bytes, 4) != Some(0) {
            return Err(PsfError::UnsupportedVersion);
        }
        let header_size = u32_le(bytes, 8).ok_or(PsfError::TruncatedHeader)? as usize;
        if !(HEADER_SIZE..=MAX_HEADER_SIZE).contains(&header_size) || header_size > bytes.len() {
            return Err(PsfError::InvalidHeaderSize);
        }
        let flags = u32_le(bytes, 12).ok_or(PsfError::TruncatedHeader)?;
        if flags & !PSF2_HAS_UNICODE_TABLE != 0 {
            return Err(PsfError::UnknownFlags);
        }
        let count = u32_le(bytes, 16).ok_or(PsfError::TruncatedHeader)? as usize;
        if count < 128 {
            return Err(PsfError::MissingAsciiGlyphs);
        }
        if count > MAX_GLYPHS {
            return Err(PsfError::TooManyGlyphs);
        }
        let glyph_size = u32_le(bytes, 20).ok_or(PsfError::TruncatedHeader)? as usize;
        let height = u32_le(bytes, 24).ok_or(PsfError::TruncatedHeader)? as usize;
        let width = u32_le(bytes, 28).ok_or(PsfError::TruncatedHeader)? as usize;
        if width != 8 {
            return Err(PsfError::UnsupportedWidth);
        }
        if !(1..=MAX_HEIGHT).contains(&height) {
            return Err(PsfError::UnsupportedHeight);
        }
        // For eight columns each row is exactly one byte. Checking this also
        // rejects fonts whose declared glyph size would make row indexing
        // ambiguous even if the total allocation happens to fit.
        if glyph_size != height {
            return Err(PsfError::GlyphSizeMismatch);
        }
        let glyph_bytes = count
            .checked_mul(glyph_size)
            .ok_or(PsfError::GlyphBytesOverflow)?;
        let glyph_end = header_size
            .checked_add(glyph_bytes)
            .ok_or(PsfError::GlyphBytesOverflow)?;
        let glyphs = bytes
            .get(header_size..glyph_end)
            .ok_or(PsfError::TruncatedGlyphs)?;
        Ok(Self {
            glyphs,
            count: count as u16,
            height: height as u8,
        })
    }

    pub const fn width(&self) -> u8 {
        8
    }

    pub const fn height(&self) -> u8 {
        self.height
    }

    pub const fn glyph_count(&self) -> u16 {
        self.count
    }

    /// Return one row with the leftmost pixel in bit 7. Non-ASCII codepoints
    /// and out-of-range rows return `None`; callers substitute `?` or skip.
    pub fn glyph_row_msb(&self, ascii: u8, row: u8) -> Option<u8> {
        if ascii >= 128 || row >= self.height {
            return None;
        }
        let glyph = usize::from(ascii)
            .checked_mul(usize::from(self.height))?
            .checked_add(usize::from(row))?;
        self.glyphs.get(glyph).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font_bytes(count: u32, height: u32, width: u32, glyph_size: u32) -> [u8; 32 + 512 * 32] {
        let mut bytes = [0; 32 + 512 * 32];
        bytes[0..4].copy_from_slice(&PSF2_MAGIC.to_le_bytes());
        bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&32u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&0u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&count.to_le_bytes());
        bytes[20..24].copy_from_slice(&glyph_size.to_le_bytes());
        bytes[24..28].copy_from_slice(&height.to_le_bytes());
        bytes[28..32].copy_from_slice(&width.to_le_bytes());
        bytes
    }

    fn valid() -> [u8; 32 + 512 * 32] {
        let mut bytes = font_bytes(128, 8, 8, 8);
        // ASCII 'A', row zero: one pixel at each edge.
        bytes[32 + 65 * 8] = 0x81;
        bytes
    }

    #[test]
    fn valid_font_has_ascii_coverage_and_msb_rows() {
        let bytes = valid();
        let len = 32 + 128 * 8;
        let font = PsfFont::parse(&bytes[..len]).expect("valid PSF");
        assert_eq!(font.glyph_count(), 128);
        assert_eq!(font.width(), 8);
        assert_eq!(font.height(), 8);
        assert_eq!(font.glyph_row_msb(b'A', 0), Some(0x81));
        assert_eq!(font.glyph_row_msb(128, 0), None);
        assert_eq!(font.glyph_row_msb(b'A', 8), None);
    }

    #[test]
    fn hostile_headers_are_refused() {
        assert_eq!(PsfFont::parse(&[0; 23]), Err(PsfError::TruncatedHeader));
        let mut bytes = valid();
        bytes[0] = 0;
        assert_eq!(PsfFont::parse(&bytes[..]), Err(PsfError::BadMagic));
        let mut bytes = valid();
        bytes[4] = 1;
        assert_eq!(
            PsfFont::parse(&bytes[..]),
            Err(PsfError::UnsupportedVersion)
        );
        let mut bytes = valid();
        bytes[8..12].copy_from_slice(&23u32.to_le_bytes());
        assert_eq!(PsfFont::parse(&bytes[..]), Err(PsfError::InvalidHeaderSize));
        let mut bytes = valid();
        bytes[12..16].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(PsfFont::parse(&bytes[..]), Err(PsfError::UnknownFlags));
    }

    #[test]
    fn hostile_dimensions_and_counts_are_refused() {
        for (count, height, width, size, expected) in [
            (127, 8, 8, 8, PsfError::MissingAsciiGlyphs),
            (513, 8, 8, 8, PsfError::TooManyGlyphs),
            (128, 0, 8, 0, PsfError::UnsupportedHeight),
            (128, 33, 8, 33, PsfError::UnsupportedHeight),
            (128, 8, 9, 16, PsfError::UnsupportedWidth),
            (128, 8, 8, 7, PsfError::GlyphSizeMismatch),
        ] {
            let bytes = font_bytes(count, height, width, size);
            assert_eq!(PsfFont::parse(&bytes[..]), Err(expected));
        }
    }

    #[test]
    fn truncated_glyph_data_is_refused_and_trailing_unicode_is_ignored() {
        let bytes = valid();
        assert_eq!(
            PsfFont::parse(&bytes[..32 + 128 * 8 - 1]),
            Err(PsfError::TruncatedGlyphs)
        );
        let bytes = valid();
        let font = PsfFont::parse(&bytes[..32 + 128 * 8 + 4]).expect("trailing table is allowed");
        assert_eq!(font.glyph_row_msb(b'A', 0), Some(0x81));
    }
}
