//! The D-57 fuzz target: the parser and the rasterizer must never panic.
//!
//! Packet 50 §4 puts the parser and its fuzz target in the same increment (the
//! `01792fa` rule). The generator is a seeded xorshift64\* so a failure is
//! reproducible from the printed seed; `catch_unwind` turns a panic into a
//! test failure that names the iteration, and every accepted font is pushed
//! through cmap lookup, metrics and rasterization at four sizes, so a panic
//! anywhere in the glyph path is caught, not just in `parse`.
//!
//! The invariant is **no panic and no unbounded work**: a hostile font either
//! parses (and then every stage is bounded by the fixed caps) or is refused
//! with a `FontError`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use fontkit::{Font, FontError, GlyphBitmap, MAX_PX, MIN_PX, embedded_font_bytes};

/// Seeded xorshift64\* — tiny, deterministic, and printable for reproduction.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next() % bound as u64) as usize
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 24) as u8
    }
}

const ITERATIONS: usize = 20_000;
const GLYPHS: [(char, u8); 4] = [('A', 8), ('ñ', 16), ('?', 24), ('W', MAX_PX)];

fn exercise(bytes: &[u8]) {
    let Ok(font) = Font::parse(bytes) else {
        return;
    };
    // A parsed font must answer every query without panicking.
    let _ = font.glyph_index('A');
    let _ = font.glyph_index('ñ');
    let _ = font.glyph_index('\u{10FFFF}');
    let _ = font.advance_q6('A', 16);
    let _ = font.ascent_px(16);
    let _ = font.descent_px(16);
    for (codepoint, px) in GLYPHS {
        let mut glyph = GlyphBitmap::empty();
        let _ = font.rasterize(codepoint, px, &mut glyph);
        // Whatever the outcome, the bitmap the caller sees stays in bounds.
        assert!(usize::from(glyph.width) <= fontkit::MAX_GLYPH_WIDTH);
        assert!(usize::from(glyph.height) <= fontkit::MAX_GLYPH_HEIGHT);
    }
    // Sizes at and just outside the range, including the extremes.
    for px in [0, MIN_PX - 1, MIN_PX, MAX_PX, MAX_PX + 1, 255] {
        let mut glyph = GlyphBitmap::empty();
        let _ = font.rasterize('A', px, &mut glyph);
    }
}

