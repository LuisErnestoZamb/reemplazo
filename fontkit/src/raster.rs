//! Fixed-capacity outline storage and the software antialiased rasterizer.
//!
//! Every stage is bounded and allocation-free so the same code can run in
//! ring 0:
//!
//! * a glyph contributes at most [`MAX_POINTS`] points and [`MAX_CONTOURS`]
//!   contours (composite glyphs included, bounded by the caller's recursion),
//! * curve flattening emits at most [`MAX_SEGMENTS`] line segments (the
//!   subdivision count is derived from the segment length, so it is bounded by
//!   the pixel size, never by the input),
//! * one sub-scanline accepts at most [`MAX_CROSSINGS`] edge crossings,
//! * coverage is accumulated in a `[u32; MAX_GLYPH_WIDTH]` row buffer and
//!   written into the caller's [`GlyphBitmap`].
//!
//! No loop is unbounded: every `while`/`for` is bounded by one of those caps or
//! by the bitmap dimensions, which are themselves capped. A refusal is always
//! an `Err`, never a partially-filled glyph the caller could mistake for data.

use crate::{FontError, GlyphBitmap, MAX_GLYPH_HEIGHT, MAX_GLYPH_PIXELS, MAX_GLYPH_WIDTH};

/// Most points one glyph (composite components included) may contribute.
///
/// `parse::validate_simple` applies this cap and [`MAX_CONTOUR_POINTS`] to the
/// points the `glyf` table stores. [`OutlineAdapter`] applies them to the points
/// it keeps, which are never more, so it can accept a glyph slightly over them.
pub(crate) const MAX_POINTS: usize = 192;
/// Most contours one glyph may have.
pub(crate) const MAX_CONTOURS: usize = 32;
/// Most points in one contour (the parser refuses larger contours).
pub(crate) const MAX_CONTOUR_POINTS: usize = 96;
/// Most flattened line segments after quadratic subdivision.
pub(crate) const MAX_SEGMENTS: usize = 192;
/// Most edge crossings accepted on one sub-scanline.
const MAX_CROSSINGS: usize = 48;
/// Points [`OutlineAdapter`] can hold beyond [`MAX_CONTOUR_POINTS`] while a
/// contour is open: the implied start and the closing point, both removed
/// when the contour ends.
const OPEN_CONTOUR_SLACK: usize = 2;
/// Vertical subsamples per pixel row. Horizontal coverage is exact.
pub(crate) const SUBSAMPLES: i32 = 8;

/// One decoded point in font units (`i16`, as the `glyf` deltas are).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Pt {
    pub x: i16,
    pub y: i16,
}

/// A glyph's decoded, still-unflattened outline.
pub(crate) struct Outline {
    points: [Pt; MAX_POINTS],
    on_curve: [bool; MAX_POINTS],
    ends: [u16; MAX_CONTOURS],
    point_len: usize,
    contour_len: usize,
}

impl Outline {
    pub(crate) const fn new() -> Self {
        Self {
            points: [Pt { x: 0, y: 0 }; MAX_POINTS],
            on_curve: [false; MAX_POINTS],
            ends: [0; MAX_CONTOURS],
            point_len: 0,
            contour_len: 0,
        }
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.point_len == 0
    }

    /// Every decoded point, in path order.
    pub(crate) fn points(&self) -> &[Pt] {
        &self.points[..self.point_len]
    }

    /// Append one contour. `points` and `on_curve` must describe the same
    /// points in path order; the contour ends at the last appended point.
    pub(crate) fn push_contour(
        &mut self,
        points: &[Pt],
        on_curve: &[bool],
    ) -> Result<(), FontError> {
        if points.len() != on_curve.len() {
            return Err(FontError::BadOutline);
        }
        if points.is_empty() {
            return Ok(());
        }
        if self.contour_len == MAX_CONTOURS {
            return Err(FontError::TooManyContours);
        }
        let end = self
            .point_len
            .checked_add(points.len())
            .ok_or(FontError::TooManyPoints)?;
        if end > MAX_POINTS {
            return Err(FontError::TooManyPoints);
        }
        self.points[self.point_len..end].copy_from_slice(points);
        self.on_curve[self.point_len..end].copy_from_slice(on_curve);
        self.point_len = end;
        self.ends[self.contour_len] = (end - 1) as u16;
        self.contour_len += 1;
        Ok(())
    }
}

