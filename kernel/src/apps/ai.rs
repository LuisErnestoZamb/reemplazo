//! Milestones A3/A4 (docs/ai-client.md §3, §6, §7): the AI chat client —
//! OpenAI-compatible `POST /v1/chat/completions`.
//!
//! - Wire types live in the `aiwire` crate (serde/serde_json request +
//!   response + SSE + `StreamText` accumulation, host-tested —
//!   exceptions/review in that crate and in the A3/A4 commits). This
//!   module is the transport + pane glue, the same split as
//!   `git-pktline` ↔ `git.rs`.
//! - Transport, A3 (smoke): **plain HTTP** on a fifth TCP socket
//!   (`tcp5`, local port 49163 — 49152 plain, 49160 robots-TLS, 49161
//!   git, 49162 ssh), `net::http::build_post` + `ResponseParser`
//!   (`reset()` per response, the sequential-exchange discipline from
//!   `tls.rs`), then `aiwire::ChatResponse`. Status must be 200 and
//!   `Content-Type` `application/json` — fail-closed, compared via
//!   `header_value`, never logged.
//! - Transport, A4 (user-driven): the endpoint configured with
//!   `ai endpoint <https-url>` is reached through
//!   `tls::tls_open_soft` + `tls::tls_post_soft` — the **fallible**
//!   TLS entries (a boot proof halts on a broken chain; a shell
//!   builtin renders the failure and returns to the prompt). The
//!   request asks for `stream: true`; a `text/event-stream` reply is
//!   parsed incrementally (`aiwire::Sse` → `StreamText`) and each
//!   `delta.content` is drawn into the chat pane as it arrives, while
//!   an `application/json` reply (an endpoint that ignores `stream`)
//!   still takes the non-streaming path. `data: [DONE]` ends the
//!   stream. **No default endpoint**: without `ai endpoint` the
//!   one-shot builtins keep using the A3 mock; a key is optional
//!   (negative: "require an explicit endpoint").
//! - Config lives **in RAM only** ([`Config`], bounded: URL ≤ 256 B,
//!   model ≤ 64 B, key ≤ 512 B). The key is never printed, rendered or
//!   logged — `ai config` reports only whether it is set and its
//!   length. Caveat, the S3 (`keyfile.rs`) precedent: the shell line
//!   discipline **echoes what is typed**, so an `ai key <token>` line
//!   remains visible on the console and in the shell's line buffer
//!   until overwritten; there is no no-echo input mode yet
//!   (documented in docs/ai-client.md §7 A4).
//! - Mock reachability: the smoke runs QEMU inside the
//!   `reemplazo-tools` container, so `10.0.2.2:8099` from the guest
//!   is libslirp's host-loopback translation (`sotranslate_out4`:
//!   guest→gateway connects land on *QEMU's host* 127.0.0.1 — here,
//!   the container's loopback where the mock listens). A4 adds a
//!   second canned response on `:8098` (`text/event-stream`, three
//!   deltas + `[DONE]`) so the streaming path is proved keylessly.
//! - [`boot_proof`]: the scripted `AI_CHAT_OK` proof (JSON exchange →
//!   assert status/Content-Type/shape → render → read back from
//!   `0xb8000`, then the **streaming SSE exchange** against `:8098`:
//!   deltas rendered as they arrive, `[DONE]`, the streamed text read
//!   back from `0xb8000` — same marker, same position), run between
//!   `EDITOR_OK` and `SHELL_OK`. Fail-closed: `FATAL:` + `halt()`.
//! - [`chat_cmd`]: the optional `ai <message>` shell builtin, fail-soft
//!   like every other builtin; [`run_endpoint`] is its TLS/streaming
//!   pane. [`stream_cmd`] (`ai stream <message>`) is the keyless SSE
//!   demo against the in-container mock.
//! - A5 (docs/ai-client.md §7): [`one_shot`] is the sanitized exchange
//!   all three callers share (the two builtins and A5's `AI_EDIT_OK`
//!   proof in `apps::editor`), [`apply_cmd`] is the `ai apply` builtin —
//!   quote the editor's retained document, exchange, insert the reply
//!   through `apps::editor::apply_completion` — and [`is_canned`] is the
//!   proof's reply-content check. No transport code is duplicated: the
//!   apply path *is* [`exchange`].
//!
//! # Where the code lives
//!
//! `apps::ai` keeps the public commands and the A3 mock exchange. RAM-only
//! endpoint/credential state lives in `config`, sanitized conversation
//! rendering in `pane`, interactive SSE/TLS transports in `transport`, and
//! the fail-closed `AI_CHAT_OK` proof in `proofs`. Pure SSE/JSON wire work
//! stays in `aiwire`; the public entry points are re-exported unchanged.

