//! Sanitized conversation state and ratatui rendering for the AI chat pane.

use crate::apps::tui::VgaBackend;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

/// A4: rendered reply bound in the pane. The wire stream may be larger;
/// extra deltas are counted and dropped by `aiwire::StreamText`
/// (its own 4 KiB cap), so the heap stays flat.
const REPLY_CAP: usize = aiwire::STREAM_TEXT_CAP;
/// Printable-ASCII cap for rendered model/user text (display bound,
/// not a wire bound — the wire body has its own transport bound).
const SANITIZE_CAP: usize = 512;

/// Printable-ASCII policy for text that came off the wire or from the
/// user before it reaches the pane or the serial log — the `git.rs`
/// sanitizing rule: graphic ASCII and space pass, everything else
/// (controls, CRLF, non-ASCII → no log-injection, no surprise glyphs)
/// becomes `?`. UTF-8 display is a documented later refinement
/// (docs/ai-client.md §8). Bounded by [`SANITIZE_CAP`].
pub(super) fn sanitize_text(text: &str) -> String {
    sanitize_bounded(text, SANITIZE_CAP)
}

/// [`sanitize_text`] with an explicit bound — A4's streamed reply may
/// be longer than the one-shot display cap, so the pane raises the
/// limit to [`REPLY_CAP`] while the policy (printable ASCII only) is
/// identical. The bound is on the produced string: a multi-byte or
/// control character can never expand it.
fn sanitize_bounded(text: &str, cap: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.len() >= cap {
            break;
        }
        out.push(if ch.is_ascii_graphic() || ch == ' ' {
            ch
        } else {
            '?'
        });
    }
    out
}

// ---------------------------------------------------------------------------
// The chat pane
// ---------------------------------------------------------------------------

/// Who said what. The pane renders the role as a tag before the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
    /// A failure rendered in the pane (A4: user actions fail soft —
    /// endpoint errors are a pane line, never `FATAL`).
    Error,
}

/// One rendered conversation line.
#[derive(Debug, Clone)]
pub(super) struct Turn {
    role: Role,
    pub(super) text: String,
}

impl Turn {
    pub(super) fn user(text: String) -> Self {
        Turn {
            role: Role::User,
            text,
        }
    }

    pub(super) fn assistant(text: String) -> Self {
        Turn {
            role: Role::Assistant,
            text,
        }
    }

    fn error(text: String) -> Self {
        Turn {
            role: Role::Error,
            text,
        }
    }
}

/// Render one frame: conversation rows (role-tagged lines) on top, the
/// input line below, status bar last. Geometry comes from
/// `Frame::area()` (the live text geometry) — never a hardcoded
/// 80×25. Lines are clipped, not wrapped (documented limit: a reply
/// longer than the screen width shows its head; wrapping is later
/// polish).
pub(super) fn render(frame: &mut Frame, turns: &[Turn], input: &str, status: &str) {
    let area = frame.area();
    if area.width < 8 {
        return; // degenerate geometry: draw nothing, never panic
    }
    // Two rows below the conversation: input + status.
    let Some(convo_h) = area.height.checked_sub(2) else {
        return;
    };
    let mut lines: Vec<Line> = Vec::with_capacity(turns.len());
    for turn in turns {
        let (tag, fg) = match turn.role {
            Role::User => ("user: ", Color::Cyan),
            Role::Assistant => ("assistant: ", Color::LightGreen),
            Role::Error => ("error: ", Color::LightRed),
        };
        lines.push(Line::from(vec![
            Span::styled(tag, Style::new().fg(fg)),
            Span::raw(turn.text.as_str()),
        ]));
    }
    let convo_area = Rect::new(area.x, area.y, area.width, convo_h);
    frame.render_widget(Paragraph::new(Text::from(lines)), convo_area);

    let input_y = area.y.saturating_add(convo_h);
    let input_area = Rect::new(area.x, input_y, area.width, 1);
    frame.render_widget(Paragraph::new(format!("> {input}")), input_area);

    let status_y = input_y.saturating_add(1);
    let status_area = Rect::new(area.x, status_y, area.width, 1);
    frame.render_widget(
        Paragraph::new(status).style(Style::new().fg(Color::White).bg(Color::Blue)),
        status_area,
    );
}

/// The chat pane with live text (A4): a ratatui terminal plus the
/// conversation it renders. [`Pane::set_reply`] replaces the streaming
/// assistant turn from the bounded accumulator and [`Pane::draw`]
/// flushes the cell diff into `0xb8000`, so every `delta.content` is
/// visible as it arrives — this is the A4 "streaming into the pane"
/// requirement, not a batch render at the end.
pub(super) struct Pane {
    terminal: Terminal<VgaBackend>,
    pub(super) turns: Vec<Turn>,
    input: String,
    status: String,
}

impl Pane {
    pub(super) fn new(input: &str, status: &str) -> Result<Self, &'static str> {
        Ok(Pane {
            terminal: Terminal::new(VgaBackend::default()).map_err(|_| "terminal init failed")?,
            turns: Vec::new(),
            input: String::from(input),
            status: String::from(status),
        })
    }

    pub(super) fn ask(&mut self, text: &str) {
        self.turns
            .push(Turn::user(sanitize_bounded(text, SANITIZE_CAP)));
    }

    /// Begin the assistant turn the stream appends into.
    pub(super) fn start_reply(&mut self) {
        self.turns.push(Turn::assistant(String::new()));
    }

    pub(super) fn set_reply(&mut self, raw: &str) {
        if let Some(turn) = self.turns.last_mut() {
            turn.text = sanitize_bounded(raw, REPLY_CAP);
        }
    }

    pub(super) fn fail(&mut self, why: &str) {
        self.turns
            .push(Turn::error(sanitize_bounded(why, SANITIZE_CAP)));
    }

    pub(super) fn set_status(&mut self, status: String) {
        self.status = status;
    }

    pub(super) fn draw(&mut self) -> Result<(), &'static str> {
        let Pane {
            terminal,
            turns,
            input,
            status,
        } = self;
        terminal
            .draw(|frame| render(frame, turns.as_slice(), input.as_str(), status.as_str()))
            .map(|_| ())
            .map_err(|_| "chat frame failed")
    }
}
