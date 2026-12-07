//! Parser refusals against a **synthetic** minimal TrueType font.
//!
//! The embedded subset proves the parser accepts real font data
//! (`golden.rs`); this file proves it refuses malformed data for the right
//! reason. Each case is one deliberate defect injected into a font that is
//! otherwise valid, so a refusal cannot be an accident of some other field.

use fontkit::{Font, FontError, GlyphBitmap};

// --- a minimal, valid font ---------------------------------------------------

fn be16(value: i16) -> [u8; 2] {
    (value as u16).to_be_bytes()
}

fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

fn push16(out: &mut Vec<u8>, value: i16) {
    out.extend_from_slice(&be16(value));
}

fn push32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&be32(value));
}

/// 100..900 × 0..800 square: four on-curve points, one contour.
fn square_glyph() -> Vec<u8> {
    let mut glyph = Vec::new();
    push16(&mut glyph, 1); // numberOfContours
    push16(&mut glyph, 100); // xMin
    push16(&mut glyph, 0); // yMin
    push16(&mut glyph, 900); // xMax
    push16(&mut glyph, 800); // yMax
    push16(&mut glyph, 3); // endPtsOfContours
    push16(&mut glyph, 0); // instructionLength
    glyph.extend_from_slice(&[0x21, 0x21, 0x11, 0x21]);
    push16(&mut glyph, 100); // p0 x
    push16(&mut glyph, 800); // p1 x
    push16(&mut glyph, -800); // p3 x
    push16(&mut glyph, 800); // p2 y
    glyph
}

struct Spec {
    head_magic: u32,
    units_per_em: u16,
    loca_format: i16,
    num_glyphs: u16,
    num_hmetrics: u16,
    hmtx_len: usize,
    loca: [u16; 3],
    glyph: Vec<u8>,
    cmap_offset: Option<u32>,
}

impl Spec {
    fn valid() -> Self {
        let glyph = square_glyph();
        Self {
            head_magic: 0x5F0F_3CF5,
            units_per_em: 1024,
            loca_format: 0,
            num_glyphs: 2,
            num_hmetrics: 2,
            hmtx_len: 8,
            loca: [0, 0, (glyph.len() / 2) as u16],
            glyph,
            cmap_offset: None,
        }
    }
}

fn cmap_table() -> Vec<u8> {
    // One format-4 subtable: 'A' (0x0041) → glyph 1, plus the mandated
    // 0xFFFF terminator segment.
    let mut sub = Vec::new();
    push16(&mut sub, 4); // format
    push16(&mut sub, 32); // length
    push16(&mut sub, 0); // language
    push16(&mut sub, 4); // segCountX2
    push16(&mut sub, 4); // searchRange
    push16(&mut sub, 1); // entrySelector
    push16(&mut sub, 0); // rangeShift
    push16(&mut sub, 0x41); // endCode[0]
    push16(&mut sub, -1); // endCode[1] = 0xFFFF
    push16(&mut sub, 0); // reservedPad
    push16(&mut sub, 0x41); // startCode[0]
    push16(&mut sub, -1); // startCode[1]
    push16(&mut sub, 1 - 0x41); // idDelta[0]
    push16(&mut sub, 1); // idDelta[1]
    push16(&mut sub, 0); // idRangeOffset[0]
    push16(&mut sub, 0); // idRangeOffset[1]

    let mut table = Vec::new();
    push16(&mut table, 0); // version
    push16(&mut table, 1); // numTables
    push16(&mut table, 3); // platformID
    push16(&mut table, 1); // encodingID
    push32(&mut table, 12); // subtable offset
    table.extend_from_slice(&sub);
    table
}

