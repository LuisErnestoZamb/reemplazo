//! One-shot framebuffer screenshot over TCP (packet 46 §2 increment 4, §8 F2).
//!
//! The transport is a raw port ([`PORT`], `:2226`) that streams a **P6 PPM**
//! of the validated framebuffer (≈3 MB at 1280×800: 3 bytes per pixel, not
//! the 4-byte framebuffer element). The port is **never armed at boot**:
//! [`arm`] is reachable only from `sshd`'s post-authentication `exec` handler,
//! binds the transfer to that session's peer address, and the listener is
//! disarmed after one transfer (§4 rule 2 — an unauthenticated stream is a
//! STOP).
//!
//! Race spec (§8 F2, modeled on [`crate::netlog::pump`]):
//! - the arm window is LAN-exposed, so a connect from a **different** peer is
//!   aborted and the listener re-armed, bounded by [`ARM_DEADLINE_MS`];
//! - the arm deadline is named and enforced from every state;
//! - one completed transfer disarms for good: later connects are RST because
//!   the socket is `Closed` and nothing listens;
//! - the dump is streamed row by row through the 4 KiB socket buffer, at most
//!   [`CALL_BUDGET`] bytes per [`pump`] call, so the pump never blocks.
//!
//! Neutrality: [`pump`] returns after one relaxed atomic load unless an
//! authenticated exec armed the port, so every normal boot and every QEMU
//! lane that never runs the command pays essentially nothing.

use crate::clock;
use crate::netstack::Stack;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use mmpolicy::PPM_MAX_WIDTH;
use smoltcp::socket::tcp;
use smoltcp::wire::{IpAddress, Ipv4Address};

/// The one-shot screenshot port (packet §7 decision 2).
pub const PORT: u16 = 2226;

/// How long the armed listener waits for the authenticated peer's second
/// connection. One operator command (`nc <ip> 2226 > screen.ppm`) happens
/// immediately after the `screenshot` exec, so a minute is generous; the
/// deadline bounds a port left armed on a LAN.
const ARM_DEADLINE_MS: u64 = 60_000;
/// Hard wall-clock budget for the **transfer itself**, measured from the
/// first byte queued. A peer that stops reading, or a window that never
/// opens, aborts the dump with a diagnostic instead of leaving the port
/// half-streamed forever (the operator-measured 3 MB stall at ~1 %).
const TRANSFER_DEADLINE_MS: u64 = 120_000;
/// Progress bound: no byte accepted for this long aborts the transfer. The
/// pump is non-blocking, so a stalled receiver normally shows up as a run of
/// `Ok(0)` writes — this is the explicit per-write progress check.
const STALL_DEADLINE_MS: u64 = 10_000;
/// Per-[`pump`] send budget: two 1280-pixel rows plus the header. The shell
/// yields at 100 Hz, so a 3 MB dump takes ~4 s while every call returns.
const CALL_BUDGET: usize = 8 * 1024;
/// Idle timeout of the screenshot socket once a peer connected.
const SOCKET_TIMEOUT_SECS: u64 = 30;
/// Wrong-peer connects logged before the log goes quiet (they may repeat
/// until the deadline; the accounting still counts them all).
const WRONG_PEER_LOG_LIMIT: u32 = 4;

const PHASE_IDLE: u8 = 0;
const PHASE_ARMED: u8 = 1;
const PHASE_STREAMING: u8 = 2;

