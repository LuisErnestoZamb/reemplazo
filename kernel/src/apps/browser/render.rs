//! Rendering through the A1 screen layer and the navigation page API.

use super::layout::layout;
use super::*;
use crate::apps::tui::VgaBackend;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

// ---------------------------------------------------------------------------
// Rendering through the A1 screen layer
// ---------------------------------------------------------------------------

/// Semantic style → the explicit VGA attribute pair `(fg, bg)` wrapped
/// in ratatui `Color::Indexed` (so `VgaBackend::colors` passes the
/// indices through untouched). With no CSS overlay this produces
/// exactly B2's attribute bytes:
///
/// | base | fg | bg | attr |
/// |---|---|---|---|
/// | Normal | 7 | 0 | 0x07 |
/// | Heading(1–2) | 7 + bright | 0 | 0x0F |
/// | Heading(3–6) | 8 | 0 | 0x08 |
/// | Bold | 7 + bright | 0 | 0x0F |
/// | Code | 8 | 0 | 0x08 |
/// | Link (inverse) | 0 | 7 | 0x70 |
/// | Link, selected (B4) | 0 | 3 | 0x30 |
///
/// CSS adds `color` (fg), `background-color` (bg), `font-weight` (the
/// bright bit, the only "bold" text mode has) and `font-style: italic`
/// (the dim half — VGA has no italics). Underline/blink are dropped
/// (documented in `apps/tui.rs`). `selected` is the navigation
/// highlight: it overrides both halves of the *selected* link's cell
/// only, so `B2`/`B3`'s frames (`selected == false` everywhere) are
/// unchanged.
fn rs(s: S, selected: bool) -> Style {
    let mut fg = match (s.base, s.fg) {
        (_, Some(fg)) => fg,
        (Base::Code, None) | (Base::Heading(3..=6), None) => 0x08,
        _ => 0x07,
    };
    let mut bg = s.bg.unwrap_or(0x00);
    let bold = s
        .bold
        .unwrap_or(matches!(s.base, Base::Heading(_) | Base::Bold));
    if bold && fg < 8 {
        fg |= 0x08;
    }
    if s.dim {
        fg &= 0x07;
    }
    if matches!(s.base, Base::Link) {
        core::mem::swap(&mut fg, &mut bg);
    }
    if selected {
        fg = 0x00;
        bg = 0x03;
    }
    Style::new().fg(Color::Indexed(fg)).bg(Color::Indexed(bg))
}

/// Layout cells → ratatui lines, merging runs of equal style into one
/// span each (bounded: ≤ width cells per line, ≤ viewport lines).
/// `top` is the scroll offset in layout lines; `sel` the highlighted
/// link id (`None` = no highlight).
fn ratatui_lines(
    lines: &[Vec<Cell>],
    top: usize,
    width: usize,
    max: usize,
    sel: Option<usize>,
) -> Vec<Line<'static>> {
    lines
        .iter()
        .skip(top)
        .take(max)
        .map(|cells| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut run = String::new();
            let mut run_style: Option<S> = None;
            let mut run_selected = false;
            for cell in cells.iter().take(width) {
                let selected =
                    matches!((cell.s.link, sel), (Some(id), Some(sel)) if usize::from(id) == sel);
                if run_style != Some(cell.s) || run_selected != selected {
                    if let Some(prev) = run_style.take() {
                        spans.push(Span::styled(
                            core::mem::take(&mut run),
                            rs(prev, run_selected),
                        ));
                    }
                    run_style = Some(cell.s);
                    run_selected = selected;
                }
                run.push(cell.ch);
            }
            if !run.is_empty() {
                spans.push(Span::styled(
                    run,
                    rs(run_style.unwrap_or(S::normal()), run_selected),
                ));
            }
            Line::from(spans)
        })
        .collect()
}

/// One frame: title bar (row 0), viewport (the `height-2` layout lines
/// from `top` down), status bar (last row). Degenerate geometry draws
/// nothing instead of panicking.
fn render(frame: &mut Frame, page: &Page, status: &str, sel: Option<usize>, top: usize) {
    let area = frame.area();
    let Some(status_off) = usize::from(area.height).checked_sub(1) else {
        return;
    };
    if status_off == 0 {
        return;
    }
    let Some(page_h) = status_off.checked_sub(1) else {
        return;
    };
    let title_area = Rect::new(area.x, area.y, area.width, 1);
    let page_area = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        page_h as u16, // page_h < area.height ≤ u16::MAX
    );
    let status_area = Rect::new(
        area.x,
        area.y.saturating_add(status_off as u16),
        area.width,
        1,
    );
    frame.render_widget(
        Paragraph::new(page.title.as_str()).style(Style::new().fg(Color::Cyan)),
        title_area,
    );
    let body = Text::from(ratatui_lines(
        &page.lines,
        top,
        usize::from(area.width),
        page_h,
        sel,
    ));
    frame.render_widget(Paragraph::new(body), page_area);
    frame.render_widget(
        Paragraph::new(status).style(Style::new().fg(Color::White).bg(Color::Blue)),
        status_area,
    );
}