fn build(spec: &Spec) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&be32(0x0001_0000));
    head[12..16].copy_from_slice(&be32(spec.head_magic));
    head[18..20].copy_from_slice(&spec.units_per_em.to_be_bytes());
    head[50..52].copy_from_slice(&be16(spec.loca_format));

    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&be32(0x0001_0000));
    maxp[4..6].copy_from_slice(&spec.num_glyphs.to_be_bytes());

    let mut hhea = vec![0u8; 36];
    hhea[4..6].copy_from_slice(&be16(800));
    hhea[6..8].copy_from_slice(&be16(-200));
    hhea[34..36].copy_from_slice(&spec.num_hmetrics.to_be_bytes());

    let mut hmtx = vec![0u8; spec.hmtx_len];
    // Two full metric records when the length allows it.
    if hmtx.len() >= 8 {
        hmtx[0..2].copy_from_slice(&500u16.to_be_bytes());
        hmtx[4..6].copy_from_slice(&600u16.to_be_bytes());
    }

    let mut loca = Vec::new();
    for entry in spec.loca {
        loca.extend_from_slice(&entry.to_be_bytes());
    }

    let mut cmap = cmap_table();
    if let Some(offset) = spec.cmap_offset {
        cmap[8..12].copy_from_slice(&offset.to_be_bytes());
    }

    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"cmap", cmap),
        (b"glyf", spec.glyph.clone()),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
    ];

    let count = tables.len() as u16;
    let mut out = Vec::new();
    push32(&mut out, 0x0001_0000);
    push16(&mut out, count as i16);
    push16(&mut out, 128); // searchRange (unused by the parser)
    push16(&mut out, 0);
    push16(&mut out, 0);
    let mut data = Vec::new();
    let mut offset = 12 + 16 * tables.len();
    for (tag, table) in tables.iter_mut() {
        out.extend_from_slice(*tag);
        push32(&mut out, 0); // checksum (not validated)
        push32(&mut out, offset as u32);
        push32(&mut out, table.len() as u32);
        while !table.len().is_multiple_of(4) {
            table.push(0);
        }
        data.extend_from_slice(table);
        offset += table.len();
    }
    out.extend_from_slice(&data);
    out
}

fn assert_refused(bytes: &[u8], expected: FontError) {
    match Font::parse(bytes) {
        Err(error) => assert_eq!(error, expected, "wrong refusal reason"),
        Ok(_) => panic!("hostile font parsed: expected {expected:?}"),
    }
}

// --- the valid baseline ------------------------------------------------------

#[test]
fn the_valid_synthetic_font_parses_and_rasterizes() {
    let bytes = build(&Spec::valid());
    let font = Font::parse(&bytes).expect("valid minimal font");
    assert_eq!(font.units_per_em(), 1024);
    assert_eq!(font.glyph_count(), 2);
    assert_eq!(font.glyph_index('A'), Some(1));
    assert_eq!(font.glyph_index('B'), None);
    // A codepoint the cmap does not cover still rasterizes through `?`... but
    // this font has no `?` glyph either, so it must refuse.
    let mut glyph = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('B', 16, &mut glyph),
        Err(FontError::MissingGlyph)
    );
    font.rasterize('A', 16, &mut glyph)
        .expect("square rasterizes");
    // The box spans x 1.56..14.06 px and y 0..12.5 px, so it floors to column
    // 1 and ceils to row 13: 14 × 13 device pixels, 13 rows above the baseline.
    assert_eq!((glyph.width, glyph.height), (14, 13));
    assert_eq!(glyph.left, 1);
    assert_eq!(glyph.top, 13);
    assert_eq!(glyph.coverage_at(6, 6), 255, "the square is solid inside");
    assert!(
        glyph.coverage_at(0, 0) > 0 && glyph.coverage_at(0, 0) < 255,
        "the first column is the antialiased edge: {}",
        glyph.coverage_at(0, 0)
    );
    // 14.06 px right edge: the 14th column carries only the sliver of ink that
    // crosses into it, never a full pixel.
    let sliver = glyph.coverage_at(13, 6);
    assert!(
        sliver > 0 && sliver < 64,
        "the last column is a sliver: {sliver}"
    );
}

// --- table directory and table-level refusals --------------------------------

#[test]
fn truncated_and_foreign_fonts_are_refused() {
    assert_eq!(Font::parse(&[]).unwrap_err(), FontError::Truncated);
    // A readable but unknown version word is a version refusal, not a
    // truncation: the check order is pinned here on purpose.
    assert_eq!(
        Font::parse(&[0; 4]).unwrap_err(),
        FontError::UnsupportedVersion
    );
    assert_eq!(
        Font::parse(&[0xFF; 12]).unwrap_err(),
        FontError::UnsupportedVersion
    );
    // CFF outlines (OTTO) are outside the subset.
    let mut otto = [0u8; 12];
    otto[0..4].copy_from_slice(b"OTTO");
    assert_eq!(
        Font::parse(&otto).unwrap_err(),
        FontError::UnsupportedVersion
    );
    let valid = build(&Spec::valid());
    // A cut inside a table removes data a required record still declares. The
    // final table's alignment padding is not declared, so cutting only padding
    // is legal; these cuts are all inside declared bytes.
    for cut in [0, 1, 5, 11, 12, 27, 28, 100, valid.len() - 40] {
        assert!(
            Font::parse(&valid[..cut]).is_err(),
            "a {cut}-byte prefix must not parse"
        );
    }
    // Any single-byte truncation of the real subset is refused too.
    let embedded = fontkit::embedded_font_bytes();
    for cut in [embedded.len() - 1, embedded.len() / 2, 600] {
        assert!(Font::parse(&embedded[..cut]).is_err(), "cut at {cut}");
    }
}

