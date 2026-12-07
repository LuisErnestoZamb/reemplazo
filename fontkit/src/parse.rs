//! Bounded TrueType (`glyf`) parser: table directory, metrics, `cmap` format 4
//! and glyph outlines. No allocation, no `unsafe`, no panics on hostile input.
//!
//! Only the subset the renderer actually consumes is accepted, and every table
//! offset and length is checked against the slice that contains it **before**
//! any read (the `kernel/src/gfx/psf.rs` precedent). Anything outside the
//! subset — CFF outlines, scaled composite components, formats other than a
//! Unicode `cmap` format 4 — is a refusal, never an invented glyph.

use crate::raster::{self, Outline, Pt};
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
    /// An outline point, delta or composite offset leaves the `i16` range.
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

/// A validated Unicode `cmap` format 4 subtable (BMP only).
#[derive(Debug, Clone, Copy)]
struct Cmap4<'a> {
    sub: &'a [u8],
    segments: u16,
}

impl Cmap4<'_> {
    /// Map one BMP codepoint to a glyph id. Everything out of range is `None`.
    fn lookup(&self, code: u16) -> Result<Option<u16>, FontError> {
        let segments = self.segments;
        if segments == 0 {
            return Ok(None);
        }
        let end_codes = 14usize;
        let start_codes = 16 + 2 * usize::from(segments);
        let deltas = 16 + 4 * usize::from(segments);
        let ranges = 16 + 6 * usize::from(segments);

        // First segment whose endCode is >= code (binary search).
        let (mut low, mut high) = (0u16, segments - 1);
        while low < high {
            let mid = low + (high - low) / 2;
            if u16_at(self.sub, end_codes + 2 * usize::from(mid))? < code {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let segment = low;
        if code > u16_at(self.sub, end_codes + 2 * usize::from(segment))? {
            return Ok(None);
        }
        let start = u16_at(self.sub, start_codes + 2 * usize::from(segment))?;
        if code < start {
            return Ok(None);
        }
        let delta = i32::from(i16_at(self.sub, deltas + 2 * usize::from(segment))?);
        let range = u16_at(self.sub, ranges + 2 * usize::from(segment))?;
        let glyph = if range == 0 {
            (i32::from(code) + delta) & 0xFFFF
        } else {
            let address = (ranges + 2 * usize::from(segment)) as i64
                + i64::from(range)
                + 2 * i64::from(code - start);
            if address + 2 > self.sub.len() as i64 {
                return Err(FontError::BadCmap);
            }
            let raw = u16_at(self.sub, address as usize)?;
            if raw == 0 {
                0
            } else {
                (i32::from(raw) + delta) & 0xFFFF
            }
        };
        if glyph == 0 {
            Ok(None)
        } else {
            Ok(Some(glyph as u16))
        }
    }
}

fn parse_format4(sub: &[u8]) -> Result<Cmap4<'_>, FontError> {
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
    Ok(Cmap4 {
        sub: &sub[..length],
        segments,
    })
}

fn parse_cmap(table: &[u8]) -> Result<Cmap4<'_>, FontError> {
    if u16_at(table, 0)? != 0 {
        return Err(FontError::BadCmap);
    }
    let records = usize::from(u16_at(table, 2)?);
    if records == 0 || records > MAX_CMAP_RECORDS {
        return Err(FontError::BadCmap);
    }
    let mut best: Option<(u8, Cmap4<'_>)> = None;
    for index in 0..records {
        let record = 4 + index * 8;
        let platform = u16_at(table, record)?;
        let encoding = u16_at(table, record + 2)?;
        let offset = u32_at(table, record + 4)? as usize;
        let sub = table.get(offset..).ok_or(FontError::BadCmap)?;
        if u16_at(sub, 0)? != 4 {
            continue;
        }
        let format = parse_format4(sub)?;
        // Windows Unicode BMP (3/1) is the canonical table; Unicode (0/x) is
        // the accepted alternative.
        let rank = match (platform, encoding) {
            (3, 1) => 3,
            (0, _) => 2,
            (3, 0) => 1,
            _ => 0,
        };
        if best.as_ref().is_none_or(|(current, _)| rank > *current) {
            best = Some((rank, format));
        }
    }
    best.map(|(_, format)| format)
        .ok_or(FontError::UnsupportedCmap)
}

