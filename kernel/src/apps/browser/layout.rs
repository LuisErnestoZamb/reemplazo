//! Line building: block flow and word wrapping at the viewport width.

use super::*;

// ---------------------------------------------------------------------------
// Line building: block flow + word wrap at the viewport width
// ---------------------------------------------------------------------------

/// Split `s` at the `n`-th char (both parts on char boundaries).
/// `n == 0` → `("", s)`; `n ≥ len` → `(s, "")`.
fn split_at_chars(s: &str, n: usize) -> (&str, &str) {
    for (taken, (i, _)) in s.char_indices().enumerate() {
        if taken == n {
            return s.split_at(i);
        }
    }
    (s, "")
}

/// Greedy line builder. Every buffer it touches is bounded: a line
/// never exceeds the current width, the line list never exceeds
/// `cap`, and the width-override stack is capped at
/// [`WIDTH_STACK_CAP`].
struct LineBuilder {
    lines: Vec<Vec<Cell>>,
    cur: Vec<Cell>,
    /// Viewport wrap width (the floor for every override).
    base_width: usize,
    /// CSS `width` overrides of the enclosing blocks (cells).
    widths: Vec<usize>,
    cap: usize,
    full: bool,
    indent: usize,
    pending_marker: Option<String>,
    /// Cells before this offset are prefix (indent + marker); content
    /// starts here.
    line_start: usize,
    line_started: bool,
    pre: bool,
    pending_space: bool,
}

impl LineBuilder {
    fn new(width: usize, cap: usize) -> Self {
        LineBuilder {
            lines: Vec::new(),
            cur: Vec::new(),
            // width ≥ 1 keeps the hard-break loop's progress proof
            // (the proof's MIN_COLS is far above this floor).
            base_width: width.max(1),
            widths: Vec::new(),
            cap,
            full: false,
            indent: 0,
            pending_marker: None,
            line_start: 0,
            line_started: false,
            pre: false,
            pending_space: false,
        }
    }

    /// The wrap width in effect (innermost CSS `width` or the viewport).
    fn width(&self) -> usize {
        self.widths
            .last()
            .copied()
            .unwrap_or(self.base_width)
            .max(1)
    }

    /// Enter a CSS-width block: the wrap width changes on a fresh line.
    fn push_width(&mut self, cells: usize) {
        self.flush();
        if self.widths.len() < WIDTH_STACK_CAP {
            self.widths.push(cells.max(1));
        }
    }

    /// Leave the innermost CSS-width block.
    fn pop_width(&mut self) {
        self.flush();
        self.widths.pop();
    }

    /// True once real content (beyond indent/marker) sits on the line.
    fn has_content(&self) -> bool {
        self.line_started && self.cur.len() > self.line_start
    }

    /// Start the current line: indent prefix, then the pending list
    /// marker (first line of an item only).
    fn ensure_line(&mut self) {
        if self.line_started {
            return;
        }
        self.line_started = true;
        self.line_start = 0;
        let indent = self.indent.min(self.width().saturating_sub(1));
        for _ in 0..indent {
            self.cur.push(Cell {
                ch: ' ',
                s: S::normal(),
            });
            self.line_start += 1;
        }
        if let Some(marker) = self.pending_marker.take() {
            for ch in marker.chars() {
                if self.cur.len() >= self.width() {
                    break;
                }
                self.cur.push(Cell { ch, s: S::normal() });
                self.line_start += 1;
            }
        }
    }

    /// End the current line (no-op when nothing was started — so
    /// block boundaries never invent blank lines on their own).
    fn flush(&mut self) {
        if !self.line_started {
            return;
        }
        self.line_started = false;
        self.pending_space = false;
        if self.full {
            self.cur.clear();
            return;
        }
        if self.lines.len() >= self.cap {
            self.full = true;
            self.cur.clear();
            return;
        }
        self.lines.push(core::mem::take(&mut self.cur));
    }

    /// Push an explicitly blank line (paragraph/heading separation).
    fn blank(&mut self) {
        if self.full {
            return;
        }
        if self.lines.len() >= self.cap {
            self.full = true;
            return;
        }
        self.lines.push(Vec::new());
    }

