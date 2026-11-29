//! Real minimal HTTP(S) text browser: absolute/relative links, bounded
//! redirects/history, HTML tag stripping and numbered link navigation.

use crate::http;
use crate::util::{
    ATTR_INVERSE, ATTR_TEXT, ATTR_TITLE, Screen, append, append_i64, append_u64, copy_bytes,
    draw_wrapped, eq_ignore_ascii_case, resolve_url, starts_with_ignore_ascii_case, trim,
    wrapped_count,
};
use userlib as sys;

const URL_CAP: usize = 512;
const LINK_CAP: usize = 256;
const MAX_LINKS: usize = 12;
const HISTORY: usize = 4;
const REQUEST_CAP: usize = 1024;
const RESPONSE_CAP: usize = 48 * 1024;
const TEXT_CAP: usize = 24 * 1024;

struct Browser {
    address: [u8; URL_CAP],
    address_len: usize,
    current: [u8; URL_CAP],
    current_len: usize,
    request: [u8; REQUEST_CAP],
    request_len: usize,
    response: [u8; RESPONSE_CAP],
    text: [u8; TEXT_CAP],
    text_len: usize,
    links: [[u8; LINK_CAP]; MAX_LINKS],
    link_lens: [usize; MAX_LINKS],
    link_count: usize,
    selected: usize,
    history: [[u8; URL_CAP]; HISTORY],
    history_lens: [usize; HISTORY],
    history_len: usize,
    scroll: usize,
    pages: u32,
    editing: bool,
    dirty: bool,
    initialized: bool,
    text_truncated: bool,
}

impl Browser {
    const fn new() -> Self {
        Self {
            address: [b' '; URL_CAP],
            address_len: 0,
            current: [b' '; URL_CAP],
            current_len: 0,
            request: [b' '; REQUEST_CAP],
            request_len: 0,
            response: [b' '; RESPONSE_CAP],
            text: [b' '; TEXT_CAP],
            text_len: 0,
            links: [[b' '; LINK_CAP]; MAX_LINKS],
            link_lens: [usize::MAX; MAX_LINKS],
            link_count: 0,
            selected: 0,
            history: [[b' '; URL_CAP]; HISTORY],
            history_lens: [usize::MAX; HISTORY],
            history_len: 0,
            scroll: 0,
            pages: 0,
            editing: false,
            dirty: false,
            initialized: false,
            text_truncated: false,
        }
    }

    fn set_text(&mut self, bytes: &[u8]) {
        self.text_len = copy_bytes(&mut self.text, bytes).unwrap_or(0);
        self.link_count = 0;
        self.selected = 0;
        self.scroll = 0;
        self.text_truncated = false;
    }
}

static mut BROWSER: Browser = Browser::new();

fn browser() -> &'static mut Browser {
    // SAFETY: single-threaded CPL3 process and one mutable state borrow.
    unsafe { &mut *core::ptr::addr_of_mut!(BROWSER) }
}

pub fn pages() -> u32 {
    browser().pages
}
pub fn tab_links() -> bool {
    let this = browser();
    this.link_count > 0 && !this.editing
}
pub fn tab_digits() -> bool {
    !browser().editing
}

pub fn init() {
    let this = browser();
    if this.initialized {
        return;
    }
    this.initialized = true;
    this.address_len = copy_bytes(&mut this.address, b"http://example.com/").unwrap_or(0);
    this.dirty = true;
    this.set_text(b"Browser real HTTP(S). Enter carga http://example.com/.\nEscribe una URL y Enter. Tab selecciona enlaces; Enter sigue; Esc vuelve.\nhttps://github.com/ tambien esta soportado por la ABI TLS.");
}

fn push_history(this: &mut Browser) {
    if this.current_len == 0 {
        return;
    }
    if this.history_len == HISTORY {
        this.history.copy_within(1.., 0);
        this.history_lens.copy_within(1.., 0);
        this.history_len -= 1;
    }
    let slot = this.history_len;
    this.history_lens[slot] =
        copy_bytes(&mut this.history[slot], &this.current[..this.current_len]).unwrap_or(0);
    this.history_len += 1;
}