mod config;
mod pane;
mod proofs;
mod transport;

pub use proofs::boot_proof;

use config::{
    auth_header, config_cmd, config_summary, endpoint_value, model_value, parse_endpoint,
};
use pane::{Pane, sanitize_text};
use transport::{stream_mock, tls_chat};

use crate::apps::screen;
use crate::clock;
use crate::keyboard::Key;
use crate::netstack::{OP_DEADLINE_MS, Stack};
use aiwire::{ChatRequest, ChatResponse};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::min;
use core::ptr::addr_of_mut;
use net::http::{self, ResponseParser};
use smoltcp::socket::tcp;
use smoltcp::wire::Ipv4Address;

/// Mock endpoint port. QEMU's slirp maps guest connections to
/// `10.0.2.2:<port>` onto QEMU's *host* loopback (libslirp
/// `sotranslate_out4`), i.e. inside the smoke's Docker container —
/// where xtask's bounded `nc` loop listens (see `qemu_invocation`).
const MOCK_PORT: u16 = 8099;
/// `Host:` header (URL-form, includes the port).
const HOST: &str = "10.0.2.2:8099";
/// A4: the mock's **streaming** endpoint — same slirp mapping, a
/// second canned `nc` response (`text/event-stream`: three deltas +
/// `[DONE]`). Keeps the SSE path provable without credentials or
/// internet, inside the unchanged `AI_CHAT_OK` proof.
const MOCK_SSE_PORT: u16 = 8098;
const MOCK_SSE_HOST: &str = "10.0.2.2:8098";
/// OpenAI-compatible path (docs/ai-client.md §6).
const PATH: &str = "/v1/chat/completions";
/// Local port of the chat connection (TIME-WAIT: every sequential
/// connection owns a port — 49152 plain, 49160 robots-TLS, 49161 git,
/// 49162 ssh, 49163 chat).
const LOCAL_PORT: u16 = 49163;
/// A4: local port of the user-driven TLS chat (`tcp5` again, a
/// different remote). Kept apart from the mock's 49163 so a stray
/// TIME-WAIT tuple from the A3 proof cannot collide.
const TLS_LOCAL_PORT: u16 = 49168;
/// Mock model name (pinned by the canned request/response pair).
const MODEL: &str = "reemplazo-mock";
/// System prompt of the boot proof's fixed conversation.
const SYSTEM_PROMPT: &str = "You are reemplazo's assistant.";
/// Fixed user message of the boot proof (printable ASCII by
/// construction — it is also rendered).
const BOOT_MSG: &str = "hello from reemplazo";
/// The mock must answer with `application/json`; anything else is
/// refused (compared, never logged).
const EXPECT_CT: &[u8] = b"application/json";
/// A4: the streaming media type (`data:` events).
const EXPECT_SSE: &[u8] = b"text/event-stream";
/// A4: total SSE/response stream bound for the **user** path. The
/// `ResponseParser` framing and `aiwire`'s line/event caps bound the
/// rest; bytes past this are refused, never truncated silently.
const STREAM_CAP: usize = 64 * 1024;
/// Response-body bound: a hostile/absurd reply cannot exhaust the
/// heap; bytes past it are counted and refused, never stored.
const BODY_CAP: usize = 64 * 1024;
/// One read chunk: bytes in, body staging out (the framer never
/// expands, so this size fits both).
const SCRATCH: usize = 1460;
/// Serialized request bound (head + small JSON body).
const REQ_CAP: usize = 2048;
/// The canned mock reply (byte-identical to the JSON body xtask
/// writes into `target/iso-root/chat-mock-response.txt` — duplicated
/// here the same way `DISK_MAGIC` is, because xtask cannot depend on
/// the `no_std` kernel crate). The boot proof refuses any other
/// answer: a 200 with the wrong content fails as loudly as a 500.
const CANNED_REPLY: &str = "reemplazo: mock reply ok";
/// Smallest geometry the proof needs: the longest rendered line is
/// `assistant: reemplazo: mock reply ok` (34); two conversation rows
/// plus input row plus status row.
const MIN_COLS: usize = 40;
const MIN_ROWS: usize = 4;

