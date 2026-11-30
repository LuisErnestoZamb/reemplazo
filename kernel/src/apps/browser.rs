//! Milestones B2 + B3 (docs/browser.md §4 tree, §5 CSS, §6 layout and
//! rendering): the text-mode browser view, its `BROWSER_RENDER_OK` and
//! `BROWSER_CSS_OK` boot proofs.
//!
//! Three layers, all over the A1 screen layer (one rendering path for
//! every app — no fork):
//!
//! - **Tree**: [`dom::build`] (the host-tested arena builder) turns the
//!   fetch's bounded body sample into nodes. Every failure is
//!   fail-closed (`FATAL: browser:` + [`crate::halt`] via
//!   [`boot_proof`]).
//! - **Style** (B3): every `<style>` subtree's text (stored verbatim by
//!   `dom`) is concatenated and parsed **once per render** by
//!   `csscore`; inline `style=""` attributes go through the same
//!   declaration parser. [`flatten`] cascades per element and applies
//!   the result: `display:none` skips the subtree, colors become VGA
//!   attribute indices, `font-weight` the bright bit, `font-style` the
//!   dim half, left margins/paddings a block indent, `width` the block's
//!   wrap width, `list-style-type` the item marker. Inheritance follows
//!   CSS for color/font/decoration and — documented divergence — for
//!   `background-color` (the layout paints glyph cells only, no boxes).
//!   With no applicable CSS every element's [`Computed`] is default and
//!   the render is **byte-identical** to B2 (its proofs are the
//!   regression net).
//! - **Layout**: [`flatten`] walks the tree iteratively (explicit work
//!   stack — no recursion, depth already capped by `dom`) into a
//!   linear item stream, and [`LineBuilder`] turns that into positioned
//!   cells: block flow, greedy word wrap at the viewport width,
//!   headings by attribute (h1/h2 bold, h3–h6 dim+bold), list markers
//!   (`* ` bullet, `n. ` ordered, 2 cells of indent per nesting),
//!   `<pre>` whitespace preserved (newlines and double spaces, hard
//!   wrap), inline `<code>` dim, `<a>` **inverse** cells, `<br>` line
//!   breaks. Layout stops at [`LINE_CAP`] lines and at [`screen::dims`]
//!   bounds: a page that does not fit renders what fits, never panics.
//! - **Render**: [`render`] draws title bar (page `<title>`, cyan),
//!   the viewport (first `height-2` layout lines) and a status bar
//!   (sanitized URL, white-on-blue) through ratatui → `VgaBackend` →
//!   `screen::flush_diff` → `0xb8000`.
//!
//! **Glyph stance**: cells hold `char`s; text is UTF-8 (`dom` already
//! turned invalid bytes into `?`), U+00A0 is normalized to a plain
//! space at flatten time, and everything the CP437 font cannot draw
//! falls back to `?` in `screen::glyph` at draw time (the documented
//! docs/browser.md §6 rule — a full Unicode→CP437 table is later
//! polish). Serial output never carries page text: only the sanitized
//! URL and fixed strings reach `serial_println!`.
//!
//! # The proofs (both read back from `0xb8000`)
//!
//! 1. **The fetched page** (`http://example.com` — see
//!    `browser::RENDER_URL`): title bar holds `Example Domain`, the
//!    paragraph fragment renders with the wrapped tail on a later row
//!    (word wrap proven), the status bar holds the sanitized URL, and
//!    the raw `<style>` content does **not** leak into the flow. Its
//!    CSS declares only properties outside the B3 subset (documented
//!    in docs/browser.md §5), so this frame is the unstyled
//!    regression net.
//! 2. **An embedded layout fixture** — because today's example.com
//!    carries no `<h1>`, no `<a>` and no list, the features B2 specs
//!    (heading attributes, bullet/ordered markers + nesting indent,
//!    `<pre>` whitespace, dim `<code>`, inverse link cells,
//!    `display:none` skip) are asserted on a fixture document the
//!    kernel owns. Zero extra network cost, deterministic assertions.
//! 3. **A styled/unstyled CSS pair** (B3, [`css_boot_proof`]): the same
//!    fixture body rendered with and without a stylesheet, asserting
//!    the exact VGA attribute bytes (colors, background, bold), the
//!    margin/padding cell shift, `display:none` absence and — on the
//!    unstyled twin — the default attributes, so "CSS changed the
//!    frame" is machine-checked, not eyeballed. Then the real page is
//!    rendered once more with its own sheet applied (robustness pass;
//!    nothing is asserted about wire CSS).
//!
//! # B4: the navigation view
//!
//! [`Page`] is the render unit the interactive browser
//! (`apps::browse`) holds: the laid-out lines plus the **numbered link
//! list** and the title-bar text. Every `<a href>` the layout actually
//! renders is registered in document order (`apps/browser` assigns the
//! id at flatten time, so the list and the cells can never disagree);
//! [`draw`] takes the current selection and the scroll offset — the
//! selected link's inverse cells become black-on-yellow (`0x30`), the
//! rest stay inverse (`0x70`). With `sel: None` and `top: 0` the frame
//! is byte-identical to B2/B3, which is what keeps those proofs the
//! regression net.