#[test]
fn a_table_directory_outside_the_font_is_refused() {
    let mut bytes = build(&Spec::valid());
    // numTables = 0xFFFF but no records follow.
    bytes[4..6].copy_from_slice(&0xFFFFu16.to_be_bytes());
    assert_refused(&bytes, FontError::BadTableDirectory);
    // numTables = 0.
    let mut bytes = build(&Spec::valid());
    bytes[4..6].copy_from_slice(&0u16.to_be_bytes());
    assert_refused(&bytes, FontError::BadTableDirectory);
    // The first record's offset points past the end.
    let mut bytes = build(&Spec::valid());
    bytes[12 + 8..12 + 12].copy_from_slice(&0xFFFF_FF00u32.to_be_bytes());
    assert_refused(&bytes, FontError::TableOutOfBounds);
    // ... and so does its length.
    let mut bytes = build(&Spec::valid());
    bytes[12 + 12..12 + 16].copy_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
    assert_refused(&bytes, FontError::TableOutOfBounds);
}

#[test]
fn a_missing_required_table_is_refused() {
    let mut bytes = build(&Spec::valid());
    // Rename `glyf` to `xyz!` so it is no longer collected.
    let at = bytes
        .windows(4)
        .position(|window| window == b"glyf")
        .expect("glyf tag");
    bytes[at..at + 4].copy_from_slice(b"xyz!");
    assert_refused(&bytes, FontError::TableMissing);
}

#[test]
fn invalid_head_fields_are_refused() {
    let mut spec = Spec::valid();
    spec.head_magic = 0x1234_5678;
    assert_refused(&build(&spec), FontError::BadHead);

    let mut spec = Spec::valid();
    spec.units_per_em = 0;
    assert_refused(&build(&spec), FontError::BadHead);

    let mut spec = Spec::valid();
    spec.units_per_em = 16_385;
    assert_refused(&build(&spec), FontError::BadHead);

    let mut spec = Spec::valid();
    spec.loca_format = 2;
    assert_refused(&build(&spec), FontError::BadHead);
}

#[test]
fn invalid_metric_and_loca_declarations_are_refused() {
    let mut spec = Spec::valid();
    spec.num_glyphs = 0;
    assert_refused(&build(&spec), FontError::BadMaxp);

    let mut spec = Spec::valid();
    spec.num_hmetrics = 0;
    assert_refused(&build(&spec), FontError::BadHhea);

    let mut spec = Spec::valid();
    spec.num_hmetrics = 3;
    assert_refused(&build(&spec), FontError::BadHhea);

    let mut spec = Spec::valid();
    spec.hmtx_len = 4;
    assert_refused(&build(&spec), FontError::BadHmtx);

    let mut spec = Spec::valid();
    spec.loca = [0, 4, 2];
    let bytes = build(&spec);
    // `loca` is only read per glyph, so the refusal is at rasterize time.
    let font = Font::parse(&bytes).expect("structure is intact");
    let mut glyph = GlyphBitmap::empty();
    assert_eq!(font.rasterize('A', 16, &mut glyph), Err(FontError::BadLoca));

    let mut spec = Spec::valid();
    spec.loca = [0, 0, 0];
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("zero-length glyph is legal");
    let mut glyph = GlyphBitmap::empty();
    font.rasterize('A', 16, &mut glyph)
        .expect("an empty glyph has no ink");
    assert_eq!(glyph.width, 0);
    assert_eq!(glyph.advance_q6, 600, "600/1024 × 16 = 9.375 px = 600/64");
}

// --- cmap refusals -----------------------------------------------------------

#[test]
fn a_cmap_subtable_outside_the_table_is_refused() {
    let mut spec = Spec::valid();
    spec.cmap_offset = Some(0xFFFF);
    assert_refused(&build(&spec), FontError::BadCmap);
}

#[test]
fn a_font_without_a_format4_subtable_is_refused() {
    let mut bytes = build(&Spec::valid());
    let at = bytes
        .windows(2)
        .position(|window| window == [0x00, 0x04])
        .expect("format word");
    // Format 6 (trimmed array) is outside the subset.
    bytes[at..at + 2].copy_from_slice(&6u16.to_be_bytes());
    assert_refused(&bytes, FontError::UnsupportedCmap);
}

