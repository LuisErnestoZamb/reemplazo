//! Milestones **I1** (docs/installer.md §3.2, §4, §8.3), **I2**
//! (§6, §8.4) and **I1b** (§4, §8.6): the install-to-disk flow
//! (`INST_OK`), the network installer (`NETINST_OK`) and the GRUB boot
//! code that makes the installed target **bootable on its own**.
//!
//! Given the *source* disk (the FS1/FS2 volume — already proven by
//! `crate::fs::prove`) and a *target* disk found by
//! [`ata::probe_target`], the offline flow is exactly
//! docs/installer.md's layout and ordering:
//!
//! 1. **GPT** — protective MBR + primary/backup headers with CRC32
//!    (the `gptwire` crate, adversarially host-tested), p1 =
//!    `bios_grub` 1 MiB @ 1 MiB, p2 = Microsoft Basic Data taking the
//!    rest of the disk (§3.2's table), then **re-read and validated
//!    through the same parser** — so `INST_OK` asserts what landed on
//!    the device, not what we meant to write.
//! 2. **Format p2 FAT16** — `fat::format_fat16`, the formatter shared
//!    with xtask's disk images (one implementation, one contract,
//!    host-tested in `fat/tests/format.rs`).
//! 3. **Copy the payload** — `/README.TXT` + `/RESULT.TXT` read from
//!    the source volume (the FS1 machinery) and `/KERNEL.ELF` from the
//!    ISO's `payload` multiboot2 module (I1b: the running kernel's own
//!    ELF bytes, so the installed disk boots standalone even offline).
//! 4. **Verify** — re-mount p2 from scratch (fresh `Part` + fresh
//!    `fat::Fat16`, no state from the write surviving) and read every
//!    file back byte-exact.
//! 5. **GRUB (I1b)** — the `grubpayload` module carries GRUB's own
//!    `boot.img` (512 B) + `core.img` (built by `grub-mkimage` during
//!    `xtask iso`); `install_grub` writes `core.img` to p1 with the
//!    block list patched to p1's first LBA, then `boot.img` to LBA0
//!    with the partition table preserved and the same LBA patched in
//!    (exactly `grub-bios-setup`'s write sequence, §4/§8.6), and reads
//!    both back. GRUB boot code is the **commit point** and goes last.
//!
//! ## I2: the network installer (`NETINST_OK`)
//!
//! [`netprove`] runs **after the boot network chain** (it needs the
//! NIC), with the same target rules: no marked target → silent
//! `return`. It fetches `payload.tar` (ustar, docs §6.1) from
//! `10.0.2.2:8080` — xtask's in-container `nc` responder, the chat
//! mock's pattern — **over our own stack** (smoltcp + `net::http`'s
//! incremental `ResponseParser`, streamed into a bounded 2 MiB
//! [`DOWNLOAD`] static), walks the tar headers (bounded, checksum-
//! validated), then runs the *same* [`install_payload`] the offline
//! path uses (GPT + FAT + files + GRUB) and reads every file back
//! byte-exact → `NETINST_OK`. The host then re-verifies `target.img`
//! against the **built kernel binary** and the ISO's GRUB artifacts
//! (xtask's `verify_installed_image`).
//!
//! ## Module payloads: copied before the heap exists
//!
//! Both artifacts arrive as multiboot2 **modules** on the installer
//! ISO (`module2 /boot/grubpayload.bin grubpayload`,
//! `module2 /boot/kernel.elf payload`). GRUB's module memory is *not*
//! reserved in the multiboot2 memory map (only the kernel image and
//! the MBI are), so the frame allocator would eventually hand those
//! frames out and overwrite the bytes. [`capture_modules`] therefore
//! copies each recognized module into a kernel-owned static **before
//! `memory::init`** (still interrupts-off, single core) and the
//! installer reads only those copies afterwards.
//!
//! ## Neutrality (diskless boots stay silent)
//!
//! Both proofs are only reached when `ata::probe` found the source
//! disk (the main smoke has no disk at all), and their first action
//! is [`ata::probe_target`]: no second disk, or a second disk without
//! the `reemplazo-target-v1` marker → **`return`, zero output** —
//! `cargo xtask smoke`'s marker chain is untouched, and an unmarked
//! real disk is never wiped (fail-closed; the guided `install <id>`
//! shell builtin of docs/installer.md §7.1 is the future path for
//! unmarked hardware). With a target present, every failure is a
//! loud `FATAL: install: …` + `halt()` — the smoke can never pass on
//! a half-written disk.
//!
//! ## Guided shell builtins (`disks` / `install` / `netinstall`)
//!
//! docs/installer.md §7.1's interactive path is implemented in
//! `kernel/src/shell.rs` on top of three entry points here:
//!
//! - [`guided_install`] — the offline `install <device> yes`: the same
//!   [`install_payload`] as `INST_OK`, behind a fail-soft pre-flight
//!   (capacity, ISO modules, source volume) so a bad request returns to
//!   the prompt instead of halting,
//! - [`netinstall_run`] — the fallible core `NETINST_OK` also runs
//!   (see there),
//! - and the read-only inventory the shell builds from `ata::list` +
//!   `ahci::list`, which is where the wipe-marker rule is enforced:
//!   **only a disk carrying `reemplazo-target-v1` is ever written**,
//!   with the device line (id, model, size) printed before anything
//!   happens and the literal confirmation `yes` required on top. An
//!   unmarked disk is refused even then — that rule is what lets the
//!   boot proofs stay automatic while a *manual* wipe always needs a
//!   marked disk (AGENTS.md).
//!
//! ## I2b: the real HTTPS source (opt-in, docs/installer.md §8.8)
//!
//! [`netprove_https`] is a **separate, fallible** entry point for real
//! hardware: same DNS → TCP → TLS 1.3 (pinned USERTrust ECC root) →
//! HTTP → ustar → [`install_payload`] chain as the mock, but the
//! payload comes from GitHub over our own stack. It is *not* called by
//! the boot chain — `netprove` (the mock, `NETINST_OK`) stays the CI
//! gate and every marker chain is untouched. Every network/JSON/tar
//! check happens **before** the first disk write: a failed fetch
//! returns an `Err` and the target is untouched.
//!
//! Two source shapes are accepted (both on `api.github.com`, with a
//! `User-Agent` and no credentials):
//!
//! - `…/contents/payload.tar?ref=main` with
//!   `Accept: application/vnd.github.raw` — the **primary** route: one
//!   200 response with `Content-Length`, no redirect, chain ends at the
//!   pinned root (verified live, §8.8);
//! - `…/releases/latest` — the JSON route: a bounded, fail-closed
//!   scan finds the `payload.tar` asset and its `browser_download_url`,
//!   which is validated against a host allowlist before any request.
//!   Release *assets* redirect to
//!   `release-assets.githubusercontent.com` (Let's Encrypt → ISRG Root
//!   X1), so the pinned-root verifier refuses them; the allowlist
//!   rejects that host up front with a clear error instead of silently
//!   connecting somewhere we cannot authenticate.
//!
//! ## What these milestones deliberately do *not* do (later work)
//!
//! - **No automatic real-HTTPS invocation** (the shell/hardware
//!   integrator must opt in — §8.8 gives the exact line), no AHCI
//!   *install* write path yet (the driver exists and probes + reads;
//!   the smoke's install runs on the IDE disk — `AHCI_OK` is the
//!   additive proof), no `/boot/grub/grub.cfg` on p2 (I1b embeds a tiny
//!   early config in `core.img` instead, §8.6), no GRUB modules beyond
//!   the tested boot-critical set, no interactive menu (timeout 0
//!   semantics: boot the only entry), and no second TLS root (which is
//!   what release-asset downloads would need).

