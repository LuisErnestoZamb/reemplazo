//! Bounded HTTP/1.1 client used by the chat application. The caller owns all
//! storage; every wait has a wall-clock deadline and a poll cap.

use crate::util::{
    Span, UrlParts, append, append_u64, contains, contains_ignore_ascii_case, eq_ignore_ascii_case,
    parse_url, parse_usize, push, trim,
};
use userlib as sys;

const SEND_MS: i64 = 8_000;
const RECV_MS: i64 = 20_000;
const MAX_POLLS: u32 = 500_000;
const HEADER_CAP: usize = 8 * 1024;

#[derive(Clone, Copy)]
pub enum Error {
    Url(&'static str),
    Buffer,
    Dns(i64),
    Connect(i64),
    Tls(i64),
    Send(i64),
    Recv(i64),
    Timeout,
    Headers,
    Status,
    Chunked,
}

impl Error {
    /// Never includes request bytes, so an Authorization value cannot leak.
    pub fn label(&self) -> &'static [u8] {
        match self {
            Self::Url(message) => message.as_bytes(),
            Self::Buffer => b"buffer too small",
            Self::Dns(_) => b"DNS refused/failed",
            Self::Connect(_) => b"TCP connect failed",
            Self::Tls(_) => b"TLS handshake refused/failed",
            Self::Send(_) => b"socket send failed",
            Self::Recv(_) => b"socket receive failed",
            Self::Timeout => b"network deadline expired",
            Self::Headers => b"invalid/oversized HTTP headers",
            Self::Status => b"invalid HTTP status",
            Self::Chunked => b"malformed chunked body",
        }
    }

