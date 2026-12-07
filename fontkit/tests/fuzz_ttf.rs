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

use fontkit::{Font, GlyphBitmap, MAX_PX, MIN_PX, embedded_font_bytes};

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