// --- glyph-level refusals ----------------------------------------------------

fn glyph_offset(bytes: &[u8]) -> usize {
    // glyf starts where the glyph data lives; loca format 0 covers glyph 1.
    let at = bytes
        .windows(4)
        .position(|window| window == b"glyf")
        .expect("glyf tag");
    u32::from_be_bytes([bytes[at + 8], bytes[at + 9], bytes[at + 10], bytes[at + 11]]) as usize
}

fn mutate_glyph(spec: &mut Spec, at: usize, bytes: &[u8]) {
    for (offset, byte) in bytes.iter().enumerate() {
        spec.glyph[at + offset] = *byte;
    }
}

#[test]
fn an_absurd_contour_count_is_refused() {
    let mut spec = Spec::valid();
    mutate_glyph(&mut spec, 0, &100i16.to_be_bytes());
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("directory is intact");
    let mut glyph = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('A', 16, &mut glyph),
        Err(FontError::TooManyContours)
    );
}

#[test]
fn an_absurd_point_count_is_refused() {
    let mut spec = Spec::valid();
    // One contour whose last point index is 0x7FFF.
    mutate_glyph(&mut spec, 10, &0x7FFFi16.to_be_bytes());
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("directory is intact");
    let mut glyph = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('A', 16, &mut glyph),
        Err(FontError::TooManyPoints)
    );
}

#[test]
fn points_outside_the_declared_box_are_refused_before_flattening() {
    // F1: a structurally valid font may declare a tiny `upem` (16 is legal)
    // and a small box while its outline points sit at the far end of `i16`.
    // Device-space Q8.8 then reaches ~16.7M and the quadratic weights used to
    // overflow `i32` in a debug build (a wrong segment in release). The outline
    // is refused as `BadOutline` before any flattening arithmetic runs.
    let mut glyph = Vec::new();
    push16(&mut glyph, 1); // numberOfContours
    push16(&mut glyph, 0); // xMin — a box that does not contain the points
    push16(&mut glyph, 0); // yMin
    push16(&mut glyph, 16); // xMax
    push16(&mut glyph, 16); // yMax
    push16(&mut glyph, 3); // endPtsOfContours: four points
    push16(&mut glyph, 0); // instructionLength
    // on, off, on, on; both deltas are i16 words (0x01/0x00 clear the
    // x-short/x-same/y-short/y-same bits).
    glyph.extend_from_slice(&[0x01, 0x00, 0x01, 0x01]);
    // x deltas: 32752, 0, 0, 0 — every point lands at (32752, 32752).
    push16(&mut glyph, 32752);
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    // y deltas: 32752, 0, 0, 0.
    push16(&mut glyph, 32752);
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);

    let mut spec = Spec::valid();
    spec.units_per_em = 16;
    spec.glyph = glyph.clone();
    spec.loca = [0, 0, glyph.len().div_ceil(2) as u16];
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("the hostile font is structurally valid");

    let mut out = GlyphBitmap::empty();
    // The declared box is 32 px wide at 32 px/em, so the size check passes and
    // only the point-vs-box refusal stands between the outline and `quad()`.
    assert_eq!(
        font.rasterize('A', 32, &mut out),
        Err(FontError::BadOutline)
    );
    assert_eq!((out.width, out.height), (0, 0));
    assert!(out.coverage.iter().all(|&value| value == 0));
    // The same refusal at every accepted size, not just the widest.
    for px in [8u8, 12, 16, 24] {
        assert_eq!(
            font.rasterize('A', px, &mut out),
            Err(FontError::BadOutline),
            "px {px}"
        );
    }
}

#[test]
fn a_flag_repeat_that_overruns_the_contour_is_refused() {
    let mut spec = Spec::valid();
    // endPts = [3] (four points); the first flag repeats 200 more times.
    mutate_glyph(&mut spec, 16, &[0x29]);
    mutate_glyph(&mut spec, 17, &[200]);
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("directory is intact");
    let mut glyph = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('A', 16, &mut glyph),
        Err(FontError::BadGlyph)
    );
}

#[test]
fn a_glyph_that_ends_early_is_refused() {
    let mut spec = Spec::valid();
    // Keep only the header: the contour arrays are now truncated.
    spec.glyph.truncate(12);
    spec.loca = [0, 0, 6];
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("directory is intact");
    let mut glyph = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('A', 16, &mut glyph),
        Err(FontError::Truncated)
    );
}

