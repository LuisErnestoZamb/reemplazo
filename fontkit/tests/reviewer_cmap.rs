//! The cmap-4 `idRangeOffset` branch, which the shipped subset never uses
//! (every range word is 0) and the checked-in tests never craft.

use fontkit::Font;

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

fn square_glyph() -> Vec<u8> {
    let mut glyph = Vec::new();
    push16(&mut glyph, 1);
    push16(&mut glyph, 100);
    push16(&mut glyph, 0);
    push16(&mut glyph, 900);
    push16(&mut glyph, 800);
    push16(&mut glyph, 3);
    push16(&mut glyph, 0);
    glyph.extend_from_slice(&[0x21, 0x21, 0x11, 0x21]);
    push16(&mut glyph, 100);
    push16(&mut glyph, 800);
    push16(&mut glyph, -800);
    push16(&mut glyph, 800);
    glyph
}

/// `range_word` goes into idRangeOffset[0]; the glyphIdArray word follows the
/// two idRangeOffset entries (offsets 32 and 34) and maps 'A' to `array_word`.
fn cmap_table(range_word: u16, array_word: u16) -> Vec<u8> {
    let mut sub = Vec::new();
    push16(&mut sub, 4); // format
    push16(&mut sub, 36); // length (header + 4 arrays + 2 array words)
    push16(&mut sub, 0); // language
    push16(&mut sub, 4); // segCountX2
    push16(&mut sub, 4); // searchRange
    push16(&mut sub, 1); // entrySelector
    push16(&mut sub, 0); // rangeShift
    push16(&mut sub, 0x41); // endCode[0]
    push16(&mut sub, -1); // endCode[1]
    push16(&mut sub, 0); // reservedPad
    push16(&mut sub, 0x41); // startCode[0]
    push16(&mut sub, -1); // startCode[1]
    push16(&mut sub, 0); // idDelta[0]
    push16(&mut sub, 1); // idDelta[1]
    push16(&mut sub, range_word as i16); // idRangeOffset[0]
    push16(&mut sub, 0); // idRangeOffset[1]
    push16(&mut sub, array_word as i16); // glyphIdArray[0]
    push16(&mut sub, 0); // glyphIdArray[1]

    let mut table = Vec::new();
    push16(&mut table, 0);
    push16(&mut table, 1);
    push16(&mut table, 3);
    push16(&mut table, 1);
    push32(&mut table, 12);
    table.extend_from_slice(&sub);
    table
}

fn build(range_word: u16, array_word: u16) -> Vec<u8> {
    let glyph = square_glyph();
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&be32(0x0001_0000));
    head[12..16].copy_from_slice(&be32(0x5F0F_3CF5));
    head[18..20].copy_from_slice(&1024u16.to_be_bytes());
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
        (b"cmap", cmap_table(range_word, array_word)),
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
fn the_id_range_offset_path_resolves() {
    // idRangeOffset[0] = 4 -> address = &idRangeOffset[0] + 4 + 2*(code-start)
    //                       = 28 + 4 = 32 = glyphIdArray[0] = 1.
    let bytes = build(4, 1);
    let font = Font::parse(&bytes).expect("valid");
    assert_eq!(
        font.glyph_index('A'),
        Some(1),
        "the glyphIdArray path maps A -> 1"
    );
}

#[test]
fn a_range_word_past_the_subtable_is_refused() {
    // 0xFFFF from offset 28 lands far outside the 36-byte subtable: the lookup
    // must refuse (BadCmap inside `lookup`, surfaced as None by glyph_index).
    let bytes = build(0xFFFF, 1);
    let font = Font::parse(&bytes).expect("valid");
    assert_eq!(font.glyph_index('A'), None);
}

#[test]
fn a_zero_array_word_means_notdef() {
    let bytes = build(4, 0);
    let font = Font::parse(&bytes).expect("valid");
    assert_eq!(
        font.glyph_index('A'),
        None,
        "raw 0 is the .notdef convention"
    );
}
