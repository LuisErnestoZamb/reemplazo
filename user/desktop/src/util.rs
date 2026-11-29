//! Small bounded byte-slice, URL and VGA helpers. No allocation and no
//! unchecked input slicing; malformed network/config text is simply rejected.

use userlib as sys;

pub const ATTR_TEXT: u8 = 0x07;
pub const ATTR_TITLE: u8 = 0x1f;
pub const ATTR_INVERSE: u8 = 0x70;

pub fn append(out: &mut [u8], len: &mut usize, bytes: &[u8]) -> bool {
    if *len > out.len() || bytes.len() > out.len().saturating_sub(*len) {
        return false;
    }
    let end = *len + bytes.len();
    out[*len..end].copy_from_slice(bytes);
    *len = end;
    true
}

pub fn push(out: &mut [u8], len: &mut usize, byte: u8) -> bool {
    append(out, len, core::slice::from_ref(&byte))
}

pub fn append_u64(out: &mut [u8], len: &mut usize, mut value: u64) -> bool {
    let mut digits = [0u8; 20];
    let mut n = 0usize;
    if value == 0 {
        digits[0] = b'0';
        n = 1;
    }
    while value > 0 && n < digits.len() {
        digits[n] = b'0' + (value % 10) as u8;
        n += 1;
        value /= 10;
    }
    let mut at = 0usize;
    while at < n {
        if !push(out, len, digits[n - 1 - at]) {
            return false;
        }
        at += 1;
    }
    true
}

pub fn append_i64(out: &mut [u8], len: &mut usize, value: i64) -> bool {
    if value < 0 && !push(out, len, b'-') {
        return false;
    }
    append_u64(out, len, value.unsigned_abs())
}

pub fn trim(mut bytes: &[u8]) -> &[u8] {
    while let Some(first) = bytes.first() {
        if !first.is_ascii_whitespace() {
            break;
        }
        bytes = &bytes[1..];
    }
    while let Some(last) = bytes.last() {
        if !last.is_ascii_whitespace() {
            break;
        }
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

pub fn eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.eq_ignore_ascii_case(y))
}

pub fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && eq_ignore_ascii_case(&haystack[..needle.len()], needle)
}

pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

pub fn contains_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| eq_ignore_ascii_case(window, needle))
}

pub fn parse_u16(bytes: &[u8]) -> Option<u16> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0u32;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as u32)?;
        if value > u16::MAX as u32 {
            return None;
        }
    }
    Some(value as u16)
}

pub fn parse_usize(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0usize;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as usize)?;
    }
    Some(value)
}

pub fn visible_ascii(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| matches!(b, 0x20..=0x7e))
}

pub fn copy_bytes(out: &mut [u8], bytes: &[u8]) -> Option<usize> {
    if bytes.len() > out.len() {
        return None;
    }
    out[..bytes.len()].copy_from_slice(bytes);
    Some(bytes.len())
}

/// Geometry plus bounds-checked staged VGA operations. All modules render
/// through this type, so a malformed width or row can never become a syscall.
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self { cols, rows }
    }

    pub fn clear(&self) {
        let _ = sys::vga_clear();
    }

    pub fn flush(&self) {
        let _ = sys::vga_flush();
    }

    pub fn cell(&self, x: u16, y: u16, glyph: u8, attr: u8) {
        if x < self.cols && y < self.rows {
            let glyph = if glyph.is_ascii() && !glyph.is_ascii_control() {
                glyph
            } else {
                b'?'
            };
            let _ = sys::vga_put_cell(x, y, glyph, attr);
        }
    }

    pub fn text(&self, mut x: u16, y: u16, bytes: &[u8], attr: u8) -> u16 {
        for &byte in bytes {
            if x >= self.cols || y >= self.rows {
                break;
            }
            self.cell(x, y, byte, attr);
            x = x.saturating_add(1);
        }
        x
    }

    pub fn row(&self, y: u16, attr: u8) {
        if y >= self.rows {
            return;
        }
        for x in 0..self.cols {
            self.cell(x, y, b' ', attr);
        }
    }

    pub fn number(&self, x: u16, y: u16, value: u64, attr: u8) -> u16 {
        let mut bytes = [b' '; 20];
        let mut len = 0usize;
        let _ = append_u64(&mut bytes, &mut len, value);
        self.text(x, y, &bytes[..len], attr)
    }
}

/// Number of terminal rows needed by `bytes`, word-unaware but deterministic.
/// Explicit newlines are preserved and empty logical lines occupy one row.
pub fn wrapped_count(bytes: &[u8], width: usize) -> usize {
    let width = width.max(1);
    let mut total = 0usize;
    for line in bytes.split(|b| *b == b'\n') {
        let rows = if line.is_empty() {
            1
        } else {
            line.len().saturating_add(width - 1) / width
        };
        total = total.saturating_add(rows);
    }
    total
}

/// Draw wrapped text starting at wrapped row `first`. Returns the total row
/// count. This second-pass renderer needs no line-index allocation.
pub fn draw_wrapped(
    screen: &Screen,
    bytes: &[u8],
    y: u16,
    height: usize,
    width: usize,
    first: usize,
    attr: u8,
) -> usize {
    let width = width.max(1);
    let total = wrapped_count(bytes, width);
    let mut index = 0usize;
    let mut drawn = 0usize;
    for line in bytes.split(|b| *b == b'\n') {
        if line.is_empty() {
            if index >= first && drawn < height {
                screen.row(y + drawn as u16, attr);
                drawn += 1;
            }
            index += 1;
            continue;
        }
        for chunk in line.chunks(width) {
            if index >= first && drawn < height {
                screen.row(y + drawn as u16, attr);
                screen.text(0, y + drawn as u16, chunk, attr);
                drawn += 1;
            }
            index = index.saturating_add(1);
        }
    }
    while drawn < height {
        screen.row(y + drawn as u16, attr);
        drawn += 1;
    }
    total
}

