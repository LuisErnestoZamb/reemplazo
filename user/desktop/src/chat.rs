//! OpenAI-compatible chat over the existing bounded network ABI.
//!
//! `/AI.CFG` supplies `endpoint`, `model` and optionally `key`. The key is used
//! only while constructing the Authorization header: no request, config buffer
//! or credential is ever rendered or logged. Both ordinary JSON completions
//! and accumulated `text/event-stream` delta completions are accepted.

use userlib as sys;

use crate::http;
use crate::util::{
    ATTR_INVERSE, ATTR_TEXT, ATTR_TITLE, Screen, append, append_i64, append_u64, copy_bytes,
    draw_wrapped, trim,
};

const CONFIG_CAP: usize = 2048;
const URL_CAP: usize = 512;
const MODEL_CAP: usize = 128;
const KEY_CAP: usize = 384;
const SCROLL_CAP: usize = 24 * 1024;
const INPUT_CAP: usize = 1024;
const BODY_CAP: usize = 4096;
const HEADER_OUT_CAP: usize = 768;
const REQUEST_CAP: usize = 6144;
const RESPONSE_CAP: usize = 48 * 1024;
const REPLY_CAP: usize = 16 * 1024;

struct Config {
    endpoint: [u8; URL_CAP],
    endpoint_len: usize,
    model: [u8; MODEL_CAP],
    model_len: usize,
    key: [u8; KEY_CAP],
    key_len: usize,
}

impl Config {
    const fn new() -> Self {
        Self {
            endpoint: [b' '; URL_CAP],
            endpoint_len: 0,
            model: [b' '; MODEL_CAP],
            model_len: 0,
            key: [b' '; KEY_CAP],
            key_len: 0,
        }
    }

    fn ready(&self) -> bool {
        self.endpoint_len != 0 && self.model_len != 0
    }
}

struct Chat {
    config: Config,
    config_io: [u8; CONFIG_CAP],
    scrollback: [u8; SCROLL_CAP],
    scroll_len: usize,
    scroll: usize,
    input: [u8; INPUT_CAP],
    input_len: usize,
    input_cursor: usize,
    outbound: [u8; INPUT_CAP],
    outbound_len: usize,
    body: [u8; BODY_CAP],
    headers: [u8; HEADER_OUT_CAP],
    request: [u8; REQUEST_CAP],
    response: [u8; RESPONSE_CAP],
    reply: [u8; REPLY_CAP],
    reply_len: usize,
    sent: u64,
    loaded: bool,
    busy: bool,
}

impl Chat {
    const fn new() -> Self {
        Self {
            config: Config::new(),
            config_io: [b' '; CONFIG_CAP],
            scrollback: [b' '; SCROLL_CAP],
            scroll_len: 0,
            scroll: 0,
            input: [b' '; INPUT_CAP],
            input_len: 0,
            input_cursor: 0,
            outbound: [b' '; INPUT_CAP],
            outbound_len: 0,
            body: [b' '; BODY_CAP],
            headers: [b' '; HEADER_OUT_CAP],
            request: [b' '; REQUEST_CAP],
            response: [b' '; RESPONSE_CAP],
            reply: [b' '; REPLY_CAP],
            reply_len: 0,
            sent: 0,
            loaded: false,
            busy: false,
        }
    }

    fn message(&mut self, role: &[u8], bytes: &[u8]) {
        message_into(
            &mut self.scrollback,
            &mut self.scroll_len,
            &mut self.scroll,
            role,
            bytes,
        );
    }

    fn initialize(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.message(
            b"desktop: ",
            b"opencode-like ring-3 chat. Enter sends; Esc exits; 1-4/Tab navigate.",
        );
        let fd = sys::fs_open(b"/AI.CFG", sys::O_RDONLY);
        if fd <= 0 {
            self.message(b"chat: ", b"sin endpoint - crea /AI.CFG");
            return;
        }
        let count = sys::fs_read(fd, &mut self.config_io);
        let _ = sys::fs_close(fd);
        if count < 0 {
            self.message(b"chat: ", b"no se pudo leer /AI.CFG");
            return;
        }
        let count = (count as usize).min(CONFIG_CAP);
        parse_config(&self.config_io[..count], &mut self.config);
        if self.config.endpoint_len == 0 {
            self.message(b"chat: ", b"sin endpoint - crea /AI.CFG con endpoint=...");
        } else if self.config.model_len == 0 {
            self.message(b"chat: ", b"falta model=... en /AI.CFG");
        } else {
            self.message(
                b"chat: ",
                b"endpoint y model listos; la key nunca se muestra",
            );
        }
    }