mod layout;
mod proofs;
mod readback;
mod render;

pub use proofs::{boot_proof, css_boot_proof};
pub(crate) use readback::{
    attr_at, locate, row_holds, row_holds_attr, row_with, run_holds_attr, screen_anywhere,
};
pub(crate) use render::{Page, draw, draw_with, sanitize_display};

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use csscore::{Display, FontStyle, FontWeight, ListStyle, Stylesheet, Tree as CssTree};
use dom::{Document, NodeKind};

/// Smallest text geometry the proof accepts: 50 columns keep the
/// example.com paragraph's asserted fragments unsplit, 16 rows hold
/// the whole fixture frame (title + 10 layout lines + status).
const MIN_COLS: usize = 50;
const MIN_ROWS: usize = 16;
/// Total layout lines per page (bounded memory: a hostile body cannot
/// grow the line list past this; the rest of the page is dropped).
const LINE_CAP: usize = 1024;
/// Bytes of concatenated `<style>` text parsed per render (defense in
/// depth: the fetch's body sample is already ≤ `BROWSER_SAMPLE`, and
/// `csscore` clamps its own input at `csscore::INPUT_CAP`).
const STYLE_CAP: usize = 32 * 1024;
/// Maximum blank lines one element's top margin/padding may add (a
/// hostile `margin-top: 65535` cannot scroll the page away).
const BLOCK_SPACE_CAP: usize = 4;
/// Maximum nesting of width overrides (shadowed by `dom::DEPTH_CAP`,
/// but the builder keeps its own bound).
const WIDTH_STACK_CAP: usize = 64;
/// Title-bar attribute: cyan on black (`fg 6 | bg 0 << 4`).
const TITLE_ATTR: u8 = 0x06;
/// Status-bar attribute: white on blue (`fg 15 | bg 4 << 4`).
const STATUS_ATTR: u8 = 0x4F;
/// h1/h2 attribute: default fg + VGA bright bit (`fg 15`).
const HEADING_ATTR: u8 = 0x0F;
/// Inline `<code>` attribute: dark grey (`fg 8`).
const CODE_ATTR: u8 = 0x08;
/// `<a>` link attribute: default colors reversed (`fg 0 | bg 7 << 4`).
pub(crate) const LINK_ATTR: u8 = 0x70;
/// The **selected** link's attribute (B4): black on yellow
/// (`fg 0 | bg 3 << 4`) — inverse like every link, but unmistakable.
pub(crate) const LINK_SELECTED_ATTR: u8 = 0x30;
/// Links tracked per page (`apps::browse` navigates the numbered
/// list). Past the cap an anchor still renders inverse but is not
/// navigable — bounded memory, documented in docs/browser.md §8.
pub(crate) const LINK_CAP: usize = 128;
/// Title shown when the page carries no `<title>`.
const DEFAULT_TITLE: &str = "reemplazo browser";

