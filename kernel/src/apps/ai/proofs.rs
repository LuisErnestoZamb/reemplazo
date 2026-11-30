//! Fail-closed JSON and streaming boot proofs for the AI client.

use super::pane::{Pane, Turn, render, sanitize_text};
use super::transport::stream_mock;
use super::{
    BOOT_MSG, CANNED_REPLY, MIN_COLS, MIN_ROWS, MODEL, SYSTEM_PROMPT, exchange, is_canned,
};
use crate::apps::screen::{self, ScreenError};
use crate::apps::tui::VgaBackend;
use crate::netstack::Stack;
use aiwire::ChatRequest;
use alloc::vec;
use ratatui::Terminal;

/// A4: canned streaming reply — the three mock deltas concatenated.
/// Byte-identical to what xtask writes into
/// `target/iso-root/chat-mock-sse-response.txt` (duplicated like
/// [`CANNED_REPLY`], same reason).
const STREAM_REPLY: &str = "reemplazo: streamed reply ok";
/// A4: the streaming exchange must observe exactly this many content
/// deltas in the mock (role-only chunks do not count).
const STREAM_DELTAS: usize = 3;
/// Status bar style (white on blue) as the VGA attribute byte the boot
/// proof asserts: fg 15 | bg 4 << 4 (same encoding as `tui`/`editor`).
const STATUS_ATTR: u8 = 0x4F;
/// Status bar — the ASCII tail is what the readback asserts.
const STATUS: &str = "ai (mock) · Enter send · Esc quit";
/// A4 streaming proof's status bar (same attribute byte).
const STREAM_STATUS: &str = "ai sse (mock) · Esc quit";

// ---------------------------------------------------------------------------
// The boot proof: AI_CHAT_OK
// ---------------------------------------------------------------------------

/// Script the A3 proof: run one real exchange against xtask's mock,
/// assert the JSON shape and the canned content, render the
/// conversation through the A1 path, read it back from `0xb8000` —
/// the smoke test's `AI_CHAT_OK` (printed between `EDITOR_OK` and
/// `SHELL_OK`). On any mismatch: `FATAL:` + [`crate::halt`], like every
/// other boot proof; a genuinely absent text console just skips the
/// proof (the same way `TUI_OK` does). Afterwards the screen is
/// cleared and the console cursor reset, so the shell starts clean —
/// serial output is never reordered or suppressed.
///
/// Needs the network stack (the mock exchange is the proof); without
/// one it skips with a note, exactly as the TLS/git/SSH boot phases do
/// — and the smoke, which always has a NIC, then fails on the missing
/// marker.
pub fn boot_proof(stack: &mut Stack) {
    match screen::open() {
        Ok(()) => {}
        Err(ScreenError::NoConsole) => return,
        Err(why) => {
            serial_println!("FATAL: ai: {why}");
            crate::halt();
        }
    }
    if let Err(why) = prove(stack) {
        serial_println!("FATAL: ai: {why}");
        crate::halt();
    }
    // A4: the same proof also drives the streaming SSE path against the
    // mock's second canned response (`:8098`) — same marker, same
    // position in the chain, no new marker and no credentials.
    if let Err(why) = prove_stream(stack) {
        serial_println!("FATAL: ai: {why}");
        crate::halt();
    }
    serial_println!("AI_CHAT_OK"); // machine-checked by `cargo xtask smoke`
    crate::vga::clear_screen();
}