/// HTTP response parser shared by sequential exchanges — the
/// `tls.rs`/git discipline: one `static`, `reset()` before each
/// response so a previous head (status, `Content-Type`) can never
/// validate the current one. `ResponseParser` is ~8 KiB, so it must
/// not live on the boot stack.
static mut PARSER: ResponseParser = ResponseParser::new();
/// Per-read staging buffer for [`ResponseParser::feed`] (the kernel's
/// boot stack is small; see `tls.rs`'s `STAGING`).
static mut STAGING: [u8; SCRATCH] = [0; SCRATCH];
/// Framed response body — bounded by [`BODY_CAP`] (the `READ_STORAGE`
/// idiom: single-use, written only from this module's exchange on a
/// single core; IRQ0 never touches it).
static mut BODY: [u8; BODY_CAP] = [0; BODY_CAP];
/// Serialized POST request (head + body), written once per exchange.
static mut REQ: [u8; REQ_CAP] = [0; REQ_CAP];

// ---------------------------------------------------------------------------
// The exchange: plain-HTTP POST over tcp5
// ---------------------------------------------------------------------------

/// One full chat exchange against the mock: serialize the request,
/// connect `tcp5` (local port [`LOCAL_PORT`]) to `10.0.2.2:8099`,
/// POST, frame the response through [`ResponseParser`], require status
/// 200 + `Content-Type: application/json` + body ≤ [`BODY_CAP`],
/// parse the JSON with `aiwire`, and close cleanly (TimeWait — the
/// pattern from `tls.rs`/`netstack.rs`). Returns the first choice's
/// message content; every failure is an `Err`, never a partial result.
///
/// Error paths abort the socket so a failed exchange cannot wedge the
/// next one (the `ai` builtin reuses `tcp5`).
pub fn exchange(stack: &mut Stack, request: &ChatRequest) -> Result<String, &'static str> {
    let result = run(stack, request);
    if result.is_err() {
        teardown(stack);
    }
    result
}

/// The exchange proper (see [`exchange`]).
fn run(stack: &mut Stack, request: &ChatRequest) -> Result<String, &'static str> {
    // (1) Serialize and build the POST (heap: the request is small;
    // ALLOC_OK precedes this code on every boot).
    let json = request
        .to_json()
        .map_err(|_| "cannot serialize chat request")?;
    let req = unsafe { &mut *addr_of_mut!(REQ) };
    let req_len = http::build_post(req, HOST, PATH, "application/json", &json, &[])
        .ok_or("POST request does not fit the buffer")?;

    // (2) Connect. A leftover mid-handshake socket (a previous failed
    // exchange) is aborted first; TimeWait/Closed are what `connect`
    // accepts, so a clean previous run needs no special casing.
    let handle = stack.tcp5_handle;
    let ip = gateway();
    connect(stack, handle, ip, MOCK_PORT, LOCAL_PORT)?;

    // (3) Send the whole request (bounded, poll-driven — the
    // `plain_get_smoke` pattern; smoltcp owns retransmission).
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    let mut sent = 0usize;
    while sent < req_len {
        stack.poll();
        match stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .send_slice(&req[sent..])
        {
            Ok(n) => sent += n,
            Err(_) => return Err("tcp send rejected (connection lost)"),
        }
        if clock::now_ms() > deadline {
            return Err("tcp send timeout");
        }
    }

    // (4) Read + frame the response. See the module docs: `reset()`
    // first (sequential exchanges share the parser), status and
    // Content-Type asserted once the head parses, body bounded.
    let (body_len, body_total) = read_response(stack, handle)?;

    // (5) Parse with aiwire and take the first reply — JSON shape is
    // fail-closed inside `from_slice` (adversarial suite in aiwire).
    // SAFETY: single-use static (module SAFETY note); `body_len` is
    // what the framer stored (≤ BODY_CAP — enforced above).
    let body = unsafe { &*addr_of_mut!(BODY) };
    let response =
        ChatResponse::from_slice(&body[..body_len]).map_err(|_| "chat response JSON refused")?;
    let reply = response.reply().ok_or("response carried no choices")?;
    serial_println!("ai: {} bytes framed", body_total);

    // (6) Clean close: FIN → TimeWait/Closed, the same teardown proof
    // as `plain_get_smoke`/`tls_fetch` (RST-only would not prove the
    // orderly path).
    stack.sockets.get_mut::<tcp::Socket>(handle).close();
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    loop {
        stack.poll();
        let state = stack.sockets.get::<tcp::Socket>(handle).state();
        if state == tcp::State::TimeWait || state == tcp::State::Closed {
            return Ok(reply.to_string());
        }
        if clock::now_ms() > deadline {
            return Err("timeout closing connection (never reached TimeWait/Closed)");
        }
    }
}