mod disk;
mod mock;
mod offline;
mod payload;
mod payloads;

use crate::ata;
use crate::clock;
use crate::fs::{BlockDisk, stamp};
use crate::netstack::{OP_DEADLINE_MS, Stack};
use crate::tls::{self, Stream as TlsStream};
use alloc::string::String;
use core::ptr::{addr_of, addr_of_mut};
use embedded_io::Write;
use embedded_tls::TlsError;
use embedded_tls::blocking::{Aes128GcmSha256, TlsConnection};
use gptwire::{Guid, Partition, TYPE_BASIC_DATA, TYPE_BIOS_GRUB};
use net::http::{self, ResponseParser};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::Ipv4Address;
use url::Url;

use disk::{check_size, fatal, fatal_msg, install_payload, prepare, prepare_target};
use mock::{DOWNLOAD, DOWNLOAD_CAP, NET_SCRATCH};
pub(crate) use mock::{netinstall_run, netprove};
pub(crate) use offline::{guided_install, prove};
use payload::{MAX_PAYLOAD_FILES, PayloadFile, parse_tar, preflight, qualify};
pub(crate) use payloads::{Payloads, capture_modules, captured};

// --- I2b: real HTTPS source (opt-in; docs/installer.md §8.8) --------------

/// The real payload URL the hardware/shell integrator should pass to
/// [`netprove_https`]: GitHub's *contents* API with the raw media type
/// (§6.2 v1). Verified live 2026-11-22: `200`,
/// `Content-Type: application/vnd.github.raw`, `Content-Length` set and
/// **no redirect** — the only shape whose chain terminates at our
/// single pinned USERTrust ECC root. `?ref=main` is required: without
/// it the API answers 404 for this repository (verified live).
///
/// A `payload.tar` file must actually be published at that path before
/// a real fetch can succeed; until then the function returns a clear
/// `HTTP 404` error and touches no disk.
// Opt-in path: the shell/hardware integrator passes this URL (docs §8.8).
#[allow(dead_code)]
pub const NETINSTALL_REAL_URL: &str =
    "https://api.github.com/repos/LuisErnestoZamb/reemplazo/contents/payload.tar?ref=main";
/// The only host allowed to *start* a real install (metadata or raw).
const GITHUB_API_HOST: &str = "api.github.com";
/// Asset name looked up in `releases/latest`.
const RELEASE_ASSET_NAME: &str = "payload.tar";
/// Fixed request headers: no credentials, ever (§8.8).
const USER_AGENT: &str = "User-Agent: reemplazo-netinstall/0.1";
const ACCEPT_JSON: &str = "Accept: application/vnd.github+json";
const ACCEPT_RAW: &str = "Accept: application/vnd.github.raw";
const API_VERSION: &str = "X-GitHub-Api-Version: 2022-11-28";
/// Bound on the release-metadata JSON body. A bigger response is
/// refused, never truncated (the asset list in this repo is tiny).
const JSON_CAP: usize = 128 * 1024;
/// Bounds for the bounded JSON scanner and the HTTPS exchange statics.
const JSON_KEY_CAP: usize = 64;
const JSON_NAME_CAP: usize = 128;
const JSON_URL_CAP: usize = 512;
const JSON_DEPTH_CAP: u8 = 32;
const HTTPS_REQ_CAP: usize = 1024;
const HTTPS_LOC_CAP: usize = 512;
const MAX_HTTPS_HOPS: usize = 3; // first request + at most two redirects

/// Single-use statics for the real-HTTPS path (the `tls.rs`/`ai.rs`
/// `READ_STORAGE` idiom): written only by [`netprove_https`], on the
/// single core, sequentially; the PIT handler never touches them.
static mut JSON_BUF: [u8; JSON_CAP] = [0; JSON_CAP];
static mut ASSET_URL: [u8; JSON_URL_CAP] = [0; JSON_URL_CAP];
static mut HTTPS_PARSER: ResponseParser = ResponseParser::new();
static mut HTTPS_STAGING: [u8; NET_SCRATCH] = [0; NET_SCRATCH];
static mut HTTPS_REQ: [u8; HTTPS_REQ_CAP] = [0; HTTPS_REQ_CAP];
static mut HTTPS_LOC: [u8; HTTPS_LOC_CAP] = [0; HTTPS_LOC_CAP];