    fn network_error(&mut self, error: http::Error) {
        self.reply_len = 0;
        let _ = append(&mut self.reply, &mut self.reply_len, error.label());
        if let Some(errno) = error.errno() {
            let _ = append(&mut self.reply, &mut self.reply_len, b" (errno ");
            let _ = append_i64(&mut self.reply, &mut self.reply_len, errno);
            let _ = append(&mut self.reply, &mut self.reply_len, b")");
        }
        message_into(
            &mut self.scrollback,
            &mut self.scroll_len,
            &mut self.scroll,
            b"error: ",
            &self.reply[..self.reply_len],
        );
    }

    fn exchange(&mut self) -> Result<(), http::Error> {
        let url = &self.config.endpoint[..self.config.endpoint_len];
        let parts = http::parse(url)?;
        let mut body_len = 0usize;
        let mut ok = append(&mut self.body, &mut body_len, b"{\"model\":");
        ok = ok
            && json_string(
                &mut self.body,
                &mut body_len,
                &self.config.model[..self.config.model_len],
            );
        ok = ok
            && append(
                &mut self.body,
                &mut body_len,
                b",\"messages\":[{\"role\":\"user\",\"content\":",
            );
        ok = ok
            && json_string(
                &mut self.body,
                &mut body_len,
                &self.outbound[..self.outbound_len],
            );
        ok = ok && append(&mut self.body, &mut body_len, b"}],\"stream\":true}");
        if !ok {
            return Err(http::Error::Buffer);
        }

        let mut headers_len = 0usize;
        let mut headers_ok = append(
            &mut self.headers,
            &mut headers_len,
            b"Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n",
        );
        if self.config.key_len != 0 {
            headers_ok = headers_ok
                && append(
                    &mut self.headers,
                    &mut headers_len,
                    b"Authorization: Bearer ",
                )
                && append(
                    &mut self.headers,
                    &mut headers_len,
                    &self.config.key[..self.config.key_len],
                )
                && append(&mut self.headers, &mut headers_len, b"\r\n");
        }
        if !headers_ok {
            return Err(http::Error::Buffer);
        }

        let request_len = http::build_request(
            &mut self.request,
            b"POST",
            url,
            &parts,
            b"/v1/chat/completions",
            &self.headers[..headers_len],
            &self.body[..body_len],
        )?;
        let response = http::exchange(
            url,
            &parts,
            &self.request[..request_len],
            &mut self.response,
        )?;
        let body_len = http::decode_body(&mut self.response, &response)?;
        self.reply_len = parse_completion(
            &self.response[..body_len],
            response.sse,
            response.status,
            &mut self.reply,
        );
        Ok(())
    }

    fn submit(&mut self) {
        if self.input_len == 0 || self.busy {
            return;
        }
        self.outbound_len = self.input_len;
        self.outbound[..self.outbound_len].copy_from_slice(&self.input[..self.input_len]);
        self.input_len = 0;
        self.input_cursor = 0;
        message_into(
            &mut self.scrollback,
            &mut self.scroll_len,
            &mut self.scroll,
            b"you: ",
            &self.outbound[..self.outbound_len],
        );
        self.sent = self.sent.saturating_add(1);
        if !self.config.ready() {
            self.message(
                b"chat: ",
                b"sin endpoint - crea /AI.CFG (no se invento una respuesta)",
            );
            return;
        }

        self.busy = true;
        let result = self.exchange();
        self.busy = false;
        match result {
            Ok(()) => message_into(
                &mut self.scrollback,
                &mut self.scroll_len,
                &mut self.scroll,
                b"assistant: ",
                &self.reply[..self.reply_len],
            ),
            Err(error) => self.network_error(error),
        }
    }
}

fn scroll_into(buffer: &mut [u8; SCROLL_CAP], length: &mut usize, bytes: &[u8]) {
    if bytes.len() >= SCROLL_CAP {
        let start = bytes.len() - (SCROLL_CAP - 1);
        buffer[..SCROLL_CAP - 1].copy_from_slice(&bytes[start..]);
        *length = SCROLL_CAP - 1;
        return;
    }
    let required = length
        .saturating_add(bytes.len())
        .saturating_sub(SCROLL_CAP);
    if required > 0 {
        let mut drop = required.min(*length);
        while drop < *length && buffer[drop] != b'\n' {
            drop += 1;
        }
        if drop < *length {
            drop += 1;
        } else {
            drop = required.min(*length);
        }
        buffer.copy_within(drop..*length, 0);
        *length -= drop;
    }
    let end = *length + bytes.len();
    buffer[*length..end].copy_from_slice(bytes);
    *length = end;
}

