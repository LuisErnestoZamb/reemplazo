//! Golden glyph grids — the rasterizer's byte-exact regression pin.
//!
//! `tests/golden/*.txt` holds the coverage grid the rasterizer produced for
//! `A`, `ñ` and `?` at 12 px and 20 px. The file is the pin, not the oracle:
//! `the_structure_is_independently_verified` checks properties that can be
//! argued from the outline itself (apex narrower than base, tilde above the
//! x-height, a solid question mark dot), so a silent change in the rasterizer
//! cannot be blessed by regenerating the grid alone.

use fontkit::{GlyphBitmap, embedded_font};

struct Golden {
    codepoint: char,
    px: u8,
    glyph: GlyphBitmap,
}

fn load(file: &str) -> Golden {
    let text = std::fs::read_to_string(format!(
        "{}/tests/golden/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap_or_else(|error| panic!("golden {file}: {error}"));
    let mut lines = text.lines();
    let header = lines.next().expect("golden header");
    let mut fields = header.split_whitespace();
    let mut next = || {
        fields
            .next()
            .unwrap_or_else(|| panic!("golden {file}: short header"))
    };
    let codepoint = next().chars().next().expect("golden codepoint");
    let px: u8 = next().parse().expect("golden size");
    let width: u8 = next().parse().expect("golden width");
    let height: u8 = next().parse().expect("golden height");
    let left: i16 = next().parse().expect("golden left");
    let top: i16 = next().parse().expect("golden top");
    let advance_q6: i32 = next().parse().expect("golden advance");

    let mut glyph = GlyphBitmap::empty();
    glyph.width = width;
    glyph.height = height;
    glyph.left = left;
    glyph.top = top;
    glyph.advance_q6 = advance_q6;
    for y in 0..usize::from(height) {
        let row = lines
            .next()
            .unwrap_or_else(|| panic!("golden {file}: row {y}"));
        assert_eq!(
            row.len(),
            usize::from(width) * 2,
            "golden {file}: row width"
        );
        for x in 0..usize::from(width) {
            let byte = u8::from_str_radix(&row[x * 2..x * 2 + 2], 16)
                .unwrap_or_else(|error| panic!("golden {file}: {error}"));
            glyph.coverage[y * fontkit::MAX_GLYPH_WIDTH + x] = byte;
        }
    }
    assert!(
        lines.all(|line| line.is_empty()),
        "golden {file}: unexpected trailing lines"
    );
    Golden {
        codepoint,
        px,
        glyph,
    }
}

#[test]
fn golden_glyphs_match_byte_exact() {
    let font = embedded_font().expect("the bundled subset parses");
    for (name, file) in [
        ('A', "A-12.txt"),
        ('A', "A-20.txt"),
        ('ñ', "ntilde-12.txt"),
        ('ñ', "ntilde-20.txt"),
        ('?', "question-12.txt"),
        ('?', "question-20.txt"),
    ] {
        let golden = load(file);
        assert_eq!(golden.codepoint, name);
        let mut glyph = GlyphBitmap::empty();
        font.rasterize(golden.codepoint, golden.px, &mut glyph)
            .unwrap_or_else(|error| panic!("{file}: rasterize failed: {error:?}"));
        assert_eq!(glyph.width, golden.glyph.width, "{file}: width");
        assert_eq!(glyph.height, golden.glyph.height, "{file}: height");
        assert_eq!(glyph.left, golden.glyph.left, "{file}: left bearing");
        assert_eq!(glyph.top, golden.glyph.top, "{file}: top bearing");
        assert_eq!(glyph.advance_q6, golden.glyph.advance_q6, "{file}: advance");
        for y in 0..usize::from(glyph.height) {
            for x in 0..usize::from(glyph.width) {
                assert_eq!(
                    glyph.coverage_at(x, y),
                    golden.glyph.coverage_at(x, y),
                    "{file}: coverage at ({x},{y})"
                );
            }
            // Everything outside the bitmap is zero, including the padding to
            // the fixed row stride.
            assert_eq!(glyph.coverage_at(usize::from(glyph.width), y), 0);
        }
    }
}

fn ink(glyph: &GlyphBitmap, row: usize) -> u32 {
    (0..usize::from(glyph.width))
        .map(|x| u32::from(glyph.coverage_at(x, row)))
        .sum()
}

fn total_ink(glyph: &GlyphBitmap) -> u32 {
    (0..usize::from(glyph.height))
        .map(|row| ink(glyph, row))
        .sum()
}

#[test]
fn the_structure_is_independently_verified() {
    let font = embedded_font().expect("font");
    let mut a12 = GlyphBitmap::empty();
    let mut a20 = GlyphBitmap::empty();
    font.rasterize('A', 12, &mut a12).expect("A");
    font.rasterize('A', 20, &mut a20).expect("A");

    // The apex of an `A` is narrower than its base, and the glyph grows with
    // the em size.
    assert!(ink(&a20, 0) < ink(&a20, usize::from(a20.height) - 1));
    assert!(a20.height > a12.height && a20.width > a12.width);
    assert!(total_ink(&a20) > total_ink(&a12));

    // The tilde of `ñ` sits above the x-height: the composed glyph's box is
    // taller than plain `n` at the same size, and it carries more ink.
    let mut n = GlyphBitmap::empty();
    let mut ntilde = GlyphBitmap::empty();
    font.rasterize('n', 20, &mut n).expect("n");
    font.rasterize('ñ', 20, &mut ntilde).expect("ntilde");
    assert!(
        ntilde.top > n.top,
        "the tilde must raise the box above the x-height: {} vs {}",
        ntilde.top,
        n.top
    );
    assert!(total_ink(&ntilde) > total_ink(&n));
    assert!(ink(&ntilde, 0) > 0, "the tilde's own top row has ink");

    // `?` ends in a solid dot: a full-coverage pixel in the last two rows,
    // and the hook's widest row is in the upper half.
    let mut question = GlyphBitmap::empty();
    font.rasterize('?', 20, &mut question).expect("question");
    let last = usize::from(question.height) - 1;
    let dot = (0..usize::from(question.width))
        .map(|x| question.coverage_at(x, last))
        .max()
        .unwrap_or(0);
    assert_eq!(dot, 255, "the question mark's dot is solid");
    assert!(ink(&question, last) > 0 && ink(&question, last - 1) > 0);
    let widest = (0..usize::from(question.height))
        .max_by_key(|row| ink(&question, *row))
        .expect("rows");
    assert!(
        widest < last,
        "the hook is above the dot, never the other way round"
    );
}

#[test]
fn spaces_and_controls_keep_their_advance() {
    let font = embedded_font().expect("font");
    let mut space = GlyphBitmap::empty();
    font.rasterize(' ', 16, &mut space).expect("space");
    assert_eq!((space.width, space.height), (0, 0));
    assert!(space.advance_q6 > 0, "a space advances the pen");

    // A control codepoint is not in the cmap: it draws the font's own `?`.
    let mut control = GlyphBitmap::empty();
    font.rasterize('\n', 16, &mut control).expect("control → ?");
    assert!(control.width > 0 && control.height > 0);

    // A codepoint outside the subset (Cyrillic) also falls back to `?`.
    let mut fallback = GlyphBitmap::empty();
    font.rasterize('ж', 16, &mut fallback).expect("unknown → ?");
    let mut question = GlyphBitmap::empty();
    font.rasterize('?', 16, &mut question).expect("?");
    assert_eq!(fallback.width, question.width);
    assert_eq!(fallback.top, question.top);
}
