//! The bounded structural gate plus the `ttf-parser`-backed glyph semantics.
//!
//! Two layers, both fail-closed:
//!
//! * the **gate** walks the `sfnt` table directory and every table the
//!   renderer consumes *before* any semantic read (the `kernel/src/gfx/psf.rs`
//!   precedent). Anything outside the subset — CFF outlines, missing required
//!   tables, a `cmap` without a Unicode format 4 subtable, a hostile header
//!   field — is a refusal, never an invented glyph, and every refusal keeps
//!   its exact [`FontError`] variant.
//! * the **semantics** — `cmap` lookups, `hmtx` advances and the `glyf`
//!   outline decode — go through [`ttf_parser::Face`], whose output is then
//!   re-checked against this crate's caps ([`crate::MAX_GLYPH_WIDTH`] ×
//!   [`crate::MAX_GLYPH_HEIGHT`], [`raster::MAX_POINTS`],
//!   [`raster::MAX_CONTOURS`], the declared `glyf` bounding box).
//!
//! When `ttf-parser` *declines* a glyph (it collapses every malformed glyph
//! into one `None`), the bounded walker below names the refusal: it runs only
//! on refused input — or before outlining a composite, whose refusals
//! `ttf-parser` would happily accept — never on the happy path. That is what
//! keeps `Truncated`, `BadGlyph`, `TooManyPoints`, `TooManyContours` and
//! `UnsupportedCompound` exactly as specific as they were when this crate
//! decoded `glyf` by hand.

use crate::raster::{self, Outline};
use crate::{GlyphBitmap, MAX_PX, MIN_PX};

/// `sfnt` versions accepted: 1.0 (TrueType outlines) and Apple's `true`.
const SFNT_TRUETYPE: u32 = 0x0001_0000;
const SFNT_TRUE: u32 = 0x7472_7565;
/// `head.magicNumber`, required by the spec.
const HEAD_MAGIC: u32 = 0x5F0F_3CF5;
const MAX_TABLES: usize = 64;
const MAX_CMAP_RECORDS: usize = 32;
const MAX_COMPOSITE_DEPTH: u8 = 3;
const MAX_COMPONENTS: usize = 8;

const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
const ARGS_ARE_XY_VALUES: u16 = 0x0002;
const WE_HAVE_A_SCALE: u16 = 0x0008;
const MORE_COMPONENTS: u16 = 0x0020;
const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;

/// One structural refusal. Every variant is a specific, fail-closed reason:
/// the parser never falls back to a partial table, a clamped value or an
/// invented glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontError {
    /// A read would start or end outside the slice that contains it.
    Truncated,
    /// `sfnt` version is neither 1.0 nor Apple's `true` (e.g. CFF `OTTO`).
    UnsupportedVersion,
    /// `numTables` is zero, implausible, or the directory does not fit.
    BadTableDirectory,
    /// A table's `offset + length` leaves the font slice.
    TableOutOfBounds,
    /// One of `head`, `maxp`, `hhea`, `hmtx`, `loca`, `glyf`, `cmap` is absent.
    TableMissing,
    /// `head` is short, has the wrong magic, `unitsPerEm` or `loca` format.
    BadHead,
    /// `maxp` is short or declares no glyphs.
    BadMaxp,
    /// `hhea` is short or declares an impossible `numberOfHMetrics`.
    BadHhea,
    /// `hmtx` does not hold every declared metric record.
    BadHmtx,
    /// `loca` is short or holds a non-monotonic / out-of-`glyf` offset pair.
    BadLoca,
    /// No Unicode `cmap` format 4 subtable is present.
    UnsupportedCmap,
    /// A `cmap` header, segment array or glyph index array is inconsistent.
    BadCmap,
    /// A glyph id outside `maxp.numGlyphs`.
    GlyphOutOfRange,
    /// A `glyf` entry is too short or internally inconsistent.
    BadGlyph,
    /// An outline point, delta, composite offset or bitmap position leaves the
    /// `i16` range.
    BadOutline,
    /// The glyph exceeds the rasterizer's fixed point or contour budget.
    TooManyPoints,
    /// The glyph exceeds the rasterizer's contour budget.
    TooManyContours,
    /// A composite uses point matching or a scaled component.
    UnsupportedCompound,
    /// Curve flattening or one sub-scanline exceeded the fixed budget.
    OutlineTooComplex,
    /// The rasterized bitmap is larger than `MAX_GLYPH_WIDTH`/`_HEIGHT`.
    GlyphTooLarge,
    /// The requested em size is outside `MIN_PX..=MAX_PX`.
    SizeOutOfRange,
    /// The font covers neither the codepoint nor `?`.
    MissingGlyph,
}