static PHASE: AtomicU8 = AtomicU8::new(PHASE_IDLE);
/// Has the one-shot listener been put into smoltcp's `Listen` for the
/// current arm? Beside the desktop that one state write is left to the
/// timer (see [`arm`] / [`pump`]); boots without the desktop arm it
/// directly from the exec, so this is already `true` when the pump first
/// sees the window.
static LISTENED: AtomicBool = AtomicBool::new(false);
/// The authenticated peer's IPv4 address, packed big-endian.
static PEER: AtomicU32 = AtomicU32::new(0);
static DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
/// Absolute bytes emitted (header included), and the transfer size/header
/// length captured when streaming starts.
static SENT: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
static HEADER_LEN: AtomicU32 = AtomicU32::new(0);
static WRONG_PEERS: AtomicU32 = AtomicU32::new(0);
/// Wall-clock budget of the current transfer and the timestamp of the last
/// accepted byte (the progress check above).
static TRANSFER_END_MS: AtomicU64 = AtomicU64::new(0);
static LAST_PROGRESS_MS: AtomicU64 = AtomicU64::new(0);

struct Buffers(UnsafeCell<BuffersInner>);

struct BuffersInner {
    header: [u8; 32],
    /// One framebuffer row as native `0x00RRGGBB` elements...
    pixels: [u32; PPM_MAX_WIDTH],
    /// ...and the same row encoded as P6 triples.
    encoded: [u8; PPM_MAX_WIDTH * 3],
    encoded_len: usize,
}

// SAFETY: single core. `arm` writes the header and progress before the
// listener exists; `pump` is the only reader/writer and never overlaps
// itself: the services pump calls `Stack::poll` either inside the int 0x80
// gate (yield path) or from the IRQ0 handler (timer path), both with
// interrupts masked on this core. Without that pump only ring-0 code outside
// interrupt handlers polls (the boot path, or a syscall, possibly with IF=1),
// and the IRQ0 handler never touches the stack. One transfer at a time; no
// reference outlives a call.
unsafe impl Sync for Buffers {}

static BUFFERS: Buffers = Buffers(UnsafeCell::new(BuffersInner {
    header: [0; 32],
    pixels: [0; PPM_MAX_WIDTH],
    encoded: [0; PPM_MAX_WIDTH * 3],
    encoded_len: 0,
}));

/// Is a transfer armed or in flight? One relaxed load for every normal boot.
pub fn armed() -> bool {
    PHASE.load(Ordering::Relaxed) != PHASE_IDLE
}

fn peer_address() -> Ipv4Address {
    let raw = PEER.load(Ordering::Relaxed).to_be_bytes();
    Ipv4Address::new(raw[0], raw[1], raw[2], raw[3])
}

fn peer_matches(addr: IpAddress) -> bool {
    matches!(addr, IpAddress::Ipv4(ip) if ip == peer_address())
}

/// Arm the one-shot listener for `peer` — called **only** from the sshd's
/// post-auth `exec` handler, which is the whole authorization boundary.
/// Returns `false` when the listener cannot be armed (the caller reports it,
/// the shell is never halted).
///
/// **Ownership (D-58).** The exec records the arm; it never accepts a
/// connection or streams a byte. Beside the desktop the timer owns the listener lifecycle too: the socket goes into `Listen` on the next
/// timer slice (one smoltcp state write, no I/O in the session step). Boots
/// without a desktop (a key volume and `hwtest`) arm it here; the service's
/// own socket calls poll the stack there.
pub fn arm(stack: &mut Stack, peer: IpAddress) -> bool {
    // The kernel enables smoltcp's `proto-ipv4` only, so this is the sole
    // `IpAddress` variant; the arm comes from an IPv4 ssh session.
    let IpAddress::Ipv4(ipv4) = peer;
    // One window at a time: a second `screenshot` exec re-arms cleanly.
    disarm(stack);
    PEER.store(u32::from_be_bytes(ipv4.octets()), Ordering::Relaxed);
    SENT.store(0, Ordering::Relaxed);
    TOTAL.store(0, Ordering::Relaxed);
    HEADER_LEN.store(0, Ordering::Relaxed);
    WRONG_PEERS.store(0, Ordering::Relaxed);
    DEADLINE_MS.store(
        clock::now_ms().saturating_add(ARM_DEADLINE_MS),
        Ordering::Relaxed,
    );
    if crate::services::beside_desktop() {
        // The timer path owns it: `pump` puts the socket into `Listen` on its
        // next slice, still inside the arm deadline.
        LISTENED.store(false, Ordering::Relaxed);
        PHASE.store(PHASE_ARMED, Ordering::Relaxed);
        return true;
    }
    if !stack.screenshot_listen(PORT, SOCKET_TIMEOUT_SECS) {
        PHASE.store(PHASE_IDLE, Ordering::Relaxed);
        return false;
    }
    LISTENED.store(true, Ordering::Relaxed);
    PHASE.store(PHASE_ARMED, Ordering::Relaxed);
    true
}