fn error_page(this: &mut Browser, url: &[u8], error: http::Error) {
    let mut page = [b' '; 768];
    let mut len = 0usize;
    let _ = append(&mut page, &mut len, b"Fetch error: ");
    let _ = append(&mut page, &mut len, error.label());
    if let Some(errno) = error.errno() {
        let _ = append(&mut page, &mut len, b" (errno ");
        let _ = append_i64(&mut page, &mut len, errno);
        let _ = append(&mut page, &mut len, b")");
    }
    let _ = append(&mut page, &mut len, b"\nURL: ");
    let _ = append(&mut page, &mut len, url);
    let _ = append(
        &mut page,
        &mut len,
        b"\n\nNo hubo respuesta falsa. Edita la URL o intenta de nuevo.",
    );
    this.set_text(&page[..len]);
}

struct PageMut<'a> {
    text: &'a mut [u8; TEXT_CAP],
    text_len: &'a mut usize,
    links: &'a mut [[u8; LINK_CAP]; MAX_LINKS],
    link_lens: &'a mut [usize; MAX_LINKS],
    link_count: &'a mut usize,
    text_truncated: &'a mut bool,
    current: &'a [u8],
}

fn text_byte(this: &mut PageMut<'_>, byte: u8) {
    let len = *this.text_len;
    if len >= TEXT_CAP {
        *this.text_truncated = true;
        return;
    }
    if byte == b'\n' {
        if len > 0 && this.text[len - 1] != b'\n' {
            this.text[len] = b'\n';
            *this.text_len += 1;
        }
        return;
    }
    if byte.is_ascii_whitespace() {
        if len > 0 && this.text[len - 1] != b' ' && this.text[len - 1] != b'\n' {
            this.text[len] = b' ';
            *this.text_len += 1;
        }
    } else {
        this.text[len] = if byte.is_ascii() { byte } else { b'?' };
        *this.text_len += 1;
    }
}

fn text_bytes(this: &mut PageMut<'_>, bytes: &[u8]) {
    for &byte in bytes {
        text_byte(this, byte);
    }
}

fn entity(entity: &[u8]) -> Option<u8> {
    if eq_ignore_ascii_case(entity, b"amp") {
        Some(b'&')
    } else if eq_ignore_ascii_case(entity, b"lt") {
        Some(b'<')
    } else if eq_ignore_ascii_case(entity, b"gt") {
        Some(b'>')
    } else if eq_ignore_ascii_case(entity, b"quot") {
        Some(b'"')
    } else if eq_ignore_ascii_case(entity, b"apos") || entity == b"#39" {
        Some(b'\'')
    } else if eq_ignore_ascii_case(entity, b"nbsp") {
        Some(b' ')
    } else {
        None
    }
}