/// Establish the connection, retrying a bounded number of times: the
/// mock is a respawnable `nc` loop, and a SYN answered with RST lands
/// the socket in `Closed` (smoltcp resets `SynSent` on RST) — a
/// rendezvous race must not fail the boot on its first shot, but three
/// refusals mean the mock is down, which is fail-closed.
fn connect(
    stack: &mut Stack,
    handle: smoltcp::iface::SocketHandle,
    ip: Ipv4Address,
    port: u16,
    local_port: u16,
) -> Result<(), &'static str> {
    // A socket left mid-handshake by a previous failed attempt is
    // reset first (`connect` refuses an open socket; Closed/TimeWait
    // are fine and `connect` resets them itself).
    {
        let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
        if sock.is_open() {
            sock.abort();
        }
    }
    stack.poll();
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    let mut attempts = 0u8;
    loop {
        {
            let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
            if let Err(e) = sock.connect(stack.iface.context(), (ip, port), local_port) {
                serial_println!("ai: connect rejected: {e:?}");
                return Err("tcp connect rejected");
            }
        }
        // Wait for the handshake (or its refusal).
        loop {
            stack.poll();
            let state = stack.sockets.get::<tcp::Socket>(handle).state();
            match state {
                tcp::State::Established => return Ok(()),
                tcp::State::Closed => break, // refused/RST → retry below
                _ => {}
            }
            if clock::now_ms() > deadline {
                return Err("tcp connect timeout");
            }
        }
        attempts += 1;
        if attempts >= 3 {
            return Err("connection refused by the mock (nc loop down?)");
        }
        serial_println!("ai: connect refused, retrying ({attempts}/3)");
    }
}

/// Frame one HTTP response into the [`BODY`] static: status 200 and
/// `Content-Type: application/json` asserted fail-closed (compared,
/// never logged), total body ≤ [`BODY_CAP`]. Returns
/// `(body_stored, body_total)` — equal unless the cap refused the
/// response (an error above, so equal here).
fn read_response(
    stack: &mut Stack,
    handle: smoltcp::iface::SocketHandle,
) -> Result<(usize, usize), &'static str> {
    // SAFETY: single-use statics (module SAFETY note). The parser is
    // shared with no other module (crate::tls has its own) but still
    // reset: defensive against a half-read previous exchange.
    let parser = unsafe { &mut *addr_of_mut!(PARSER) };
    parser.reset();
    let staging = unsafe { &mut *addr_of_mut!(STAGING) };
    let body = unsafe { &mut *addr_of_mut!(BODY) };
    let mut scratch = [0u8; SCRATCH];
    let mut stored = 0usize;
    let mut total = 0usize;
    let mut ct_checked = false;
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    loop {
        stack.poll();
        let (can_recv, may_recv, queued, closed) = {
            let sock = stack.sockets.get::<tcp::Socket>(handle);
            (
                sock.can_recv(),
                sock.may_recv(),
                sock.recv_queue(),
                sock.state() == tcp::State::Closed,
            )
        };
        if can_recv {
            let n = stack
                .sockets
                .get_mut::<tcp::Socket>(handle)
                .recv_slice(&mut scratch)
                .unwrap_or(0);
            let progress = parser
                .feed(&scratch[..n], staging)
                .map_err(|_| "HTTP response refused")?;
            // Head assertions as soon as it parses (once per response).
            if !ct_checked && let Some(status) = parser.status() {
                if status != 200 {
                    return Err("unexpected HTTP status (expected 200)");
                }
                match http::header_value(parser.head(), b"content-type") {
                    Some(value) if ct_matches(value, EXPECT_CT) => {}
                    Some(_) => return Err("unexpected Content-Type"),
                    None => return Err("response has no Content-Type"),
                }
                ct_checked = true;
            }
            if progress.body > 0 {
                let take = min(body.len() - stored, progress.body);
                body[stored..stored + take].copy_from_slice(&staging[..take]);
                stored += take;
                total += progress.body;
                if total > BODY_CAP {
                    return Err("response body exceeds the byte bound");
                }
            }
            if progress.complete {
                break;
            }
            continue;
        }
        if (!may_recv && queued == 0) || closed {
            // Server FIN: for Content-Length framing this completes an
            // already-done response and fails a truncated one.
            parser.eof().map_err(|_| "truncated response")?;
            break;
        }
        if clock::now_ms() > deadline {
            return Err("timeout waiting for the chat response");
        }
    }
    if !ct_checked {
        return Err("response head never parsed (Content-Type unchecked)");
    }
    Ok((stored, total))
}