fn u8_at(data: &[u8], at: usize) -> Result<u8, FontError> {
    data.get(at).copied().ok_or(FontError::Truncated)
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, FontError> {
    let end = at.checked_add(2).ok_or(FontError::Truncated)?;
    let bytes = data.get(at..end).ok_or(FontError::Truncated)?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn i16_at(data: &[u8], at: usize) -> Result<i16, FontError> {
    Ok(u16_at(data, at)? as i16)
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, FontError> {
    let end = at.checked_add(4).ok_or(FontError::Truncated)?;
    let bytes = data.get(at..end).ok_or(FontError::Truncated)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Validate the `cmap` table's structure: every format 4 subtable must be
/// internally consistent, whatever its platform. [`has_unicode_format4`] then
/// decides whether one of them serves the lookups.
fn validate_cmap(table: &[u8]) -> Result<(), FontError> {
    if u16_at(table, 0)? != 0 {
        return Err(FontError::BadCmap);
    }
    let records = usize::from(u16_at(table, 2)?);
    if records == 0 || records > MAX_CMAP_RECORDS {
        return Err(FontError::BadCmap);
    }
    for index in 0..records {
        let record = 4 + index * 8;
        let offset = u32_at(table, record + 4)? as usize;
        let sub = table.get(offset..).ok_or(FontError::BadCmap)?;
        if u16_at(sub, 0)? != 4 {
            continue;
        }
        let length = usize::from(u16_at(sub, 2)?);
        let segments_x2 = u16_at(sub, 6)?;
        if segments_x2 == 0 || !segments_x2.is_multiple_of(2) {
            return Err(FontError::BadCmap);
        }
        let segments = segments_x2 / 2;
        let needed = 16 + 8 * usize::from(segments);
        if length < needed || length > sub.len() {
            return Err(FontError::BadCmap);
        }
    }
    Ok(())
}

/// Whether the lookups can reach a format 4 subtable in a Unicode record:
/// platform 0, or Windows Unicode BMP (3/1).
///
/// `ttf-parser` answers, because its lookup skips every other record and stops
/// at the first subtable it cannot parse. A format 4 subtable it never reads
/// would leave a font that parses and maps nothing.
///
/// It reads the table and not a `Face`: keeping a `Face` alive in
/// [`Font::parse`] would add 1 KiB to that function's stack frame.
fn has_unicode_format4(table: &[u8]) -> bool {
    use ttf_parser::cmap::{Format, Table};
    Table::parse(table).is_some_and(|cmap| {
        cmap.subtables.into_iter().any(|subtable| {
            subtable.is_unicode()
                && matches!(subtable.format, Format::SegmentMappingToDeltaValues(_))
        })
    })
}

/// A `ttf-parser` failure mapped onto this crate's refusal taxonomy. After the
/// structural gate above these are unreachable — the mapping exists so the
/// second opinion can never surface as an unspecified error.
fn face_error(error: ttf_parser::FaceParsingError) -> FontError {
    use ttf_parser::FaceParsingError as Source;
    match error {
        Source::UnknownMagic => FontError::UnsupportedVersion,
        Source::NoHeadTable => FontError::BadHead,
        Source::NoHheaTable => FontError::BadHhea,
        Source::NoMaxpTable => FontError::BadMaxp,
        Source::MalformedFont => FontError::TableOutOfBounds,
        Source::FaceIndexOutOfBounds => FontError::BadTableDirectory,
    }
}

/// A validated font borrowing the caller's bytes.
///
/// The struct keeps only what the gate and the refusal walker read directly
/// (`loca`/`glyf` ranges, `hhea` metrics, the `head` values); every semantic
/// query builds a [`ttf_parser::Face`] over the same bytes on demand, so the
/// type stays `Copy` and allocation-free for its owner.
#[derive(Debug, Clone, Copy)]
pub struct Font<'a> {
    data: &'a [u8],
    hhea: &'a [u8],
    loca: &'a [u8],
    glyf: &'a [u8],
    units_per_em: u16,
    long_loca: bool,
    num_glyphs: u16,
    ascender: i16,
}

impl<'a> Font<'a> {
    /// Parse the subset. Every structural error is a distinct [`FontError`].
    pub fn parse(data: &'a [u8]) -> Result<Self, FontError> {
        let version = u32_at(data, 0)?;
        if version != SFNT_TRUETYPE && version != SFNT_TRUE {
            return Err(FontError::UnsupportedVersion);
        }
        let num_tables = usize::from(u16_at(data, 4)?);
        if num_tables == 0 || num_tables > MAX_TABLES {
            return Err(FontError::BadTableDirectory);
        }
        let directory_end = 12 + num_tables * 16;
        if directory_end > data.len() {
            return Err(FontError::Truncated);
        }

        let mut head = None;
        let mut maxp = None;
        let mut hhea = None;
        let mut hmtx = None;
        let mut loca = None;
        let mut glyf = None;
        let mut cmap = None;
        for index in 0..num_tables {
            let record = 12 + index * 16;
            let tag = data.get(record..record + 4).ok_or(FontError::Truncated)?;
            let offset = u32_at(data, record + 8)? as usize;
            let length = u32_at(data, record + 12)? as usize;
            let end = offset
                .checked_add(length)
                .ok_or(FontError::TableOutOfBounds)?;
            let table = data.get(offset..end).ok_or(FontError::TableOutOfBounds)?;
            match tag {
                b"head" => head = Some(table),
                b"maxp" => maxp = Some(table),
                b"hhea" => hhea = Some(table),
                b"hmtx" => hmtx = Some(table),
                b"loca" => loca = Some(table),
                b"glyf" => glyf = Some(table),
                b"cmap" => cmap = Some(table),
                _ => {}
            }
        }
        let missing = FontError::TableMissing;
        let head = head.ok_or(missing)?;
        let maxp = maxp.ok_or(missing)?;
        let hhea = hhea.ok_or(missing)?;
        let hmtx = hmtx.ok_or(missing)?;
        let loca = loca.ok_or(missing)?;
        let glyf = glyf.ok_or(missing)?;
        let cmap = cmap.ok_or(missing)?;

        if head.len() < 54 {
            return Err(FontError::BadHead);
        }
        if u32_at(head, 12)? != HEAD_MAGIC {
            return Err(FontError::BadHead);
        }
        let units_per_em = u16_at(head, 18)?;
        if !(16..=16384).contains(&units_per_em) {
            return Err(FontError::BadHead);
        }
        let long_loca = match i16_at(head, 50)? {
            0 => false,
            1 => true,
            _ => return Err(FontError::BadHead),
        };

        if maxp.len() < 6 {
            return Err(FontError::BadMaxp);
        }
        let num_glyphs = u16_at(maxp, 4)?;
        if num_glyphs == 0 {
            return Err(FontError::BadMaxp);
        }

        if hhea.len() < 36 {
            return Err(FontError::BadHhea);
        }
        let num_hmetrics = u16_at(hhea, 34)?;
        if num_hmetrics == 0 || num_hmetrics > num_glyphs {
            return Err(FontError::BadHhea);
        }
        if hmtx.len() < 4 * usize::from(num_hmetrics) {
            return Err(FontError::BadHmtx);
        }

        let loca_entry = if long_loca { 4 } else { 2 };
        let loca_needed = (usize::from(num_glyphs) + 1)
            .checked_mul(loca_entry)
            .ok_or(FontError::BadLoca)?;
        if loca.len() < loca_needed {
            return Err(FontError::BadLoca);
        }

        validate_cmap(cmap)?;
        if !has_unicode_format4(cmap) {
            return Err(FontError::UnsupportedCmap);
        }

        // Second opinion: `ttf-parser` must agree that the bytes are a face.
        // Its verdict is mapped, never surfaced raw.
        ttf_parser::Face::parse(data, 0).map_err(face_error)?;

        Ok(Self {
            data,
            hhea,
            loca,
            glyf,
            units_per_em,
            long_loca,
            num_glyphs,
            ascender: i16_at(hhea, 4)?,
        })
    }

    /// The `ttf-parser` face every semantic query goes through. Failure is
    /// fail-closed (`Err`): a caller never gets a half-parsed interpretation.
    fn face(&self) -> Result<ttf_parser::Face<'a>, FontError> {
        ttf_parser::Face::parse(self.data, 0).map_err(face_error)
    }

    pub const fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    pub const fn glyph_count(&self) -> u16 {
        self.num_glyphs
    }

    /// The glyph id a codepoint maps to, if the `cmap` covers it.
    pub fn glyph_index(&self, codepoint: char) -> Option<u16> {
        let face = self.face().ok()?;
        Self::glyph_index_with(&face, codepoint)
    }

    /// [`Self::glyph_index`] against an already-built face (one build per
    /// public call instead of one per fallback lookup).
    fn glyph_index_with(face: &ttf_parser::Face<'_>, codepoint: char) -> Option<u16> {
        if u32::from(codepoint) > 0xFFFF {
            return None;
        }
        // `ttf-parser` returns `None` (never `Some(0)`) for `.notdef`, which is
        // exactly this crate's "the cmap does not cover it" convention.
        let glyph = face.glyph_index(codepoint)?.0;
        (glyph < face.number_of_glyphs()).then_some(glyph)
    }

    /// Horizontal advance of one glyph in font units.
    pub fn advance_units(&self, glyph: u16) -> u16 {
        match self.face() {
            Ok(face) => Self::advance_units_with(&face, glyph),
            Err(_) => 0,
        }
    }

    fn advance_units_with(face: &ttf_parser::Face<'_>, glyph: u16) -> u16 {
        face.glyph_hor_advance(ttf_parser::GlyphId(glyph))
            .unwrap_or(0)
    }

    fn advance_q6_with(face: &ttf_parser::Face<'_>, glyph: u16, px: u8, upem: u16) -> i32 {
        let units = i64::from(Self::advance_units_with(face, glyph));
        ((units * i64::from(px)) << 6)
            .checked_div(i64::from(upem))
            .unwrap_or(0) as i32
    }

    /// Horizontal advance of a codepoint in 26.6 fixed-point pixels, using the
    /// same `?` fallback as [`Self::rasterize`].
    pub fn advance_q6(&self, codepoint: char, px: u8) -> i32 {
        let Ok(face) = self.face() else {
            return 0;
        };
        match Self::glyph_index_with(&face, codepoint)
            .or_else(|| Self::glyph_index_with(&face, '?'))
        {
            Some(glyph) => Self::advance_q6_with(&face, glyph, px, self.units_per_em),
            None => 0,
        }
    }

    /// Distance from the baseline to the top of the line, in pixels (rounded).
    pub fn ascent_px(&self, px: u8) -> i32 {
        (i32::from(self.ascender) * i32::from(px)) / i32::from(self.units_per_em)
    }

    /// Distance from the baseline to the bottom of the descenders, in pixels.
    ///
    /// `hhea.descender` is negative in every well-formed font; a positive value
    /// is clamped to zero rather than turned into a negative height.
    pub fn descent_px(&self, px: u8) -> i32 {
        let descent =
            (i32::from(self.hhea_descender()) * i32::from(px)) / i32::from(self.units_per_em);
        -descent.min(0)
    }

    fn hhea_descender(&self) -> i16 {
        i16_at(self.hhea, 6).unwrap_or(0)
    }

    fn glyph_range(&self, glyph: u16) -> Result<(usize, usize), FontError> {
        if glyph >= self.num_glyphs {
            return Err(FontError::GlyphOutOfRange);
        }
        let index = usize::from(glyph);
        let (start, end) = if self.long_loca {
            (
                u32_at(self.loca, index * 4)? as usize,
                u32_at(self.loca, index * 4 + 4)? as usize,
            )
        } else {
            (
                usize::from(u16_at(self.loca, index * 2)?) * 2,
                usize::from(u16_at(self.loca, index * 2 + 2)?) * 2,
            )
        };
        if start > end || end > self.glyf.len() {
            return Err(FontError::BadLoca);
        }
        Ok((start, end))
    }

    fn bbox(&self, glyph: u16) -> Result<(i16, i16, i16, i16), FontError> {
        let (start, _) = self.glyph_range(glyph)?;
        Ok((
            i16_at(self.glyf, start + 2)?,
            i16_at(self.glyf, start + 4)?,
            i16_at(self.glyf, start + 6)?,
            i16_at(self.glyf, start + 8)?,
        ))
    }

    /// Name the refusal for a glyph `ttf-parser` declined to outline — or
    /// validate a composite *before* outlining it, because `ttf-parser`
    /// accepts the scaled / point-matched / unbounded composites this crate
    /// refuses. Every check mirrors the decoder this crate used to own, in the
    /// same order, so the pinned variant for each hostile shape is unchanged.
    fn validate_glyph(&self, glyph: u16, depth: u8) -> Result<(), FontError> {
        let (start, end) = self.glyph_range(glyph)?;
        if start == end {
            return Ok(());
        }
        if end - start < 10 {
            return Err(FontError::BadGlyph);
        }
        let contours = i16_at(self.glyf, start)?;
        if contours > 0 {
            self.validate_simple(start, end, contours as usize)
        } else if contours < 0 {
            if depth >= MAX_COMPOSITE_DEPTH {
                return Err(FontError::UnsupportedCompound);
            }
            self.validate_composite(start, end, depth)
        } else {
            Ok(())
        }
    }

    /// The `glyf` structural walk for a simple glyph: bounds, monotonic
    /// `endPts`, the fixed point/contour budgets (on the stored points, never
    /// looser than [`raster::OutlineAdapter`]), the flag walk and both
    /// coordinate-delta walks. Nothing is clamped — a value that leaves its
    /// type is a refusal.
    fn validate_simple(&self, start: usize, end: usize, contours: usize) -> Result<(), FontError> {
        if contours > raster::MAX_CONTOURS {
            return Err(FontError::TooManyContours);
        }
        let glyph = self.glyf.get(start..end).ok_or(FontError::BadGlyph)?;
        let mut ends = [0u16; raster::MAX_CONTOURS];
        let mut at = 10usize;
        let mut previous = 0u16;
        for (index, slot) in ends.iter_mut().enumerate().take(contours) {
            let value = u16_at(glyph, at)?;
            at += 2;
            if index > 0 && value <= previous {
                return Err(FontError::BadGlyph);
            }
            *slot = value;
            previous = value;
        }
        let points = usize::from(ends[contours - 1]) + 1;
        if points > raster::MAX_POINTS {
            return Err(FontError::TooManyPoints);
        }
        let instructions = usize::from(u16_at(glyph, at)?);
        at = at
            .checked_add(2)
            .and_then(|next| next.checked_add(instructions))
            .ok_or(FontError::BadGlyph)?;

        let mut flags = [0u8; raster::MAX_POINTS];
        let mut read = 0usize;
        while read < points {
            let flag = u8_at(glyph, at)?;
            at += 1;
            flags[read] = flag;
            read += 1;
            if flag & 0x08 != 0 {
                let repeat = usize::from(u8_at(glyph, at)?);
                at += 1;
                if read + repeat > points {
                    return Err(FontError::BadGlyph);
                }
                for _ in 0..repeat {
                    flags[read] = flag;
                    read += 1;
                }
            }
        }

        let mut accumulator = 0i32;
        for &flag in flags.iter().take(points) {
            if flag & 0x02 != 0 {
                let delta = i32::from(u8_at(glyph, at)?);
                at += 1;
                accumulator += if flag & 0x10 != 0 { delta } else { -delta };
            } else if flag & 0x10 == 0 {
                accumulator += i32::from(i16_at(glyph, at)?);
                at += 2;
            }
            i16::try_from(accumulator).map_err(|_| FontError::BadOutline)?;
        }
        accumulator = 0;
        for &flag in flags.iter().take(points) {
            if flag & 0x04 != 0 {
                let delta = i32::from(u8_at(glyph, at)?);
                at += 1;
                accumulator += if flag & 0x20 != 0 { delta } else { -delta };
            } else if flag & 0x20 == 0 {
                accumulator += i32::from(i16_at(glyph, at)?);
                at += 2;
            }
            i16::try_from(accumulator).map_err(|_| FontError::BadOutline)?;
        }

        let mut first = 0usize;
        for &end in ends.iter().take(contours) {
            let last = usize::from(end);
            let count = last - first + 1;
            if count > raster::MAX_CONTOUR_POINTS {
                return Err(FontError::TooManyPoints);
            }
            first = last + 1;
        }
        Ok(())
    }

    /// The composite walk: component headers are validated (and refused) the
    /// same way the decoder did, then each component is validated one level
    /// deeper — bounded by [`MAX_COMPOSITE_DEPTH`] and [`MAX_COMPONENTS`].
    fn validate_composite(&self, start: usize, end: usize, depth: u8) -> Result<(), FontError> {
        let glyph = self.glyf.get(start..end).ok_or(FontError::BadGlyph)?;
        let mut at = 10usize;
        let mut components = 0usize;
        loop {
            if components == MAX_COMPONENTS {
                return Err(FontError::UnsupportedCompound);
            }
            let flags = u16_at(glyph, at)?;
            at += 2;
            let component = u16_at(glyph, at)?;
            at += 2;
            if flags & ARG_1_AND_2_ARE_WORDS != 0 {
                let _ = u16_at(glyph, at)?;
                let _ = u16_at(glyph, at + 2)?;
                at += 4;
            } else {
                let _ = u8_at(glyph, at)?;
                let _ = u8_at(glyph, at + 1)?;
                at += 2;
            }
            if flags & ARGS_ARE_XY_VALUES == 0 {
                return Err(FontError::UnsupportedCompound);
            }
            if flags & (WE_HAVE_A_SCALE | WE_HAVE_AN_X_AND_Y_SCALE | WE_HAVE_A_TWO_BY_TWO) != 0 {
                return Err(FontError::UnsupportedCompound);
            }
            self.validate_glyph(component, depth + 1)?;
            components += 1;
            if flags & MORE_COMPONENTS == 0 {
                break;
            }
        }
        Ok(())
    }

    /// Rasterize one codepoint at `px` em-height into `out`.
    ///
    /// A control codepoint or a codepoint the font does not cover draws the
    /// font's own `?` glyph; a font without `?` refuses. `MIN_PX..=MAX_PX` is
    /// the only size range the cache and the renderer allocate for.
    ///
    /// A refusal always leaves `out` **empty** (`width == height == 0`, zero
    /// advance, zeroed coverage): a caller that ignores the `Err` can never
    /// draw a partially-rasterized glyph.
    pub fn rasterize(
        &self,
        codepoint: char,
        px: u8,
        out: &mut GlyphBitmap,
    ) -> Result<(), FontError> {
        let outcome = self.rasterize_into(codepoint, px, out);
        if outcome.is_err() {
            out.reset(0);
        }
        outcome
    }

    fn rasterize_into(
        &self,
        codepoint: char,
        px: u8,
        out: &mut GlyphBitmap,
    ) -> Result<(), FontError> {
        if !(MIN_PX..=MAX_PX).contains(&px) {
            return Err(FontError::SizeOutOfRange);
        }
        let face = self.face()?;
        let resolved = if codepoint.is_control() {
            None
        } else {
            Self::glyph_index_with(&face, codepoint)
        };
        let glyph = resolved
            .or_else(|| Self::glyph_index_with(&face, '?'))
            .ok_or(FontError::MissingGlyph)?;
        let advance = Self::advance_q6_with(&face, glyph, px, self.units_per_em);
        let (start, end) = self.glyph_range(glyph)?;
        if start == end {
            out.reset(advance);
            return Ok(());
        }
        if end - start < 10 {
            return Err(FontError::BadGlyph);
        }
        let contours = i16_at(self.glyf, start)?;
        if contours == 0 {
            out.reset(advance);
            return Ok(());
        }
        let bbox = self.bbox(glyph)?;
        if contours > raster::MAX_CONTOURS as i16 {
            return Err(FontError::TooManyContours);
        }
        if contours < 0 {
            // `ttf-parser` would happily apply a scale or a point match; the
            // subset refuses both, so the composite is validated first.
            self.validate_composite(start, end, 0)?;
        }

        let mut outline = Outline::new();
        let mut adapter = raster::OutlineAdapter::new(&mut outline);
        let outlined = face.outline_glyph(ttf_parser::GlyphId(glyph), &mut adapter);
        adapter.finish()?;
        if outlined.is_none() {
            // `ttf-parser` collapses "malformed" and "nothing to draw" into
            // one `None`. The walker names a malformed glyph's refusal; a
            // glyph it validates is genuinely empty (blank ink, real advance).
            self.validate_glyph(glyph, 0)?;
            out.reset(advance);
            return Ok(());
        }
        raster::rasterize(&outline, bbox, self.units_per_em, px, advance, out)
    }
}
