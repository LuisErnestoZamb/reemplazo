//! Fixed-capacity glyph cache: `(codepoint, size)` → coverage bitmap.
//!
//! The cache exists so a consumer that can afford the static storage (a ring-3
//! app with its own arena) rasterizes each glyph once per size. It never grows:
//! the slot table is a fixed array and eviction is round-robin, so a text run
//! with thousands of distinct codepoints degrades to rasterizing (a bounded,
//! per-glyph cost) instead of allocating.

use crate::{Font, FontError, GlyphBitmap};

/// Cache entries. One title line is ~35 glyphs at one size; 32 slots hold a
/// whole chrome vocabulary and the ring-3 widgets in common use.
pub const CACHE_CAPACITY: usize = 32;

#[derive(Clone, Copy)]
struct Entry {
    used: bool,
    codepoint: u32,
    px: u8,
    bitmap: GlyphBitmap,
}

const EMPTY: Entry = Entry {
    used: false,
    codepoint: 0,
    px: 0,
    bitmap: GlyphBitmap::empty(),
};

/// Bounded glyph cache with round-robin eviction.
pub struct GlyphCache {
    entries: [Entry; CACHE_CAPACITY],
    next: usize,
    hits: u32,
    misses: u32,
}

impl GlyphCache {
    pub const fn new() -> Self {
        Self {
            entries: [EMPTY; CACHE_CAPACITY],
            next: 0,
            hits: 0,
            misses: 0,
        }
    }

    /// Look a glyph up, rasterizing into the next round-robin slot on a miss.
    ///
    /// A rasterization refusal leaves no entry behind and propagates the
    /// error: an evicted slot is never returned as a stale glyph.
    pub fn get(
        &mut self,
        font: &Font<'_>,
        codepoint: char,
        px: u8,
    ) -> Result<&GlyphBitmap, FontError> {
        let code = u32::from(codepoint);
        if let Some(index) = self.find(code, px) {
            self.hits = self.hits.saturating_add(1);
            return Ok(&self.entries[index].bitmap);
        }
        let slot = self.next;
        self.next = (self.next + 1) % CACHE_CAPACITY;
        // Rasterize into a scratch entry first: a refusal must not clobber the
        // slot it would have occupied.
        let mut bitmap = GlyphBitmap::empty();
        font.rasterize(codepoint, px, &mut bitmap)?;
        self.entries[slot] = Entry {
            used: true,
            codepoint: code,
            px,
            bitmap,
        };
        self.misses = self.misses.saturating_add(1);
        Ok(&self.entries[slot].bitmap)
    }

    fn find(&self, codepoint: u32, px: u8) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.used && entry.codepoint == codepoint && entry.px == px)
    }

    /// Occupied slots (`0..=CACHE_CAPACITY`).
    pub fn len(&self) -> usize {
        self.entries.iter().filter(|entry| entry.used).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Cache hits and misses since construction (host-visible counters).
    pub const fn counters(&self) -> (u32, u32) {
        (self.hits, self.misses)
    }
}

impl Default for GlyphCache {
    fn default() -> Self {
        Self::new()
    }
}
