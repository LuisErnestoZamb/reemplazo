//! Coverage, bounds and cache behaviour over the whole bundled subset.
//!
//! The rasterizer's caps are only honest if the real font fits inside them at
//! every supported size. This file proves that by construction: every Latin-1
//! codepoint (plus the typographic extras the subset carries) is rasterized at
//! every size in `MIN_PX..=MAX_PX`, and any refusal fails the test. That also
//! pins the segment/point/crossing budgets as sufficient — a cap too small
//! would surface here as `OutlineTooComplex` or `TooManyPoints`.

use fontkit::{
    CACHE_CAPACITY, FontError, GlyphBitmap, GlyphCache, MAX_GLYPH_HEIGHT, MAX_GLYPH_WIDTH, MAX_PX,
    MIN_PX, embedded_font,
};

const EXTRAS: [char; 8] = ['—', '–', '“', '”', '‘', '’', '…', '×'];

#[test]
fn every_codepoint_rasterizes_at_every_supported_size() {
    let font = embedded_font().expect("the bundled subset parses");
    let mut rasterized = 0usize;
    let mut codepoints: Vec<char> = (0x20u32..=0xFF).filter_map(char::from_u32).collect();
    codepoints.extend_from_slice(&EXTRAS);
    for codepoint in codepoints {
        for px in MIN_PX..=MAX_PX {
            let mut glyph = GlyphBitmap::empty();
            font.rasterize(codepoint, px, &mut glyph)
                .unwrap_or_else(|error| panic!("{codepoint:?} at {px}px was refused: {error:?}"));
            assert!(
                usize::from(glyph.width) <= MAX_GLYPH_WIDTH
                    && usize::from(glyph.height) <= MAX_GLYPH_HEIGHT,
                "{codepoint:?} at {px}px exceeds the glyph box"
            );
            // Every ink pixel lies inside the declared bitmap; the padding to
            // the fixed row stride stays zero.
            let mut ink = 0u32;
            for y in 0..usize::from(glyph.height) {
                for x in 0..usize::from(glyph.width) {
                    ink += u32::from(glyph.coverage_at(x, y));
                }
                assert_eq!(glyph.coverage_at(usize::from(glyph.width), y), 0);
            }
            // Space-like codepoints carry an advance and no ink; everything
            // else must touch at least one pixel.
            // U+00AD (soft hyphen) is *not* blank: the subset carries a real
            // hyphen glyph for it, so it must produce ink.
            let blank = matches!(codepoint, ' ' | '\u{a0}');
            if !blank {
                assert!(ink > 0, "{codepoint:?} at {px}px produced no ink");
            } else {
                assert_eq!((glyph.width, glyph.height), (0, 0));
                assert!(glyph.advance_q6 > 0);
            }
            rasterized += 1;
        }
    }
    // 224 Latin-1 positions (including the two unassigned ones) + 8 extras,
    // times 25 sizes: the loop really covered the matrix.
    assert_eq!(
        rasterized,
        (0xE0 + EXTRAS.len()) * usize::from(MAX_PX - MIN_PX + 1)
    );
}

#[test]
fn rasterization_is_deterministic() {
    let font = embedded_font().expect("font");
    let mut first = GlyphBitmap::empty();
    let mut second = GlyphBitmap::empty();
    for codepoint in ['A', 'ñ', '?', 'g', '@', 'W'] {
        font.rasterize(codepoint, 17, &mut first).expect("first");
        font.rasterize(codepoint, 17, &mut second).expect("second");
        assert_eq!(first.width, second.width);
        assert_eq!(first.height, second.height);
        assert_eq!(first.left, second.left);
        assert_eq!(first.top, second.top);
        assert_eq!(first.advance_q6, second.advance_q6);
        assert_eq!(first.coverage, second.coverage);
    }
}

