//! Boot-time render and CSS proofs, including their owned fixtures.

use super::*;
use crate::apps::screen::{self, ScreenError};

/// The layout fixture — every B2 rendering feature on one document
/// (see the module docs for why the real page is not enough).
const FIXTURE: &str = "<title>layout fixture</title>\
                       <h1>Fixture heading</h1>\
                       <ul><li>first item<ul><li>nested item</li></ul></li></ul>\
                       <ol><li>ordered one</li></ol>\
                       <pre>pre  keeps  spaces\nsecond line</pre>\
                       <p>use <code>fn main</code> here</p>\
                       <p>See <a href=\"https://example.test/x\">the docs</a> for details.</p>\
                       <p style=\"display:none\">HIDDEN_MARKER</p>";

/// Build → layout → draw one page into the viewport, unscrolled and
/// with no link selected — the B2/B3 proofs' entry point.
fn draw_page(html: &[u8], status: &str, cols: usize) -> Result<(), &'static str> {
    let page = Page::load(html, cols)?;
    draw(&page, status, None, 0)
}

// ---------------------------------------------------------------------------
// The boot proof: BROWSER_RENDER_OK
// ---------------------------------------------------------------------------

/// Fetch → tree → layout → render → read back from `0xb8000`, twice
/// (the fetched page, then the feature fixture) — the smoke test's
/// `BROWSER_RENDER_OK`, printed between `AI_EDIT_OK` and `SHELL_OK`.
/// On any mismatch: `FATAL: browser:` + [`crate::halt`], like every
/// other boot proof; a genuinely absent text console skips the proof
/// (the `TUI_OK` rule). Afterwards the screen is cleared and the
/// console cursor reset, so the shell starts clean — serial output is
/// never reordered or suppressed. `html` is the fetch's bounded body
/// sample and `status` the already-sanitized final URL.
pub fn boot_proof(html: &[u8], status: &str) {
    match screen::open() {
        Ok(()) => {}
        Err(ScreenError::NoConsole) => return,
        Err(why) => {
            serial_println!("FATAL: browser: {why}");
            crate::halt();
        }
    }
    if let Err(why) = prove(html, status) {
        serial_println!("FATAL: browser: {why}");
        crate::halt();
    }
    serial_println!("BROWSER_RENDER_OK"); // machine-checked by `cargo xtask smoke`
    crate::vga::clear_screen();
}