    pub fn errno(&self) -> Option<i64> {
        match *self {
            Self::Dns(e) | Self::Connect(e) | Self::Tls(e) | Self::Send(e) | Self::Recv(e) => {
                Some(e)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Response {
    pub status: u16,
    pub body: Span,
    pub location: Option<Span>,
    pub content_length: Option<usize>,
    pub chunked: bool,
    pub sse: bool,
    pub truncated: bool,
}

fn expired(start: i64, limit: i64, polls: u32) -> bool {
    polls >= MAX_POLLS || sys::time().max(0).saturating_sub(start.max(0)) >= limit
}

fn send_all(handle: i64, bytes: &[u8]) -> Result<(), Error> {
    let mut sent = 0usize;
    let mut polls = 0u32;
    let start = sys::time().max(0);
    while sent < bytes.len() {
        if expired(start, SEND_MS, polls) {
            return Err(Error::Timeout);
        }
        match sys::sock_send(handle, &bytes[sent..]) {
            n if n > 0 => sent += (n as usize).min(bytes.len() - sent),
            sys::EAGAIN => {
                polls = polls.saturating_add(1);
                let _ = sys::yield_now();
            }
            0 => return Err(Error::Send(0)),
            e => return Err(Error::Send(e)),
        }
    }
    Ok(())
}

fn header_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
}

fn parse_status(line: &[u8]) -> Result<u16, Error> {
    if line.len() < 12 || !(line.starts_with(b"HTTP/1.1") || line.starts_with(b"HTTP/1.0")) {
        return Err(Error::Status);
    }
    let space = line.iter().position(|b| *b == b' ').ok_or(Error::Status)?;
    let code = line.get(space + 1..space + 4).ok_or(Error::Status)?;
    if !code.iter().all(u8::is_ascii_digit) {
        return Err(Error::Status);
    }
    Ok((code[0] - b'0') as u16 * 100 + (code[1] - b'0') as u16 * 10 + (code[2] - b'0') as u16)
}

fn trim_start_len(mut bytes: &[u8]) -> usize {
    while let Some(first) = bytes.first() {
        if !first.is_ascii_whitespace() {
            break;
        }
        bytes = &bytes[1..];
    }
    bytes.len()
}

fn parse_response(bytes: &[u8]) -> Result<Response, Error> {
    let end = header_end(bytes).ok_or(Error::Headers)?;
    if end > HEADER_CAP {
        return Err(Error::Headers);
    }
    let head = &bytes[..end];
    let first_end = head
        .windows(2)
        .position(|w| w == b"\r\n")
        .ok_or(Error::Headers)?;
    let status = parse_status(&head[..first_end])?;
    let mut at = first_end + 2;
    let mut location = None;
    let mut chunked = false;
    let mut sse = false;
    let mut content_length = None;
    while at + 2 <= end {
        let relative = head[at..end]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or(Error::Headers)?;
        let line_end = at + relative;
        if line_end == at {
            break;
        }
        let line = &head[at..line_end];
        if let Some(colon) = line.iter().position(|b| *b == b':') {
            let name = trim(&line[..colon]);
            let raw_value = &line[colon + 1..];
            let value = trim(raw_value);
            if eq_ignore_ascii_case(name, b"location") {
                let left = raw_value.len() - trim_start_len(raw_value);
                location = Some(Span {
                    start: at + colon + 1 + left,
                    len: value.len(),
                });
            } else if eq_ignore_ascii_case(name, b"transfer-encoding") {
                chunked = contains_ignore_ascii_case(value, b"chunked");
            } else if eq_ignore_ascii_case(name, b"content-type") {
                sse = contains_ignore_ascii_case(value, b"text/event-stream");
            } else if eq_ignore_ascii_case(name, b"content-length") {
                content_length = parse_usize(value);
            }
        }
        at = line_end + 2;
    }
    let available = bytes.len() - end;
    let truncated = content_length.is_some_and(|length| length > available);
    Ok(Response {
        status,
        body: Span {
            start: end,
            len: available,
        },
        location,
        content_length,
        chunked,
        sse,
        truncated,
    })
}

fn chunk_size(line: &[u8]) -> Option<usize> {
    let end = line.iter().position(|b| *b == b';').unwrap_or(line.len());
    let digits = trim(&line[..end]);
    if digits.is_empty() || digits.len() > 16 {
        return None;
    }
    let mut value = 0usize;
    for byte in digits {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return None,
        };
        value = value.checked_mul(16)?.checked_add(digit as usize)?;
    }
    Some(value)
}

fn chunked_complete(mut bytes: &[u8]) -> Option<bool> {
    loop {
        let line_end = bytes.windows(2).position(|w| w == b"\r\n")?;
        let size = chunk_size(&bytes[..line_end])?;
        bytes = &bytes[line_end + 2..];
        if size == 0 {
            return Some(true);
        }
        let framed = size.checked_add(2)?;
        if bytes.len() < framed {
            return Some(false);
        }
        if &bytes[size..framed] != b"\r\n" {
            return None;
        }
        bytes = &bytes[framed..];
    }
}

fn response_complete(bytes: &[u8], response: &Response) -> bool {
    let body = &bytes[response.body.start..];
    // SSE's terminator ends the completion even when a keep-alive server
    // leaves the chunked stream open. decode_body accepts the complete data
    // chunks received so far, without waiting for a zero chunk or peer FIN.
    if response.sse && (contains(body, b"data: [DONE]") || contains(body, b"data:[DONE]")) {
        return true;
    }
    if response.chunked {
        return chunked_complete(body).unwrap_or(false);
    }
    if let Some(length) = response.content_length {
        return body.len() >= length;
    }
    false
}

/// Perform one exchange. Process Location before decoding the body in place.
fn exchange_once(
    url: &[u8],
    parts: &UrlParts,
    request: &[u8],
    response_buf: &mut [u8],
) -> Result<Response, Error> {
    let host_slice = parts.host.get(url).ok_or(Error::Url("bad host span"))?;
    if host_slice.is_empty() || host_slice.len() > 128 {
        return Err(Error::Url("bad host"));
    }
    let mut host = [b' '; 128];
    host[..host_slice.len()].copy_from_slice(host_slice);
    let host = &mut host[..host_slice.len()];
    host.make_ascii_lowercase();

    let mut ip = [b' '; 4];
    let dns = sys::dns_resolve(host, &mut ip);
    if dns < 0 {
        return Err(Error::Dns(dns));
    }
    // A one-shot development server may still be respawning after the
    // previous page closed its connection. Retry the real connect a bounded
    // number of times instead of rendering a spurious immediate failure.
    let mut handle = sys::EAGAIN;
    for attempt in 0..3 {
        handle = sys::sock_connect(&ip, parts.port);
        if handle > 0 {
            break;
        }
        if attempt < 2 {
            let _ = sys::yield_now();
        }
    }
    if handle <= 0 {
        return Err(Error::Connect(handle));
    }
    if parts.tls() {
        match sys::tls_upgrade(handle, host) {
            upgraded if upgraded > 0 => handle = upgraded,
            e => {
                let _ = sys::sock_close(handle);
                return Err(Error::Tls(e));
            }
        }
    }
    if let Err(error) = send_all(handle, request) {
        let _ = sys::sock_close(handle);
        return Err(error);
    }

    let mut total = 0usize;
    let mut polls = 0u32;
    let mut timed_out = false;
    let start = sys::time().max(0);
    while total < response_buf.len() {
        if let Ok(parsed) = parse_response(&response_buf[..total])
            && response_complete(&response_buf[..total], &parsed)
        {
            break;
        }
        if expired(start, RECV_MS, polls) {
            timed_out = true;
            break;
        }
        match sys::sock_recv(handle, &mut response_buf[total..]) {
            n if n > 0 => total += (n as usize).min(response_buf.len() - total),
            sys::EAGAIN => {
                polls = polls.saturating_add(1);
                let _ = sys::yield_now();
            }
            0 => break,
            e => {
                let _ = sys::sock_close(handle);
                return Err(Error::Recv(e));
            }
        }
    }
    let _ = sys::sock_close(handle);
    if total == 0 {
        // A listener may accept and close while its next one-shot instance is
        // still starting. This is a transport failure, never an HTTP parse
        // success; the bounded outer exchange retries it.
        return Err(Error::Timeout);
    }
    let mut parsed = parse_response(&response_buf[..total])?;
    if total == response_buf.len() {
        parsed.truncated = true;
    }
    if timed_out && !response_complete(&response_buf[..total], &parsed) {
        if parsed.body.len == 0 {
            return Err(Error::Timeout);
        }
        parsed.truncated = true;
    }
    Ok(parsed)
}

/// Retry only transport-level failures, with the same three-attempt bound as
/// the connect path. HTTP responses and malformed headers are returned as-is.
pub fn exchange(
    url: &[u8],
    parts: &UrlParts,
    request: &[u8],
    response_buf: &mut [u8],
) -> Result<Response, Error> {
    let mut last = Error::Timeout;
    for attempt in 0..3 {
        match exchange_once(url, parts, request, response_buf) {
            Ok(response) => return Ok(response),
            Err(error @ (Error::Connect(_) | Error::Send(_) | Error::Recv(_) | Error::Timeout)) => {
                last = error;
                if attempt < 2 {
                    let _ = sys::yield_now();
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

/// Decode a regular or chunked body at byte zero. Complete chunks remain
/// renderable after a bounded truncation.
pub fn decode_body(bytes: &mut [u8], response: &Response) -> Result<usize, Error> {
    let body = response.body;
    let end = body.start.checked_add(body.len).ok_or(Error::Headers)?;
    if end > bytes.len() {
        return Err(Error::Headers);
    }
    if !response.chunked {
        bytes.copy_within(body.start..end, 0);
        return Ok(body.len);
    }
    let mut read = body.start;
    let mut write = 0usize;
    loop {
        if read >= end {
            return Ok(write);
        }
        let relative = match bytes[read..end].windows(2).position(|w| w == b"\r\n") {
            Some(relative) => relative,
            None if response.truncated => return Ok(write),
            None => return Err(Error::Chunked),
        };
        let line_end = read + relative;
        let Some(size) = chunk_size(&bytes[read..line_end]) else {
            return if response.truncated {
                Ok(write)
            } else {
                Err(Error::Chunked)
            };
        };
        read = line_end + 2;
        if size == 0 {
            return Ok(write);
        }
        let available = end.saturating_sub(read);
        let take = size.min(available);
        if take > 0 {
            bytes.copy_within(read..read + take, write);
            write += take;
            read += take;
        }
        if response.sse
            && (contains(&bytes[..write], b"data: [DONE]")
                || contains(&bytes[..write], b"data:[DONE]"))
        {
            return Ok(write);
        }
        if take < size {
            return Ok(write);
        }
        if read + 2 > end {
            return if response.truncated {
                Ok(write)
            } else {
                Err(Error::Chunked)
            };
        }
        if &bytes[read..read + 2] != b"\r\n" {
            return Err(Error::Chunked);
        }
        read += 2;
    }
}

/// `extra_headers` uses CRLF endings and excludes the final blank line.
pub fn build_request(
    out: &mut [u8],
    method: &[u8],
    url: &[u8],
    parts: &UrlParts,
    default_path: &[u8],
    extra_headers: &[u8],
    body: &[u8],
) -> Result<usize, Error> {
    let host = parts.host.get(url).ok_or(Error::Url("bad host"))?;
    let path = parts.path.get(url).ok_or(Error::Url("bad path"))?;
    let mut len = 0usize;
    let mut ok = append(out, &mut len, method) && push(out, &mut len, b' ');
    if path.is_empty() {
        ok = ok && append(out, &mut len, default_path);
    } else if path[0] == b'/' {
        ok = ok && append(out, &mut len, path);
    } else {
        ok = ok && push(out, &mut len, b'/') && append(out, &mut len, path);
    }
    ok = ok && append(out, &mut len, b" HTTP/1.1\r\nHost: ") && append(out, &mut len, host);
    let default_port = if parts.tls() { 443 } else { 80 };
    if parts.port != default_port {
        ok = ok && push(out, &mut len, b':') && append_u64(out, &mut len, parts.port as u64);
    }
    ok = ok && append(out, &mut len,
        b"\r\nUser-Agent: reemplazo-desktop/0.1\r\nAccept-Encoding: identity\r\nConnection: close\r\n")
        && append(out, &mut len, extra_headers);
    if method == b"POST" || !body.is_empty() {
        ok = ok
            && append(out, &mut len, b"Content-Length: ")
            && append_u64(out, &mut len, body.len() as u64)
            && append(out, &mut len, b"\r\n");
    }
    ok = ok && append(out, &mut len, b"\r\n") && append(out, &mut len, body);
    if ok { Ok(len) } else { Err(Error::Buffer) }
}

pub fn parse(raw: &[u8]) -> Result<UrlParts, Error> {
    parse_url(raw).map_err(Error::Url)
}