// ---------------------------------------------------------------------------
// I2b: the real HTTPS source (docs/installer.md §8.8)
// ---------------------------------------------------------------------------

/// Which GitHub endpoint the caller asked for: a raw payload download,
/// or release metadata whose `payload.tar` asset URL must be resolved
/// first. Both start on [`GITHUB_API_HOST`] (the only chain our single
/// pinned root verifies), and both end in the same bounded tar path.
#[derive(Debug, Clone, Copy)]
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
enum RealSource {
    Raw,
    ReleaseMetadata,
}

/// A validated, owned request target. Owned because a redirect chain
/// produces new hosts/paths while the previous `Url` is being dropped.
#[derive(Debug, Clone)]
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
struct Endpoint {
    /// Allowlisted hostname, also used as SNI and `Host` header.
    host: String,
    /// Absolute path plus optional query (no fragment, no credentials).
    target: String,
}

/// Hosts we may talk to on the real path. `api.github.com` terminates at
/// the pinned USERTrust ECC root (verified live); `github.com` is needed
/// only to *detect* the release-asset redirect and refuse it by name;
/// `objects.githubusercontent.com` is allowed for a future host whose
/// chain the pinned verifier accepts. Never an arbitrary `Location`.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn host_allowed(host: &str) -> bool {
    matches!(
        host,
        GITHUB_API_HOST | "github.com" | "objects.githubusercontent.com"
    )
}

/// Host check with a dedicated, actionable message for the one host a
/// GitHub release asset always redirects to. Its chain ends at ISRG Root
/// X1, which our single-anchor verifier refuses (docs §1.3/§6.2) —
/// a second root is a separate milestone, so we refuse *before* opening
/// a connection we know cannot authenticate.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn check_host(host: &str) -> Result<(), String> {
    if host_allowed(host) {
        return Ok(());
    }
    if host == "release-assets.githubusercontent.com" {
        return Err(String::from(
            "release assets redirect to release-assets.githubusercontent.com, \
             whose ISRG Root X1 chain the pinned verifier rejects — publish \
             payload.tar in the repo and use the contents endpoint",
        ));
    }
    Err(String::from("host is not on the HTTPS allowlist"))
}

/// Validate a `Url` and turn it into a request target. Every check is
/// fail-closed: https only, port 443 only, allowlisted host only, no
/// userinfo, no fragment, printable ASCII target within the static
/// request buffer.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn endpoint_of(url: &Url) -> Result<Endpoint, String> {
    if url.scheme() != "https" {
        return Err(String::from("only https is allowed for the real source"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(String::from("credentials in the payload URL are refused"));
    }
    if url.fragment().is_some() {
        return Err(String::from("URL fragments are refused"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| String::from("URL has no host"))?;
    check_host(host)?;
    if url.port_or_known_default() != Some(443) {
        return Err(String::from("only https port 443 is allowed"));
    }
    let mut target = String::from(url.path());
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    if target.is_empty()
        || target.len() > 512
        || !target.is_ascii()
        || target.bytes().any(|b| !(0x21..=0x7E).contains(&b))
    {
        return Err(String::from("request target is malformed or too long"));
    }
    Ok(Endpoint {
        host: String::from(host),
        target,
    })
}

/// Classify the caller's URL and reject anything outside the two
/// documented GitHub shapes. The `?ref=` on the contents URL is left in
/// the request target verbatim (validated by [`endpoint_of`]).
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn classify_source(url: &str) -> Result<(RealSource, Endpoint), String> {
    let parsed = Url::parse(url).map_err(|_| String::from("invalid payload URL"))?;
    if parsed.host_str() != Some(GITHUB_API_HOST) {
        return Err(String::from(
            "a real install must start on the GitHub API host",
        ));
    }
    let endpoint = endpoint_of(&parsed)?;
    let segments: alloc::vec::Vec<&str> = parsed
        .path_segments()
        .ok_or_else(|| String::from("payload URL has no path"))?
        .collect();
    if segments.len() != 5
        || segments[0] != "repos"
        || !valid_repo_part(segments[1])
        || !valid_repo_part(segments[2])
    {
        return Err(String::from(
            "expected /repos/<owner>/<repo>/contents/<file> or /releases/latest",
        ));
    }
    let source = match (segments[3], segments[4]) {
        ("contents", _) => RealSource::Raw,
        ("releases", "latest") => RealSource::ReleaseMetadata,
        _ => {
            return Err(String::from(
                "unsupported GitHub source path (contents or releases/latest only)",
            ));
        }
    };
    Ok((source, endpoint))
}

/// GitHub owner/repo path component: 1..=100 visible ASCII characters,
/// at least one alphanumeric (so `..` can never be a component).
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn valid_repo_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 100
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && part.bytes().any(|b| b.is_ascii_alphanumeric())
}

/// Socket/local-port pairs for the initial request and up to two
/// redirects. Each connection gets a fresh socket because smoltcp keeps
/// a closed TCP tuple in TIME-WAIT for ten seconds (the same reason the
/// boot chain owns one socket per exchange).
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn hop_for(stack: &Stack, hop: usize) -> Result<(SocketHandle, u16), String> {
    match hop {
        0 => Ok((stack.tcp7_handle, 49168)),
        1 => Ok((stack.tcp8_handle, 49169)),
        2 => Ok((stack.tcp9_handle, 49170)),
        _ => Err(String::from("HTTPS redirect cap exceeded")),
    }
}

/// One complete HTTPS exchange over an already-open `tls_open_soft`
/// connection: send the serialized GET, frame the response, store a
/// **200** body in `sink` (bounded by `cap`, never truncated), copy a
/// `Location` value for the caller's allowlist check, and close
/// best-effort. A non-200 body is counted but discarded — metadata
/// errors and redirect pages must never become a payload.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn tls_exchange(
    tls: TlsConnection<'_, TlsStream<'_>, Aes128GcmSha256>,
    request: &[u8],
    sink: &mut [u8],
    cap: usize,
) -> Result<(u16, usize, usize), &'static str> {
    let mut tls = tls;
    if tls.write_all(request).is_err() {
        return Err("TLS write failed");
    }
    if tls.flush().is_err() {
        return Err("TLS flush failed");
    }

    // SAFETY: single-use statics (module note). Reset first — one
    // parser serves every sequential exchange on this path.
    let parser = unsafe { &mut *addr_of_mut!(HTTPS_PARSER) };
    parser.reset();
    let staging = unsafe { &mut *addr_of_mut!(HTTPS_STAGING) };
    let loc = unsafe { &mut *addr_of_mut!(HTTPS_LOC) };
    let mut scratch = [0u8; NET_SCRATCH];
    let mut status = 0u16;
    let mut head = false;
    let mut stored = 0usize;
    let mut loc_len = 0usize;
    loop {
        match tls.read(&mut scratch) {
            Ok(0) => {
                if parser.eof().is_err() {
                    return Err("truncated HTTPS response");
                }
                break;
            }
            Ok(n) => {
                let progress = parser
                    .feed(&scratch[..n], staging)
                    .map_err(|_| "HTTPS response refused")?;
                if !head && let Some(s) = parser.status() {
                    head = true;
                    status = s; // parsed u16 — safe to log, never raw wire text
                    if let Some(value) = http::header_value(parser.head(), b"location") {
                        loc_len = loc.len().min(value.len());
                        loc[..loc_len].copy_from_slice(&value[..loc_len]);
                    }
                }
                if status == 200 && progress.body > 0 {
                    let Some(next) = stored.checked_add(progress.body) else {
                        return Err("response body exceeds the byte bound");
                    };
                    if next > cap || progress.body > sink.len().saturating_sub(stored) {
                        return Err("response body exceeds the byte bound");
                    }
                    sink[stored..next].copy_from_slice(&staging[..progress.body]);
                    stored = next;
                }
                if progress.complete {
                    break;
                }
            }
            Err(TlsError::ConnectionClosed) => {
                // Authenticated shutdown doubles as EOF: a framed body
                // ending here was truncated, never "close enough".
                if parser.eof().is_err() {
                    return Err("truncated HTTPS response");
                }
                break;
            }
            Err(_) => return Err("TLS read failed"),
        }
    }
    if !head {
        return Err("HTTPS response head never parsed");
    }
    // close_notify is best-effort; the next `tls_open_soft` aborts any
    // socket still open on this handle (no TIME-WAIT reuse hazard).
    let _ = tls.close();
    Ok((status, stored, loc_len))
}

