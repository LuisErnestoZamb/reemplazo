//! Readback helpers for the browser's VGA-frame proofs.

use crate::apps::screen;

/// First `(x, y)` of the actual text buffer holding `needle` as
/// consecutive glyph bytes. Bounded by the screen geometry.
pub(crate) fn locate(needle: &[u8]) -> Option<(usize, usize)> {
    let (cols, rows) = screen::dims()?;
    if needle.is_empty() || needle.len() > cols {
        return None;
    }
    for y in 0..rows {
        for x in 0..=cols - needle.len() {
            let mut holds = true;
            for (i, want) in needle.iter().enumerate() {
                match crate::vga::peek_cell(x + i, y) {
                    Some((glyph, _)) if glyph == *want => {}
                    _ => {
                        holds = false;
                        break;
                    }
                }
            }
            if holds {
                return Some((x, y));
            }
        }
    }
    None
}

/// The attribute byte of one cell, or `None` out of range.
pub(crate) fn attr_at(x: usize, y: usize) -> Option<u8> {
    crate::vga::peek_cell(x, y).map(|(_, attr)| attr)
}

/// Do the cells of `needle` starting at `(x, y)` all carry `attr`?
pub(crate) fn run_holds_attr(x: usize, y: usize, needle: &[u8], attr: u8) -> bool {
    needle.iter().enumerate().all(|(i, _)| {
        x.checked_add(i)
            .and_then(|cell| attr_at(cell, y))
            .is_some_and(|got| got == attr)
    })
}

/// Does row `y` of the *actual* text buffer hold `needle` as
/// consecutive glyph bytes? (The `VGA_OK`/`TUI_OK` readback style.)
pub(crate) fn row_holds(y: usize, needle: &[u8]) -> bool {
    let Some((cols, rows)) = screen::dims() else {
        return false;
    };
    if y >= rows || needle.is_empty() || needle.len() > cols {
        return false;
    }
    for x in 0..=cols - needle.len() {
        let mut holds = true;
        for (i, want) in needle.iter().enumerate() {
            match crate::vga::peek_cell(x + i, y) {
                Some((glyph, _)) if glyph == *want => {}
                _ => {
                    holds = false;
                    break;
                }
            }
        }
        if holds {
            return true;
        }
    }
    false
}

/// The first row of the *actual* text buffer holding `needle`.
pub(crate) fn row_with(needle: &[u8]) -> Option<usize> {
    let (_, rows) = screen::dims()?;
    (0..rows).find(|&y| row_holds(y, needle))
}

/// Does any row hold `needle`?
pub(crate) fn screen_anywhere(needle: &[u8]) -> bool {
    row_with(needle).is_some()
}

/// Does any cell of row `y` of the actual text buffer carry `attr`?
pub(crate) fn row_holds_attr(y: usize, attr: u8) -> bool {
    let Some((cols, rows)) = screen::dims() else {
        return false;
    };
    if y >= rows {
        return false;
    }
    (0..cols).any(|x| crate::vga::peek_cell(x, y).is_some_and(|(_, a)| a == attr))
}