/// Title bar text from wire data: printable ASCII only, truncated to
/// the viewport width (the same `?`-for-everything-else policy as
/// `browser::sanitize`, applied per char). Shared with the app's status
/// bar and error pages.
pub(crate) fn sanitize_display(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().take(max) {
        out.push(if c.is_ascii_graphic() || c == ' ' {
            c
        } else {
            '?'
        });
    }
    out
}

// ---------------------------------------------------------------------------
// The page the apps layer draws (B4's unit of navigation)
// ---------------------------------------------------------------------------

/// One page ready to draw: the laid-out cells, the numbered link list
/// and the title-bar text. Owned heap state — the `dom` tree is dropped
/// after layout — rebuilt once per navigation, never per frame.
pub(crate) struct Page {
    lines: Vec<Vec<Cell>>,
    links: Vec<String>,
    title: String,
}

impl Page {
    /// Build the tree, lay it out for a `cols`-wide viewport and keep
    /// what drawing needs. Every bound is `dom`'s / [`LINE_CAP`]'s;
    /// the error string is a fixed `FATAL:`-worthy line.
    pub(crate) fn load(html: &[u8], cols: usize) -> Result<Self, &'static str> {
        let doc = dom::build(html).map_err(|e| e.as_str())?;
        let (lines, links) = layout(&doc, cols, LINE_CAP);
        let title = sanitize_display(doc.title().as_deref().unwrap_or(DEFAULT_TITLE), cols);
        Ok(Page {
            lines,
            links,
            title,
        })
    }

    /// Laid-out line count — the scroll clamp's upper bound.
    pub(crate) fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Number of navigable links on the page.
    pub(crate) fn link_count(&self) -> usize {
        self.links.len()
    }

    /// The raw `href` of link `i` (as authored — the caller resolves it
    /// against the page URL through `url`).
    pub(crate) fn link_target(&self, i: usize) -> Option<&str> {
        self.links.get(i).map(String::as_str)
    }

    /// The first layout row holding link `i`'s cells (the app scrolls a
    /// newly selected link into view). `None` when the layout never
    /// painted it (e.g. inside `display:none`) — then nothing is
    /// scrolled.
    pub(crate) fn link_row(&self, i: usize) -> Option<usize> {
        let id = u16::try_from(i).ok()?;
        self.lines
            .iter()
            .position(|cells| cells.iter().any(|cell| cell.s.link == Some(id)))
    }
}

/// Draw `page` into the viewport from scroll offset `top`, with link
/// `sel` highlighted. The staged screen buffer is cleared first, so
/// `flush_diff` overwrites every cell of the previous frame (or of the
/// mirrored serial log).
pub(crate) fn draw(
    page: &Page,
    status: &str,
    sel: Option<usize>,
    top: usize,
) -> Result<(), &'static str> {
    let mut terminal = Terminal::new(VgaBackend::default()).map_err(|_| "terminal init failed")?;
    draw_with(&mut terminal, page, status, sel, top)
}

/// [`draw`] on a caller-owned terminal (the interactive app allocates
/// ratatui's buffers once per session, not per frame).
///
/// Every frame is a **full** redraw: `Terminal::clear` blanks the staged
/// buffer, flushes it and resets ratatui's back buffer, so the diff in
/// the following `draw` covers every cell. That is required here because
/// the shell's serial log mirrors into the same text buffer between
/// frames (a fetch's `browser:` lines land on the viewport), and because
/// a reused `Terminal` would otherwise emit only the cells that changed
/// since the previous page.
pub(crate) fn draw_with(
    terminal: &mut Terminal<VgaBackend>,
    page: &Page,
    status: &str,
    sel: Option<usize>,
    top: usize,
) -> Result<(), &'static str> {
    terminal.clear().map_err(|_| "browser frame failed")?;
    terminal
        .draw(|frame| render(frame, page, status, sel, top))
        .map(|_| ())
        .map_err(|_| "browser frame failed")
}
