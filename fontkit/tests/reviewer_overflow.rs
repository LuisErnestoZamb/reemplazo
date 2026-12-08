//! Re-derive the rasterizer's 8.8 weight-arithmetic bound with a hostile
//! synthetic glyph.
//!
//! The parser accepts `unitsPerEm` 16..=16384 and MAX_PX is 32, so
//! `scale_q16 = px << 16 / upem` can reach 131072 and a legal i16 point
//! coordinate maps to ~16.7M in Q8.8. The bitmap box check only bounds the
//! *declared bbox*, never the points: a glyph whose header box is tiny but
//! whose on-curve point is huge reaches `quad()` with `bx ≈ 16.7M`, and the
//! final subdivision step multiplies it by `w2 = 256`.

use fontkit::{Font, GlyphBitmap};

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

/// One contour, three points: on (0,0), off (5,5), on (0x7FF0, 0).
/// The header bbox stays 0..16 so the bitmap box passes the 40 px cap.
fn hostile_glyph() -> Vec<u8> {
    let mut glyph = Vec::new();
    push16(&mut glyph, 1); // numberOfContours
    push16(&mut glyph, 0); // xMin
    push16(&mut glyph, 0); // yMin
    push16(&mut glyph, 16); // xMax
    push16(&mut glyph, 16); // yMax
    push16(&mut glyph, 2); // endPtsOfContours
    push16(&mut glyph, 0); // instructionLength
    // flags: p0 on, p1 off, p2 on; x/y are i16 deltas for each.
    glyph.extend_from_slice(&[0x01, 0x00, 0x01]);
    push16(&mut glyph, 0x7FF0); // p0 x delta -> 0x7FF0
    push16(&mut glyph, 0); // p1 x delta
    push16(&mut glyph, 0); // p2 x delta
    push16(&mut glyph, 0); // p0 y
    push16(&mut glyph, 0); // p1 y
    push16(&mut glyph, 0); // p2 y
    glyph.push(0); // short `loca` stores offset/2: the glyph must be even
    glyph
}

fn cmap_table() -> Vec<u8> {
    let mut sub = Vec::new();
    push16(&mut sub, 4);
    push16(&mut sub, 32);
    push16(&mut sub, 0);
    push16(&mut sub, 4);
    push16(&mut sub, 4);
    push16(&mut sub, 1);
    push16(&mut sub, 0);
    push16(&mut sub, 0x41);
    push16(&mut sub, -1);
    push16(&mut sub, 0);
    push16(&mut sub, 0x41);
    push16(&mut sub, -1);
    push16(&mut sub, 1 - 0x41);
    push16(&mut sub, 1);
    push16(&mut sub, 0);
    push16(&mut sub, 0);
    let mut table = Vec::new();
    push16(&mut table, 0);
    push16(&mut table, 1);
    push16(&mut table, 3);
    push16(&mut table, 1);
    push32(&mut table, 12);
    table.extend_from_slice(&sub);
    table
}

fn build(upem: u16) -> Vec<u8> {
    let glyph = hostile_glyph();
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&be32(0x0001_0000));
    head[12..16].copy_from_slice(&be32(0x5F0F_3CF5));
    head[18..20].copy_from_slice(&upem.to_be_bytes());
    head[50..52].copy_from_slice(&be16(0));

    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&be32(0x0001_0000));
    maxp[4..6].copy_from_slice(&2u16.to_be_bytes());

    let mut hhea = vec![0u8; 36];
    hhea[4..6].copy_from_slice(&be16(800));
    hhea[6..8].copy_from_slice(&be16(-200));
    hhea[34..36].copy_from_slice(&2u16.to_be_bytes());

    let mut hmtx = vec![0u8; 8];
    hmtx[0..2].copy_from_slice(&500u16.to_be_bytes());
    hmtx[4..6].copy_from_slice(&600u16.to_be_bytes());

    let mut loca = Vec::new();
    for entry in [0u16, 0, (glyph.len() / 2) as u16] {
        loca.extend_from_slice(&entry.to_be_bytes());
    }

    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"cmap", cmap_table()),
        (b"glyf", glyph),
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
    push16(&mut out, 128);
    push16(&mut out, 0);
    push16(&mut out, 0);
    let mut data = Vec::new();
    let mut offset = 12 + 16 * tables.len();
    for (tag, table) in tables.iter_mut() {
        out.extend_from_slice(*tag);
        push32(&mut out, 0);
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

#[test]
fn hostile_point_outside_a_tiny_bbox() {
    // upem 16 + px 32 is the maximum scale the public API admits.
    let bytes = build(16);
    let font = Font::parse(&bytes).expect("the hostile font is structurally valid");
    let mut out = GlyphBitmap::empty();
    let result = font.rasterize('A', 32, &mut out);
    println!("upem=16 px=32 -> {result:?}");
    // The point lies far outside the declared 16-unit box: the rasterizer must
    // refuse (a point outside the box is documented as a refusal), never panic
    // and never wrap into a plausible-looking segment.
    assert!(
        result.is_err(),
        "a hostile point must be refused, got {result:?}"
    );
}

#[test]
fn hostile_point_at_a_sane_upem_stays_bounded() {
    // Control: upem 2048 (the shipped font's) keeps every product inside i32.
    let bytes = build(2048);
    let font = Font::parse(&bytes).expect("valid");
    let mut out = GlyphBitmap::empty();
    let result = font.rasterize('A', 32, &mut out);
    println!("upem=2048 px=32 -> {result:?}");
}