/// GET `endpoint` over DNS → TLS 1.3 (pinned root) → HTTP, with at most
/// two redirects. Every hop is re-validated against the host allowlist
/// before DNS, and an https→http downgrade is refused. Returns the
/// final status and the number of body bytes stored in `sink`.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn https_get(
    stack: &mut Stack,
    start: Endpoint,
    headers: &[&str],
    sink: &mut [u8],
    cap: usize,
) -> Result<(u16, usize), String> {
    let mut endpoint = start;
    for hop in 0..MAX_HTTPS_HOPS {
        let ip = match stack.resolve(&endpoint.host) {
            Some(ip) => ip,
            None => return Err(String::from("DNS failed for the payload host")),
        };
        let (handle, port) = hop_for(stack, hop)?;
        // SAFETY: single-use static; the request is consumed before the
        // next hop rebuilds it.
        let req = unsafe { &mut *addr_of_mut!(HTTPS_REQ) };
        let req_len = http::build_request(req, &endpoint.host, &endpoint.target, headers)
            .ok_or_else(|| String::from("HTTPS request does not fit the buffer"))?;
        let (status, total, loc_len) = {
            let tls = tls::tls_open_soft(stack, handle, ip, &endpoint.host, port)?;
            // SAFETY: the mutable borrow above ended; immutable read of
            // the serialized request while the TLS exchange runs.
            let req = unsafe { &*addr_of!(HTTPS_REQ) };
            tls_exchange(tls, &req[..req_len], sink, cap).map_err(String::from)?
        };
        if status == 200 {
            return Ok((status, total));
        }
        if !(300..400).contains(&status) {
            return Err(String::from(
                "payload source returned an unexpected HTTP status",
            ));
        }
        if hop + 1 == MAX_HTTPS_HOPS {
            return Err(String::from("HTTPS redirect cap exceeded"));
        }
        if loc_len == 0 {
            return Err(String::from("redirect without a Location header"));
        }
        // SAFETY: single-use static, written by this exchange only.
        let raw = unsafe { &HTTPS_LOC[..loc_len] };
        // The release-asset host is rejected by name *before* URL
        // joining, even when its signed Location is longer than our
        // 512-byte cap (and would otherwise look merely malformed).
        if raw.starts_with(b"https://release-assets.githubusercontent.com/") {
            return Err(String::from(
                "release assets redirect to release-assets.githubusercontent.com, \
                 whose ISRG Root X1 chain the pinned verifier rejects — publish \
                 payload.tar in the repo and use the contents endpoint",
            ));
        }
        let reference = core::str::from_utf8(raw)
            .map_err(|_| String::from("redirect Location is not valid UTF-8"))?;
        let parsed = match Url::parse(reference) {
            Ok(url) => url,
            Err(_) => {
                // A relative Location needs an absolute base; build it
                // from the already-validated endpoint (no wire text).
                let base = alloc::format!("https://{}{}", endpoint.host, endpoint.target);
                let base =
                    Url::parse(&base).map_err(|_| String::from("malformed redirect base"))?;
                base.join(reference)
                    .map_err(|_| String::from("malformed redirect Location"))?
            }
        };
        endpoint = endpoint_of(&parsed)?;
    }
    Err(String::from("HTTPS redirect cap exceeded"))
}