/// Both frames plus every readback assertion. Fail-closed: each error
/// string becomes a `FATAL: browser:` line.
fn prove(html: &[u8], status: &str) -> Result<(), &'static str> {
    let (cols, rows) = screen::dims().ok_or("screen geometry lost after open")?;
    if cols < MIN_COLS || rows < MIN_ROWS {
        return Err("text screen too small for the browser frame (min 50x16)");
    }
    let status_row = rows.checked_sub(1).ok_or("no status row")?;

    // Frame 1 — the fetched page (real wire content).
    draw_page(html, status, cols)?;
    if !row_holds(0, b"Example Domain") {
        return Err("page title missing from the title bar");
    }
    if !row_holds_attr(0, TITLE_ATTR) {
        return Err("title bar attribute missing");
    }
    if !screen_anywhere(b"documentation examples") {
        return Err("paragraph text missing from the viewport");
    }
    if !screen_anywhere(b"monitoring purposes") {
        return Err("wrapped paragraph tail missing (word wrap)");
    }
    if screen_anywhere(b"color-scheme") {
        return Err("raw <style> content leaked into the render");
    }
    // The status bar shows the final URL — printable ASCII by
    // `browser::sanitize`, clipped to the viewport width.
    let show = status.as_bytes().get(..cols).unwrap_or(status.as_bytes());
    if !row_holds(status_row, show) {
        return Err("status bar URL missing");
    }
    if !row_holds_attr(status_row, STATUS_ATTR) {
        return Err("status bar attribute missing");
    }

    // Frame 2 — the layout fixture (features today's example.com
    // does not carry: heading, lists, pre, code, link, display:none).
    draw_page(FIXTURE.as_bytes(), "layout fixture", cols)?;
    if !row_holds(0, b"layout fixture") {
        return Err("fixture title missing from the title bar");
    }
    let Some(y) = row_with(b"Fixture heading") else {
        return Err("fixture heading missing from the viewport");
    };
    if !row_holds_attr(y, HEADING_ATTR) {
        return Err("heading attribute missing (bold)");
    }
    if !screen_anywhere(b"* first item") {
        return Err("bullet list marker missing");
    }
    if !screen_anywhere(b"  * nested item") {
        return Err("nested list indent missing");
    }
    if !screen_anywhere(b"1. ordered one") {
        return Err("ordered list marker missing");
    }
    if !screen_anywhere(b"pre  keeps  spaces") {
        return Err("pre whitespace not preserved");
    }
    if !screen_anywhere(b"second line") {
        return Err("pre line break missing");
    }
    let Some(y) = row_with(b"fn main") else {
        return Err("inline code missing from the viewport");
    };
    if !row_holds_attr(y, CODE_ATTR) {
        return Err("code attribute missing (dim)");
    }
    let Some(y) = row_with(b"the docs") else {
        return Err("link text missing from the viewport");
    };
    if !row_holds_attr(y, LINK_ATTR) {
        return Err("link cells not rendered inverse");
    }
    if screen_anywhere(b"HIDDEN_MARKER") {
        return Err("display:none subtree was rendered");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The B3 proof: BROWSER_CSS_OK
// ---------------------------------------------------------------------------

/// Attributes the CSS fixture asserts (all derived from `csscore`'s
/// documented color mapping — the host tests pin the same values).
/// `color: red` on a plain element → index 1.
const CSS_RED_ATTR: u8 = 0x01;
/// An `h1` with `color: red`: the heading's bold base sets the bright
/// bit → 1 | 8.
const CSS_HEADING_ATTR: u8 = 0x09;
/// `.box { background-color: yellow }` → bg 11, default fg 7.
const CSS_NOTE_ATTR: u8 = 0xB7;
/// `font-weight: 700` / `<strong>` → bright default foreground.
const CSS_BOLD_ATTR: u8 = 0x0F;
/// `#lead { color: cyan }` → 14 (already bright) over `.note`'s green.
const CSS_ID_ATTR: u8 = 0x0E;
/// Inline `color: yellow` → 11, beating the type rule's white.
const CSS_INLINE_ATTR: u8 = 0x0B;
/// Unstyled cells: light grey on black.
const CSS_DEFAULT_ATTR: u8 = 0x07;
/// An unstyled `h1`: B2's plain heading attribute (bold default fg).
const CSS_HEADING_PLAIN_ATTR: u8 = 0x0F;
/// `margin-left: 16px` (2 cells) + `padding-left: 2` (2 cells).
const CSS_SHIFT_CELLS: usize = 4;

/// The fixture's stylesheet: every B3 feature plus the specificity
/// matrix (type < class < id, source order, inline, descendant,
/// compound, `!important` is host-tested in `csscore`).
const CSS_FIXTURE_STYLE: &str = "<style>\
h1 { color: #ffffff }\
h1 { color: red }\
.box { background-color: yellow }\
p { display: none }\
.red { color: red }\
strong { font-weight: 700 }\
.shift { margin-left: 16px; padding-left: 2 }\
span { color: #ffffff }\
.note { color: green }\
#lead { color: cyan }\
span.note { font-weight: bold }\
.outer span { color: red }\
</style>";

/// The fixture body — deterministic, kernel-owned, no network.
const CSS_FIXTURE_BODY: &str = "<h1>Styled heading</h1>\
<div class=\"box\">NOTE BLOCK TEXT</div>\
<p>HIDDEN PARAGRAPH</p>\
<div class=\"red\">RED TEXT</div>\
<div><strong>Bold text</strong></div>\
<div class=\"shift\">SHIFTED TEXT</div>\
<div><span class=\"note\" id=\"lead\">ID BEATS CLASS</span></div>\
<div class=\"outer\"><span>DESCENDANT TEXT</span></div>\
<div><span style=\"color: yellow\">INLINE TEXT</span></div>";

/// The fixture with or without its stylesheet — the pair is the
/// "styled differs from unstyled" proof.
fn css_fixture(styled: bool) -> String {
    let mut html = String::from("<title>css fixture</title>");
    if styled {
        html.push_str(CSS_FIXTURE_STYLE);
    }
    html.push_str(CSS_FIXTURE_BODY);
    html
}

/// The B3 boot proof (docs/browser.md §5/§7 row B3): render the CSS
/// fixture **with** its sheet, read the attribute bytes and positions
/// back from `0xb8000`, then render the identical body **without** the
/// sheet and prove the defaults came back — the styled frame differs,
/// machine-checked. Finally the real page (when supplied) is rendered
/// once more with its own stylesheet for robustness (no assertion on
/// wire CSS). Prints `BROWSER_CSS_OK` between `BROWSER_RENDER_OK` and
/// `SHELL_OK`; `FATAL: browser:` + [`crate::halt`] on any mismatch,
/// and a clean text screen for the shell afterwards.
pub fn css_boot_proof(real: Option<&[u8]>) {
    match screen::open() {
        Ok(()) => {}
        Err(ScreenError::NoConsole) => return,
        Err(why) => {
            serial_println!("FATAL: browser: {why}");
            crate::halt();
        }
    }
    if let Err(why) = prove_css(real) {
        serial_println!("FATAL: browser: {why}");
        crate::halt();
    }
    serial_println!("BROWSER_CSS_OK"); // machine-checked by `cargo xtask smoke`
    crate::vga::clear_screen();
}

/// The three CSS frames plus every readback assertion.
fn prove_css(real: Option<&[u8]>) -> Result<(), &'static str> {
    let (cols, rows) = screen::dims().ok_or("screen geometry lost after open")?;
    if cols < MIN_COLS || rows < MIN_ROWS {
        return Err("text screen too small for the browser frame (min 50x16)");
    }

    // Frame 1 — the styled fixture: colors, background, bold, the
    // margin/padding shift and the display:none skip.
    let styled = css_fixture(true);
    draw_page(styled.as_bytes(), "css fixture", cols)?;
    if !row_holds(0, b"css fixture") {
        return Err("css fixture title missing from the title bar");
    }
    let Some((x, y)) = locate(b"Styled heading") else {
        return Err("styled heading missing from the viewport");
    };
    if attr_at(x, y) != Some(CSS_HEADING_ATTR) {
        return Err("h1 color did not map to the bright-red VGA attribute");
    }
    let Some((x, y)) = locate(b"NOTE BLOCK TEXT") else {
        return Err("background-color fixture text missing");
    };
    if !run_holds_attr(x, y, b"NOTE BLOCK TEXT", CSS_NOTE_ATTR) {
        return Err("background-color did not paint every cell of the block");
    }
    if screen_anywhere(b"HIDDEN PARAGRAPH") {
        return Err("display:none paragraph was rendered");
    }
    let Some((x, y)) = locate(b"RED TEXT") else {
        return Err("color fixture text missing");
    };
    if attr_at(x, y) != Some(CSS_RED_ATTR) {
        return Err("color did not map to the red VGA attribute");
    }
    let Some((x, y)) = locate(b"Bold text") else {
        return Err("bold fixture text missing");
    };
    if attr_at(x, y) != Some(CSS_BOLD_ATTR) {
        return Err("font-weight: 700 did not set the bright attribute");
    }
    let Some((x, _)) = locate(b"SHIFTED TEXT") else {
        return Err("margin/padding fixture text missing");
    };
    if x != CSS_SHIFT_CELLS {
        return Err("margin-left/padding-left did not shift the text by 4 cells");
    }
    let Some((x, y)) = locate(b"ID BEATS CLASS") else {
        return Err("specificity fixture text missing");
    };
    if attr_at(x, y) != Some(CSS_ID_ATTR) {
        return Err("id specificity did not beat class+type (or bold missing)");
    }
    let Some((x, y)) = locate(b"DESCENDANT TEXT") else {
        return Err("descendant-selector fixture text missing");
    };
    if attr_at(x, y) != Some(CSS_RED_ATTR) {
        return Err("descendant selector did not win over the type rule");
    }
    let Some((x, y)) = locate(b"INLINE TEXT") else {
        return Err("inline-style fixture text missing");
    };
    if attr_at(x, y) != Some(CSS_INLINE_ATTR) {
        return Err("inline style did not beat the stylesheet");
    }

    // Frame 2 — the identical body without its sheet: the styles must
    // be gone (this is the "styled differs from unstyled" assertion).
    let plain = css_fixture(false);
    draw_page(plain.as_bytes(), "css fixture", cols)?;
    let Some((x, y)) = locate(b"Styled heading") else {
        return Err("unstyled heading missing");
    };
    if attr_at(x, y) != Some(CSS_HEADING_PLAIN_ATTR) {
        return Err("unstyled heading is not the plain heading attribute");
    }
    let Some((x, y)) = locate(b"RED TEXT") else {
        return Err("unstyled color fixture text missing");
    };
    if attr_at(x, y) != Some(CSS_DEFAULT_ATTR) {
        return Err("unstyled text is not the default attribute");
    }
    if !screen_anywhere(b"HIDDEN PARAGRAPH") {
        return Err("unstyled fixture lost its paragraph (CSS leaked without a sheet)");
    }
    let Some((x, _)) = locate(b"SHIFTED TEXT") else {
        return Err("unstyled shift text missing");
    };
    if x != 0 {
        return Err("unstyled fixture text is shifted (CSS leaked without a sheet)");
    }

    // Frame 3 — the real page with its own sheet (robustness only:
    // nothing is asserted about wire CSS; today's example.com carries
    // only properties outside the B3 subset, so this frame equals B2's).
    if let Some(html) = real {
        let doc = dom::build(html).map_err(|e| e.as_str())?;
        let sheet = Stylesheet::parse(&collect_styles(&doc));
        serial_println!(
            "browser: css: real page stylesheet parsed ({} rules)",
            sheet.rule_count()
        );
        draw_page(html, "css robustness", cols)?;
        if !row_holds(0, b"Example Domain") {
            return Err("real page lost its title with CSS applied");
        }
    }
    Ok(())
}