/// Elements whose subtrees are never rendered: document head
/// plumbing, raw-text holders and templates. The tree keeps them
/// faithfully (`<style>` content is what B3's cascade will parse) —
/// layout just does not draw them.
const SKIP: [&str; 8] = [
    "head", "title", "meta", "link", "script", "style", "base", "template",
];

/// Block-level elements that force a line break but carry no marker
/// or style of their own (headings/`pre`/`li`/`p` have dedicated
/// arms). Tables degrade to plain flow: `tr` breaks the line, `td`
/// breaks it again — no grid in B2 (documented).
const BLOCK_LAYOUT: [&str; 26] = [
    "p",
    "div",
    "blockquote",
    "dl",
    "dt",
    "dd",
    "table",
    "tr",
    "td",
    "th",
    "section",
    "article",
    "aside",
    "header",
    "footer",
    "nav",
    "main",
    "figure",
    "figcaption",
    "address",
    "center",
    "fieldset",
    "form",
    "details",
    "summary",
    "hr",
];

// ---------------------------------------------------------------------------
// Cell model + flatten (tree → linear items, iterative)
// ---------------------------------------------------------------------------

/// The HTML-derived base of a cell (what B2's hardcoded semantics
/// were).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    /// Default text.
    Normal,
    /// Heading level 1–6 (1/2 bold-bright, 3–6 dim+bold).
    Heading(u8),
    /// `<b>`/`<strong>`.
    Bold,
    /// Inline `<code>` (dim).
    Code,
    /// Inside `<a>` — rendered inverse.
    Link,
}

/// How one cell is styled: the HTML base plus the CSS overlay inherited
/// into it (B3). With no overlay this resolves to exactly the B2
/// attributes (see [`rs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct S {
    base: Base,
    /// Explicit foreground VGA index from `color`.
    fg: Option<u8>,
    /// Explicit background VGA index from `background-color`.
    bg: Option<u8>,
    /// `font-weight` when specified (`None` = the base decides).
    bold: Option<bool>,
    /// `font-style: italic` (rendered as the dim half — VGA has no
    /// italics).
    dim: bool,
    /// Which entry of the page's link list this cell belongs to (B4;
    /// `Some` only inside an `<a href>` that fits [`LINK_CAP`]). The
    /// attribute mapping ignores it — it exists so [`draw`] can
    /// highlight the selected link without a second geometry pass.
    link: Option<u16>,
}

impl S {
    const fn normal() -> Self {
        S {
            base: Base::Normal,
            fg: None,
            bg: None,
            bold: None,
            dim: false,
            link: None,
        }
    }

    const fn with_fg(mut self, fg: u8) -> Self {
        self.fg = Some(fg);
        self
    }

    const fn with_bg(mut self, bg: u8) -> Self {
        self.bg = Some(bg);
        self
    }

    const fn with_bold(mut self, bold: bool) -> Self {
        self.bold = Some(bold);
        self
    }

    const fn with_dim(mut self, dim: bool) -> Self {
        self.dim = dim;
        self
    }

    const fn with_link(mut self, link: Option<u16>) -> Self {
        self.link = link;
        self
    }
}

/// One laid-out cell: a glyph and its semantic style.
#[derive(Clone, Copy)]
struct Cell {
    ch: char,
    s: S,
}

