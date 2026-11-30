//! RAM-only endpoint, model, and credential configuration for the AI client.

use alloc::string::String;
use core::ptr::addr_of_mut;
use url::Url;

/// Config bounds (RAM only — see [`Config`]).
const ENDPOINT_CAP: usize = 256;
const MODEL_CAP: usize = 64;
const KEY_CAP: usize = 512;
/// `Authorization: Bearer <key>` header capacity (prefix + key).
const AUTH_CAP: usize = KEY_CAP + 32;

// ---------------------------------------------------------------------------
// A4 configuration — RAM only, never persisted, key never printed
// ---------------------------------------------------------------------------

/// The runtime chat configuration: **in RAM only** (docs/ai-client.md
/// §7 A4 — persistence waits for the filesystem milestone).
///
/// Access is the repo's single-`static mut` idiom (the shell's own
/// mainline stack is the only consumer; IRQ0 never touches it). The key
/// lives here because there is nowhere safer yet; it is never copied
/// into a log, a rendered cell or an error string — [`config_cmd`]
/// reports only `set`/`unset` and the length.
struct Config {
    endpoint: [u8; ENDPOINT_CAP],
    endpoint_len: usize,
    model: [u8; MODEL_CAP],
    model_len: usize,
    key: [u8; KEY_CAP],
    key_len: usize,
}

impl Config {
    const fn new() -> Self {
        Config {
            endpoint: [0; ENDPOINT_CAP],
            endpoint_len: 0,
            model: [0; MODEL_CAP],
            model_len: 0,
            key: [0; KEY_CAP],
            key_len: 0,
        }
    }
}

static mut CONFIG: Config = Config::new();
/// The `Authorization` header built from [`CONFIG`] once per real
/// exchange. A static (not a `String`) so the secret has exactly one
/// heap-free home and no copy is left to be freed unzeroed.
static mut AUTH_HEADER: [u8; AUTH_CAP] = [0; AUTH_CAP];

/// SAFETY: single-consumer `static mut` (module docs); every access is
/// a short, non-reentrant read/write on the shell's mainline stack.
fn config_mut() -> &'static mut Config {
    unsafe { &mut *addr_of_mut!(CONFIG) }
}

fn config_ref() -> &'static Config {
    unsafe { &*addr_of_mut!(CONFIG) }
}

/// One parsed chat endpoint: the `Host:` header/SNI value and the
/// request target (path + query). `:443` is implicit (the TLS transport
/// always dials 443 and the URL validator refuses any other port).
pub(super) struct Target {
    pub(super) host: String,
    pub(super) path: String,
}

/// Parse and validate an `https` endpoint. Fail-soft: every refusal is
/// a short reason the caller prints (a config command) or renders (a
/// chat). Only an explicit `https://` URL is accepted — there is no
/// default endpoint and no silent downgrade (docs/ai-client.md §7 A4).
pub(super) fn parse_endpoint(raw: &str) -> Result<Target, &'static str> {
    if raw.len() > ENDPOINT_CAP {
        return Err("endpoint is longer than 256 bytes");
    }
    let url = Url::parse(raw).map_err(|_| "endpoint is not a valid URL")?;
    if url.scheme() != "https" {
        return Err("endpoint must be an https:// URL");
    }
    if url.port().is_some_and(|port| port != 443) {
        return Err("only https port 443 is supported (the TLS transport dials 443)");
    }
    let host = url.host_str().ok_or("endpoint has no host")?;
    let plain_host = !host.is_empty()
        && host.len() <= 128
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    if !plain_host {
        return Err("endpoint host is not a plain DNS name");
    }
    let mut path = String::from(url.path());
    if path.is_empty() {
        path.push('/');
    }
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    if path.len() > 1024 || !path.is_ascii() {
        return Err("endpoint path is not ASCII or too long");
    }
    Ok(Target {
        host: String::from(host),
        path,
    })
}

/// The configured endpoint as a heap copy (config is RAM-only; copying
/// the non-secret string keeps borrows simple across the session).
pub(super) fn endpoint_value() -> Option<String> {
    let cfg = config_ref();
    let bytes = cfg.endpoint.get(..cfg.endpoint_len)?;
    core::str::from_utf8(bytes).ok().map(String::from)
}

pub(super) fn model_value() -> Option<String> {
    let cfg = config_ref();
    let bytes = cfg.model.get(..cfg.model_len)?;
    core::str::from_utf8(bytes).ok().map(String::from)
}

/// Store/validate an endpoint. Never partially stores: the URL parser
/// run here is the same one the chat uses, so a config accepted now
/// cannot fail at request time.
fn set_endpoint(raw: &str) -> Result<(), &'static str> {
    parse_endpoint(raw)?;
    let cfg = config_mut();
    let dst = cfg
        .endpoint
        .get_mut(..raw.len())
        .ok_or("endpoint is longer than 256 bytes")?;
    dst.copy_from_slice(raw.as_bytes());
    cfg.endpoint_len = raw.len();
    Ok(())
}