/// Feeds [`ttf_parser::OutlineBuilder`] into a bounded [`Outline`].
///
/// `ttf-parser` streams a glyph as path commands (`move_to`/`line_to`/
/// `quad_to`/`close`); the adapter reassembles them into the fixed-capacity
/// point/flag/ends representation the scanline rasterizer consumes, applying
/// this crate's budgets on the way:
///
/// * at most [`MAX_CONTOURS`] contours and [`MAX_CONTOUR_POINTS`] points in
///   one contour (each violation is a `TooManyContours`/`TooManyPoints`
///   refusal, never a truncated outline),
/// * at most [`MAX_POINTS`] points overall, all composite components together,
/// * every coordinate must stay inside the `i16` range the `glyf` deltas use
///   (`BadOutline` — a composite offset that overflows is refused, not
///   saturated).
///
/// The stream holds more points than the `glyf` table: `ttf-parser` 0.25.1
/// ends every contour with a segment back to its start, and spells out the
/// on-curve midpoint implied between two consecutive off-curve points. A
/// contour of `n` stored points arrives as up to `2n + 1`. [`flatten`]
/// rebuilds both kinds, so the adapter drops them and never keeps more points
/// than the table stores. A stored on-curve point that equals the implied
/// midpoint is dropped too; the curve is the same without it.
///
/// The first refusal sticks: later commands are dropped, and [`Self::finish`]
/// surfaces it so a caller can never rasterize a half-recorded outline.
pub(crate) struct OutlineAdapter<'a> {
    outline: &'a mut Outline,
    points: [Pt; MAX_CONTOUR_POINTS + OPEN_CONTOUR_SLACK],
    on_curve: [bool; MAX_CONTOUR_POINTS + OPEN_CONTOUR_SLACK],
    len: usize,
    open: bool,
    contours: usize,
    error: Option<FontError>,
}

impl<'a> OutlineAdapter<'a> {
    pub(crate) const fn new(outline: &'a mut Outline) -> Self {
        Self {
            outline,
            points: [Pt { x: 0, y: 0 }; MAX_CONTOUR_POINTS + OPEN_CONTOUR_SLACK],
            on_curve: [false; MAX_CONTOUR_POINTS + OPEN_CONTOUR_SLACK],
            len: 0,
            open: false,
            contours: 0,
            error: None,
        }
    }

    /// Flush the pending contour and surface the first refusal, if any.
    pub(crate) fn finish(&mut self) -> Result<(), FontError> {
        if self.error.is_none()
            && self.open
            && let Err(error) = self.flush()
        {
            self.error = Some(error);
        }
        match self.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn flush(&mut self) -> Result<(), FontError> {
        let stored = self.stored_range();
        if stored.len() > MAX_CONTOUR_POINTS {
            return Err(FontError::TooManyPoints);
        }
        self.outline
            .push_contour(&self.points[stored.clone()], &self.on_curve[stored])?;
        self.len = 0;
        self.open = false;
        Ok(())
    }

    /// The pending contour without its closing point and without a start that
    /// is only the midpoint implied between its last and first off-curve points.
    fn stored_range(&self) -> core::ops::Range<usize> {
        let mut end = self.len;
        if end > 1 && self.on_curve[end - 1] && self.points[end - 1] == self.points[0] {
            end -= 1;
        }
        let implied_start = end > 2
            && !self.on_curve[1]
            && !self.on_curve[end - 1]
            && midpoint(self.points[end - 1], self.points[1]) == self.points[0];
        usize::from(implied_start)..end
    }

    /// Whether the last pending point is the on-curve midpoint implied between
    /// the off-curve point before it and `next`, also off-curve.
    fn ends_in_midpoint_before(&self, next: Pt) -> bool {
        self.len > 1
            && self.on_curve[self.len - 1]
            && !self.on_curve[self.len - 2]
            && midpoint(self.points[self.len - 2], next) == self.points[self.len - 1]
    }

    fn push(&mut self, x: f32, y: f32, on_curve: bool) {
        if self.error.is_some() {
            return;
        }
        if let Err(error) = self.push_point(x, y, on_curve) {
            self.error = Some(error);
        }
    }

    fn push_point(&mut self, x: f32, y: f32, on_curve: bool) -> Result<(), FontError> {
        // A coordinate outside the `i16` range the `glyf` deltas use — or NaN,
        // which every range test rejects — is refused, never rounded into
        // range. Fractional values (implied on-curve midpoints) truncate
        // toward zero, exactly like the integer `midpoint` this replaced.
        if !(-32768.0f32..=32767.0).contains(&x) || !(-32768.0f32..=32767.0).contains(&y) {
            return Err(FontError::BadOutline);
        }
        let point = Pt {
            x: x as i16,
            y: y as i16,
        };
        if !on_curve && self.ends_in_midpoint_before(point) {
            self.len -= 1;
        }
        if self.len == self.points.len() {
            return Err(FontError::TooManyPoints);
        }
        self.points[self.len] = point;
        self.on_curve[self.len] = on_curve;
        self.len += 1;
        Ok(())
    }

    fn require_open(&mut self) -> bool {
        if self.error.is_none() && !self.open {
            self.error = Some(FontError::BadGlyph);
        }
        self.error.is_none() && self.open
    }
}

impl ttf_parser::OutlineBuilder for OutlineAdapter<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.error.is_some() {
            return;
        }
        if let Err(error) = self.flush() {
            self.error = Some(error);
            return;
        }
        self.contours += 1;
        if self.contours > MAX_CONTOURS {
            self.error = Some(FontError::TooManyContours);
            return;
        }
        self.open = true;
        self.push(x, y, true);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        if self.require_open() {
            self.push(x, y, true);
        }
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        if self.require_open() {
            self.push(cx, cy, false);
            self.push(x, y, true);
        }
    }

    fn curve_to(&mut self, _x1: f32, _y1: f32, _x2: f32, _y2: f32, _x: f32, _y: f32) {
        // Cubic segments only exist in CFF outlines, which the `sfnt` version
        // gate refuses (`UnsupportedVersion`); reaching here means the subset
        // boundary was crossed somewhere else, so the glyph is refused.
        if self.error.is_none() {
            self.error = Some(FontError::BadGlyph);
        }
    }

    fn close(&mut self) {
        if self.error.is_some() {
            return;
        }
        if let Err(error) = self.flush() {
            self.error = Some(error);
        }
    }
}

