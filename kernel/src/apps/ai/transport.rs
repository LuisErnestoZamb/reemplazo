//! Interactive mock-SSE and fallible-TLS chat transports.

use super::config::Target;
use super::*;
use crate::tls::{self, Post, PostEvent, ReadFlow};
use aiwire::{Sse, SseEvent, StreamFlow, StreamText};

/// Consume the SSE events dispatched by one read chunk: parse each
/// `data:` payload as a chunk, append `delta.content` to `text` (the
/// bounded [`StreamText`]) and re-render the pane after every delta.
/// `data: [DONE]` returns [`StreamFlow::Done`].
fn consume_events(
    events: &mut Vec<SseEvent>,
    text: &mut StreamText,
    pane: &mut Pane,
) -> Result<StreamFlow, &'static str> {
    for event in events.drain(..) {
        let flow = text
            .push(&event)
            .map_err(|_| "SSE payload is not a completion chunk")?;
        if flow == StreamFlow::Done {
            return Ok(flow);
        }
        pane.set_reply(text.text());
        pane.draw()?;
    }
    Ok(StreamFlow::Continue)
}

/// Which body framing the endpoint chose (decided from `Content-Type`
/// when the head parses).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplyMode {
    Unknown,
    Sse,
    Json,
}

fn resolve_host(stack: &mut Stack, host: &str) -> Option<Ipv4Address> {
    match net::parse_ipv4(host) {
        Some([a, b, c, d]) => Some(Ipv4Address::new(a, b, c, d)),
        None => stack.resolve(host),
    }
}

/// One **streaming** exchange against the in-container SSE mock (plain
/// HTTP, `10.0.2.2:8098` — the A4 keyless proof path): send the
/// `stream: true` request, frame the reply through `ResponseParser`,
/// feed `Sse` → `StreamText`, and re-render `pane` after every delta.
/// Returns `(content_deltas, saw_done)`; every bound (total stream,
/// SSE line/event, rendered text) is enforced, and the socket is
/// recycled (RST) on every exit path.
pub(super) fn stream_mock(
    stack: &mut Stack,
    request: &ChatRequest,
    pane: &mut Pane,
) -> Result<(usize, bool), &'static str> {
    let json = request
        .to_json()
        .map_err(|_| "cannot serialize chat request")?;
    // SAFETY: single-use static (module SAFETY note).
    let req = unsafe { &mut *addr_of_mut!(REQ) };
    let req_len = http::build_post(
        req,
        MOCK_SSE_HOST,
        PATH,
        "application/json",
        &json,
        &["Accept: text/event-stream"],
    )
    .ok_or("POST request does not fit the buffer")?;

    let handle = stack.tcp5_handle;
    connect(stack, handle, gateway(), MOCK_SSE_PORT, LOCAL_PORT)?;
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
            Err(_) => {
                teardown(stack);
                return Err("tcp send rejected (connection lost)");
            }
        }
        if clock::now_ms() > deadline {
            teardown(stack);
            return Err("tcp send timeout");
        }
    }

    // SAFETY: single-use statics (module SAFETY note); reset first.
    let parser = unsafe { &mut *addr_of_mut!(PARSER) };
    parser.reset();
    let staging = unsafe { &mut *addr_of_mut!(STAGING) };
    let mut sse = Sse::new();
    let mut text = StreamText::new();
    let mut events: Vec<SseEvent> = Vec::new();
    let mut scratch = [0u8; SCRATCH];
    let mut total = 0usize;
    let mut ct_checked = false;
    let mut done = false;
    let mut deadline = clock::now_ms() + OP_DEADLINE_MS;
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
            let progress = match parser.feed(&scratch[..n], staging) {
                Ok(progress) => progress,
                Err(_) => {
                    teardown(stack);
                    return Err("HTTP response refused");
                }
            };
            deadline = clock::now_ms() + OP_DEADLINE_MS;
            if !ct_checked && let Some(status) = parser.status() {
                if status != 200 {
                    teardown(stack);
                    return Err("mock SSE status is not 200");
                }
                match http::header_value(parser.head(), b"content-type") {
                    Some(value) if ct_matches(value, EXPECT_SSE) => {}
                    _ => {
                        teardown(stack);
                        return Err("mock SSE Content-Type is not text/event-stream");
                    }
                }
                ct_checked = true;
            }
            if progress.body > 0 {
                total = total.saturating_add(progress.body);
                if total > STREAM_CAP {
                    teardown(stack);
                    return Err("streamed body exceeds the byte bound");
                }
                if sse.feed(&staging[..progress.body], &mut events).is_err() {
                    teardown(stack);
                    return Err("SSE stream refused (line or event over the cap)");
                }
                match consume_events(&mut events, &mut text, pane) {
                    Ok(StreamFlow::Done) => {
                        done = true;
                        break;
                    }
                    Ok(StreamFlow::Continue) => {}
                    Err(why) => {
                        teardown(stack);
                        return Err(why);
                    }
                }
            }
            if progress.complete {
                break;
            }
            continue;
        }
        if (!may_recv && queued == 0) || closed {
            if parser.eof().is_err() {
                teardown(stack);
                return Err("truncated response");
            }
            break;
        }
        if clock::now_ms() > deadline {
            teardown(stack);
            return Err("timeout waiting for the mock stream");
        }
    }
    if !ct_checked {
        teardown(stack);
        return Err("response head never parsed (Content-Type unchecked)");
    }
    teardown(stack);
    Ok((text.deltas(), done || text.is_done()))
}

