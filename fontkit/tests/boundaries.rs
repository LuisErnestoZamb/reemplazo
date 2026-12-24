//! The exact edges of the budgets a font other than the compiled-in one can
//! reach (issue #23): the point caps, the `i16` bitmap position and the
//! Unicode `cmap` record.

use fontkit::{Font, FontError, GlyphBitmap};

/// The finest grid: no stored on-curve point of a [`ring`] rounds onto the
/// midpoint of its neighbours, which the adapter would drop.
const UPEM: u16 = 16384;
/// The same values as `MAX_CONTOUR_POINTS`, `MAX_POINTS` and `MAX_CONTOURS`.
const CONTOUR_POINTS: usize = 96;
const GLYPH_POINTS: usize = 192;
const CONTOURS: usize = 32;

fn push16(out: &mut Vec<u8>, value: i16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

#[derive(Clone, Copy)]
struct Point {
    x: i16,
    y: i16,
    on: bool,
}

type Contour = Vec<Point>;

/// `count` points on a circle; `on` says which of them are on the curve.
fn ring(count: usize, on: impl Fn(usize) -> bool) -> Contour {
    ring_at(6400.0, 6400.0, count, on)
}

fn ring_at(radius: f64, y: f64, count: usize, on: impl Fn(usize) -> bool) -> Contour {
    (0..count)
        .map(|index| {
            let angle = index as f64 * std::f64::consts::TAU / count as f64;
            Point {
                x: (8000.0 + radius * angle.cos()).round() as i16,
                y: (y + radius * angle.sin()).round() as i16,
                on: on(index),
            }
        })
        .collect()
}

fn simple_glyph(contours: &[Contour]) -> Vec<u8> {
    let points: Vec<Point> = contours.iter().flatten().copied().collect();
    let xs = || points.iter().map(|point| point.x);
    let ys = || points.iter().map(|point| point.y);
    let mut glyph = Vec::new();
    push16(&mut glyph, contours.len() as i16);
    push16(&mut glyph, xs().min().unwrap());
    push16(&mut glyph, ys().min().unwrap());
    push16(&mut glyph, xs().max().unwrap());
    push16(&mut glyph, ys().max().unwrap());
    let mut end = 0;
    for contour in contours {
        end += contour.len();
        push16(&mut glyph, (end - 1) as i16);
    }
    push16(&mut glyph, 0); // instructionLength
    glyph.extend(points.iter().map(|point| u8::from(point.on)));
    for values in [xs().collect::<Vec<_>>(), ys().collect()] {
        let mut previous = 0;
        for value in values {
            push16(&mut glyph, value - previous);
            previous = value;
        }
    }
    if !glyph.len().is_multiple_of(2) {
        glyph.push(0);
    }
    glyph
}

/// A composite that draws glyph 1 `components` times, unmoved.
fn composite_glyph(simple: &[u8], components: usize) -> Vec<u8> {
    let mut glyph = Vec::new();
    push16(&mut glyph, -1);
    glyph.extend_from_slice(&simple[2..10]); // the same box
    for index in 0..components {
        let more = if index + 1 < components { 0x20 } else { 0 };
        push16(&mut glyph, 0x02 | more); // ARGS_ARE_XY_VALUES
        push16(&mut glyph, 1);
        push16(&mut glyph, 0); // two i8 offsets
    }
    glyph
}

/// One format 4 subtable mapping 'A' to glyph 1 and 'B' to glyph 2.
fn format4() -> Vec<u8> {
    let mut sub = Vec::new();
    for value in [
        4, 32, 0, 4, 4, 1, 0, // format, length, language, segCountX2, search words
        0x42, -1, 0, // endCode, reservedPad
        0x41, -1, // startCode
        -0x40, 1, // idDelta
        0, 0, // idRangeOffset
    ] {
        push16(&mut sub, value);
    }
    sub
}

fn cmap_table(records: &[(i16, i16, Vec<u8>)]) -> Vec<u8> {
    let mut table = Vec::new();
    push16(&mut table, 0);
    push16(&mut table, records.len() as i16);
    let mut offset = 4 + 8 * records.len();
    for (platform, encoding, sub) in records {
        push16(&mut table, *platform);
        push16(&mut table, *encoding);
        push32(&mut table, offset as u32);
        offset += sub.len();
    }
    for (_, _, sub) in records {
        table.extend_from_slice(sub);
    }
    table
}

/// A font whose glyph 1 is `simple` and glyph 2 is `composite`.
fn build(upem: u16, cmap: Vec<u8>, simple: &[u8], composite: &[u8]) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&upem.to_be_bytes());
    let maxp = vec![0, 1, 0, 0, 0, 3];
    let mut hhea = vec![0u8; 36];
    hhea[35] = 1;
    let hmtx = vec![0u8; 8];
    let mut loca = Vec::new();
    for offset in [0, 0, simple.len(), simple.len() + composite.len()] {
        push16(&mut loca, (offset / 2) as i16);
    }
    let tables = [
        (b"cmap", cmap),
        (b"glyf", [simple, composite].concat()),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
    ];
    let mut out = Vec::new();
    push32(&mut out, 0x0001_0000);
    push16(&mut out, tables.len() as i16);
    out.extend_from_slice(&[0; 6]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, table) in &tables {
        out.extend_from_slice(*tag);
        push32(&mut out, 0);
        push32(&mut out, offset as u32);
        push32(&mut out, table.len() as u32);
        offset += table.len();
    }
    for (_, table) in &tables {
        out.extend_from_slice(table);
    }
    out
}

fn unicode_cmap() -> Vec<u8> {
    cmap_table(&[(3, 1, format4())])
}