/// A block boundary handed to the line builder.
enum Blk {
    /// Paragraph (blank line before when the previous line has ink).
    Para {
        /// Left indent in cells (lists, margins, padding).
        indent: usize,
        /// Extra blank lines before the block (top margin/padding).
        before: usize,
    },
    /// Heading: flush + blank-before + bold style on following text.
    Heading {
        /// Left indent in cells.
        indent: usize,
        /// Extra blank lines before the block.
        before: usize,
    },
    /// `<pre>`: whitespace-preserving mode until the next block.
    Pre {
        /// Left indent in cells.
        indent: usize,
        /// Extra blank lines before the block.
        before: usize,
    },
    /// Generic block: flush only.
    Div {
        /// Left indent in cells.
        indent: usize,
        /// Extra blank lines before the block.
        before: usize,
    },
    /// List item: marker placed at the line start, indent for the
    /// item's first line (continuation lines keep the indent, not the
    /// marker). `marker: None` is `list-style-type: none`.
    ListItem {
        /// Marker text (`"* "`, `"- "` or `"1. "`); `None` = no marker.
        marker: Option<String>,
        /// Left indent in cells.
        indent: usize,
        /// Extra blank lines before the block.
        before: usize,
    },
}

/// One linear item of the flow.
enum Item {
    /// Block boundary.
    Block(Blk),
    /// A text run with the style in effect where it appeared.
    Text(String, S),
    /// `<br>` — forced line break.
    Break,
    /// Narrow the wrap width for the following block's content (CSS
    /// `width`, in cells; depth-capped by [`WIDTH_STACK_CAP`]).
    PushWidth(usize),
    /// Restore the enclosing wrap width.
    PopWidth,
}

/// Work-stack command for the iterative tree walk.
enum Cmd {
    /// Visit a node (document order).
    Visit(usize),
    /// Restore the style/list context saved when entering an element,
    /// and emit [`Item::PopWidth`] when that element pushed a width.
    Leave {
        /// Cell style in effect outside the element.
        style: S,
        /// `lists` stack depth outside the element.
        lists: usize,
        /// Whether the element pushed a CSS width (→ pop on leave).
        pop_width: bool,
    },
}

/// Depth of `name` as a heading (`h1`–`h6`), or `None`.
fn heading_level(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [b'h', d] if (b'1'..=b'6').contains(d) => Some(*d - b'0'),
        _ => None,
    }
}

// The one hardcoded CSS rule of B2 (`display:none` from an inline
// `style`) is gone in B3: `csscore` parses the inline attribute through
// the same declaration parser as the sheet, so the cascade handles it
// with the same fail-soft rules.

/// Text-node copy for the item stream: U+00A0 (from `&nbsp;`) becomes
/// a plain space so word wrap treats it as the separator it is; every
/// other char passes through (glyph fallback happens at draw time).
fn flatten_text(t: &str) -> String {
    if t.contains('\u{00A0}') {
        t.replace('\u{00A0}', " ")
    } else {
        t.to_string()
    }
}

/// Push a node's children onto the work stack in reverse, so `pop`
/// yields document order (iterative preorder — never recursive).
fn push_kids(doc: &Document, node: &dom::Node, work: &mut Vec<Cmd>) {
    let mut kids = Vec::new();
    let mut cur = node.first_child;
    while let Some(cid) = cur {
        kids.push(cid);
        cur = doc.node(cid).and_then(|n| n.next_sibling);
    }
    for kid in kids.into_iter().rev() {
        work.push(Cmd::Visit(kid));
    }
}

/// The `dom` arena seen through `csscore`'s selector-matching trait
/// (zero dependencies in `csscore` — the adapter lives here).
struct CssPage<'a> {
    doc: &'a Document,
}

impl CssTree for CssPage<'_> {
    fn parent_element(&self, node: usize) -> Option<usize> {
        let parent = self.doc.node(node)?.parent?;
        match self.doc.node(parent)?.kind {
            NodeKind::Element(_) => Some(parent),
            // The only non-element parent is the document root.
            _ => None,
        }
    }

    fn element(&self, node: usize) -> Option<csscore::ElementRef<'_>> {
        let node = self.doc.node(node)?;
        match &node.kind {
            NodeKind::Element(e) => Some(csscore::ElementRef {
                name: &e.name,
                id: e.attr("id"),
                class: e.attr("class"),
                style: e.attr("style"),
            }),
            _ => None,
        }
    }
}