/// The scripted exchange + render + readback. Fail-closed: every
/// error string becomes a `FATAL:` line.
fn prove(stack: &mut Stack) -> Result<(), &'static str> {
    let (cols, rows) = screen::dims().ok_or("screen geometry lost after open")?;
    if cols < MIN_COLS || rows < MIN_ROWS {
        return Err("text screen too small for the chat frame (min 40x4)");
    }

    // The real exchange: request built → mock 200 + application/json
    // → aiwire parse — all inside `exchange` (fail-closed there).
    let request = ChatRequest::new(MODEL).system(SYSTEM_PROMPT).user(BOOT_MSG);
    let reply = sanitize_text(&exchange(stack, &request)?);
    // JSON shape passed (`reply()` returned Some above); the *content*
    // must be the canned answer — a 200 carrying anything else fails
    // the proof as loudly as a transport error would.
    if !is_canned(&reply) {
        return Err("mock reply content mismatch");
    }

    let turns = vec![Turn::user(sanitize_text(BOOT_MSG)), Turn::assistant(reply)];
    let mut terminal = Terminal::new(VgaBackend::default()).map_err(|_| "terminal init failed")?;
    terminal
        .draw(|frame| render(frame, &turns, BOOT_MSG, STATUS))
        .map_err(|_| "chat frame failed")?;

    // Readback from the actual text buffer — after `flush_diff` the
    // buffer and the screen agree cell by cell, so the frame must be
    // there (TUI_OK/EDITOR_OK read theirs the same way).
    if !screen_holds(CANNED_REPLY.as_bytes()) {
        return Err("canned reply missing from the screen");
    }
    if !screen_holds(BOOT_MSG.as_bytes()) {
        return Err("user turn missing from the screen");
    }
    let status_row = rows.checked_sub(1).ok_or("no status row")?;
    // "Esc quit" — the ASCII tail of STATUS (the middle dot is CP437).
    if !row_holds(status_row, b"Esc quit") {
        return Err("status bar missing from the last row");
    }
    if !row_holds_attr(status_row, STATUS_ATTR) {
        return Err("status attribute missing from the last row");
    }
    Ok(())
}

/// The A4 streaming half of the `AI_CHAT_OK` proof: one
/// `stream: true` exchange against the mock's SSE response
/// (`10.0.2.2:8098`), every `delta.content` rendered into the pane as
/// it arrives, `[DONE]` required, the accumulated text asserted
/// **byte-exactly** and read back from `0xb8000`. Fail-closed: any
/// mismatch is a `FATAL:` line.
fn prove_stream(stack: &mut Stack) -> Result<(), &'static str> {
    // A second `Terminal` in the same screen session starts from a
    // blank buffer (ratatui never sends default cells), so the staged
    // cells from the JSON proof above must be cleared first —
    // `screen::open` blanks the staged buffer and the next flush then
    // overwrites every differing cell on the real screen.
    screen::open().map_err(|_| "screen re-open failed")?;
    let (cols, rows) = screen::dims().ok_or("screen geometry lost after open")?;
    if cols < MIN_COLS || rows < MIN_ROWS {
        return Err("text screen too small for the chat frame (min 40x4)");
    }
    let request = ChatRequest::new(MODEL)
        .system(SYSTEM_PROMPT)
        .user(BOOT_MSG)
        .stream(true);
    let mut pane = Pane::new("", STREAM_STATUS)?;
    pane.ask(BOOT_MSG);
    pane.start_reply();
    pane.draw()?;

    let (deltas, done) = stream_mock(stack, &request, &mut pane)?;
    if deltas != STREAM_DELTAS {
        return Err("mock SSE delta count mismatch");
    }
    if !done {
        return Err("mock SSE stream did not end with [DONE]");
    }
    let text = pane
        .turns
        .last()
        .map(|turn| turn.text.as_str())
        .ok_or("no assistant turn after streaming")?;
    if text != STREAM_REPLY {
        return Err("streamed reply text mismatch");
    }
    // The screen must hold what the pane accumulated (the deltas were
    // flushed as they arrived; the last frame is the final text).
    if !screen_holds(STREAM_REPLY.as_bytes()) {
        return Err("streamed reply missing from the screen");
    }
    let status_row = rows.checked_sub(1).ok_or("no status row")?;
    if !row_holds(status_row, b"Esc quit") {
        return Err("stream status bar missing from the last row");
    }
    if !row_holds_attr(status_row, STATUS_ATTR) {
        return Err("stream status attribute missing from the last row");
    }
    serial_println!("ai: sse streamed {deltas} deltas");
    Ok(())
}

/// Does row `y` of the *actual* text buffer hold `needle` as
/// consecutive glyph bytes? (The `VGA_OK`/`TUI_OK`/`EDITOR_OK`
/// readback style.)
fn row_holds(y: usize, needle: &[u8]) -> bool {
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

/// Does *any* row of the actual text buffer hold `needle`?
fn screen_holds(needle: &[u8]) -> bool {
    let Some((_, rows)) = screen::dims() else {
        return false;
    };
    (0..rows).any(|y| row_holds(y, needle))
}

/// Does any cell of row `y` of the actual text buffer carry `attr`?
fn row_holds_attr(y: usize, attr: u8) -> bool {
    let Some((cols, rows)) = screen::dims() else {
        return false;
    };
    if y >= rows {
        return false;
    }
    (0..cols).any(|x| crate::vga::peek_cell(x, y).is_some_and(|(_, a)| a == attr))
}