fn message_into(
    buffer: &mut [u8; SCROLL_CAP],
    length: &mut usize,
    scroll: &mut usize,
    role: &[u8],
    bytes: &[u8],
) {
    scroll_into(buffer, length, role);
    for &byte in bytes {
        match byte {
            b'\n' => scroll_into(buffer, length, b"\n"),
            b'\r' => {}
            0..=0x08 | 0x0b..=0x1f | 0x7f => scroll_into(buffer, length, b" "),
            _ => scroll_into(buffer, length, core::slice::from_ref(&byte)),
        }
    }
    scroll_into(buffer, length, b"\n\n");
    *scroll = 0;
}

static mut CHAT: Chat = Chat::new();

fn chat() -> &'static mut Chat {
    // SAFETY: one single-threaded CPL3 process and one live state borrow at a
    // time. All arrays are space-seeded, keeping this state out of .bss.
    unsafe { &mut *core::ptr::addr_of_mut!(CHAT) }
}

fn assign_field(out: &mut [u8], len: &mut usize, value: &[u8]) {
    *len = copy_bytes(out, value).unwrap_or(0);
}

fn parse_config(bytes: &[u8], config: &mut Config) {
    for raw_line in bytes.split(|b| *b == b'\n') {
        let line = trim(raw_line);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let Some(equal) = line.iter().position(|b| *b == b'=') else {
            continue;
        };
        let name = trim(&line[..equal]);
        let value = trim(&line[equal + 1..]);
        match name {
            b"endpoint" => assign_field(&mut config.endpoint, &mut config.endpoint_len, value),
            b"model" => assign_field(&mut config.model, &mut config.model_len, value),
            b"key" => assign_field(&mut config.key, &mut config.key_len, value),
            _ => {}
        }
    }
}

fn json_string(out: &mut [u8], len: &mut usize, bytes: &[u8]) -> bool {
    if !append(out, len, b"\"") {
        return false;
    }
    for &byte in bytes {
        let escaped: &[u8] = match byte {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x20..=0x7e => core::slice::from_ref(&byte),
            _ => b"?",
        };
        if !append(out, len, escaped) {
            return false;
        }
    }
    append(out, len, b"\"")
}

fn hex_digit(byte: u8) -> Option<u16> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u16),
        b'a'..=b'f' => Some((byte - b'a' + 10) as u16),
        b'A'..=b'F' => Some((byte - b'A' + 10) as u16),
        _ => None,
    }
}

/// Decode a JSON string beginning at `start` (its opening quote). Non-ASCII
/// Unicode is deliberately represented by `?` on the VGA-only desktop.
fn decode_json_string(
    bytes: &[u8],
    start: usize,
    out: &mut [u8],
    len: &mut usize,
) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut at = start + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => return Some(at + 1),
            b'\\' => {
                at += 1;
                let escaped = *bytes.get(at)?;
                match escaped {
                    b'"' => {
                        let _ = append(out, len, b"\"");
                    }
                    b'\\' => {
                        let _ = append(out, len, b"\\");
                    }
                    b'/' => {
                        let _ = append(out, len, b"/");
                    }
                    b'b' | b'f' => {
                        let _ = append(out, len, b" ");
                    }
                    b'n' => {
                        let _ = append(out, len, b"\n");
                    }
                    b'r' => {}
                    b't' => {
                        let _ = append(out, len, b" ");
                    }
                    b'u' => {
                        if at + 4 >= bytes.len() {
                            return None;
                        }
                        let mut value = 0u16;
                        for &digit in &bytes[at + 1..at + 5] {
                            value = (value << 4) | hex_digit(digit)?;
                        }
                        if value != 0 {
                            if value < 0x80 {
                                let _ = append(out, len, &[value as u8]);
                            } else {
                                let _ = append(out, len, b"?");
                            }
                        }
                        at += 4;
                    }
                    _ => return None,
                }
            }
            0..=0x1f => return None,
            byte => {
                let _ = append(out, len, core::slice::from_ref(&byte));
            }
        }
        at += 1;
    }
    None
}

/// Find a named JSON string value. This is intentionally a bounded extractor,
/// not a general JSON DOM; it covers OpenAI's content/error message fields.
fn extract_json_string(bytes: &[u8], key: &[u8], out: &mut [u8], len: &mut usize) -> bool {
    if bytes.len() < key.len() + 4 {
        return false;
    }
    for start in 0..=bytes.len() - key.len() - 2 {
        if bytes[start] != b'"'
            || &bytes[start + 1..start + 1 + key.len()] != key
            || bytes[start + 1 + key.len()] != b'"'
        {
            continue;
        }
        let mut colon = start + key.len() + 2;
        while colon < bytes.len() && bytes[colon].is_ascii_whitespace() {
            colon += 1;
        }
        if bytes.get(colon) != Some(&b':') {
            continue;
        }
        colon += 1;
        while colon < bytes.len() && bytes[colon].is_ascii_whitespace() {
            colon += 1;
        }
        if bytes.get(colon) == Some(&b'"') {
            return decode_json_string(bytes, colon, out, len).is_some();
        }
    }
    false
}