/// One **user-driven TLS chat**: resolve the configured host, open the
/// fallible TLS connection (pinned root), POST the `stream: true`
/// request and render the reply live. `text/event-stream` streams
/// deltas into `pane`; `application/json` (an endpoint that ignores
/// `stream`) still parses the whole body — the non-streaming fallback.
///
/// Returns a short observation for the status bar/serial log, or the
/// error the pane should show. Never halts (fail-soft), never logs the
/// key, and never renders raw wire bytes (only the sanitized reply and
/// the fixed error wording).
pub(super) fn tls_chat(
    stack: &mut Stack,
    target: &Target,
    model: &str,
    message: &str,
    pane: &mut Pane,
) -> Result<String, String> {
    let request = ChatRequest::new(model)
        .system(SYSTEM_PROMPT)
        .user(sanitize_text(message))
        .stream(true);
    let json = request
        .to_json()
        .map_err(|_| String::from("cannot serialize the chat request"))?;

    let auth = auth_header();
    let mut headers: [&str; 3] = [
        "Accept: text/event-stream",
        "User-Agent: reemplazo-ai/0.4",
        "",
    ];
    let mut header_count = 2usize;
    if let Some(auth) = auth
        && let Some(slot) = headers.get_mut(2)
    {
        *slot = auth;
        header_count = 3;
    }
    let headers = headers.get(..header_count).ok_or("header list overflow")?;

    let ip = resolve_host(stack, &target.host)
        .ok_or_else(|| format!("no DNS answer for {}", target.host))?;
    let handle = stack.tcp5_handle;
    let conn = tls::tls_open_soft(stack, handle, ip, &target.host, TLS_LOCAL_PORT)
        .map_err(String::from)?;

    let post = Post {
        path: &target.path,
        content_type: "application/json",
        body: &json,
    };
    let mut sse = Sse::new();
    let mut text = StreamText::new();
    let mut events: Vec<SseEvent> = Vec::new();
    let mut mode = ReplyMode::Unknown;
    let mut head_status = 0u16;
    let mut head_problem: Option<&'static str> = None;
    let mut body_stored = 0usize;

    let result = tls::tls_post_soft(conn, &target.host, post, headers, STREAM_CAP, |event| {
        match event {
            PostEvent::Head {
                status,
                content_type,
                ..
            } => {
                head_status = status;
                if status != 200 {
                    head_problem = Some("endpoint answered a non-200 status");
                    return Err("endpoint answered a non-200 status");
                }
                mode = match content_type {
                    Some(value) if ct_matches(value, EXPECT_SSE) => ReplyMode::Sse,
                    Some(value) if ct_matches(value, EXPECT_CT) => ReplyMode::Json,
                    _ => {
                        head_problem = Some(
                            "unexpected Content-Type (want application/json or text/event-stream)",
                        );
                        return Err(
                            "unexpected Content-Type (want application/json or text/event-stream)",
                        );
                    }
                };
                Ok(ReadFlow::Continue)
            }
            PostEvent::Body(chunk) => match mode {
                ReplyMode::Sse => {
                    if sse.feed(chunk, &mut events).is_err() {
                        return Err("SSE stream refused (line or event over the cap)");
                    }
                    match consume_events(&mut events, &mut text, pane) {
                        Ok(StreamFlow::Done) => Ok(ReadFlow::Stop),
                        Ok(StreamFlow::Continue) => Ok(ReadFlow::Continue),
                        Err(why) => Err(why),
                    }
                }
                ReplyMode::Json => {
                    // SAFETY: single-use static (module SAFETY note).
                    let body = unsafe { &mut *addr_of_mut!(BODY) };
                    let room = body.len().saturating_sub(body_stored);
                    let take = min(room, chunk.len());
                    if let (Some(dst), Some(src)) = (
                        body.get_mut(body_stored..body_stored + take),
                        chunk.get(..take),
                    ) {
                        dst.copy_from_slice(src);
                        body_stored = body_stored.saturating_add(take);
                    }
                    Ok(ReadFlow::Continue)
                }
                ReplyMode::Unknown => Err("response body before the head?"),
            },
        }
    });

    match result {
        Ok((status, total)) => {
            if status != 200 {
                return Err(match head_status {
                    0 => String::from("endpoint answered a non-200 status"),
                    status => format!("endpoint answered HTTP {status}"),
                });
            }
            match mode {
                ReplyMode::Sse => {
                    if !text.is_done() {
                        return Err(String::from("SSE stream ended without [DONE]"));
                    }
                    pane.set_reply(text.text());
                    pane.draw().map_err(String::from)?;
                    Ok(format!(
                        "{} deltas streamed · {} bytes",
                        text.deltas(),
                        total
                    ))
                }
                ReplyMode::Json => {
                    // SAFETY: single-use static (module SAFETY note).
                    let body = unsafe { &*addr_of_mut!(BODY) };
                    let slice = body.get(..body_stored).ok_or("body index lost")?;
                    let response = ChatResponse::from_slice(slice)
                        .map_err(|_| String::from("chat response JSON refused"))?;
                    let reply = response
                        .reply()
                        .ok_or("response carried no choices")?
                        .to_string();
                    pane.set_reply(&reply);
                    pane.draw().map_err(String::from)?;
                    Ok(format!("reply {total} bytes (non-streaming fallback)"))
                }
                ReplyMode::Unknown => Err(String::from("endpoint sent no reply")),
            }
        }
        Err(why) => {
            if head_problem.is_some() {
                Err(format!(
                    "endpoint answered HTTP {head_status} (Content-Type or status refused)"
                ))
            } else {
                Err(String::from(why))
            }
        }
    }
}