#[derive(Clone, Copy)]
pub struct Span {
    pub start: usize,
    pub len: usize,
}

impl Span {
    pub fn get<'a>(&self, bytes: &'a [u8]) -> Option<&'a [u8]> {
        let end = self.start.checked_add(self.len)?;
        bytes.get(self.start..end)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

#[derive(Clone, Copy)]
pub struct UrlParts {
    pub scheme: Scheme,
    pub host: Span,
    pub path: Span,
    pub port: u16,
}

impl UrlParts {
    pub fn tls(&self) -> bool {
        self.scheme == Scheme::Https
    }
}

/// Parse an absolute HTTP(S) URL into slices of the original input. Fragments
/// are excluded, userinfo and IPv6 literals are refused (the ABI is IPv4-only).
pub fn parse_url(raw: &[u8]) -> Result<UrlParts, &'static str> {
    let mut input = trim(raw);
    if let Some(hash) = input.iter().position(|b| *b == b'#') {
        input = &input[..hash];
    }
    if input.is_empty() {
        return Err("empty URL");
    }
    if input
        .iter()
        .any(|b| b.is_ascii_whitespace() || !b.is_ascii())
    {
        return Err("URL contains whitespace or non-ASCII bytes");
    }
    let (scheme, base) = if input.len() >= 7 && eq_ignore_ascii_case(&input[..7], b"http://") {
        (Scheme::Http, 7usize)
    } else if input.len() >= 8 && eq_ignore_ascii_case(&input[..8], b"https://") {
        (Scheme::Https, 8usize)
    } else {
        return Err("URL must start with http:// or https://");
    };
    let tail = &input[base..];
    let authority_len = tail
        .iter()
        .position(|b| matches!(*b, b'/' | b'?'))
        .unwrap_or(tail.len());
    if authority_len == 0 {
        return Err("URL has no host");
    }
    let authority = &tail[..authority_len];
    if authority.iter().any(|b| matches!(*b, b'@' | b'[' | b']')) || !visible_ascii(authority) {
        return Err("unsupported URL authority");
    }
    let colon = authority.iter().rposition(|b| *b == b':');
    let (host_len, port) = if let Some(at) = colon {
        if authority[..at].contains(&b':') {
            return Err("IPv6 URLs are unsupported");
        }
        let port = parse_u16(&authority[at + 1..]).ok_or("invalid URL port")?;
        if port == 0 {
            return Err("invalid URL port");
        }
        (at, port)
    } else {
        (
            authority.len(),
            if scheme == Scheme::Https { 443 } else { 80 },
        )
    };
    if host_len == 0 || host_len > 128 || !visible_ascii(&authority[..host_len]) {
        return Err("invalid URL host");
    }
    let path_start = base + authority_len;
    let path = if path_start < input.len() && input[path_start] == b'?' {
        // The request builder prefixes '/' for a query-only URL.
        Span {
            start: path_start,
            len: input.len() - path_start,
        }
    } else {
        Span {
            start: path_start,
            len: input.len().saturating_sub(path_start),
        }
    };
    Ok(UrlParts {
        scheme,
        host: Span {
            start: base,
            len: host_len,
        },
        path,
        port,
    })
}

fn append_base_prefix(base: &[u8], parts: &UrlParts, out: &mut [u8], len: &mut usize) -> bool {
    let scheme = if parts.scheme == Scheme::Https {
        b"https://".as_slice()
    } else {
        b"http://".as_slice()
    };
    let authority_end = parts.path.start;
    append(out, len, scheme) && append(out, len, &base[scheme.len()..authority_end])
}

/// Resolve the absolute, root-relative and ordinary relative links used by
/// example.com and GitHub. Non-HTTP schemes and fragment-only links return
/// `None`; output is always bounded.
pub fn resolve_url(base: &[u8], href: &[u8], out: &mut [u8]) -> Option<usize> {
    let href = trim(href);
    if href.is_empty() || href[0] == b'#' {
        return None;
    }
    if parse_url(href).is_ok() {
        return copy_bytes(out, href);
    }
    if href.contains(&b':') && !href.starts_with(b"/") {
        return None;
    }
    let parts = parse_url(base).ok()?;
    let mut len = 0usize;
    if href.starts_with(b"//") {
        let scheme = if parts.scheme == Scheme::Https {
            b"https:".as_slice()
        } else {
            b"http:".as_slice()
        };
        if !append(out, &mut len, scheme) || !append(out, &mut len, href) {
            return None;
        }
    } else if href.starts_with(b"/") {
        if !append_base_prefix(base, &parts, out, &mut len) || !append(out, &mut len, href) {
            return None;
        }
    } else {
        if !append_base_prefix(base, &parts, out, &mut len) {
            return None;
        }
        let path = parts.path.get(base)?;
        let directory_end = path
            .iter()
            .rposition(|b| *b == b'/')
            .map_or(0, |position| position + 1);
        let directory = &path[..directory_end.min(path.len())];
        if directory.is_empty() {
            if !push(out, &mut len, b'/') {
                return None;
            }
        } else if !append(out, &mut len, directory) {
            return None;
        }
        if !append(out, &mut len, href) {
            return None;
        }
    }
    if parse_url(&out[..len]).is_ok() {
        Some(len)
    } else {
        None
    }
}