/// The unit-space to device-space transform of one rasterization.
///
/// Coordinates are kept in 8.8 fixed point pixels: `Q8.8 = units * px / upem`,
/// so no floating point (and therefore no libm symbol, `roundss` or SSE4.1) is
/// needed on the bare-metal target.
struct Xf {
    scale_q16: i64,
    /// Left edge of the bitmap box in Q8.8: the origin of local x.
    left_q8: i32,
    /// Top edge of the bitmap box in Q8.8, measured up from the baseline.
    top_q8: i32,
}

impl Xf {
    /// `left_q8`/`top_q8` are the **floored/ceiled bitmap box edges** in Q8.8,
    /// not the exact outline extremes: local coordinates then start at the
    /// bitmap's own corner, which is what the scanline rows are indexed by.
    fn new(scale_q16: i64, left_px: i32, top_px: i32) -> Self {
        Self {
            scale_q16,
            left_q8: left_px << 8,
            top_q8: top_px << 8,
        }
    }

    /// Font units to Q8.8 pixels.
    fn q8(scale_q16: i64, units: i32) -> i32 {
        ((i64::from(units) * scale_q16) >> 8) as i32
    }

    fn x(&self, units: i16) -> i32 {
        Self::q8(self.scale_q16, i32::from(units)) - self.left_q8
    }

    /// Y is flipped: row 0 of the bitmap is the glyph's top.
    fn y(&self, units: i16) -> i32 {
        self.top_q8 - Self::q8(self.scale_q16, i32::from(units))
    }
}

#[derive(Clone, Copy)]
struct Seg {
    x0: i16,
    y0: i16,
    x1: i16,
    y1: i16,
}

struct Segs {
    buf: [Seg; MAX_SEGMENTS],
    len: usize,
}