/// Minimal, bounded JSON scanner for the one field we need from
/// `/releases/latest`: the `browser_download_url` of the asset named
/// `payload.tar`. Input is already capped by [`JSON_CAP`]; every string,
/// nesting level and number is checked, unknown fields are skipped
/// structurally (never with a substring search), and malformed/truncated
/// input is an `Err`. Unlike `aiwire`'s typed `serde_json` responses this
/// is a three-field reader, kept here because adding dependencies or
/// editing that crate is outside this milestone's surface.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
struct Json<'a> {
    bytes: &'a [u8],
    pos: usize,
}

// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
impl<'a> Json<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Json { bytes, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn take(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, want: u8) -> Result<(), &'static str> {
        self.ws();
        if self.take() == Some(want) {
            Ok(())
        } else {
            Err("json: unexpected byte")
        }
    }

    /// Parse a JSON string into `out`, refusing any escape we would have
    /// to materialize as a non-ASCII code point (URLs and asset names on
    /// this API are plain ASCII). The returned `&str` borrows `out`.
    fn string_into<'b>(&mut self, out: &'b mut [u8]) -> Result<&'b str, &'static str> {
        self.ws();
        if self.take() != Some(b'"') {
            return Err("json: expected a string");
        }
        let mut n = 0usize;
        loop {
            let byte = self.take().ok_or("json: unterminated string")?;
            let decoded = match byte {
                b'"' => break,
                b'\\' => match self.take().ok_or("json: unterminated escape")? {
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'/' => b'/',
                    b'u' => {
                        for _ in 0..4 {
                            let hex = self.take().ok_or("json: short unicode escape")?;
                            if !hex.is_ascii_hexdigit() {
                                return Err("json: bad unicode escape");
                            }
                        }
                        return Err("json: unicode escapes are not accepted in read fields");
                    }
                    _ => return Err("json: unsupported escape"),
                },
                0..=0x1F => return Err("json: control byte in string"),
                other => other,
            };
            if n == out.len() {
                return Err("json: string too long");
            }
            out[n] = decoded;
            n += 1;
        }
        core::str::from_utf8(&out[..n]).map_err(|_| "json: string is not UTF-8")
    }

    /// Validate and step over a string whose value we do not need.
    fn skip_string(&mut self) -> Result<(), &'static str> {
        self.ws();
        if self.take() != Some(b'"') {
            return Err("json: expected a string");
        }
        loop {
            match self.take().ok_or("json: unterminated string")? {
                b'"' => return Ok(()),
                b'\\' => match self.take().ok_or("json: unterminated escape")? {
                    b'u' => {
                        for _ in 0..4 {
                            let hex = self.take().ok_or("json: short unicode escape")?;
                            if !hex.is_ascii_hexdigit() {
                                return Err("json: bad unicode escape");
                            }
                        }
                    }
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                    _ => return Err("json: unsupported escape"),
                },
                0..=0x1F => return Err("json: control byte in string"),
                _ => {}
            }
        }
    }

    fn keyword(&mut self, word: &[u8]) -> Result<(), &'static str> {
        for &want in word {
            if self.take() != Some(want) {
                return Err("json: bad literal");
            }
        }
        Ok(())
    }

    fn number(&mut self) -> Result<(), &'static str> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let first = self.take().ok_or("json: bad number")?;
        if !first.is_ascii_digit() {
            return Err("json: bad number");
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !self.take().is_some_and(|b| b.is_ascii_digit()) {
                return Err("json: bad fraction");
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.take().is_some_and(|b| b.is_ascii_digit()) {
                return Err("json: bad exponent");
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if !matches!(
            self.peek(),
            None | Some(b' ' | b'\n' | b'\r' | b'\t' | b',' | b']' | b'}')
        ) {
            return Err("json: trailing number garbage");
        }
        Ok(())
    }

    /// Skip one arbitrary JSON value with a nesting cap — a hostile
    /// metadata body cannot grow the kernel stack or hide a second
    /// `assets` key behind an unparsed value.
    fn skip_value(&mut self, depth: u8) -> Result<(), &'static str> {
        if depth > JSON_DEPTH_CAP {
            return Err("json: nesting too deep");
        }
        self.ws();
        match self.peek().ok_or("json: truncated value")? {
            b'"' => self.skip_string(),
            b'{' => {
                self.pos += 1;
                loop {
                    self.ws();
                    if self.peek() == Some(b'}') {
                        let _ = self.take();
                        return Ok(());
                    }
                    self.skip_string()?;
                    self.expect(b':')?;
                    self.skip_value(depth + 1)?;
                    self.separator()?;
                }
            }
            b'[' => {
                self.pos += 1;
                loop {
                    self.ws();
                    if self.peek() == Some(b']') {
                        let _ = self.take();
                        return Ok(());
                    }
                    self.skip_value(depth + 1)?;
                    self.separator()?;
                }
            }
            b't' => self.keyword(b"true"),
            b'f' => self.keyword(b"false"),
            b'n' => self.keyword(b"null"),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err("json: unexpected value"),
        }
    }

    /// Consume the `,` or closing bracket/brace after a member/element.
    /// A comma immediately followed by a closing delimiter is a trailing
    /// comma (invalid JSON) and is refused rather than skipped over.
    fn separator(&mut self) -> Result<(), &'static str> {
        self.ws();
        match self.take() {
            Some(b',') => {
                self.ws();
                if matches!(self.peek(), Some(b'}' | b']')) {
                    return Err("json: trailing comma");
                }
                Ok(())
            }
            Some(b'}') | Some(b']') => {
                self.pos -= 1; // let the enclosing loop consume it
                Ok(())
            }
            _ => Err("json: missing separator"),
        }
    }
}