/// Abort whatever socket state exists and drop the arm. The listener stays
/// silent afterwards: a later connect is answered by no one (RST), which is
/// the §8 F2 "one transfer → disarm" contract.
fn disarm(stack: &mut Stack) {
    PHASE.store(PHASE_IDLE, Ordering::Relaxed);
    LISTENED.store(false, Ordering::Relaxed);
    let sock = stack.sockets.get_mut::<tcp::Socket>(stack.shot_handle);
    if sock.is_open() {
        sock.abort();
    }
}

/// Re-arm the listener after a wrong peer or a peer that vanished before the
/// transfer began — **only while the arm deadline is open**.
fn relisten_or_disarm(stack: &mut Stack, reason: &str) {
    if clock::now_ms() > DEADLINE_MS.load(Ordering::Relaxed) {
        disarm(stack);
        serial_println!("screenshot: arm expired ({reason}); port :{PORT} closed");
        return;
    }
    if !stack.screenshot_listen(PORT, SOCKET_TIMEOUT_SECS) {
        disarm(stack);
        serial_println!("screenshot: re-listen failed ({reason}); port :{PORT} closed");
    }
}

/// Abort an armed or streaming transfer and close the port with a
/// diagnostic. Fail-soft: the screenshot is optional, so a stall degrades to
/// "no screenshot" and the shell/boot continues (packet §4.4).
pub(crate) fn abort(stack: &mut Stack, reason: &str) {
    let phase = PHASE.load(Ordering::Relaxed);
    disarm(stack);
    if phase != PHASE_IDLE {
        serial_println!("screenshot: aborted ({reason}); port :{PORT} closed");
    }
}