impl Segs {
    const EMPTY: Seg = Seg {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    fn new() -> Self {
        Self {
            buf: [Self::EMPTY; MAX_SEGMENTS],
            len: 0,
        }
    }

    fn push(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) -> Result<(), FontError> {
        if x0 == x1 && y0 == y1 {
            return Ok(());
        }
        if self.len == MAX_SEGMENTS {
            return Err(FontError::OutlineTooComplex);
        }
        let narrow = |value: i32| i16::try_from(value).map_err(|_| FontError::BadOutline);
        self.buf[self.len] = Seg {
            x0: narrow(x0)?,
            y0: narrow(y0)?,
            x1: narrow(x1)?,
            y1: narrow(y1)?,
        };
        self.len += 1;
        Ok(())
    }

    fn as_slice(&self) -> &[Seg] {
        &self.buf[..self.len]
    }
}

fn midpoint(a: Pt, b: Pt) -> Pt {
    Pt {
        x: ((i32::from(a.x) + i32::from(b.x)) / 2) as i16,
        y: ((i32::from(a.y) + i32::from(b.y)) / 2) as i16,
    }
}

fn abs(value: i32) -> i32 {
    if value < 0 { -value } else { value }
}

/// Subdivide the quadratic `a → c → b` into at most eight lines.
///
/// The subdivision count follows the chord length in pixels, which is bounded
/// by the glyph box, so a huge coordinate cannot request a huge loop.
fn quad(a: Pt, c: Pt, b: Pt, xf: &Xf, segs: &mut Segs) -> Result<(), FontError> {
    let ax = xf.x(a.x);
    let ay = xf.y(a.y);
    let cx = xf.x(c.x);
    let cy = xf.y(c.y);
    let bx = xf.x(b.x);
    let by = xf.y(b.y);
    let span = abs(bx - ax).max(abs(by - ay)) >> 8;
    let steps = (span / 3 + 1).clamp(1, 8);
    let mut px = ax;
    let mut py = ay;
    for step in 1..=steps {
        let t = (step << 8) / steps;
        let inv = 256 - t;
        let w0 = (inv * inv) >> 8;
        let w1 = (2 * inv * t) >> 8;
        let w2 = (t * t) >> 8;
        let x = (ax * w0 + cx * w1 + bx * w2) >> 8;
        let y = (ay * w0 + cy * w1 + by * w2) >> 8;
        segs.push(px, py, x, y)?;
        px = x;
        py = y;
    }
    Ok(())
}

/// Flatten every contour of `outline` into device-space line segments.
fn flatten(outline: &Outline, xf: &Xf, segs: &mut Segs) -> Result<(), FontError> {
    let mut cp = [Pt::default(); MAX_CONTOUR_POINTS + 1];
    let mut on = [false; MAX_CONTOUR_POINTS + 1];
    let mut start = 0usize;
    for contour in 0..outline.contour_len {
        let end = outline.ends[contour] as usize;
        if end < start {
            return Err(FontError::BadOutline);
        }
        let count = end - start + 1;
        if count > MAX_CONTOUR_POINTS {
            return Err(FontError::TooManyPoints);
        }
        let first_on = (0..count).find(|index| outline.on_curve[start + index]);
        let points = match first_on {
            Some(offset) => {
                // Rotate so index 0 is on-curve.
                for index in 0..count {
                    let source = start + (offset + index) % count;
                    cp[index] = outline.points[source];
                    on[index] = outline.on_curve[source];
                }
                count
            }
            None => {
                // No on-curve point at all: the contour is a loop of implied
                // midpoints. Start at the midpoint of the last and first
                // points, which is on-curve by construction.
                cp[0] = midpoint(outline.points[end], outline.points[start]);
                on[0] = true;
                for index in 0..count {
                    cp[index + 1] = outline.points[start + index];
                    on[index + 1] = false;
                }
                count + 1
            }
        };

        let mut p0 = cp[0];
        let mut index = 1usize;
        // Each iteration advances by one or two, so the walk is bounded by
        // `points + 1` visits of one contour.
        while index <= points {
            let p1 = cp[index % points];
            if on[index % points] {
                segs.push(xf.x(p0.x), xf.y(p0.y), xf.x(p1.x), xf.y(p1.y))?;
                p0 = p1;
                index += 1;
            } else {
                let next = (index + 1) % points;
                if on[next] {
                    quad(p0, p1, cp[next], xf, segs)?;
                    p0 = cp[next];
                    index += 2;
                } else {
                    let implied = midpoint(p1, cp[next]);
                    quad(p0, p1, implied, xf, segs)?;
                    p0 = implied;
                    index += 1;
                }
            }
        }
        start = end + 1;
    }
    Ok(())
}

/// Add the exact horizontal overlap of the span `xa..xb` to one row's
/// coverage accumulator (all values in Q8.8 pixels).
fn add_span(cov: &mut [u32; MAX_GLYPH_WIDTH], xa: i32, xb: i32, width: usize) {
    let limit = (width as i32) << 8;
    let xa = xa.clamp(0, limit);
    let xb = xb.clamp(0, limit);
    if xb <= xa {
        return;
    }
    let first = xa >> 8;
    let last = (xb + 255) >> 8;
    for pixel in first..last.min(width as i32) {
        let left = (pixel << 8).max(xa);
        let right = ((pixel + 1) << 8).min(xb);
        if right > left {
            cov[pixel as usize] += (right - left) as u32;
        }
    }
}

/// Scan-convert one row band with `SUBSAMPLES` vertical samples and exact
/// horizontal coverage (nonzero winding, the TrueType fill rule).
fn scan(
    segs: &[Seg],
    width: usize,
    height: usize,
    coverage: &mut [u8; MAX_GLYPH_PIXELS],
) -> Result<(), FontError> {
    let mut cov = [0u32; MAX_GLYPH_WIDTH];
    let mut crossings = [(0i32, 0i8); MAX_CROSSINGS];
    for row in 0..height {
        cov[..width].fill(0);
        for sample in 0..SUBSAMPLES {
            let y = (row as i32) * 256 + (sample * 256) / SUBSAMPLES + 128 / SUBSAMPLES;
            let mut count = 0usize;
            for seg in segs {
                let (y0, y1) = (i32::from(seg.y0), i32::from(seg.y1));
                let inside = (y0 <= y && y < y1) || (y1 <= y && y < y0);
                if !inside {
                    continue;
                }
                if count == MAX_CROSSINGS {
                    return Err(FontError::OutlineTooComplex);
                }
                let dx = i64::from(seg.x1) - i64::from(seg.x0);
                let dy = i64::from(y1) - i64::from(y0);
                let offset = (i64::from(y - y0) * dx) / dy;
                crossings[count] = (
                    i32::from(seg.x0) + offset as i32,
                    if y1 > y0 { 1 } else { -1 },
                );
                count += 1;
            }
            // Insertion sort: the crossing count is capped at 48.
            for index in 1..count {
                let mut cursor = index;
                while cursor > 0 && crossings[cursor - 1].0 > crossings[cursor].0 {
                    crossings.swap(cursor - 1, cursor);
                    cursor -= 1;
                }
            }
            let mut winding = 0i32;
            for index in 0..count {
                winding += i32::from(crossings[index].1);
                if winding != 0 && index + 1 < count {
                    add_span(&mut cov, crossings[index].0, crossings[index + 1].0, width);
                }
            }
        }
        for pixel in 0..width {
            let total = cov[pixel] / SUBSAMPLES as u32;
            coverage[row * MAX_GLYPH_WIDTH + pixel] = total.min(255) as u8;
        }
    }
    Ok(())
}

/// Rasterize one decoded outline into `out`.
///
/// `bbox` is the glyph header's `(x_min, y_min, x_max, y_max)` in font units;
/// `advance_q6` is copied into the bitmap so callers can lay text out without
/// consulting the font again. A point outside the declared box is a refusal,
/// not a clamp: an invented pixel is worse than a missing one.
pub(crate) fn rasterize(
    outline: &Outline,
    bbox: (i16, i16, i16, i16),
    upem: u16,
    px: u8,
    advance_q6: i32,
    out: &mut GlyphBitmap,
) -> Result<(), FontError> {
    out.reset(advance_q6);
    if outline.is_empty() {
        return Ok(());
    }
    let (x_min, y_min, x_max, y_max) = bbox;
    // The glyph header's box must contain the glyph's own outline: the spec
    // defines it as the extreme points, so a point outside it is corrupt or
    // hostile. Refusing here is what keeps the Q8.8 flattening arithmetic in
    // range: with a tiny legal `upem` (16) and a far point, `q8()` can reach
    // ~16.7M and the quadratic weights would overflow `i32` before the
    // device-space narrowing in `Segs::push` ever sees them.
    let outside = outline
        .points()
        .iter()
        .any(|point| point.x < x_min || point.x > x_max || point.y < y_min || point.y > y_max);
    if outside {
        return Err(FontError::BadOutline);
    }
    let scale = ((i64::from(px)) << 16) / i64::from(upem);
    let left_px = Xf::q8(scale, i32::from(x_min)) >> 8;
    let right_px = (Xf::q8(scale, i32::from(x_max)) + 255) >> 8;
    let top_px = (Xf::q8(scale, i32::from(y_max)) + 255) >> 8;
    let bottom_px = Xf::q8(scale, i32::from(y_min)) >> 8;
    let width = right_px - left_px;
    let height = top_px - bottom_px;
    if width <= 0 || height <= 0 {
        // A degenerate box (all points on one line) has no ink.
        return Ok(());
    }
    if width as usize > MAX_GLYPH_WIDTH || height as usize > MAX_GLYPH_HEIGHT {
        return Err(FontError::GlyphTooLarge);
    }

    let xf = Xf::new(scale, left_px, top_px);
    let mut segs = Segs::new();
    flatten(outline, &xf, &mut segs)?;
    if segs.len == 0 {
        return Ok(());
    }
    // With a tiny legal `upem` (16) one unit is two pixels, so a small box far
    // from the origin can sit outside the `i16` pixel range.
    let left = i16::try_from(left_px).map_err(|_| FontError::BadOutline)?;
    let top = i16::try_from(top_px).map_err(|_| FontError::BadOutline)?;
    out.set_geometry(width as u8, height as u8, left, top);
    scan(
        segs.as_slice(),
        width as usize,
        height as usize,
        &mut out.coverage,
    )
}