#[test]
fn scaled_and_point_matched_composites_are_refused() {
    // A composite whose component needs a 2×2 transform.
    let mut spec = Spec::valid();
    let mut glyph = Vec::new();
    push16(&mut glyph, -1);
    push16(&mut glyph, 100);
    push16(&mut glyph, 0);
    push16(&mut glyph, 900);
    push16(&mut glyph, 800);
    push16(&mut glyph, 0x0083); // words | xy | 2x2
    push16(&mut glyph, 0); // component glyph 0
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    glyph.extend_from_slice(&[0x40, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00]);
    spec.glyph = glyph.clone();
    spec.loca = [0, 0, glyph.len().div_ceil(2) as u16];
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("directory is intact");
    let mut out = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('A', 16, &mut out),
        Err(FontError::UnsupportedCompound)
    );

    // A composite that asks for point matching instead of xy offsets.
    let mut spec = Spec::valid();
    let mut glyph = Vec::new();
    push16(&mut glyph, -1);
    for _ in 0..4 {
        push16(&mut glyph, 0);
    }
    push16(&mut glyph, 0x0001); // words, no ARGS_ARE_XY_VALUES
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    spec.glyph = glyph.clone();
    spec.loca = [0, 0, glyph.len().div_ceil(2) as u16];
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("directory is intact");
    assert_eq!(
        font.rasterize('A', 16, &mut out),
        Err(FontError::UnsupportedCompound)
    );
}

#[test]
fn a_composite_cycle_is_bounded() {
    // Glyph 1 is a composite of itself: the depth cap must end the recursion.
    let mut spec = Spec::valid();
    let mut glyph = Vec::new();
    push16(&mut glyph, -1);
    for _ in 0..4 {
        push16(&mut glyph, 0);
    }
    push16(&mut glyph, 0x0023); // words | xy | more components
    push16(&mut glyph, 1); // itself
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    push16(&mut glyph, 0x0003); // last component
    push16(&mut glyph, 1);
    push16(&mut glyph, 0);
    push16(&mut glyph, 0);
    spec.glyph = glyph.clone();
    spec.loca = [0, 0, glyph.len().div_ceil(2) as u16];
    let bytes = build(&spec);
    let font = Font::parse(&bytes).expect("directory is intact");
    let mut out = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('A', 16, &mut out),
        Err(FontError::UnsupportedCompound)
    );
}

#[test]
fn a_refused_rasterization_leaves_an_empty_bitmap() {
    // The synthetic font has no `?` glyph, so an uncovered codepoint refuses.
    let bytes = build(&Spec::valid());
    let font = Font::parse(&bytes).expect("valid");
    let mut glyph = GlyphBitmap::empty();
    font.rasterize('A', 16, &mut glyph).expect("A rasterizes");
    assert!(glyph.width > 0 && glyph.height > 0);
    assert_eq!(
        font.rasterize('B', 16, &mut glyph),
        Err(FontError::MissingGlyph)
    );
    assert_eq!((glyph.width, glyph.height), (0, 0));
    assert_eq!((glyph.left, glyph.top, glyph.advance_q6), (0, 0, 0));
    assert!(
        glyph.coverage.iter().all(|&value| value == 0),
        "a refusal must not leave a partially-rasterized glyph behind"
    );
    // Same for an out-of-range size on a covered codepoint.
    font.rasterize('A', 16, &mut glyph).expect("A again");
    assert_eq!(
        font.rasterize('A', 2, &mut glyph),
        Err(FontError::SizeOutOfRange)
    );
    assert_eq!((glyph.width, glyph.height), (0, 0));
    assert!(glyph.coverage.iter().all(|&value| value == 0));
}

#[test]
fn the_size_range_is_enforced() {
    let bytes = build(&Spec::valid());
    let font = Font::parse(&bytes).expect("valid");
    let mut out = GlyphBitmap::empty();
    for px in [0u8, 7, 33, 255] {
        assert_eq!(
            font.rasterize('A', px, &mut out),
            Err(FontError::SizeOutOfRange)
        );
    }
    for px in [8u8, 16, 32] {
        font.rasterize('A', px, &mut out).expect("size is accepted");
    }
}

#[test]
fn the_glyph_offset_helper_reads_the_real_table() {
    let bytes = build(&Spec::valid());
    let offset = glyph_offset(&bytes);
    assert!(offset < bytes.len());
    assert_eq!(&bytes[offset + 2..offset + 4], &be16(100));
}