/// One bounded row batch of the armed transfer. Called from [`Stack::poll`]
/// (the yield path and the IRQ0 timer slice); inert — one atomic load —
/// unless armed.
///
/// This is also where the **listener** is armed for an intent the exec
/// recorded beside the desktop: the services timer calls it on every tick,
/// so the accept and the dump are the timer path's work end to end (D-58).
pub fn pump(stack: &mut Stack) {
    if !armed() {
        return;
    }
    // It was not when the port was armed, but no code may ever be in a picture.
    if crate::vga::is_owned() {
        abort(stack, "the screen has a sign-in on it");
        return;
    }
    // Deferred listener (beside the desktop): one smoltcp state write, no I/O.
    // A stale socket from a previous window must not hold the port.
    if PHASE.load(Ordering::Relaxed) == PHASE_ARMED && !LISTENED.swap(true, Ordering::Relaxed) {
        if clock::now_ms() > DEADLINE_MS.load(Ordering::Relaxed) {
            disarm(stack);
            serial_println!("screenshot: arm expired before the listener; port :{PORT} closed");
            return;
        }
        let sock = stack.sockets.get_mut::<tcp::Socket>(stack.shot_handle);
        if sock.is_open() {
            sock.abort();
        }
        if !stack.screenshot_listen(PORT, SOCKET_TIMEOUT_SECS) {
            disarm(stack);
            serial_println!("screenshot: cannot listen on :{PORT}; port closed");
        }
        return;
    }
    let handle = stack.shot_handle;
    let state = stack.sockets.get::<tcp::Socket>(handle).state();
    match state {
        tcp::State::Listen | tcp::State::SynReceived => {
            if clock::now_ms() > DEADLINE_MS.load(Ordering::Relaxed) {
                disarm(stack);
                serial_println!("screenshot: arm expired; port :{PORT} closed");
            }
            return;
        }
        tcp::State::Established => {
            let Some(remote) = stack.sockets.get::<tcp::Socket>(handle).remote_endpoint() else {
                return;
            };
            if !peer_matches(remote.addr) {
                // A LAN peer that is not the authenticated session: abort,
                // count, re-arm (bounded by the deadline).
                let wrong = WRONG_PEERS
                    .fetch_add(1, Ordering::Relaxed)
                    .saturating_add(1);
                if wrong <= WRONG_PEER_LOG_LIMIT {
                    serial_println!(
                        "screenshot: wrong peer {remote} refused (armed for {})",
                        peer_address()
                    );
                }
                stack.sockets.get_mut::<tcp::Socket>(handle).abort();
                relisten_or_disarm(stack, "wrong peer");
                return;
            }
            if clock::now_ms() > DEADLINE_MS.load(Ordering::Relaxed) {
                disarm(stack);
                serial_println!("screenshot: arm expired before the transfer");
                return;
            }
            if PHASE.load(Ordering::Relaxed) == PHASE_STREAMING
                && clock::now_ms() > TRANSFER_END_MS.load(Ordering::Relaxed)
            {
                abort(stack, "transfer deadline exceeded");
                return;
            }
            if PHASE.load(Ordering::Relaxed) == PHASE_ARMED && !begin_transfer() {
                // No validated framebuffer: nothing to stream, close the
                // arm loudly (the client sees a short/empty body).
                disarm(stack);
                serial_println!("screenshot: no framebuffer; port :{PORT} closed");
                return;
            }
        }
        _ => {
            // Terminal / half-closed. A completed transfer is already
            // disarmed; a peer that left mid-transfer is finished too. A
            // peer that vanished before streaming (or was aborted) gets the
            // listener back while the arm window is open.
            if PHASE.load(Ordering::Relaxed) == PHASE_STREAMING {
                let sent = SENT.load(Ordering::Relaxed);
                let total = TOTAL.load(Ordering::Relaxed);
                disarm(stack);
                if total != 0 && sent >= total {
                    serial_println!(
                        "screenshot: dump complete ({sent} bytes); port :{PORT} closed"
                    );
                } else {
                    serial_println!("screenshot: client left after {sent}/{total} bytes");
                }
            } else if PHASE.load(Ordering::Relaxed) == PHASE_ARMED {
                relisten_or_disarm(stack, "peer left before the transfer");
            }
            return;
        }
    }

    // Stream at most CALL_BUDGET bytes. Geometry and the header are read
    // once, when the transfer starts.
    let Some(fb) = crate::fb::framebuffer() else {
        disarm(stack);
        return;
    };
    let info = fb.info();
    let row_bytes = info.width.saturating_mul(3);
    if row_bytes == 0 || info.height == 0 {
        disarm(stack);
        return;
    }
    let total = TOTAL.load(Ordering::Relaxed);
    let header_len = HEADER_LEN.load(Ordering::Relaxed) as usize;
    let mut sent = SENT.load(Ordering::Relaxed);
    let previous = sent;
    let mut budget = CALL_BUDGET;

    // SAFETY: see `BUFFERS`: single core, one writer (this function) that
    // never overlaps another pump, and no reference outlives the call.
    // `header_len` was set by
    // `begin_transfer` from `ppm_header` on this same buffer.
    let buffers = unsafe { &mut *BUFFERS.0.get() };

    while budget > 0 && sent < total {
        if sent < header_len as u64 {
            let start = sent as usize;
            let chunk = &buffers.header[start..header_len];
            match stack
                .sockets
                .get_mut::<tcp::Socket>(handle)
                .send_slice(chunk)
            {
                Ok(0) => break, // tx buffer full: next poll's ACK frees space
                Ok(n) => {
                    sent += n as u64;
                    budget = budget.saturating_sub(n);
                }
                Err(_) => {
                    disarm(stack);
                    serial_println!("screenshot: send rejected during header");
                    return;
                }
            }
            continue;
        }
        let offset = (sent - header_len as u64) as usize;
        let row = offset / row_bytes;
        let column = offset % row_bytes;
        if row >= info.height {
            break;
        }
        if buffers.encoded_len != row_bytes || column == 0 {
            // Read and encode this row (bounded by the validated geometry).
            let read = fb.read_row(0, row, &mut buffers.pixels[..info.width]);
            if read != info.width {
                disarm(stack);
                serial_println!("screenshot: framebuffer row {row} read short");
                return;
            }
            let encoded = mmpolicy::ppm_row(&buffers.pixels[..info.width], &mut buffers.encoded);
            let Some(len) = encoded else {
                disarm(stack);
                serial_println!("screenshot: row {row} does not fit the encode buffer");
                return;
            };
            buffers.encoded_len = len;
        }
        let chunk = &buffers.encoded[column..buffers.encoded_len];
        match stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .send_slice(chunk)
        {
            Ok(0) => break,
            Ok(n) => {
                sent += n as u64;
                budget = budget.saturating_sub(n);
            }
            Err(_) => {
                disarm(stack);
                serial_println!("screenshot: send rejected at byte {sent}");
                return;
            }
        }
    }

    SENT.store(sent, Ordering::Relaxed);
    let now = clock::now_ms();
    if sent > previous {
        LAST_PROGRESS_MS.store(now, Ordering::Relaxed);
    } else if sent < total
        && now.saturating_sub(LAST_PROGRESS_MS.load(Ordering::Relaxed)) > STALL_DEADLINE_MS
    {
        // Per-write progress check: the pump itself never blocks (smoltcp's
        // `send_slice` returns `Ok(0)` when the window is shut), so a peer
        // that stopped reading is caught here instead of holding the port.
        abort(stack, "no progress (receiver stalled)");
        return;
    }
    if sent >= total {
        // Every byte is queued in the socket; FIN flushes it and the next
        // polls complete the close. The arm ends here (one transfer only).
        let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
        if sock.is_open() {
            sock.close();
        }
        PHASE.store(PHASE_IDLE, Ordering::Relaxed);
        serial_println!("screenshot: dump complete ({sent} bytes); port :{PORT} closing");
    }
}