/// Find the `browser_download_url` of the asset named
/// [`RELEASE_ASSET_NAME`] in a releases/latest JSON body. Only those two
/// string fields are materialized; everything else is skipped
/// structurally. The URL comes back as a bounded slice of the
/// single-use [`ASSET_URL`] static.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
fn release_asset_url(json: &'static [u8]) -> Result<&'static str, &'static str> {
    let mut j = Json::new(json);
    let mut key = [0u8; JSON_KEY_CAP];
    // Parse the *whole* document before handing back a URL: a malformed
    // tail must not be accepted just because the asset was earlier.
    let mut result: Option<&'static str> = None;
    j.expect(b'{')?;
    loop {
        j.ws();
        if j.peek() == Some(b'}') {
            let _ = j.take();
            break;
        }
        let field = j.string_into(&mut key)?;
        let is_assets = field == "assets";
        j.expect(b':')?;
        if is_assets {
            j.expect(b'[')?;
            loop {
                j.ws();
                if j.peek() == Some(b']') {
                    let _ = j.take();
                    break;
                }
                j.expect(b'{')?;
                let mut named = false;
                let mut url: Option<&'static str> = None;
                loop {
                    j.ws();
                    if j.peek() == Some(b'}') {
                        let _ = j.take();
                        break;
                    }
                    let asset_field = j.string_into(&mut key)?;
                    j.expect(b':')?;
                    match asset_field {
                        "name" => {
                            let mut name = [0u8; JSON_NAME_CAP];
                            named = j.string_into(&mut name)? == RELEASE_ASSET_NAME;
                        }
                        "browser_download_url" if url.is_none() && result.is_none() => {
                            // SAFETY: single-use static; one `&'static
                            // mut` per field, and a duplicate field is
                            // skipped instead of borrowing it twice.
                            let out: &'static mut [u8] = unsafe {
                                core::slice::from_raw_parts_mut(
                                    addr_of_mut!(ASSET_URL) as *mut u8,
                                    JSON_URL_CAP,
                                )
                            };
                            url = Some(j.string_into(out)?);
                        }
                        _ => j.skip_value(0)?,
                    }
                    j.separator()?;
                }
                if named && result.is_none() {
                    result = url;
                }
                // Next array element (or the closing `]`): never leave
                // the separating comma for `expect(b'{')` to trip on.
                j.separator()?;
            }
        } else {
            j.skip_value(0)?;
        }
        j.separator()?;
    }
    result.ok_or("no payload.tar asset in the release metadata")
}

/// Real-source network install (`docs/installer.md` §8.8). **Not** part
/// of any boot chain or smoke marker: the shell/hardware integrator
/// calls it explicitly with [`NETINSTALL_REAL_URL`] (or a
/// `releases/latest` URL). With no target it is silent; with a target it
/// pre-flights capacity + GRUB modules, then does *all* network, JSON
/// and tar validation **before** [`install_payload`] writes a single
/// sector. A failed/rate-limited/404 fetch therefore returns an `Err`
/// and the disk is untouched — the mock `netprove` remains the CI gate.
// Opt-in path: the shell/hardware integrator wires this in (docs §8.8).
#[allow(dead_code)]
pub(crate) fn netprove_https(
    stack: &mut Stack,
    target: Option<&ata::Disk>,
    payloads: &Payloads,
    url: &str,
) -> Result<(), String> {
    let Some(target) = target else {
        return Ok(());
    };
    check_size(target)?;
    if payloads.grub().is_none() {
        return Err(String::from(
            "no GRUB artifacts captured (boot the installer ISO, not the installed system)",
        ));
    }

    let (source, endpoint) = classify_source(url)?;
    let headers_json = [USER_AGENT, ACCEPT_JSON, API_VERSION];
    let headers_raw = [USER_AGENT, ACCEPT_RAW, API_VERSION];
    let mut endpoint = endpoint;

    if matches!(source, RealSource::ReleaseMetadata) {
        // SAFETY: single-use static, one exchange at a time.
        let json = unsafe { &mut *addr_of_mut!(JSON_BUF) };
        let (status, n) = https_get(stack, endpoint, &headers_json, json, JSON_CAP)?;
        if status != 200 {
            return Err(String::from("release metadata was not HTTP 200"));
        }
        if n == 0 {
            return Err(String::from("release metadata is empty"));
        }
        // SAFETY: `https_get` wrote exactly `n` bytes into this static.
        let body: &'static [u8] =
            unsafe { core::slice::from_raw_parts(addr_of!(JSON_BUF) as *const u8, n) };
        let asset_url = release_asset_url(body)?;
        let parsed = Url::parse(asset_url)
            .map_err(|_| String::from("browser_download_url is not a valid URL"))?;
        endpoint = endpoint_of(&parsed)?;
        serial_println!("netinstall: release asset URL passed the host allowlist");
    }

    // SAFETY: single-use static; reused from the mock path, which is
    // never active at the same time as this opt-in path.
    let download = unsafe { &mut *addr_of_mut!(DOWNLOAD) };
    let (status, n) = https_get(stack, endpoint, &headers_raw, download, DOWNLOAD_CAP)?;
    if status != 200 {
        return Err(String::from("payload download was not HTTP 200"));
    }
    serial_println!("netinstall: {n} bytes received over HTTPS");
    // SAFETY: `https_get` wrote exactly `n` bytes, `n <= DOWNLOAD_CAP`.
    let archive: &'static [u8] =
        unsafe { core::slice::from_raw_parts(addr_of!(DOWNLOAD) as *const u8, n) };
    let mut files = [PayloadFile {
        name: "",
        data: &[],
    }; MAX_PAYLOAD_FILES];
    let count = parse_tar(archive, &mut files)?;
    serial_println!("netinstall: payload carries {count} files");
    preflight(&files[..count])?;

    install_payload(target, &files[..count], payloads);
    Ok(())
}