fn set_model(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty() {
        return Err("usage: ai model <name>");
    }
    if raw.len() > MODEL_CAP {
        return Err("model name is longer than 64 bytes");
    }
    if !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("model name must be printable ASCII with no spaces");
    }
    let cfg = config_mut();
    let dst = cfg
        .model
        .get_mut(..raw.len())
        .ok_or("model name is longer than 64 bytes")?;
    dst.copy_from_slice(raw.as_bytes());
    cfg.model_len = raw.len();
    Ok(())
}

/// Store a token **in RAM only**. The value is never echoed by this
/// module (the shell already echoed the typed line — documented caveat)
/// and never appears in a log or a rendered cell.
fn set_key(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty() {
        return Err("usage: ai key <token>   (or: ai key -  to clear)");
    }
    if raw.len() > KEY_CAP {
        return Err("key is longer than 512 bytes");
    }
    if !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("key must be printable ASCII with no spaces");
    }
    let cfg = config_mut();
    let dst = cfg
        .key
        .get_mut(..raw.len())
        .ok_or("key is longer than 512 bytes")?;
    dst.copy_from_slice(raw.as_bytes());
    cfg.key_len = raw.len();
    Ok(())
}

fn clear_key() {
    let cfg = config_mut();
    // Overwrite before "removing": leaving the old bytes behind would
    // keep a stale secret in RAM for no reason (best effort — see
    // `keyfile.rs`'s note on what scrubbing is worth).
    if let Some(slot) = cfg.key.get_mut(..) {
        slot.fill(0);
    }
    cfg.key_len = 0;
}

/// Build `Authorization: Bearer <key>` into the module's static header
/// buffer, or `None` when no key is configured (keyless endpoints are
/// first-class: local servers need no credentials). The secret appears
/// only here and in the request the TLS layer writes.
pub(super) fn auth_header() -> Option<&'static str> {
    let key_len = config_ref().key_len;
    if key_len == 0 {
        return None;
    }
    const PREFIX: &[u8] = b"Authorization: Bearer ";
    let cfg = config_ref();
    let key = cfg.key.get(..key_len)?;
    // SAFETY: single-use static (module SAFETY note); the header is
    // rebuilt at the start of every user exchange.
    let buf = unsafe { &mut *addr_of_mut!(AUTH_HEADER) };
    let total = PREFIX.len().checked_add(key_len)?;
    let out = buf.get_mut(..total)?;
    out.get_mut(..PREFIX.len())?.copy_from_slice(PREFIX);
    out.get_mut(PREFIX.len()..)?.copy_from_slice(key);
    core::str::from_utf8(buf.get(..total)?).ok()
}

/// Config/status subcommands (`ai endpoint`, `ai model`, `ai key`,
/// `ai config`). Fail-soft, and **never prints the key**: only whether
/// it is set and how long it is.
pub(super) fn config_cmd(action: &str, rest: &str) {
    match action {
        "endpoint" => {
            if rest.is_empty() {
                match endpoint_value() {
                    Some(endpoint) => serial_println!("ai endpoint: {endpoint}"),
                    None => serial_println!("ai endpoint: (none; ai endpoint <https-url>)"),
                }
                return;
            }
            match set_endpoint(rest) {
                Ok(()) => serial_println!("ai: endpoint stored (RAM only): {rest}"),
                Err(why) => serial_println!("ai: {why}"),
            }
        }
        "model" => {
            if rest.is_empty() {
                match model_value() {
                    Some(model) => serial_println!("ai model: {model}"),
                    None => serial_println!("ai model: (none; ai model <name>)"),
                }
                return;
            }
            match set_model(rest) {
                Ok(()) => serial_println!("ai: model stored (RAM only): {rest}"),
                Err(why) => serial_println!("ai: {why}"),
            }
        }
        "key" => {
            if rest.is_empty() {
                let len = config_ref().key_len;
                if len == 0 {
                    serial_println!("ai key: not set (keyless endpoints work)");
                } else {
                    serial_println!("ai key: set ({len} bytes, never printed)");
                }
                return;
            }
            if rest == "-" || rest == "clear" {
                clear_key();
                serial_println!("ai key: cleared");
                return;
            }
            match set_key(rest) {
                Ok(()) => {
                    serial_println!("ai: key stored in RAM (never printed; typed lines are echoed)")
                }
                Err(why) => serial_println!("ai: {why}"),
            }
        }
        _ => serial_println!("ai: unknown config command"),
    }
}

/// `ai config`: the whole non-secret state in four lines. The key is
/// reported by presence and length only.
pub(super) fn config_summary() {
    match endpoint_value() {
        Some(endpoint) => serial_println!("ai: endpoint {endpoint}"),
        None => serial_println!("ai: endpoint (none)"),
    }
    match model_value() {
        Some(model) => serial_println!("ai: model {model}"),
        None => serial_println!("ai: model (none)"),
    }
    let len = config_ref().key_len;
    if len == 0 {
        serial_println!("ai: key (none) · caps: url 256 B, model 64 B, key 512 B");
    } else {
        serial_println!(
            "ai: key (set, {len} B, never printed) · caps: url 256 B, model 64 B, key 512 B"
        );
    }
    serial_println!(
        "ai: trust: pinned USERTrust ECC root only (other chains fail closed until the multi-root store)"
    );
}