/// Capture the geometry, encode the P6 header, and enter `STREAMING`.
/// Returns `false` when the framebuffer is absent or the header is refused.
fn begin_transfer() -> bool {
    let Some(fb) = crate::fb::framebuffer() else {
        return false;
    };
    let info = fb.info();
    // SAFETY: see `BUFFERS`; `pump` is the only caller, and it never overlaps
    // itself (single core; the timer and yield pump paths never run at once).
    let buffers = unsafe { &mut *BUFFERS.0.get() };
    let Some(header_len) = mmpolicy::ppm_header(info.width, info.height, &mut buffers.header)
    else {
        return false;
    };
    let per_row = info.width.saturating_mul(3);
    if per_row == 0 {
        return false;
    }
    let Some(body) = per_row.checked_mul(info.height) else {
        return false;
    };
    let Some(total) = body.checked_add(header_len) else {
        return false;
    };
    buffers.encoded_len = 0;
    let now = clock::now_ms();
    HEADER_LEN.store(header_len as u32, Ordering::Relaxed);
    TOTAL.store(total as u64, Ordering::Relaxed);
    SENT.store(0, Ordering::Relaxed);
    LAST_PROGRESS_MS.store(now, Ordering::Relaxed);
    TRANSFER_END_MS.store(now.saturating_add(TRANSFER_DEADLINE_MS), Ordering::Relaxed);
    PHASE.store(PHASE_STREAMING, Ordering::Relaxed);
    serial_println!(
        "screenshot: streaming {}x{} P6 ({} bytes) to {}",
        info.width,
        info.height,
        total,
        peer_address()
    );
    true
}