#[test]
fn hostile_bytes_never_panic() {
    let embedded = embedded_font_bytes();
    let mut rng = Rng::new(0x9E37_79B9_7F4A_7C15);
    let mut parsed = 0usize;
    let mut refused = 0usize;

    for iteration in 0..ITERATIONS {
        let bytes = match iteration % 4 {
            // Pure noise: exercises the directory and every header field.
            0 => {
                let length = rng.below(8 * 1024);
                let mut buffer = vec![0u8; length];
                for byte in &mut buffer {
                    *byte = rng.byte();
                }
                buffer
            }
            // Noise behind a plausible sfnt version, so the parser gets past
            // the first check and into the directory.
            1 => {
                let length = 12 + rng.below(4 * 1024);
                let mut buffer = vec![0u8; length];
                for byte in &mut buffer {
                    *byte = rng.byte();
                }
                buffer[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
                // A plausible table count (1..=32).
                buffer[4..6].copy_from_slice(&(1 + rng.below(32) as u16).to_be_bytes());
                buffer
            }
            // A truncated real font: every prefix length must be handled.
            2 => {
                let length = rng.below(embedded.len());
                embedded[..length].to_vec()
            }
            // A real font with a handful of mutated bytes: table offsets,
            // lengths, glyph flags and coordinates all live here.
            _ => {
                let mut buffer = embedded.to_vec();
                let mutations = 1 + rng.below(8);
                for _ in 0..mutations {
                    let at = rng.below(buffer.len());
                    buffer[at] = rng.byte();
                }
                // Occasionally plant a hostile 32-bit word where a table
                // offset or length would be read.
                if rng.below(4) == 0 {
                    let at = rng.below(buffer.len().saturating_sub(4));
                    let hostile =
                        [0x0000_0000u32, 0xFFFF_FFFF, 0x7FFF_FFFF, 0x0000_FFFF][rng.below(4)];
                    buffer[at..at + 4].copy_from_slice(&hostile.to_be_bytes());
                }
                buffer
            }
        };

        let outcome = catch_unwind(AssertUnwindSafe(|| exercise(&bytes)));
        assert!(
            outcome.is_ok(),
            "iteration {iteration} panicked on {} hostile bytes",
            bytes.len()
        );
        if Font::parse(&bytes).is_ok() {
            parsed += 1;
        } else {
            refused += 1;
        }
    }

    assert_eq!(parsed + refused, ITERATIONS);
    // Sanity: the generator must reach the *inside* of the parser, otherwise
    // the target would only be exercising the version check.
    assert!(
        refused > ITERATIONS / 2,
        "the corpus is too tame: {refused}"
    );
    assert!(parsed > 0, "no mutation ever parsed");
    println!("fontkit fuzz: {ITERATIONS} iterations, {parsed} parsed, {refused} refused");
}

/// The extreme-scale hostile shape the mutation corpus lacked: a structurally
/// valid font with the smallest legal `upem` (16), a 16-unit box, and one
/// contour whose points all sit at 32752. Device-space Q8.8 then reaches
/// ~16.7M at 32 px and the quadratic weights used to overflow `i32`; the
/// rasterizer must refuse the outline (the header box is the bound), not panic.
fn hostile_extreme_font() -> Vec<u8> {
    fn be16(value: i16) -> [u8; 2] {
        (value as u16).to_be_bytes()
    }
    fn push16(out: &mut Vec<u8>, value: i16) {
        out.extend_from_slice(&be16(value));
    }
    fn push32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_be_bytes());
    }

    let mut glyph = Vec::new();
    push16(&mut glyph, 1); // numberOfContours
    push16(&mut glyph, 0); // xMin
    push16(&mut glyph, 0); // yMin
    push16(&mut glyph, 16); // xMax
    push16(&mut glyph, 16); // yMax
    push16(&mut glyph, 3); // endPtsOfContours: four points
    push16(&mut glyph, 0); // instructionLength
    glyph.extend_from_slice(&[0x01, 0x00, 0x01, 0x01]); // on, off, on, on
    for index in 0..4 {
        push16(&mut glyph, if index == 0 { 32752 } else { 0 });
    }
    for index in 0..4 {
        push16(&mut glyph, if index == 0 { 32752 } else { 0 });
    }

    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&16u16.to_be_bytes());
    head[50..52].copy_from_slice(&0i16.to_be_bytes());

    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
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

    // One format-4 subtable: 'A' → glyph 1 plus the 0xFFFF terminator.
    let mut sub = Vec::new();
    for value in [
        4i16,
        32,
        0,
        4,
        4,
        1,
        0,
        0x41,
        -1,
        0,
        0x41,
        -1,
        1 - 0x41,
        1,
        0,
        0,
    ] {
        push16(&mut sub, value);
    }
    let mut cmap = Vec::new();
    push16(&mut cmap, 0);
    push16(&mut cmap, 1);
    push16(&mut cmap, 3);
    push16(&mut cmap, 1);
    push32(&mut cmap, 12);
    cmap.extend_from_slice(&sub);

    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"cmap", cmap),
        (b"glyf", glyph),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
    ];
    let mut out = Vec::new();
    push32(&mut out, 0x0001_0000);
    push16(&mut out, tables.len() as i16);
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
fn the_extreme_scale_shape_reaches_the_corpus_and_is_refused() {
    let hostile = hostile_extreme_font();
    let font = Font::parse(&hostile).expect("the shape is structurally valid");
    let mut glyph = GlyphBitmap::empty();
    assert_eq!(
        font.rasterize('A', MAX_PX, &mut glyph),
        Err(FontError::BadOutline),
        "the outline leaves its declared box: a refusal, not a panic"
    );
    assert_eq!((glyph.width, glyph.height), (0, 0));

    // The exact shape and its mutations run through the same `catch_unwind`
    // exercise as the rest of the fuzz corpus.
    let mut rng = Rng::new(0x0F1E_2D3C_4B5A_6978);
    let mut buffer = hostile.clone();
    for iteration in 0..2_000 {
        let outcome = catch_unwind(AssertUnwindSafe(|| exercise(&buffer)));
        assert!(
            outcome.is_ok(),
            "extreme-shape iteration {iteration} panicked"
        );
        let at = rng.below(buffer.len());
        buffer[at] = rng.byte();
    }
}

#[test]
fn every_single_byte_mutation_of_the_header_is_safe() {
    // The first 12 + 16 × numTables bytes are the directory: mutate each byte
    // of the real font's directory to 0x00 and 0xFF and require no panic.
    let embedded = embedded_font_bytes();
    let directory_bytes = 12 + 16 * usize::from(u16::from_be_bytes([embedded[4], embedded[5]]));
    assert!(directory_bytes <= embedded.len());
    for at in 0..directory_bytes {
        for replacement in [0x00u8, 0x01, 0x7F, 0x80, 0xFE, 0xFF] {
            let mut buffer = embedded.to_vec();
            buffer[at] = replacement;
            let outcome = catch_unwind(AssertUnwindSafe(|| exercise(&buffer)));
            assert!(
                outcome.is_ok(),
                "directory byte {at} = {replacement:#04x} panicked"
            );
        }
    }
}