/// Best-effort teardown of a failed exchange: an open socket is
/// aborted (RST) so the next `ai` exchange finds `tcp5` connectable —
/// TimeWait/Closed need nothing (`connect` accepts both).
fn teardown(stack: &mut Stack) {
    let handle = stack.tcp5_handle;
    let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
    if sock.is_open() {
        sock.abort();
    }
}

/// The slirp gateway — the mock runs on QEMU's host, reached through
/// it (see the module docs).
fn gateway() -> Ipv4Address {
    Ipv4Address::new(
        net::SLIRP_GATEWAY[0],
        net::SLIRP_GATEWAY[1],
        net::SLIRP_GATEWAY[2],
        net::SLIRP_GATEWAY[3],
    )
}

/// Content-Type match with parameters allowed: the value must start
/// with `expected` (ASCII case-insensitive) and continue with `;` /
/// whitespace, or end there. Compared only — header values are wire
/// bytes and never logged (same rule as `tls.rs`).
fn ct_matches(value: &[u8], expected: &[u8]) -> bool {
    value.len() >= expected.len()
        && value[..expected.len()].eq_ignore_ascii_case(expected)
        && matches!(
            value.get(expected.len()),
            None | Some(&b';') | Some(&b' ') | Some(&b'\t')
        )
}

// ---------------------------------------------------------------------------
// A4: configuration, endpoints, the live pane, streaming transports
// ---------------------------------------------------------------------------

/// The `ai <message>` path with an endpoint configured: open the chat
/// pane, stream the reply, then wait for `Esc`. Fail-soft everywhere —
/// a bad URL, a missing model, a refused chain or a non-200 becomes a
/// rendered error line and one serial line, never `FATAL`.
fn run_endpoint(stack: &mut Stack, message: &str) {
    let Some(endpoint) = endpoint_value() else {
        serial_println!("ai: no endpoint configured (ai endpoint <https-url>)");
        return;
    };
    let Some(model) = model_value() else {
        serial_println!("ai: no model configured (ai model <name>)");
        return;
    };
    let target = match parse_endpoint(&endpoint) {
        Ok(target) => target,
        Err(why) => {
            serial_println!("ai: {why}");
            return;
        }
    };
    // Endpoint is user input but validated ASCII; sanitize anyway (the
    // log-injection rule applies to everything printed).
    let shown = sanitize_text(&endpoint);
    serial_println!("ai: POST {shown} over TLS (stream: true)");

    if let Err(why) = screen::open() {
        serial_println!("ai: {why}");
        return;
    }
    let Some((cols, rows)) = screen::dims() else {
        serial_println!("ai: no text console");
        return;
    };
    if cols < MIN_COLS || rows < MIN_ROWS {
        serial_println!("ai: text screen too small for the chat frame (min 40x4)");
        return;
    }
    let mut pane = match Pane::new("", "streaming...") {
        Ok(pane) => pane,
        Err(why) => {
            serial_println!("ai: {why}");
            return;
        }
    };
    pane.ask(message);
    pane.start_reply();
    if let Err(why) = pane.draw() {
        serial_println!("ai: {why}");
        return;
    }

    match tls_chat(stack, &target, &model, message, &mut pane) {
        Ok(stats) => {
            pane.set_status(format!("Esc quit · {stats}"));
            serial_println!("ai: {stats}");
        }
        Err(why) => {
            pane.fail(&why);
            pane.set_status(String::from("Esc quit (error)"));
            serial_println!("ai: {why}");
        }
    }
    if pane.draw().is_err() {
        // The frame could not be drawn: still let the user read the
        // serial line and return to the prompt.
        serial_println!("ai: chat frame failed");
        crate::vga::clear_screen();
        return;
    }
    session_wait();
    crate::vga::clear_screen();
}