/// Concatenate every `<style>` subtree's text (stored verbatim by
/// `dom` — no entity decoding, per the HTML raw-text rules), bounded by
/// [`STYLE_CAP`]. `<link rel=stylesheet>` is out of B3's scope
/// (docs/browser.md §5): only embedded sheets are read.
fn collect_styles(doc: &Document) -> String {
    let mut out = String::new();
    let mut work: Vec<usize> = alloc::vec![doc.root()];
    while let Some(id) = work.pop() {
        let Some(node) = doc.node(id) else {
            break; // invariant slip: fail-closed, nothing more to read
        };
        if let NodeKind::Element(e) = &node.kind
            && e.name == "style"
        {
            let mut cur = node.first_child;
            while let Some(child_id) = cur {
                if let Some(child) = doc.node(child_id)
                    && let NodeKind::Text(text) = &child.kind
                    && out.len().saturating_add(text.len()) <= STYLE_CAP
                {
                    out.push_str(text);
                }
                cur = doc.node(child_id).and_then(|n| n.next_sibling);
            }
            continue; // `<style>` content is never a layout subtree
        }
        // Push children (reversed, so `pop` yields document order).
        let mut kids = Vec::new();
        let mut cur = node.first_child;
        while let Some(child_id) = cur {
            kids.push(child_id);
            cur = doc.node(child_id).and_then(|n| n.next_sibling);
        }
        for kid in kids.into_iter().rev() {
            work.push(kid);
        }
    }
    out
}