    fn block(&mut self, b: Blk) {
        self.flush();
        let before = match &b {
            Blk::Para { before, .. }
            | Blk::Heading { before, .. }
            | Blk::Pre { before, .. }
            | Blk::Div { before, .. }
            | Blk::ListItem { before, .. } => *before,
        };
        // CSS top margin/padding as real blank lines (bounded),
        // emitted before the block starts a line.
        for _ in 0..before.min(BLOCK_SPACE_CAP) {
            self.blank();
        }
        match b {
            Blk::Para { indent, .. } | Blk::Heading { indent, .. } => {
                // Separate consecutive blocks with one blank line, but
                // never start the document with one.
                if matches!(self.lines.last(), Some(l) if !l.is_empty()) {
                    self.blank();
                }
                self.indent = indent;
                self.pre = false;
                self.pending_marker = None;
            }
            Blk::Pre { indent, .. } => {
                self.indent = indent;
                self.pre = true;
                self.pending_marker = None;
            }
            Blk::Div { indent, .. } => {
                self.indent = indent;
                self.pre = false;
                self.pending_marker = None;
            }
            Blk::ListItem { marker, indent, .. } => {
                self.indent = indent;
                self.pre = false;
                self.pending_marker = marker;
                // The marker line exists even for an empty item; with
                // `list-style-type: none` nothing is forced (the item's
                // text starts the line instead).
                if self.pending_marker.is_some() {
                    self.ensure_line();
                }
            }
        }
        self.pending_space = false;
    }

    fn br(&mut self) {
        self.flush();
    }

    fn text(&mut self, s: &str, style: S) {
        if s.is_empty() {
            return;
        }
        if self.pre {
            self.text_pre(s, style);
            return;
        }
        // Whitespace at a run's edges sets (or clears) the pending
        // space that the next word consumes — this is what keeps
        // `<b>foo</b>bar` glued and `<b>foo</b> <i>bar</i>` spaced.
        if s.starts_with(char::is_whitespace) && self.has_content() {
            self.pending_space = true;
        }
        for word in s.split(char::is_whitespace) {
            if word.is_empty() {
                continue;
            }
            self.put_word(word, style);
            self.pending_space = true;
        }
        // Trailing whitespace keeps the pending space for the next
        // run (only when there is already content to separate from);
        // no trailing whitespace means the next run continues the
        // current word directly (`<b>foo</b>bar` stays glued).
        self.pending_space = if s.ends_with(char::is_whitespace) {
            self.has_content()
        } else {
            false
        };
    }

    /// Greedy wrap: fit the word (and its pending space); otherwise
    /// end the line and hard-break a word that cannot fit a whole one.
    fn put_word(&mut self, word: &str, style: S) {
        self.ensure_line();
        let wlen = word.chars().count();
        let space = usize::from(self.pending_space && self.has_content());
        let avail = self
            .width()
            .saturating_sub(self.cur.len())
            .saturating_sub(space);
        if wlen <= avail {
            if space == 1 {
                self.cur.push(Cell { ch: ' ', s: style });
            }
            for ch in word.chars() {
                self.cur.push(Cell { ch, s: style });
            }
            return;
        }
        // Wrap to a fresh line (a marker-only line is kept as-is).
        if self.line_started {
            self.flush();
        }
        self.ensure_line();
        let mut rest = word;
        loop {
            let avail = self.width().saturating_sub(self.cur.len());
            if avail == 0 {
                self.flush();
                self.ensure_line();
                continue;
            }
            let take_n = avail.min(rest.chars().count());
            let (head, tail) = split_at_chars(rest, take_n);
            for ch in head.chars() {
                self.cur.push(Cell { ch, s: style });
            }
            rest = tail;
            if rest.is_empty() {
                break;
            }
            self.flush();
            self.ensure_line();
        }
    }

    /// `<pre>` text: newlines are line breaks, spaces are kept, long
    /// lines hard-wrap at the width.
    fn text_pre(&mut self, s: &str, style: S) {
        for ch in s.chars() {
            if ch == '\n' {
                self.ensure_line();
                self.flush();
                continue;
            }
            self.ensure_line();
            if self.cur.len() >= self.width() {
                self.flush();
                self.ensure_line();
            }
            self.cur.push(Cell { ch, s: style });
        }
    }

    fn finish(mut self) -> Vec<Vec<Cell>> {
        self.flush();
        self.lines
    }
}

/// Flatten + line-build: the whole layout pipeline, iterative and
/// bounded on both ends. Returns the lines plus the page's link list
/// (same order as [`S::link`] ids).
pub(super) fn layout(doc: &Document, width: usize, cap: usize) -> (Vec<Vec<Cell>>, Vec<String>) {
    // One parse per render (docs/browser.md §5): every `<style>`
    // subtree's text, then the cascade per element during the walk.
    let sheet = Stylesheet::parse(&collect_styles(doc));
    let (items, links) = flatten(doc, &sheet, width);
    let mut builder = LineBuilder::new(width, cap);
    for item in items {
        match item {
            Item::Block(b) => builder.block(b),
            Item::Text(t, s) => builder.text(&t, s),
            Item::Break => builder.br(),
            Item::PushWidth(cells) => builder.push_width(cells),
            Item::PopWidth => builder.pop_width(),
        }
    }
    (builder.finish(), links)
}