/// Block until `Esc` arrives on either input source. Deliberately
/// minimal (no scrolling/keys yet): the A4 pane is a transcript, and
/// its bounded exchange is already over when this is called.
fn session_wait() {
    loop {
        if let Some(key) = crate::keyboard::next_event()
            && key == Key::Esc
        {
            return;
        }
        if let Some(byte) = crate::serial::SerialPort::COM1.read_byte()
            && byte == 0x1B
        {
            return;
        }
        core::hint::spin_loop();
    }
}

/// The `ai stream <message>` shell builtin (A4, keyless): the same
/// streaming path as the boot proof, against the in-container mock
/// (`10.0.2.2:8098`), rendered live in the pane. It exists so the SSE
/// transport can be demonstrated manually without credentials or
/// internet (docs/ai-client.md §7 A4).
pub fn stream_cmd(stack: &mut Stack, args: &str) {
    let message = args.trim();
    if message.is_empty() {
        serial_println!(
            "usage: ai stream <message>   (keyless SSE demo against the in-container mock)"
        );
        return;
    }
    if let Err(why) = screen::open() {
        serial_println!("ai: {why}");
        return;
    }
    let Some((cols, rows)) = screen::dims() else {
        serial_println!("ai: no text console");
        return;
    };
    if cols < MIN_COLS || rows < MIN_ROWS {
        serial_println!("ai: text screen too small for the chat frame (min 40x4)");
        return;
    }
    let mut pane = match Pane::new("", "streaming (mock sse)...") {
        Ok(pane) => pane,
        Err(why) => {
            serial_println!("ai: {why}");
            return;
        }
    };
    pane.ask(message);
    pane.start_reply();
    if pane.draw().is_err() {
        serial_println!("ai: chat frame failed");
        return;
    }
    let request = ChatRequest::new(MODEL)
        .system(SYSTEM_PROMPT)
        .user(sanitize_text(message))
        .stream(true);
    match stream_mock(stack, &request, &mut pane) {
        Ok((deltas, done)) => {
            pane.set_status(format!(
                "Esc quit · {deltas} deltas{}",
                if done { "" } else { " (no [DONE])" }
            ));
            serial_println!("ai: {deltas} deltas streamed (mock)");
        }
        Err(why) => {
            pane.fail(why);
            pane.set_status(String::from("Esc quit (error)"));
            serial_println!("ai: {why}");
        }
    }
    if pane.draw().is_err() {
        serial_println!("ai: chat frame failed");
        crate::vga::clear_screen();
        return;
    }
    session_wait();
    crate::vga::clear_screen();
}

/// Split `<word> <rest>` / bare `<word>` out of the builtin's argument
/// text. `None` when the first word is something else.
fn subcommand<'a>(args: &'a str, word: &str) -> Option<&'a str> {
    let rest = args.strip_prefix(word)?;
    match rest {
        "" => Some(""),
        _ => rest.strip_prefix(' ').map(|tail| tail.trim_start()),
    }
}

// ---------------------------------------------------------------------------
// The `ai` builtin: one-shot exchange, printed as text
// ---------------------------------------------------------------------------