/// A validated font borrowing the caller's bytes.
#[derive(Debug, Clone, Copy)]
pub struct Font<'a> {
    hhea: &'a [u8],
    hmtx: &'a [u8],
    loca: &'a [u8],
    glyf: &'a [u8],
    cmap: Cmap4<'a>,
    units_per_em: u16,
    long_loca: bool,
    num_glyphs: u16,
    num_hmetrics: u16,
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
        let ascender = i16_at(hhea, 4)?;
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

        let cmap = parse_cmap(cmap)?;

        Ok(Self {
            hhea,
            hmtx,
            loca,
            glyf,
            cmap,
            units_per_em,
            long_loca,
            num_glyphs,
            num_hmetrics,
            ascender,
        })
    }

    pub const fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    pub const fn glyph_count(&self) -> u16 {
        self.num_glyphs
    }

    /// The glyph id a codepoint maps to, if the `cmap` covers it.
    pub fn glyph_index(&self, codepoint: char) -> Option<u16> {
        let code = u32::from(codepoint);
        if code > 0xFFFF {
            return None;
        }
        let glyph = self.cmap.lookup(code as u16).ok().flatten()?;
        (glyph < self.num_glyphs).then_some(glyph)
    }

    /// Horizontal advance of one glyph in font units.
    pub fn advance_units(&self, glyph: u16) -> u16 {
        let last = usize::from(self.num_hmetrics - 1);
        let index = usize::from(glyph).min(last);
        u16_at(self.hmtx, index * 4).unwrap_or(0)
    }

    fn advance_q6_glyph(&self, glyph: u16, px: u8) -> i32 {
        let units = i64::from(self.advance_units(glyph));
        ((units * i64::from(px)) << 6)
            .checked_div(i64::from(self.units_per_em))
            .unwrap_or(0) as i32
    }

    /// Horizontal advance of a codepoint in 26.6 fixed-point pixels, using the
    /// same `?` fallback as [`Self::rasterize`].
    pub fn advance_q6(&self, codepoint: char, px: u8) -> i32 {
        match self
            .glyph_index(codepoint)
            .or_else(|| self.glyph_index('?'))
        {
            Some(glyph) => self.advance_q6_glyph(glyph, px),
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

    fn decode_glyph(
        &self,
        glyph: u16,
        dx: i32,
        dy: i32,
        depth: u8,
        outline: &mut Outline,
    ) -> Result<(), FontError> {
        let (start, end) = self.glyph_range(glyph)?;
        if start == end {
            return Ok(());
        }
        if end - start < 10 {
            return Err(FontError::BadGlyph);
        }
        let contours = i16_at(self.glyf, start)?;
        if contours > 0 {
            self.decode_simple(start, end, contours as usize, dx, dy, outline)
        } else if contours < 0 {
            self.decode_composite(start, end, dx, dy, depth, outline)
        } else {
            Ok(())
        }
    }

    fn decode_simple(
        &self,
        start: usize,
        end: usize,
        contours: usize,
        dx: i32,
        dy: i32,
        outline: &mut Outline,
    ) -> Result<(), FontError> {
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

        let mut xs = [0i16; raster::MAX_POINTS];
        let mut ys = [0i16; raster::MAX_POINTS];
        let mut accumulator = 0i32;
        for index in 0..points {
            let flag = flags[index];
            if flag & 0x02 != 0 {
                let delta = i32::from(u8_at(glyph, at)?);
                at += 1;
                accumulator += if flag & 0x10 != 0 { delta } else { -delta };
            } else if flag & 0x10 == 0 {
                accumulator += i32::from(i16_at(glyph, at)?);
                at += 2;
            }
            xs[index] = i16::try_from(accumulator).map_err(|_| FontError::BadOutline)?;
        }
        accumulator = 0;
        for index in 0..points {
            let flag = flags[index];
            if flag & 0x04 != 0 {
                let delta = i32::from(u8_at(glyph, at)?);
                at += 1;
                accumulator += if flag & 0x20 != 0 { delta } else { -delta };
            } else if flag & 0x20 == 0 {
                accumulator += i32::from(i16_at(glyph, at)?);
                at += 2;
            }
            ys[index] = i16::try_from(accumulator).map_err(|_| FontError::BadOutline)?;
        }

        let mut first = 0usize;
        for &end in ends.iter().take(contours) {
            let last = usize::from(end);
            let count = last - first + 1;
            if count > raster::MAX_CONTOUR_POINTS {
                return Err(FontError::TooManyPoints);
            }
            let mut points_buffer = [Pt::default(); raster::MAX_CONTOUR_POINTS];
            let mut on_curve = [false; raster::MAX_CONTOUR_POINTS];
            for offset in 0..count {
                let source = first + offset;
                let x = i32::from(xs[source])
                    .checked_add(dx)
                    .ok_or(FontError::BadOutline)?;
                let y = i32::from(ys[source])
                    .checked_add(dy)
                    .ok_or(FontError::BadOutline)?;
                points_buffer[offset] = Pt {
                    x: i16::try_from(x).map_err(|_| FontError::BadOutline)?,
                    y: i16::try_from(y).map_err(|_| FontError::BadOutline)?,
                };
                on_curve[offset] = flags[source] & 0x01 != 0;
            }
            outline.push_contour(&points_buffer[..count], &on_curve[..count])?;
            first = last + 1;
        }
        Ok(())
    }

    fn decode_composite(
        &self,
        start: usize,
        end: usize,
        dx: i32,
        dy: i32,
        depth: u8,
        outline: &mut Outline,
    ) -> Result<(), FontError> {
        if depth >= MAX_COMPOSITE_DEPTH {
            return Err(FontError::UnsupportedCompound);
        }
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
            let (arg_x, arg_y) = if flags & ARG_1_AND_2_ARE_WORDS != 0 {
                let x = i32::from(i16_at(glyph, at)?);
                let y = i32::from(i16_at(glyph, at + 2)?);
                at += 4;
                (x, y)
            } else {
                let x = i32::from(u8_at(glyph, at)? as i8);
                let y = i32::from(u8_at(glyph, at + 1)? as i8);
                at += 2;
                (x, y)
            };
            if flags & ARGS_ARE_XY_VALUES == 0 {
                return Err(FontError::UnsupportedCompound);
            }
            if flags & (WE_HAVE_A_SCALE | WE_HAVE_AN_X_AND_Y_SCALE | WE_HAVE_A_TWO_BY_TWO) != 0 {
                return Err(FontError::UnsupportedCompound);
            }
            self.decode_glyph(
                component,
                dx.checked_add(arg_x).ok_or(FontError::BadOutline)?,
                dy.checked_add(arg_y).ok_or(FontError::BadOutline)?,
                depth + 1,
                outline,
            )?;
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
        let resolved = if codepoint.is_control() {
            None
        } else {
            self.glyph_index(codepoint)
        };
        let glyph = resolved
            .or_else(|| self.glyph_index('?'))
            .ok_or(FontError::MissingGlyph)?;
        let advance = self.advance_q6_glyph(glyph, px);
        let (start, end) = self.glyph_range(glyph)?;
        if start == end {
            out.reset(advance);
            return Ok(());
        }
        let bbox = self.bbox(glyph)?;
        let mut outline = Outline::new();
        self.decode_glyph(glyph, 0, 0, 0, &mut outline)?;
        raster::rasterize(&outline, bbox, self.units_per_em, px, advance, out)
    }
}