fn draw(bytes: &[u8], codepoint: char, px: u8) -> Result<GlyphBitmap, FontError> {
    let mut out = GlyphBitmap::empty();
    Font::parse(bytes)
        .expect("the font is structurally valid")
        .rasterize(codepoint, px, &mut out)
        .map(|()| out)
}

// --- the point caps ----------------------------------------------------------

/// Draw `contours` as a simple glyph and through a composite: the composite is
/// what runs the raw-point gate in front of the outline adapter.
fn assert_points(name: &str, contours: &[Contour], accepted: bool) {
    let simple = simple_glyph(contours);
    let bytes = build(UPEM, unicode_cmap(), &simple, &composite_glyph(&simple, 1));
    for codepoint in ['A', 'B'] {
        match draw(&bytes, codepoint, 16) {
            Ok(glyph) => {
                assert!(accepted, "{name} {codepoint}: accepted over the cap");
                assert_eq!(glyph.coverage_at(7, 6), 255, "{name} {codepoint}: solid");
            }
            Err(error) => {
                assert!(!accepted, "{name} {codepoint}: refused with {error:?}");
                assert_eq!(error, FontError::TooManyPoints, "{name} {codepoint}");
            }
        }
    }
}

#[test]
fn a_contour_may_store_exactly_the_contour_cap() {
    type OnCurve = fn(usize) -> bool;
    // Every way `ttf-parser` starts and ends a contour, each of which adds a
    // different number of points to the stream.
    let shapes: [(&str, OnCurve); 6] = [
        ("all on", |_| true),
        ("all off", |_| false),
        ("alternating from on", |index| index % 2 == 0),
        ("alternating from off", |index| index % 2 == 1),
        ("two off at the start", |index| index > 1),
        ("only the first on", |index| index == 0),
    ];
    for (name, on) in shapes {
        assert_points(name, &[ring(CONTOUR_POINTS, on)], true);
        assert_points(name, &[ring(CONTOUR_POINTS + 1, on)], false);
    }
}

#[test]
fn a_glyph_may_store_exactly_the_glyph_cap() {
    for on in [true, false] {
        let full = ring(CONTOUR_POINTS, |_| on);
        assert_points("full", &[full.clone(), full.clone()], true);
        let over = [full.clone(), full, ring(1, |_| true)];
        assert_points("one over", &over, false);
    }
    // One closing point per contour used to count against the same cap.
    // The small rings are stacked, to stay under the crossings of one scanline.
    let points = GLYPH_POINTS / CONTOURS;
    let mut many = vec![ring(points, |_| true)];
    many.extend((1..CONTOURS).map(|index| ring_at(300.0, index as f64 * 400.0, points, |_| true)));
    assert_points("every contour", &many, true);
}

#[test]
fn composite_components_share_the_glyph_cap() {
    let simple = simple_glyph(&[ring(CONTOUR_POINTS, |_| true)]);
    let font = |components| {
        let composite = composite_glyph(&simple, components);
        build(UPEM, unicode_cmap(), &simple, &composite)
    };
    assert!(draw(&font(2), 'B', 16).is_ok());
    assert_eq!(
        draw(&font(3), 'B', 16).unwrap_err(),
        FontError::TooManyPoints
    );
}

// --- the bitmap position -----------------------------------------------------

#[test]
fn a_bitmap_position_outside_i16_is_refused() {
    // upem 16 at 32 px is two pixels per unit, the largest legal scale.
    let at = |x: i16, y: i16| {
        let corner = |dx, dy| Point {
            x: x + dx,
            y: y + dy,
            on: true,
        };
        let square = vec![corner(0, 0), corner(8, 0), corner(8, 8), corner(0, 8)];
        let simple = simple_glyph(&[square]);
        build(16, unicode_cmap(), &simple, &[])
    };
    let position = |x, y| draw(&at(x, y), 'A', 32).map(|glyph| (glyph.left, glyph.top));
    assert_eq!(position(16383, 0), Ok((32766, 16)));
    assert_eq!(position(16384, 0), Err(FontError::BadOutline));
    assert_eq!(position(-16384, 0), Ok((-32768, 16)));
    assert_eq!(position(-16385, 0), Err(FontError::BadOutline));
    assert_eq!(position(0, 16375), Ok((0, 32766)));
    assert_eq!(position(0, 16376), Err(FontError::BadOutline));
}

// --- the Unicode cmap record -------------------------------------------------

#[test]
fn a_format4_subtable_must_be_in_a_unicode_record() {
    let simple = simple_glyph(&[ring(8, |_| true)]);
    let font = |records: &[(i16, i16, Vec<u8>)]| build(UPEM, cmap_table(records), &simple, &[]);

    for (platform, encoding) in [(0, 0), (0, 3), (3, 1)] {
        let bytes = font(&[(platform, encoding, format4())]);
        let font = Font::parse(&bytes).expect("a Unicode record");
        assert_eq!(font.glyph_index('A'), Some(1), "{platform}/{encoding}");
    }
    // Macintosh, Windows Symbol, and the record reserved for format 12.
    for (platform, encoding) in [(1, 0), (3, 0), (3, 10)] {
        let bytes = font(&[(platform, encoding, format4())]);
        assert_eq!(
            Font::parse(&bytes).unwrap_err(),
            FontError::UnsupportedCmap,
            "{platform}/{encoding}"
        );
    }
    // A foreign record next to a Unicode one is harmless.
    let bytes = font(&[(1, 0, format4()), (3, 1, format4())]);
    assert_eq!(Font::parse(&bytes).unwrap().glyph_index('A'), Some(1));
    // The lookup stops at a subtable of unknown format, so nothing maps.
    let bytes = font(&[(1, 0, vec![0, 5]), (3, 1, format4())]);
    assert_eq!(Font::parse(&bytes).unwrap_err(), FontError::UnsupportedCmap);
}