// --- D-56 / packet 48: userland-repository fetch-and-run (opt-in) --------

/// Staged-URL file name on the source volume (runtime-staged, never committed).
const UREPO_URL_PATH: &str = "/UREPO.URL";

/// Read a runtime-staged URL from the source volume. `None` when the file is
/// absent or unreadable — absent means vendor mode (no fetch attempted).
fn read_staged_url(dev: &ata::Disk, out: &mut [u8]) -> Option<usize> {
    let disk = crate::fs::BlockDisk::new(dev);
    let fs = fat::Fat16::mount(&disk).ok()?;
    let n = fs.read_file(UREPO_URL_PATH, out).ok()?;
    Some(n)
}

/// Parse `http://A.B.C.D:PORT/PATH` into (ip, port, path).
/// Only dotted-quad IPv4 is accepted (no DNS, no HTTPS) — the mock path.
/// Returns None on any malformed input (fail-closed).
fn parse_http_url(url: &str) -> Option<(Ipv4Address, u16, &str)> {
    let rest = url.strip_prefix("http://")?;
    // split host[:port] from path
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rfind(':') {
        Some(i) => {
            let p = parse_u16_dec(&hostport[i + 1..])?;
            (&hostport[..i], p)
        }
        None => (hostport, 80u16),
    };
    let ip = parse_ipv4(host)?;
    if path.is_empty() {
        return None;
    }
    Some((ip, port, path))
}

fn parse_u16_dec(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 5 {
        return None;
    }
    let mut v: u32 = 0;
    for &b in s.as_bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (b - b'0') as u32;
        if v > 65535 {
            return None;
        }
    }
    Some(v as u16)
}

fn parse_ipv4(s: &str) -> Option<Ipv4Address> {
    let mut parts = [0u8; 4];
    let mut idx = 0usize;
    let mut val: u16 = 0;
    let mut saw = false;
    let mut digits = 0usize;
    for &b in s.as_bytes() {
        match b {
            b'0'..=b'9' => {
                val = val * 10 + (b - b'0') as u16;
                if val > 255 {
                    return None;
                }
                saw = true;
                digits += 1;
                if digits > 3 {
                    return None;
                }
            }
            b'.' => {
                if !saw || idx >= 3 {
                    return None;
                }
                parts[idx] = val as u8;
                idx += 1;
                val = 0;
                saw = false;
                digits = 0;
            }
            _ => return None,
        }
    }
    if !saw || idx != 3 {
        return None;
    }
    parts[3] = val as u8;
    Some(Ipv4Address::new(parts[0], parts[1], parts[2], parts[3]))
}

fn fmt_u8(mut v: u8, out: &mut [u8]) -> usize {
    if v == 0 {
        if let Some(b) = out.get_mut(0) {
            *b = b'0';
        }
        return 1;
    }
    let mut tmp = [0u8; 3];
    let mut n = 0usize;
    while v > 0 {
        tmp[n] = b'0' + (v % 10);
        v /= 10;
        n += 1;
    }
    let mut i = 0usize;
    while i < n {
        if let Some(b) = out.get_mut(i) {
            *b = tmp[n - 1 - i];
        }
        i += 1;
    }
    n
}

/// D-56/packet-48: fetch-and-run canary (opt-in).
///
/// Reads a runtime-staged URL from `/UREPO.URL` on the source disk.
/// Absent URL => vendor mode, no fetch attempted (silent return).
/// Present URL => fetch payload.tar over plain HTTP, validate the UREPO
/// manifest (ABI version handshake, fail-closed), load the `hello.elf`
/// from the buffer (no disk write), print `UREPO_OK`.
pub(crate) fn urepo_fetch_run(stack: &mut Stack, source: Option<&ata::Disk>) {
    let Some(source) = source else {
        return;
    };
    let mut url_buf = [0u8; 256];
    let url_len = match read_staged_url(source, &mut url_buf) {
        Some(n) if n > 0 => n,
        _ => return, // absent => vendor mode
    };
    let url = match core::str::from_utf8(&url_buf[..url_len]) {
        Ok(s) => s.trim_matches(|c: char| c == '\r' || c == '\n' || c == ' ' || c == '\t'),
        Err(_) => {
            serial_println!("FATAL: urepo: staged URL is not UTF-8");
            crate::halt();
        }
    };
    if url.is_empty() {
        return;
    }

    serial_println!("urepo: fetch (staged URL present)");
    let (ip, port, path) = match parse_http_url(url) {
        Some(v) => v,
        None => {
            serial_println!("FATAL: urepo: staged URL is not a supported http://A.B.C.D:PORT/PATH");
            crate::halt();
        }
    };
    // Host header: dotted quad.
    let b = ip.octets();
    let mut host_buf = [0u8; 15];
    let mut p = 0usize;
    for (i, oct) in b.iter().enumerate() {
        p += fmt_u8(*oct, &mut host_buf[p..]);
        if i < 3 {
            host_buf[p] = b'.';
            p += 1;
        }
    }
    let host_str = core::str::from_utf8(&host_buf[..p]).unwrap_or("0.0.0.0");

    let n = match mock::download_http(stack, ip, host_str, port, path) {
        Ok(n) => n,
        Err(e) => {
            serial_println!("FATAL: urepo: fetch failed: {e}");
            crate::halt();
        }
    };
    serial_println!("urepo: {n} bytes received");

    // SAFETY: download_http wrote exactly n bytes into the single-use DOWNLOAD
    // static (module note); n <= DOWNLOAD_CAP is its contract.
    let archive: &'static [u8] =
        unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(mock::DOWNLOAD) as *const u8, n) };
    let mut files = [payload::PayloadFile {
        name: "",
        data: &[],
    }; payload::MAX_PAYLOAD_FILES];
    let count = match payload::parse_tar(archive, &mut files) {
        Ok(c) => c,
        Err(e) => {
            serial_println!("FATAL: urepo: {e}");
            crate::halt();
        }
    };

    // ABI version handshake (fail-closed).
    if let Err(e) = payload::validate_urepo_manifest(&files, count, crate::userland::ABI_VERSION) {
        serial_println!("FATAL: urepo: {e}");
        serial_println!("UREPO_REFUSED"); // machine-checked by the fetch-mode lane
        crate::halt();
    }

    // Find the canary ELF.
    let elf = payload::find_file(&files, count, "hello.elf")
        .or_else(|| payload::find_file(&files, count, "HELLO.ELF"));
    let Some(elf) = elf else {
        serial_println!("FATAL: urepo: payload has no hello.elf");
        crate::halt();
    };

    // Load from buffer — no disk write (D-9 strongest form).
    match crate::userland::load::load(elf.data) {
        Ok(()) => {
            // Proved loadable (parsed + mapped). The canary proof does not enter
            // ring 3; destroy the scratch mapping to return frames.
            crate::userland::load::destroy_loaded();
            serial_println!("UREPO_OK"); // machine-checked by the fetch-mode lane
            // Halt: this is a dedicated opt-in canary boot (URL staged). The
            // normal vendor path never stages /UREPO.URL and never reaches here.
            crate::halt();
        }
        Err(e) => {
            serial_println!("FATAL: urepo: elf load refused: {:?}", e);
            crate::halt();
        }
    }
}