#[test]
fn the_widest_glyphs_fit_the_box_at_the_largest_size() {
    let font = embedded_font().expect("font");
    for codepoint in ['W', 'M', '@', 'm', 'w', '—'] {
        let mut glyph = GlyphBitmap::empty();
        font.rasterize(codepoint, MAX_PX, &mut glyph)
            .expect("wide glyph");
        assert!(glyph.width > 0);
        assert!(usize::from(glyph.width) < MAX_GLYPH_WIDTH);
    }
}

#[test]
fn advances_match_the_font_metrics() {
    let font = embedded_font().expect("font");
    // DejaVu Sans advances in font units (2048 upem): A 1401, space 651,
    // W 2024 — read back from the subset's `hmtx`.
    for (codepoint, units) in [('A', 1401u32), (' ', 651), ('W', 2025)] {
        for px in [8u8, 16, 32] {
            let expected =
                ((u64::from(units) * u64::from(px)) << 6) / u64::from(font.units_per_em());
            assert_eq!(
                font.advance_q6(codepoint, px),
                expected as i32,
                "{codepoint:?} at {px}px"
            );
        }
    }
    // The ascent is the hhea ascender scaled the same way.
    assert!(font.ascent_px(16) > 0);
    assert!(font.descent_px(16) > 0);
    assert!(font.ascent_px(32) > font.ascent_px(16));
}

#[test]
fn the_cache_fills_to_capacity_and_evicts_round_robin() {
    let font = embedded_font().expect("font");
    let mut cache = GlyphCache::new();
    assert!(cache.is_empty());
    assert_eq!(cache.len(), 0);

    let vocabulary: Vec<char> = ('a'..='z').chain('A'..='F').collect();
    assert_eq!(vocabulary.len(), CACHE_CAPACITY);
    for codepoint in &vocabulary {
        cache.get(&font, *codepoint, 16).expect("cached");
    }
    assert_eq!(cache.len(), CACHE_CAPACITY);
    let (hits, misses) = cache.counters();
    assert_eq!((hits, misses), (0, CACHE_CAPACITY as u32));

    // Re-reading is a hit and must return the same bitmap as the font.
    let mut direct = GlyphBitmap::empty();
    font.rasterize('a', 16, &mut direct).expect("direct");
    let cached = cache.get(&font, 'a', 16).expect("hit");
    assert_eq!(cached.coverage, direct.coverage);
    assert_eq!(cached.advance_q6, direct.advance_q6);
    assert_eq!(cache.counters().0, 1);
    assert_eq!(cache.len(), CACHE_CAPACITY);

    // A 33rd distinct glyph evicts the oldest slot; the table never grows.
    cache.get(&font, '0', 16).expect("evicting insert");
    assert_eq!(cache.len(), CACHE_CAPACITY);
    assert_eq!(cache.counters().1, CACHE_CAPACITY as u32 + 1);
    // The evicted glyph is a miss again, but still resolves correctly.
    let reloaded = cache.get(&font, 'a', 16).expect("reloaded");
    assert_eq!(reloaded.coverage, direct.coverage);

    // The same codepoint at another size is a different entry.
    let before = cache.len();
    cache.get(&font, 'b', 20).expect("second size");
    assert_eq!(
        cache.len(),
        before,
        "the cache is full: eviction, not growth"
    );
}

#[test]
fn a_refused_glyph_leaves_no_cache_entry() {
    let font = embedded_font().expect("font");
    let mut cache = GlyphCache::new();
    assert_eq!(
        cache.get(&font, 'A', 0).map(|_| ()),
        Err(FontError::SizeOutOfRange)
    );
    assert_eq!(
        cache.get(&font, 'A', 33).map(|_| ()),
        Err(FontError::SizeOutOfRange)
    );
    assert_eq!(cache.len(), 0, "a refusal must not occupy a slot");
    assert_eq!(cache.counters(), (0, 0));
    cache.get(&font, 'A', 16).expect("a legal size still works");
    assert_eq!(cache.len(), 1);
}