/// Walk the tree into a linear item stream: styles (HTML base + the
/// B3 cascade overlay) and list context are saved/restored through
/// `Leave` commands, skipped subtrees never enter the stream. Heap-only
/// state, bounded by `dom`'s caps.
///
/// Returns the item stream plus the page's **link list** (B4): one
/// `href` per rendered `<a href>`, in document order, bounded by
/// [`LINK_CAP`]. `apps::browse` indexes it with the id stored in
/// [`S::link`], so a selectable link always has cells on screen.
fn flatten(doc: &Document, sheet: &Stylesheet, width: usize) -> (Vec<Item>, Vec<String>) {
    let mut items: Vec<Item> = Vec::new();
    let mut links: Vec<String> = Vec::new();
    let mut work: Vec<Cmd> = Vec::new();
    work.push(Cmd::Visit(doc.root()));
    let page = CssPage { doc };
    let mut style = S::normal();
    // (ordered?, item count, list-style from the ul/ol) per open list.
    let mut lists: Vec<(bool, usize, Option<ListStyle>)> = Vec::new();
    while let Some(cmd) = work.pop() {
        match cmd {
            Cmd::Leave {
                style: saved,
                lists: saved_lists,
                pop_width,
            } => {
                style = saved;
                lists.truncate(saved_lists);
                if pop_width {
                    items.push(Item::PopWidth);
                }
            }
            Cmd::Visit(id) => {
                let Some(node) = doc.node(id) else {
                    continue; // invariant slip: fail-closed, skip
                };
                match &node.kind {
                    NodeKind::Document => push_kids(doc, node, &mut work),
                    NodeKind::Text(t) => items.push(Item::Text(flatten_text(t), style)),
                    NodeKind::Element(e) => {
                        if SKIP.contains(&e.name.as_str()) {
                            continue;
                        }
                        let computed = csscore::compute(&page, id, sheet);
                        if matches!(computed.display, Some(Display::None)) {
                            continue;
                        }
                        // Inheritance: start from the parent's cell
                        // style, then apply this element's specified
                        // values (color/font/decoration inherit in CSS;
                        // `background-color` too — documented divergence,
                        // the layout paints no block boxes).
                        let mut child = style;
                        if let Some(fg) = computed.color {
                            child = child.with_fg(fg);
                        }
                        if let Some(bg) = computed.background {
                            child = child.with_bg(bg);
                        }
                        if let Some(weight) = computed.font_weight {
                            child = child.with_bold(weight == FontWeight::Bold);
                        }
                        if let Some(face) = computed.font_style {
                            child = child.with_dim(face == FontStyle::Italic);
                        }
                        // `text-decoration` is parsed; VGA text cells
                        // have no underline bit (documented no-op).

                        let list_indent = lists.len().saturating_mul(2);
                        let box_indent = usize::from(computed.margin.left)
                            .saturating_add(usize::from(computed.padding.left));
                        let indent = list_indent.saturating_add(box_indent);
                        let before = usize::from(computed.margin.top)
                            .saturating_add(usize::from(computed.padding.top));

                        let forced_block = matches!(computed.display, Some(Display::Block));
                        let forced_inline = matches!(computed.display, Some(Display::Inline));
                        let named_block = BLOCK_LAYOUT.contains(&e.name.as_str())
                            || heading_level(&e.name).is_some()
                            || e.name == "pre"
                            || e.name == "li";
                        let blocky = !forced_inline && (forced_block || named_block);

                        // CSS `width` narrows the wrap width of a block's
                        // content (inline widths have no box to apply to).
                        // The percentage basis is the viewport width the
                        // caller laid this page out for.
                        let width_pushed = if blocky {
                            computed.width.and_then(|length| {
                                let cells = length.to_cells(width);
                                (cells >= 1).then_some(cells)
                            })
                        } else {
                            None
                        };
                        work.push(Cmd::Leave {
                            style,
                            lists: lists.len(),
                            pop_width: width_pushed.is_some(),
                        });

                        let mut pushed_block = false;
                        match e.name.as_str() {
                            "ul" => lists.push((false, 0, computed.list_style)),
                            "ol" => lists.push((true, 0, computed.list_style)),
                            "li" => {
                                let (ordered, count, frame_style) = match lists.last_mut() {
                                    Some(list) => {
                                        list.1 = list.1.saturating_add(1);
                                        (list.0, list.1, list.2)
                                    }
                                    None => (false, 0, None),
                                };
                                let marker_style = computed.list_style.or(frame_style);
                                let marker = match marker_style {
                                    Some(ListStyle::None) => None,
                                    Some(ListStyle::Dash) => Some(String::from("- ")),
                                    _ if ordered => Some(format!("{count}. ")),
                                    _ => Some(String::from("* ")),
                                };
                                if blocky {
                                    items.push(Item::Block(Blk::ListItem {
                                        marker,
                                        indent,
                                        before,
                                    }));
                                    pushed_block = true;
                                }
                            }
                            "pre" => {
                                if blocky {
                                    items.push(Item::Block(Blk::Pre { indent, before }));
                                    pushed_block = true;
                                }
                            }
                            "code" => child.base = Base::Code,
                            "a" => {
                                child.base = Base::Link;
                                // B4: a navigable link needs a non-empty
                                // href and a slot in the bounded list; past
                                // `LINK_CAP` the cells stay inverse but are
                                // not selectable (documented).
                                if let Some(href) = e.attr("href").filter(|h| !h.is_empty())
                                    && links.len() < LINK_CAP
                                    && let Ok(id) = u16::try_from(links.len())
                                {
                                    links.push(href.to_string());
                                    child = child.with_link(Some(id));
                                }
                            }
                            "br" => items.push(Item::Break),
                            "b" | "strong" => child.base = Base::Bold,
                            "p" => {
                                if blocky {
                                    items.push(Item::Block(Blk::Para { indent, before }));
                                    pushed_block = true;
                                }
                            }
                            name => {
                                if let Some(level) = heading_level(name) {
                                    child.base = Base::Heading(level);
                                    if blocky {
                                        items.push(Item::Block(Blk::Heading { indent, before }));
                                        pushed_block = true;
                                    }
                                }
                            }
                        }
                        if let Some(cells) = width_pushed {
                            items.push(Item::PushWidth(cells));
                        }
                        // `display:block` on an element the HTML never
                        // breaks (span, section, …) still gets a block.
                        if blocky && !pushed_block {
                            items.push(Item::Block(Blk::Div { indent, before }));
                        }
                        style = child;
                        push_kids(doc, node, &mut work);
                    }
                }
            }
        }
    }
    (items, links)
}