fn href(tag: &[u8]) -> Option<&[u8]> {
    let mut at = 0usize;
    while at + 4 <= tag.len() {
        if eq_ignore_ascii_case(&tag[at..at + 4], b"href")
            && (at == 0 || tag[at - 1].is_ascii_whitespace())
        {
            let mut cursor = at + 4;
            while cursor < tag.len() && tag[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor >= tag.len() || tag[cursor] != b'=' {
                at += 1;
                continue;
            }
            cursor += 1;
            while cursor < tag.len() && tag[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor >= tag.len() {
                return None;
            }
            let quote = tag[cursor];
            if quote == b'\'' || quote == b'"' {
                cursor += 1;
                let end = tag[cursor..].iter().position(|b| *b == quote)? + cursor;
                return Some(&tag[cursor..end]);
            }
            let end = tag[cursor..]
                .iter()
                .position(|b| b.is_ascii_whitespace())
                .map_or(tag.len(), |p| cursor + p);
            return Some(&tag[cursor..end]);
        }
        at += 1;
    }
    None
}

fn add_link(this: &mut PageMut<'_>, raw_href: &[u8]) {
    if *this.link_count >= MAX_LINKS || this.current.is_empty() {
        return;
    }
    let mut decoded = [b' '; LINK_CAP];
    let mut decoded_len = 0usize;
    let mut at = 0usize;
    while at < raw_href.len() {
        if raw_href[at] == b'&'
            && let Some(relative) = raw_href[at..].iter().position(|b| *b == b';')
            && relative <= 10
            && let Some(byte) = entity(&raw_href[at + 1..at + relative])
        {
            if !crate::util::push(&mut decoded, &mut decoded_len, byte) {
                return;
            }
            at += relative + 1;
        } else {
            if !crate::util::push(&mut decoded, &mut decoded_len, raw_href[at]) {
                return;
            }
            at += 1;
        }
    }
    let slot = *this.link_count;
    let mut absolute = [b' '; LINK_CAP];
    if let Some(length) = resolve_url(this.current, &decoded[..decoded_len], &mut absolute) {
        for index in 0..slot {
            if this.link_lens[index] == length && this.links[index][..length] == absolute[..length]
            {
                return;
            }
        }
        this.links[slot][..length].copy_from_slice(&absolute[..length]);
        this.link_lens[slot] = length;
        *this.link_count += 1;
    }
}

fn block_tag(name: &[u8]) -> bool {
    [
        b"p".as_slice(),
        b"div",
        b"br",
        b"li",
        b"ul",
        b"ol",
        b"tr",
        b"table",
        b"section",
        b"article",
        b"header",
        b"footer",
        b"title",
        b"h1",
        b"h2",
        b"h3",
        b"h4",
        b"h5",
        b"h6",
        b"pre",
    ]
    .iter()
    .any(|candidate| eq_ignore_ascii_case(name, candidate))
}

fn extract_page(browser: &mut Browser, body_len: usize, wire_truncated: bool) {
    let Browser {
        response,
        text,
        text_len,
        links,
        link_lens,
        link_count,
        selected,
        scroll,
        text_truncated,
        current,
        current_len,
        ..
    } = browser;
    *text_len = 0;
    *link_count = 0;
    *selected = 0;
    *scroll = 0;
    *text_truncated = wire_truncated;
    let current_url = &current[..(*current_len).min(URL_CAP)];
    let mut page = PageMut {
        text,
        text_len,
        links,
        link_lens,
        link_count,
        text_truncated,
        current: current_url,
    };
    let this = &mut page;
    let body = &response[..body_len.min(RESPONSE_CAP)];
    let mut at = 0usize;
    let mut skip = 0u8; // 1 script, 2 style
    while at < body.len() {
        if skip != 0 {
            let closing = if skip == 1 {
                b"</script".as_slice()
            } else {
                b"</style".as_slice()
            };
            if starts_with_ignore_ascii_case(&body[at..], closing) {
                if let Some(end) = body[at..].iter().position(|b| *b == b'>') {
                    at += end + 1;
                    skip = 0;
                    text_byte(this, b'\n');
                    continue;
                }
            }
            at += 1;
            continue;
        }
        if body[at] == b'<' {
            if body[at..].starts_with(b"<!--") {
                if let Some(end) = body[at + 4..].windows(3).position(|w| w == b"-->") {
                    at += 4 + end + 3;
                    continue;
                }
                break;
            }
            let Some(relative_end) = body[at..].iter().position(|b| *b == b'>') else {
                *this.text_truncated = true;
                break;
            };
            let end = at + relative_end;
            let mut tag = trim(&body[at + 1..end]);
            let closing = tag.starts_with(b"/");
            if closing {
                tag = trim(&tag[1..]);
            }
            let name_end = tag
                .iter()
                .position(|b| b.is_ascii_whitespace() || *b == b'/')
                .unwrap_or(tag.len());
            let name = &tag[..name_end];
            if !closing && eq_ignore_ascii_case(name, b"script") {
                skip = 1;
            } else if !closing && eq_ignore_ascii_case(name, b"style") {
                skip = 2;
            }
            if eq_ignore_ascii_case(name, b"a")
                && !closing
                && let Some(link) = href(tag)
            {
                add_link(this, link);
            }
            if block_tag(name) {
                text_byte(this, b'\n');
            }
            at = end + 1;
        } else if body[at] == b'&' {
            if let Some(relative) = body[at..].iter().position(|b| *b == b';')
                && relative <= 10
                && let Some(byte) = entity(&body[at + 1..at + relative])
            {
                text_byte(this, byte);
                at += relative + 1;
            } else {
                text_byte(this, body[at]);
                at += 1;
            }
        } else {
            text_byte(this, body[at]);
            at += 1;
        }
    }
    if *this.text_len == 0 {
        text_bytes(this, b"(empty document)");
    }
    if *this.text_truncated {
        text_bytes(this, b"\n[bounded fetch/text cap reached]");
    }
}

fn navigate(this: &mut Browser, source: &[u8], remember: bool) {
    let mut target = [b' '; URL_CAP];
    let source = trim(source);
    let mut target_len = 0usize;
    let normalized = if starts_with_ignore_ascii_case(source, b"http://")
        || starts_with_ignore_ascii_case(source, b"https://")
    {
        append(&mut target, &mut target_len, source)
    } else if source.starts_with(b"//") {
        append(&mut target, &mut target_len, b"http:")
            && append(&mut target, &mut target_len, source)
    } else {
        // Scheme-less input starts on plain HTTP: example.com is directly
        // reachable and github.com answers with an HTTPS redirect, which the
        // bounded redirect loop below follows through tls_upgrade.
        append(&mut target, &mut target_len, b"http://")
            && append(&mut target, &mut target_len, source)
    };
    if !normalized || source.is_empty() {
        error_page(this, b"(empty or oversized URL)", http::Error::Buffer);
        return;
    }
    if remember {
        push_history(this);
    }
    let mut redirects = 0usize;
    loop {
        let url = &target[..target_len];
        // Keep the address line on the actual attempt, including redirects and
        // failures, so Enter retries the URL named by an error page.
        this.address_len = copy_bytes(&mut this.address, url).unwrap_or(0);
        let parts = match http::parse(url) {
            Ok(parts) => parts,
            Err(error) => {
                error_page(this, url, error);
                return;
            }
        };
        this.request_len = match http::build_request(
            &mut this.request,
            b"GET",
            url,
            &parts,
            b"/",
            b"Accept: text/html,text/plain;q=0.9,*/*;q=0.1\r\n",
            b"",
        ) {
            Ok(length) => length,
            Err(error) => {
                error_page(this, url, error);
                return;
            }
        };
        let response = match http::exchange(
            url,
            &parts,
            &this.request[..this.request_len],
            &mut this.response,
        ) {
            Ok(response) => response,
            Err(error) => {
                error_page(this, url, error);
                return;
            }
        };
        if matches!(response.status, 301 | 302 | 303 | 307 | 308)
            && let Some(location) = response.location
            && let Some(location) = location.get(&this.response)
        {
            if redirects >= 3 {
                error_page(this, url, http::Error::Url("too many redirects"));
                return;
            }
            let mut next = [b' '; URL_CAP];
            if let Some(next_len) = resolve_url(url, location, &mut next) {
                target[..next_len].copy_from_slice(&next[..next_len]);
                target_len = next_len;
                redirects += 1;
                continue;
            }
        }
        let status = response.status;
        let truncated = response.truncated;
        let body_len = match http::decode_body(&mut this.response, &response) {
            Ok(length) => length,
            Err(error) => {
                error_page(this, url, error);
                return;
            }
        };
        this.current_len = copy_bytes(&mut this.current, url).unwrap_or(0);
        this.address_len = copy_bytes(&mut this.address, url).unwrap_or(0);
        this.dirty = false;
        this.editing = false;
        this.pages = this.pages.saturating_add(1);
        if !(200..300).contains(&status) {
            let mut page = [b' '; 128];
            let mut len = 0usize;
            let _ = append(&mut page, &mut len, b"HTTP status ");
            let _ = append_u64(&mut page, &mut len, status as u64);
            let _ = append(&mut page, &mut len, b"\n\n");
            // Keep the server's text too, but make the status explicit.
            let header_len = len;
            extract_page(this, body_len, truncated);
            let kept = this.text_len.min(TEXT_CAP - header_len);
            this.text.copy_within(..kept, header_len);
            this.text[..header_len].copy_from_slice(&page[..header_len]);
            this.text_len = header_len + kept;
        } else {
            extract_page(this, body_len, truncated);
        }
        return;
    }
}

pub fn next_link() {
    let this = browser();
    if this.link_count > 0 {
        this.selected = (this.selected + 1) % this.link_count;
    }
}

pub fn back() -> bool {
    let this = browser();
    if this.history_len == 0 {
        return false;
    }
    this.history_len -= 1;
    let slot = this.history_len;
    let length = this.history_lens[slot].min(URL_CAP);
    let mut previous = [b' '; URL_CAP];
    previous[..length].copy_from_slice(&this.history[slot][..length]);
    navigate(this, &previous[..length], false);
    true
}

pub fn key(key: i64) {
    let this = browser();
    match key {
        sys::KEY_ENTER => {
            let mut target = [b' '; URL_CAP];
            let (length, follow) = if this.dirty || this.editing || this.link_count == 0 {
                (this.address_len, false)
            } else {
                (this.link_lens[this.selected], true)
            };
            if follow {
                target[..length].copy_from_slice(&this.links[this.selected][..length]);
            } else {
                target[..length].copy_from_slice(&this.address[..length]);
            }
            navigate(this, &target[..length], true);
        }
        sys::KEY_BACKSPACE | sys::KEY_DELETE => {
            this.editing = true;
            this.dirty = true;
            this.address_len = this.address_len.saturating_sub(1);
        }
        sys::KEY_UP => this.scroll = this.scroll.saturating_sub(1),
        sys::KEY_DOWN => this.scroll = this.scroll.saturating_add(1),
        sys::KEY_PGUP => this.scroll = this.scroll.saturating_sub(10),
        sys::KEY_PGDN => this.scroll = this.scroll.saturating_add(10),
        sys::KEY_HOME => this.scroll = 0,
        sys::KEY_END => this.scroll = usize::MAX / 2,
        0x20..=0x7e => {
            if !this.editing {
                this.address_len = 0;
                this.editing = true;
            }
            this.dirty = true;
            if this.address_len < URL_CAP {
                this.address[this.address_len] = key as u8;
                this.address_len += 1;
            }
        }
        _ => {}
    }
}

pub fn render(screen: &Screen) {
    let this = browser();
    screen.row(1, ATTR_TITLE);
    let mut x = screen.text(0, 1, b" browser  ", ATTR_TITLE);
    if this.current_len > 0 {
        x = screen.text(x, 1, &this.current[..this.current_len], ATTR_TITLE);
    }
    if this.text_truncated && x + 11 < screen.cols {
        screen.text(x, 1, b" [truncated]", ATTR_TITLE);
    }

    let link_rows = this.link_count.min(4);
    let height = (screen.rows as usize).saturating_sub(3 + link_rows).max(1);
    let width = screen.cols as usize;
    let total = wrapped_count(&this.text[..this.text_len], width);
    let max_scroll = total.saturating_sub(height);
    this.scroll = this.scroll.min(max_scroll);
    draw_wrapped(
        screen,
        &this.text[..this.text_len],
        2,
        height,
        width,
        this.scroll,
        ATTR_TEXT,
    );

    let first_link = this
        .selected
        .saturating_add(1)
        .saturating_sub(link_rows)
        .min(this.link_count);
    for row in 0..link_rows {
        let index = first_link + row;
        if index >= this.link_count {
            break;
        }
        let y = 2 + height as u16 + row as u16;
        let attr = if index == this.selected {
            ATTR_INVERSE
        } else {
            ATTR_TEXT
        };
        screen.row(y, attr);
        let mut prefix = [b' '; 16];
        let mut len = 0usize;
        let _ = append(&mut prefix, &mut len, b"[");
        let _ = append_u64(&mut prefix, &mut len, (index + 1) as u64);
        let _ = append(&mut prefix, &mut len, b"] ");
        let x = screen.text(0, y, &prefix[..len], attr);
        screen.text(x, y, &this.links[index][..this.link_lens[index]], attr);
    }

    let y = screen.rows.saturating_sub(1);
    screen.row(y, ATTR_INVERSE);
    screen.text(0, y, b"URL> ", ATTR_INVERSE);
    let available = (screen.cols as usize).saturating_sub(6);
    let start = this.address_len.saturating_sub(available);
    let x = screen.text(5, y, &this.address[start..this.address_len], ATTR_INVERSE);
    screen.cell(x.min(screen.cols.saturating_sub(1)), y, b' ', ATTR_TEXT);
}