/// One sanitized mock exchange for `message` — the shared body behind
/// the `ai <message>` builtin, A5's [`apply_cmd`] and A5's
/// `AI_EDIT_OK` proof (`apps::editor::ai_edit_boot_proof`), so all
/// three build the request and read the reply through exactly one
/// path. Both directions go through [`sanitize_text`] (the
/// printable-ASCII policy): nothing off the wire reaches a caller, the
/// editor document or the serial log verbatim.
pub fn one_shot(stack: &mut Stack, message: &str) -> Result<String, &'static str> {
    let request = ChatRequest::new(MODEL)
        .system(SYSTEM_PROMPT)
        .user(sanitize_text(message));
    exchange(stack, &request).map(|reply| sanitize_text(&reply))
}

/// A5's reply-content check for the boot proof: is this the canned mock
/// answer? (`AI_CHAT_OK`'s policy — a 200 with the wrong body fails as
/// loudly as a transport error would; the builtin paths deliberately do
/// not use this — A4's real endpoint answers with real text.)
pub fn is_canned(reply: &str) -> bool {
    reply.contains(CANNED_REPLY)
}

/// The `ai` shell builtin — configuration, the legacy one-shot mock
/// exchange, and the A4 real/streaming paths. Fails soft throughout
/// (shell.rs's contract): every refusal prints one line and returns to
/// the prompt.
///
/// - `ai endpoint <https-url>` / `ai model <name>` / `ai key <token>` /
///   `ai config` — RAM-only configuration (key never printed).
/// - `ai stream <message>` — keyless SSE demo against the in-container
///   mock, rendered live in the pane.
/// - `ai <message>` — with an endpoint configured: TLS POST, streaming
///   reply in the pane (A4). Without one: the A3 non-streaming mock
///   exchange printed as text (unchanged, and what A5's manual path
///   uses).
pub fn chat_cmd(stack: &mut Stack, args: &str) {
    let args = args.trim();
    if args.is_empty() {
        serial_println!(
            "usage: ai <message> | ai stream <message> | ai apply\n\
             \x20      ai endpoint <https-url> | ai model <name> | ai key <token> | ai config"
        );
        return;
    }
    if let Some(rest) = subcommand(args, "endpoint") {
        config_cmd("endpoint", rest);
        return;
    }
    if let Some(rest) = subcommand(args, "model") {
        config_cmd("model", rest);
        return;
    }
    if let Some(rest) = subcommand(args, "key") {
        config_cmd("key", rest);
        return;
    }
    if args == "config" {
        config_summary();
        return;
    }
    if let Some(rest) = subcommand(args, "stream") {
        stream_cmd(stack, rest);
        return;
    }
    // A4: an explicit endpoint selects the real TLS/streaming path; no
    // endpoint keeps the A3 mock (never a default cloud endpoint).
    if endpoint_value().is_some() {
        run_endpoint(stack, args);
        return;
    }
    match one_shot(stack, args) {
        // The serial macros evaluate their arguments twice (VGA +
        // UART), so every argument stays a plain side-effect-free local
        // — `one_shot` already returned the sanitized reply.
        Ok(reply) => serial_println!("ai: {reply}"),
        Err(why) => serial_println!("ai: {why}"),
    }
}

/// The A5 `ai apply` shell builtin — the "opencode-like" apply step:
/// quote the retained editor document's cursor line
/// ([`crate::apps::editor::quote_cursor_line`]), run one mock exchange
/// on it, and insert the sanitized reply at the document's cursor
/// ([`crate::apps::editor::apply_completion`], one undo entry — the
/// editor's undo removes exactly this completion). Fails soft (shell
/// contract): a dead mock or a refused insert prints one line and
/// returns to the prompt, touching nothing.
pub fn apply_cmd(stack: &mut Stack) {
    let Some(context) = crate::apps::editor::quote_cursor_line() else {
        serial_println!("ai: no document to apply into (no editor buffer yet)");
        return;
    };
    let prompt = format!("complete this line: {context}");
    match one_shot(stack, &prompt) {
        Ok(reply) => match crate::apps::editor::apply_completion(&reply) {
            // Plain locals only: side-effect-free macro arguments.
            Ok(()) => serial_println!("ai: applied `{reply}` at the editor cursor"),
            Err(why) => serial_println!("ai: apply refused: {why}"),
        },
        Err(why) => serial_println!("ai: {why}"),
    }
}