/// F0 (packet 51): netinstall-flag boot path. Enumerates disks, selects the
/// single wipe-marked target, and runs `netinstall_run`. Fail-closed:
/// - 0 marked targets: print inventory + `NETINSTALL_NO_TARGET` and drop to
///   the bare shell (no write attempt, ever).
/// - >1 marked targets: print `FATAL: netinstall: ambiguous ...` and halt.
/// - missing NIC/stack is handled by the caller.
/// This reuses `netinstall_run`/`install_payload` (no duplicated install logic)
/// and the existing wipe-marker/capacity gates inside them.
pub(crate) fn netinstall_flag_boot(
    stack: &mut crate::netstack::Stack,
    payloads: &crate::install::Payloads,
    scan: &crate::pci::Scan,
) -> ! {
    use alloc::vec::Vec;
    use mmpolicy::{NetinstallTargetPick, pick_netinstall_target};

    struct Entry {
        id: alloc::string::String,
        disk: ata::Disk,
        marker: &'static str,
        is_target: bool,
        model: [u8; 40],
        sectors: u32,
    }

    let mut entries: Vec<Entry> = Vec::new();
    for drive in ata::list().into_iter().flatten() {
        let id = alloc::format!("ide{}", drive.unit());
        let disk = ata::Disk::Ide(drive);
        let (marker, is_target) = marker_state(&disk);
        let mut model = [0u8; 40];
        let _ = disk.model_name(&mut model);
        let sectors = disk.sectors();
        entries.push(Entry {
            id,
            disk,
            marker,
            is_target,
            model,
            sectors,
        });
    }
    for disk in crate::ahci::list(scan) {
        let id = alloc::format!("ahci{}", disk.port());
        let disk = ata::Disk::ahci(disk);
        let (marker, is_target) = marker_state(&disk);
        let mut model = [0u8; 40];
        let _ = disk.model_name(&mut model);
        let sectors = disk.sectors();
        entries.push(Entry {
            id,
            disk,
            marker,
            is_target,
            model,
            sectors,
        });
    }

    for e in &entries {
        let model = core::str::from_utf8(&e.model)
            .unwrap_or("?")
            .trim_end_matches(|c: char| c == '\0' || c == ' ');
        let sectors = u64::from(e.sectors);
        serial_println!(
            "netinstall: disk {} '{}' {} sectors ({} MiB) marker={}",
            e.id,
            model,
            sectors,
            sectors / 2048,
            e.marker
        );
    }
    if entries.is_empty() {
        serial_println!("netinstall: disk (none)");
    }

    let marks: Vec<bool> = entries.iter().map(|e| e.is_target).collect();
    match pick_netinstall_target(&marks) {
        NetinstallTargetPick::None => {
            serial_println!("netinstall: target=none");
            serial_println!("NETINSTALL_NO_TARGET");
            serial_println!(
                "netinstall: no wipe-marked target ({}); refusing to write anything — dropping to shell",
                ata::TARGET_MARKER_TEXT
            );
            crate::shell::run_bare(stack, payloads)
        }
        NetinstallTargetPick::Ambiguous(n) => {
            serial_println!("netinstall: target=ambiguous");
            serial_println!(
                "FATAL: netinstall: ambiguous — {n} wipe-marked targets; refusing to write"
            );
            crate::halt();
        }
        NetinstallTargetPick::One(idx) => {
            let e = &entries[idx];
            serial_println!("netinstall: target={}", e.id);
            match netinstall_run(stack, &e.disk, payloads) {
                Ok(()) => {
                    serial_println!("netinstall: ok");
                    serial_println!("NETINST_OK"); // machine-checked (same meaning)
                    crate::halt();
                }
                Err(err) => {
                    serial_println!("netinstall: err {err}");
                    serial_println!("FATAL: netinstall: {err}");
                    crate::halt();
                }
            }
        }
    }
}

fn marker_state(disk: &ata::Disk) -> (&'static str, bool) {
    let mut sector = [0u8; 512];
    if !disk.read_sectors(0, &mut sector) {
        return ("unreadable", false);
    }
    if ata::has_magic(&sector) {
        ("source", false)
    } else if ata::has_target_magic(&sector) {
        ("target", true)
    } else {
        ("unmarked", false)
    }
}