fn parse_completion(body: &[u8], sse: bool, status: u16, out: &mut [u8]) -> usize {
    let mut len = 0usize;
    let mut found = false;
    if sse {
        for raw_line in body.split(|b| *b == b'\n') {
            let line = trim(raw_line);
            if !line.starts_with(b"data:") {
                continue;
            }
            let data = trim(&line[5..]);
            if data == b"[DONE]" || data.is_empty() {
                continue;
            }
            if extract_json_string(data, b"content", out, &mut len) {
                found = true;
            } else if !found && status >= 400 {
                found = extract_json_string(data, b"message", out, &mut len);
            }
        }
    } else {
        found = extract_json_string(body, b"content", out, &mut len);
        if !found {
            found = extract_json_string(body, b"message", out, &mut len);
        }
    }
    if !found {
        let _ = append(out, &mut len, b"endpoint HTTP ");
        let _ = append_u64(out, &mut len, status as u64);
        let _ = append(out, &mut len, b": response had no completion content");
    }
    len
}

pub fn init() {
    chat().initialize();
}

pub fn has_input() -> bool {
    chat().input_len != 0
}

pub fn sent() -> u64 {
    chat().sent
}

pub fn key(key: i64) {
    init();
    if key == sys::KEY_ENTER {
        chat().submit();
        return;
    }
    let this = chat();
    match key {
        sys::KEY_LEFT => this.input_cursor = this.input_cursor.saturating_sub(1),
        sys::KEY_RIGHT => this.input_cursor = (this.input_cursor + 1).min(this.input_len),
        sys::KEY_HOME => this.input_cursor = 0,
        sys::KEY_END => this.input_cursor = this.input_len,
        sys::KEY_BACKSPACE => {
            if this.input_cursor > 0 {
                let at = this.input_cursor - 1;
                this.input
                    .copy_within(this.input_cursor..this.input_len, at);
                this.input_len -= 1;
                this.input_cursor = at;
            }
        }
        sys::KEY_DELETE => {
            if this.input_cursor < this.input_len {
                this.input
                    .copy_within(this.input_cursor + 1..this.input_len, this.input_cursor);
                this.input_len -= 1;
            }
        }
        sys::KEY_UP => this.scroll = this.scroll.saturating_add(1),
        sys::KEY_DOWN => this.scroll = this.scroll.saturating_sub(1),
        sys::KEY_PGUP => this.scroll = this.scroll.saturating_add(16),
        sys::KEY_PGDN => this.scroll = this.scroll.saturating_sub(16),
        0x20..=0x7e => {
            if this.input_len < INPUT_CAP {
                let at = this.input_cursor;
                this.input.copy_within(at..this.input_len, at + 1);
                this.input[at] = key as u8;
                this.input_len += 1;
                this.input_cursor += 1;
            }
        }
        _ => {}
    }
}

pub fn render(screen: &Screen) {
    let this = chat();
    screen.row(1, ATTR_TITLE);
    let mut x = screen.text(0, 1, b" chat  model=", ATTR_TITLE);
    x = screen.text(
        x,
        1,
        &this.config.model[..this.config.model_len],
        ATTR_TITLE,
    );
    let state: &[u8] = if this.busy {
        b"  [waiting]"
    } else {
        b"  [ready]"
    };
    screen.text(x, 1, state, ATTR_TITLE);

    let height = (screen.rows as usize).saturating_sub(3).max(1);
    let total =
        crate::util::wrapped_count(&this.scrollback[..this.scroll_len], screen.cols as usize);
    this.scroll = this.scroll.min(total.saturating_sub(height));
    let first = total
        .saturating_sub(height)
        .saturating_sub(this.scroll)
        .min(total.saturating_sub(1));
    let _ = draw_wrapped(
        screen,
        &this.scrollback[..this.scroll_len],
        2,
        height,
        screen.cols as usize,
        first,
        ATTR_TEXT,
    );

    let y = screen.rows.saturating_sub(1);
    screen.row(y, ATTR_INVERSE);
    screen.text(0, y, b"> ", ATTR_INVERSE);
    let available = (screen.cols as usize).saturating_sub(3).max(1);
    let start = this.input_cursor.saturating_sub(available);
    let end = this.input_len.min(start + available);
    screen.text(2, y, &this.input[start..end], ATTR_INVERSE);
    let cursor_x = 2 + (this.input_cursor - start) as u16;
    if cursor_x < screen.cols {
        let glyph = if this.input_cursor < end {
            this.input[this.input_cursor]
        } else {
            b' '
        };
        screen.cell(cursor_x, y, glyph, ATTR_TITLE);
    }
}
