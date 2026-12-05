//! Authenticated-phase SSH wire state, public-key authentication, and the
//! two-VM harness' bounded session-channel exec proof.

use super::transport::{fatal, recv_enc, send_sealed};
use super::{AUTH_BANNER_MAX, AuthKey, Direction, SANITIZE_CAP, sanitize};
use crate::netstack::Stack;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use smoltcp::iface::SocketHandle;

/// The live wire state of an authenticated phase: per-direction keys,
/// the shared receive buffer and both sequence counters. Grouped so a
/// user-auth step borrows one value instead of six; the counters belong
/// to the connection and are never reset (RFC4253 §6.4).
///
/// `pub(crate)` (was `pub(super)`) because the G7 push
/// ([`crate::git_ssh`]) drives a session channel through this state;
/// its fields stay `pub(super)`, so only this module and the channel
/// below touch them.
pub(crate) struct AuthWire<'a, 'b> {
    pub(super) handle: SocketHandle,
    pub(super) tx_dir: &'a mut Direction,
    pub(super) rx_dir: &'a mut Direction,
    pub(super) enc_rx: &'a mut ssh_wire::EncryptedRx<'b>,
    pub(super) seq_tx: &'a mut u32,
    pub(super) seq_rx: &'a mut u32,
}

impl AuthWire<'_, '_> {
    /// Seal and send one payload, advancing the transmit counter.
    fn send(&mut self, stack: &mut Stack, payload: &[u8]) {
        send_sealed(stack, self.handle, payload, self.tx_dir, *self.seq_tx);
        *self.seq_tx += 1;
    }

    /// Receive one user-auth answer, skipping up to [`AUTH_BANNER_MAX`]
    /// `SSH_MSG_USERAUTH_BANNER` packets first (RFC4252 §5.4 lets a
    /// server send them at any point during authentication) and
    /// answering any `SSH_MSG_GLOBAL_REQUEST` (RFC4253 §4.1: this client
    /// implements none of them, so `want_reply` gets
    /// `SSH_MSG_REQUEST_FAILURE` — see [`parse_global_request`]).
    /// Banners are parsed, printed sanitized and bounded — never
    /// treated as an answer.
    ///
    /// Returns the payload's range in [`Self::bytes`]; the caller reads
    /// it, then calls [`Self::consume`]. The receive counter advances
    /// for **every** packet received, the returned one included.
    fn recv_answer(&mut self, stack: &mut Stack) -> (usize, usize) {
        let mut banners = 0usize;
        loop {
            let (s, e) = recv_enc(stack, self.handle, self.enc_rx, self.rx_dir, *self.seq_rx);
            *self.seq_rx += 1;
            // Classify on a copy: no borrow of the buffer may cross the
            // handlers below (they need `&mut self`).
            let msg = {
                let bytes = self.enc_rx.bytes();
                let Some(p) = bytes.get(s..e) else {
                    fatal("encrypted payload range out of bounds");
                };
                match p.first() {
                    Some(&msg) => msg,
                    None => fatal("empty encrypted payload"),
                }
            };
            if msg != ssh_wire::SSH_MSG_USERAUTH_BANNER && msg != GLOBAL_REQUEST {
                return (s, e);
            }
            if msg == GLOBAL_REQUEST {
                let want_reply = {
                    let bytes = self.enc_rx.bytes();
                    let Some(p) = bytes.get(s..e) else {
                        fatal("encrypted payload range out of bounds");
                    };
                    parse_global_request(p)
                };
                self.enc_rx.consume();
                if want_reply {
                    self.send(stack, &[REQUEST_FAILURE]);
                }
                continue;
            }
            if banners >= AUTH_BANNER_MAX {
                fatal("too many USERAUTH_BANNER packets (auth answer never came)");
            }
            banners += 1;
            {
                let bytes = self.enc_rx.bytes();
                let Some(p) = bytes.get(s..e) else {
                    fatal("encrypted payload range out of bounds");
                };
                match ssh_wire::parse_userauth_banner(p) {
                    Ok(banner) => {
                        if !banner.message.is_empty() {
                            // Wire bytes: sanitize before the macro (it
                            // evaluates its arguments twice).
                            let mut sbuf = [0u8; SANITIZE_CAP];
                            let text = sanitize(banner.message, &mut sbuf);
                            serial_println!("ssh: server banner: {text}");
                        }
                    }
                    Err(err) => {
                        serial_println!("ssh: malformed USERAUTH_BANNER: {err:?}");
                        crate::halt();
                    }
                }
            }
            self.enc_rx.consume();
        }
    }

    /// The decrypted payload bytes of the last received packet.
    fn bytes(&self) -> &[u8] {
        self.enc_rx.bytes()
    }

    /// Release the last received packet.
    fn consume(&mut self) {
        self.enc_rx.consume();
    }
}

/// A bounded receive stream for one channel's **stdout**: the caller
/// owns the storage (a `static` for the G7 push, a stack array for the
/// S5 exec proof) and every byte the peer sends is copied in until it
/// fills. A full buffer is [`fatal`], never a silent truncation.
pub(crate) struct Stream<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> Stream<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    /// Everything received so far (a complete pkt-line section once the
    /// caller's parse succeeds).
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Drop what was consumed (the advertisement is done before the
    /// report starts accumulating in the same storage).
    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, data: &[u8]) {
        let Some(space) = self.buf.get_mut(self.len..self.len + data.len()) else {
            fatal("channel data exceeds the receive buffer");
        };
        space.copy_from_slice(data);
        self.len += data.len();
    }
}

/// `SSH_MSG_GLOBAL_REQUEST` / `SSH_MSG_REQUEST_FAILURE` (RFC4253 §4.1).
/// `ssh-wire` names the message numbers it parses; this client
/// implements **no** global request, so all it needs is to identify the
/// message, log its (sanitized) name and answer `want_reply` with a
/// refusal — a defined message, answered per the RFC, never skipped
/// and never acted on.
const GLOBAL_REQUEST: u8 = 80;
const REQUEST_FAILURE: u8 = 82;

/// One message off a session channel. Every payload is parsed and
/// channel-checked before it becomes an event; anything unrecognised is
/// `fatal` inside [`Channel::recv`] (an SSH client that skips a message
/// it cannot parse is a client that lies about what the server said).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    /// `SSH_MSG_CHANNEL_DATA`, copied into the stream (`n` bytes).
    Data(usize),
    /// `SSH_MSG_CHANNEL_EXTENDED_DATA` (stderr): already printed
    /// sanitized inside `recv`; the bytes are **not** kept (bounded log).
    Stderr,
    /// `SSH_MSG_CHANNEL_SUCCESS` for the channel.
    Success,
    /// `SSH_MSG_CHANNEL_FAILURE` for the channel.
    Failure,
    /// `SSH_MSG_CHANNEL_EOF` — no more stdout; close may follow.
    Eof,
    /// `SSH_MSG_CHANNEL_CLOSE` — the peer is done; answer with ours
    /// ([`Channel::close`]).
    Closed,
    /// An `exit-status` request was parsed and recorded
    /// (`Channel::exit_status` holds it).
    ExitStatus(u32),
    /// A message that needs no caller action: `WINDOW_ADJUST` (credit
    /// applied inside `recv`) and anything else deliberately tolerated.
    Ignored,
}

/// Payload ceiling for one outgoing `CHANNEL_DATA`: fits
/// `transport::send_sealed`'s 512-byte transmit buffer together with
/// the 9-byte channel header, the 4/1 length fields, padding (≤ 16) and
/// the 32-byte HMAC tag — asserted below, so the two buffers cannot
/// drift apart.
const CHANNEL_CHUNK: usize = 448;
const _: () = assert!(CHANNEL_CHUNK + 9 + 5 + 32 + 16 <= 512);

/// RFC4254 §5.1 session channel with **our** send-side flow control.
///
/// One instance per connection: `peer` is the server's channel number,
/// `window` is the credit its `CHANNEL_OPEN_CONFIRMATION` (plus every
/// `WINDOW_ADJUST`) gave us for `SSH_MSG_CHANNEL_DATA`, and
/// `max_packet` bounds one payload we send. The receive side needs no
/// accounting beyond what [`Stream`] copies (we advertise our own
/// window and never exceed it in practice; the receive window's
/// enforcement stays a documented TODO for a peer that fills it).
///
/// `pub(crate)`: [`crate::git_ssh`] drives it for the real push; the
/// S5 exec proof below uses the same code, so the generic path is the
/// proven one.
pub(crate) struct Channel {
    /// **Our** channel id — the `sender` we put in `CHANNEL_OPEN`,
    /// echoed back as the confirmation's `recipient_channel`, and the
    /// id every **server→client** message names: RFC4254 §5.1/§5.4's
    /// channel field is always the *recipient's* id, i.e. the other
    /// side's, so an incoming `CHANNEL_SUCCESS`/`CHANNEL_DATA`/
    /// `CHANNEL_CLOSE` addresses **us**, not the server.
    local: u32,
    /// **The server's** channel id (the confirmation's
    /// `sender_channel`) — the recipient of everything *we* send.
    ///
    /// Comparing incoming messages against this id is what made the
    /// real push's `CHANNEL_SUCCESS` (the reply to our `exec`) look
    /// like "another channel": the check read the server's id where
    /// the RFC puts ours. Both ids are 0 against our own sshd
    /// (`SERVER_CHANNEL = 0`), so `smoke-ssh` could never exhibit the
    /// confusion — only a third-party peer with a non-zero id does,
    /// the same shape as the session-id signing bug this client
    /// already carries in its history.
    peer: u32,
    /// Remaining send credit (RFC4254 §5.2): never send more than this
    /// without a `WINDOW_ADJUST`.
    window: u32,
    /// The peer's advertised maximum channel-data payload.
    max_packet: u32,
    /// The last `exit-status` the peer sent, if any.
    exit_status: Option<u32>,
}

impl Channel {
    /// Open a `session` channel and wait for the confirmation. The
    /// advertised `window`/`max_packet` are ours to honour later;
    /// `max_packet == 0` (or an absurd value) is refused here so
    /// [`Self::send`] can never compute a zero chunk.
    pub(crate) fn open(
        stack: &mut Stack,
        wire: &mut AuthWire<'_, '_>,
        window: u32,
        max_packet: u32,
    ) -> Self {
        const CLIENT_CHANNEL: u32 = 0;
        let mut buf = [0u8; 512];
        let Some(n) =
            ssh_wire::channel_open_session_payload(CLIENT_CHANNEL, window, max_packet, &mut buf)
        else {
            fatal("CHANNEL_OPEN does not fit the buffer");
        };
        wire.send(stack, &buf[..n]);

        let (s, e) = wire.recv_answer(stack);
        let conf = {
            let bytes = wire.bytes();
            let Some(p) = bytes.get(s..e) else {
                fatal("channel payload range out of bounds");
            };
            let Some(&msg) = p.first() else {
                fatal("empty channel payload");
            };
            match msg {
                ssh_wire::SSH_MSG_CHANNEL_OPEN_CONFIRMATION => {
                    match ssh_wire::parse_channel_open_confirmation(p) {
                        Ok(conf) => conf,
                        Err(err) => {
                            serial_println!("ssh: malformed CHANNEL_OPEN_CONFIRMATION: {err:?}");
                            crate::halt();
                        }
                    }
                }
                ssh_wire::SSH_MSG_CHANNEL_OPEN_FAILURE => {
                    fatal("server refused the session channel")
                }
                other => {
                    serial_println!("ssh: unexpected message {other} for CHANNEL_OPEN");
                    crate::halt();
                }
            }
        };
        wire.consume();
        if conf.recipient_channel != CLIENT_CHANNEL {
            // The one place an incoming id is checked against the id
            // we sent: the confirmation's `recipient_channel` must be
            // ours (RFC4254 §5.1), with both numbers printed.
            serial_println!(
                "FATAL: ssh: CHANNEL_OPEN_CONFIRMATION names channel {}, our channel is {CLIENT_CHANNEL}",
                conf.recipient_channel
            );
            crate::halt();
        }
        if conf.max_packet == 0 || conf.max_packet > 64 * 1024 {
            fatal("peer advertises an unusable channel max packet size");
        }
        serial_println!(
            "ssh: session channel open (server channel {}, window {}, max packet {})",
            conf.sender_channel,
            conf.initial_window,
            conf.max_packet
        );
        Self {
            // Validated above: the confirmation's `recipient_channel`
            // is exactly the id we sent, so this is `CLIENT_CHANNEL`
            // by construction (checked, not assumed).
            local: conf.recipient_channel,
            peer: conf.sender_channel,
            window: conf.initial_window,
            max_packet: conf.max_packet,
            exit_status: None,
        }
    }

    /// Refuse a message whose channel field names neither end of this
    /// channel — with **both** ids printed (plain integers, sanitized by
    /// type) and the message's own value, so the next bookkeeping
    /// surprise is diagnosable from the lane log alone. Fail-closed by
    /// construction: this never returns.
    fn wrong_channel(&self, what: &str, channel: u32) -> ! {
        // The `FATAL:` prefix is load-bearing: the lane's halt
        // detector matches on it, so a bookkeeping refusal must look
        // exactly like every other fail-closed line here.
        serial_println!(
            "FATAL: ssh: {what} names channel {channel} (our channel is {}, the server's is {})",
            self.local,
            self.peer
        );
        crate::halt()
    }

    /// `SSH_MSG_CHANNEL_REQUEST`/`exec` with `want_reply = true`
    /// (RFC4254 §5.4). The verdict arrives as `SUCCESS`/`FAILURE`
    /// events; nothing is assumed here.
    pub(crate) fn exec(
        &mut self,
        stack: &mut Stack,
        wire: &mut AuthWire<'_, '_>,
        command: &[u8],
    ) -> Result<(), &'static str> {
        let mut buf = [0u8; 512];
        let Some(n) = ssh_wire::channel_request_exec_payload(self.peer, command, true, &mut buf)
        else {
            return Err("exec CHANNEL_REQUEST does not fit the buffer");
        };
        wire.send(stack, &buf[..n]);
        Ok(())
    }

    /// Seal and send `bytes` as `SSH_MSG_CHANNEL_DATA`, in chunks that
    /// respect both the peer's `max_packet` and its remaining window.
    /// A zero window is refilled by receiving (typically
    /// `WINDOW_ADJUST`); every receive inside [`Self::recv`] is
    /// deadline-bounded by `recv_enc`, so a peer that stops granting
    /// credit fails loudly instead of hanging the push.
    pub(crate) fn send(
        &mut self,
        stack: &mut Stack,
        wire: &mut AuthWire<'_, '_>,
        bytes: &[u8],
        stream: &mut Stream<'_>,
    ) -> Result<(), &'static str> {
        let mut sent = 0usize;
        while sent < bytes.len() {
            if self.window == 0 {
                match self.recv(stack, wire, stream) {
                    Event::ExitStatus(status) if status != 0 => {
                        return Err("the remote exited before the push finished (exit-status)");
                    }
                    Event::Failure | Event::Closed => {
                        return Err("the channel closed while the pack was being sent");
                    }
                    _ => {}
                }
                continue;
            }
            let want = bytes.len() - sent;
            let chunk = want
                .min(CHANNEL_CHUNK)
                .min(self.window as usize)
                .min(self.max_packet as usize);
            let mut buf = [0u8; 512];
            let Some(n) =
                ssh_wire::channel_data_payload(self.peer, &bytes[sent..sent + chunk], &mut buf)
            else {
                return Err("CHANNEL_DATA does not fit the transmit buffer");
            };
            send_sealed(stack, wire.handle, &buf[..n], wire.tx_dir, *wire.seq_tx);
            *wire.seq_tx += 1;
            self.window -= chunk as u32;
            sent += chunk;
        }
        Ok(())
    }

    /// Receive exactly one channel message. Refusals (a payload that
    /// does not parse, a message for another channel, an unknown
    /// channel request) are `fatal`; the returned event is what the
    /// caller decides about.
    pub(crate) fn recv(
        &mut self,
        stack: &mut Stack,
        wire: &mut AuthWire<'_, '_>,
        stream: &mut Stream<'_>,
    ) -> Event {
        let (s, e) = recv_enc(stack, wire.handle, wire.enc_rx, wire.rx_dir, *wire.seq_rx);
        *wire.seq_rx += 1;
        // RFC4253 §4.1: a global request is handled *outside* the
        // borrow below (the reply needs `&mut wire`): identify it,
        // refuse it — this client implements no global request — and
        // keep receiving.
        let first = {
            let bytes = wire.enc_rx.bytes();
            match bytes.get(s..e) {
                Some(p) => match p.first() {
                    Some(&msg) => msg,
                    None => fatal("empty encrypted payload"),
                },
                None => fatal("encrypted payload range out of bounds"),
            }
        };
        if first == GLOBAL_REQUEST {
            let want_reply = {
                let bytes = wire.enc_rx.bytes();
                let Some(p) = bytes.get(s..e) else {
                    fatal("encrypted payload range out of bounds");
                };
                parse_global_request(p)
            };
            wire.consume();
            if want_reply {
                wire.send(stack, &[REQUEST_FAILURE]);
            }
            return Event::Ignored;
        }
        let event = {
            let bytes = wire.enc_rx.bytes();
            let Some(p) = bytes.get(s..e) else {
                fatal("channel payload range out of bounds");
            };
            let Some(&msg) = p.first() else {
                fatal("empty channel payload");
            };
            match msg {
                ssh_wire::SSH_MSG_CHANNEL_SUCCESS => {
                    let channel = self.channel_number(p, ssh_wire::SSH_MSG_CHANNEL_SUCCESS);
                    // RFC4254 §5.4: the reply addresses *our* channel.
                    if channel != self.local {
                        self.wrong_channel("CHANNEL_SUCCESS", channel);
                    }
                    Event::Success
                }
                ssh_wire::SSH_MSG_CHANNEL_FAILURE => {
                    let channel = self.channel_number(p, ssh_wire::SSH_MSG_CHANNEL_FAILURE);
                    if channel != self.local {
                        self.wrong_channel("CHANNEL_FAILURE", channel);
                    }
                    Event::Failure
                }
                ssh_wire::SSH_MSG_CHANNEL_EOF => {
                    let channel = self.channel_number(p, ssh_wire::SSH_MSG_CHANNEL_EOF);
                    if channel != self.local {
                        self.wrong_channel("CHANNEL_EOF", channel);
                    }
                    Event::Eof
                }
                ssh_wire::SSH_MSG_CHANNEL_CLOSE => {
                    let channel = self.channel_number(p, ssh_wire::SSH_MSG_CHANNEL_CLOSE);
                    if channel != self.local {
                        self.wrong_channel("CHANNEL_CLOSE", channel);
                    }
                    Event::Closed
                }
                ssh_wire::SSH_MSG_CHANNEL_DATA => {
                    let (channel, data) = match ssh_wire::parse_channel_data(p) {
                        Ok(pair) => pair,
                        Err(err) => {
                            serial_println!("ssh: malformed CHANNEL_DATA: {err:?}");
                            crate::halt();
                        }
                    };
                    if channel != self.local {
                        self.wrong_channel("CHANNEL_DATA", channel);
                    }
                    let n = data.len();
                    stream.push(data);
                    Event::Data(n)
                }
                ssh_wire::SSH_MSG_CHANNEL_EXTENDED_DATA => {
                    let (channel, data) = match parse_channel_extended_data(p) {
                        Ok(pair) => pair,
                        Err(err) => {
                            serial_println!("ssh: malformed CHANNEL_EXTENDED_DATA: {err:?}");
                            crate::halt();
                        }
                    };
                    if channel != self.local {
                        self.wrong_channel("CHANNEL_EXTENDED_DATA", channel);
                    }
                    // stderr: the remote's own diagnostics (a refusal
                    // lands here) — print it sanitized and bounded.
                    let mut sbuf = [0u8; SANITIZE_CAP];
                    let text = sanitize(data, &mut sbuf);
                    serial_println!("ssh: stderr: {text}");
                    Event::Stderr
                }
                ssh_wire::SSH_MSG_CHANNEL_WINDOW_ADJUST => {
                    if p.len() != 9 {
                        fatal("malformed CHANNEL_WINDOW_ADJUST");
                    }
                    let channel = u32::from_be_bytes([p[1], p[2], p[3], p[4]]);
                    if channel != self.local {
                        self.wrong_channel("CHANNEL_WINDOW_ADJUST", channel);
                    }
                    let credit = u32::from_be_bytes([p[5], p[6], p[7], p[8]]);
                    self.window = match self.window.checked_add(credit) {
                        Some(window) => window,
                        None => fatal("channel window credit overflow"),
                    };
                    Event::Ignored
                }
                ssh_wire::SSH_MSG_CHANNEL_REQUEST => match ssh_wire::parse_channel_exit_status(p) {
                    Ok((channel, status)) if channel == self.local => {
                        self.exit_status = Some(status);
                        Event::ExitStatus(status)
                    }
                    Ok((channel, _)) => self.wrong_channel("exit-status", channel),
                    Err(_) => {
                        // Identify the request for the log (sanitized),
                        // then refuse: an uninterpreted channel request
                        // must never be silently dropped.
                        let mut sbuf = [0u8; SANITIZE_CAP];
                        let name = match ssh_wire::parse_channel_request(p) {
                            Ok(req) if req.recipient_channel == self.local => {
                                sanitize(req.request_type, &mut sbuf)
                            }
                            _ => "?",
                        };
                        serial_println!("ssh: unsupported channel request: {name}");
                        crate::halt();
                    }
                },
                other => {
                    serial_println!("ssh: unexpected message {other} on the session channel");
                    crate::halt();
                }
            }
        };
        wire.consume();
        event
    }

    /// `SSH_MSG_CHANNEL_SUCCESS`/`FAILURE`/`EOF`/`CLOSE`: the single
    /// channel number, through the crate's parser.
    fn channel_number(&self, payload: &[u8], expected: u8) -> u32 {
        match ssh_wire::parse_channel_number(payload, expected) {
            Ok(channel) => channel,
            Err(err) => {
                serial_println!("ssh: malformed channel message: {err:?}");
                crate::halt();
            }
        }
    }

    /// RFC4254 §5.3 half-close: tell the peer that no more data will
    /// arrive **on our side** of the channel. This is not optional
    /// politeness — the canonical git-over-SSH client (OpenSSH's `ssh`,
    /// when its local stdin hits EOF) sends it, and `git-receive-pack`
    /// behind a gateway that drains its stdin pipe takes the end of the
    /// input as the signal that the command section and pack are
    /// complete, which is when it finalizes and writes report-status.
    /// A client that keeps its half open can watch the remote close
    /// stdout with no report at all (`smoke-git-real` run #4:
    /// "the remote closed stdout before report-status").
    ///
    /// The message names the *recipient* — the server's channel id
    /// (`peer`) — exactly like `CHANNEL_DATA` and the `CHANNEL_CLOSE`
    /// answer below.
    pub(crate) fn send_eof(
        &mut self,
        stack: &mut Stack,
        wire: &mut AuthWire<'_, '_>,
    ) -> Result<(), &'static str> {
        let mut buf = [0u8; 16];
        let Some(n) =
            ssh_wire::channel_number_payload(ssh_wire::SSH_MSG_CHANNEL_EOF, self.peer, &mut buf)
        else {
            return Err("CHANNEL_EOF does not fit the buffer");
        };
        wire.send(stack, &buf[..n]);
        Ok(())
    }

    /// RFC4254 §5.1/§5.2 close handshake: answer the peer's
    /// `CHANNEL_CLOSE` with ours. The last `exit-status` (if any) is
    /// in [`Channel::exit_status`] for the caller to check.
    pub(crate) fn close(&mut self, stack: &mut Stack, wire: &mut AuthWire<'_, '_>) {
        let mut buf = [0u8; 16];
        let Some(n) =
            ssh_wire::channel_number_payload(ssh_wire::SSH_MSG_CHANNEL_CLOSE, self.peer, &mut buf)
        else {
            fatal("CHANNEL_CLOSE does not fit the buffer");
        };
        wire.send(stack, &buf[..n]);
    }

    /// The last `exit-status` the peer sent on this channel, if any.
    pub(crate) fn exit_status(&self) -> Option<u32> {
        self.exit_status
    }
}

/// `SSH_MSG_CHANNEL_EXTENDED_DATA` → `(channel, data)`. The data type
/// is checked (1 = stderr, RFC4254 §5.6); the payload grammar is
/// otherwise `channel ‖ uint32 type ‖ string`.
fn parse_channel_extended_data(payload: &[u8]) -> Result<(u32, &[u8]), ssh_wire::ChannelError> {
    const SSH_MSG_CHANNEL_EXTENDED_DATA: u8 = ssh_wire::SSH_MSG_CHANNEL_EXTENDED_DATA;
    if payload.len() < 13 || payload[0] != SSH_MSG_CHANNEL_EXTENDED_DATA {
        return Err(ssh_wire::ChannelError::WrongMessage);
    }
    let channel = u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]);
    let data_type = u32::from_be_bytes([payload[5], payload[6], payload[7], payload[8]]);
    if data_type != 1 {
        // Only stderr is defined for a session channel; anything else
        // (a code we do not understand) is refused, not guessed at.
        return Err(ssh_wire::ChannelError::WrongMessage);
    }
    let dlen = u32::from_be_bytes([payload[9], payload[10], payload[11], payload[12]]);
    let dlen = usize::try_from(dlen).map_err(|_| ssh_wire::ChannelError::Truncated)?;
    let start = 13usize;
    let end = start
        .checked_add(dlen)
        .ok_or(ssh_wire::ChannelError::Truncated)?;
    let data = payload
        .get(start..end)
        .ok_or(ssh_wire::ChannelError::Truncated)?;
    if end != payload.len() {
        return Err(ssh_wire::ChannelError::TrailingGarbage);
    }
    Ok((channel, data))
}

/// `SSH_MSG_GLOBAL_REQUEST` → `want_reply`, printing the request's
/// name sanitized (wire bytes; log-injection rules apply). The caller
/// has already consumed nothing yet: parse **then** consume, then
/// reply when owed. Nothing here acts on the request — this client
/// implements none of them, and `REQUEST_FAILURE` is the RFC's own
/// answer for that case.
fn parse_global_request(payload: &[u8]) -> bool {
    if payload.len() < 6 || payload.first() != Some(&GLOBAL_REQUEST) {
        fatal("malformed SSH_MSG_GLOBAL_REQUEST");
    }
    let nlen = u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]);
    let end = match usize::try_from(nlen)
        .ok()
        .and_then(|n| 5usize.checked_add(n))
    {
        Some(end) => end,
        None => fatal("global request name length overflow"),
    };
    let Some(&want_byte) = payload.get(end) else {
        fatal("global request has no want_reply flag");
    };
    let want_reply = match want_byte {
        0 => false,
        1 => true,
        _ => fatal("global request want_reply is not a boolean"),
    };
    let mut sbuf = [0u8; SANITIZE_CAP];
    let text = sanitize(payload.get(5..end).unwrap_or(&[]), &mut sbuf);
    serial_println!("ssh: global request: {text} (want_reply={want_reply})");
    want_reply
}

/// Print an ed25519 public blob and its SHA-256 fingerprint — the only
/// key material that ever reaches the log. `key_blob` is public by
/// construction (RFC4252 §7: the blob is sent on the wire in the clear
/// to every server).
pub(crate) fn print_public_key(prefix: &str, key_blob: &[u8]) {
    let mut hasher = Sha256::new();
    hasher.update(key_blob);
    let digest: [u8; 32] = hasher.finalize().into();
    let mut fp = [0u8; ssh_wire::FINGERPRINT_LEN];
    let n = match ssh_wire::write_fingerprint(&digest, &mut fp) {
        Some(n) => n,
        None => return, // unreachable: the buffer is the exact size
    };
    let text = core::str::from_utf8(&fp[..n]).unwrap_or("?");

    let mut b64 = [0u8; 96];
    let text64 = match ssh_wire::base64_encode(key_blob, true, &mut b64) {
        Some(m) => core::str::from_utf8(&b64[..m]).unwrap_or("?"),
        None => "?",
    };
    serial_println!("{prefix} ssh-ed25519 {text64} ({text})");
}

/// S3 (docs/git-ssh-deps.md §B.4): probe-then-sign `publickey` auth.
///
/// 1. derive the ed25519 key from the seed ([`AuthKey`]),
/// 2. send the RFC4252 §7 **probe** — `boolean FALSE`, no signature,
/// 3. `SSH_MSG_USERAUTH_PK_OK` → sign `session_id || probe` (the probe
///    bytes are exactly the signed request's prefix, boolean FALSE
///    included — RFC4252 §7) and send the signed request; then
///    `SUCCESS` (authenticated) or `FAILURE` (key registered nowhere),
/// 4. `SSH_MSG_USERAUTH_FAILURE` → the boot path's expected verdict:
///    the request encoding, blob shapes and framing were all accepted
///    by the server, the key is simply not authorized.
///
/// Nothing here halts on a *verdict* — only on a message that is not a
/// legal answer, a `PK_OK` for someone else's key, or an impossible
/// `SUCCESS` without a signature.
pub(super) fn publickey_step(
    stack: &mut Stack,
    wire: &mut AuthWire<'_, '_>,
    session_id: &[u8; 32],
    keys: &AuthKey,
) -> bool {
    // The seed never outlives this function: `SigningKey` keeps its
    // own copy of the scalar.
    let mut seed = match keys {
        AuthKey::Seed(seed) => *seed,
        AuthKey::Ephemeral => {
            let mut seed = [0u8; 32];
            for chunk in seed.chunks_mut(4) {
                chunk.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
            }
            seed
        }
    };
    let signing = SigningKey::from_bytes(&seed);
    // Best-effort scrub (see `AuthKey`'s docs for what is and is not
    // guaranteed); the `SigningKey` already holds its own copy.
    seed.fill(0);

    let public = signing.verifying_key().to_bytes();
    let mut key_blob = [0u8; ssh_wire::ED25519_KEY_BLOB_LEN];
    let blob_len = match ssh_wire::ed25519_key_blob(&public, &mut key_blob) {
        Some(n) => n,
        None => fatal("public key blob does not fit its buffer"),
    };
    print_public_key("ssh: publickey", &key_blob[..blob_len]);

    // 1. The probe: "would this key be acceptable?" — the bytes the
    //    signed request will sign, minus the session-id prefix.
    let mut probe = [0u8; 256];
    let probe_len = match ssh_wire::userauth_publickey_payload(
        ssh_wire::AUTH_USER,
        &key_blob[..blob_len],
        None,
        &mut probe,
    ) {
        Some(n) => n,
        None => fatal("USERAUTH_REQUEST/publickey probe does not fit"),
    };
    wire.send(stack, &probe[..probe_len]);

    let (s, e) = wire.recv_answer(stack);
    let wants_signature = {
        let bytes = wire.bytes();
        let Some(p) = bytes.get(s..e) else {
            fatal("encrypted payload range out of bounds");
        };
        let Some(&msg) = p.first() else {
            fatal("empty encrypted payload");
        };
        match msg {
            ssh_wire::SSH_MSG_USERAUTH_PK_OK => {
                let ok = match ssh_wire::parse_userauth_pk_ok(p) {
                    Ok(ok) => ok,
                    Err(err) => {
                        serial_println!("ssh: malformed USERAUTH_PK_OK: {err:?}");
                        crate::halt();
                    }
                };
                if ok.key_blob != key_blob.get(..blob_len).unwrap_or(&[]) {
                    // The server answered about a key we did not send:
                    // refuse to sign anything for it.
                    fatal("USERAUTH_PK_OK echoes a different public key");
                }
                serial_println!("ssh: server accepts the public key (PK_OK), signing");
                true
            }
            ssh_wire::SSH_MSG_USERAUTH_FAILURE => {
                match ssh_wire::parse_userauth_failure(p) {
                    Ok(f) => {
                        if f.partial_success {
                            fatal("publickey probe returned partial_success");
                        }
                        let mut mbuf = [0u8; SANITIZE_CAP];
                        let methods = sanitize(f.methods, &mut mbuf);
                        serial_println!("ssh: auth methods offered: {methods}");
                    }
                    Err(err) => {
                        serial_println!("ssh: malformed USERAUTH_FAILURE: {err:?}");
                        crate::halt();
                    }
                }
                false
            }
            ssh_wire::SSH_MSG_USERAUTH_SUCCESS => {
                fatal("publickey probe succeeded without a signature (impossible)")
            }
            other => {
                serial_println!("ssh: unexpected message {other} during publickey auth");
                crate::halt();
            }
        }
    };
    wire.consume();

    if !wants_signature {
        // The expected boot outcome: the encoding was accepted, the key
        // is not registered on any account. Not an error — and not a
        // marker (the chain stays at 29; see docs/git-ssh-deps.md
        // §B.4 row S3).
        serial_println!("ssh: publickey refused (key not registered on the account)");
        return false;
    }

    // 2. The signed request: ed25519 over `string session_id || request`
    //    (RFC4252 §7 — the session id is a length-prefixed `string`,
    //    RFC4251 §5) where `request` is the signed form (boolean TRUE)
    //    with its signature field omitted. Signing the probe
    //    (boolean FALSE) is *not* what the RFC specifies and no server
    //    accepts it; `userauth_signed_prefix` builds the exact bytes.
    let mut prefix = [0u8; 256];
    let prefix_len = match ssh_wire::userauth_signed_prefix(
        ssh_wire::AUTH_USER,
        &key_blob[..blob_len],
        &mut prefix,
    ) {
        Some(n) => n,
        None => fatal("signed-request prefix does not fit"),
    };
    let mut signed = [0u8; 256];
    let signed_len =
        match ssh_wire::userauth_signed_data(session_id, &prefix[..prefix_len], &mut signed) {
            Some(n) => n,
            None => fatal("signed-data buffer is too small"),
        };
    let signature = signing.sign(&signed[..signed_len]);
    let mut sig_blob = [0u8; ssh_wire::ED25519_SIG_BLOB_LEN];
    let sig_len = match ssh_wire::ed25519_signature_blob(&signature.to_bytes(), &mut sig_blob) {
        Some(n) => n,
        None => fatal("signature blob does not fit its buffer"),
    };
    let mut request = [0u8; 512];
    let request_len = match ssh_wire::userauth_publickey_payload(
        ssh_wire::AUTH_USER,
        &key_blob[..blob_len],
        Some(&sig_blob[..sig_len]),
        &mut request,
    ) {
        Some(n) => n,
        None => fatal("signed USERAUTH_REQUEST does not fit"),
    };
    wire.send(stack, &request[..request_len]);

    let (s, e) = wire.recv_answer(stack);
    let mut ok = false;
    {
        let bytes = wire.bytes();
        let Some(p) = bytes.get(s..e) else {
            fatal("encrypted payload range out of bounds");
        };
        let Some(&msg) = p.first() else {
            fatal("empty encrypted payload");
        };
        match msg {
            ssh_wire::SSH_MSG_USERAUTH_SUCCESS => {
                if let Err(err) = ssh_wire::parse_userauth_success(p) {
                    serial_println!("ssh: malformed USERAUTH_SUCCESS: {err:?}");
                    crate::halt();
                }
                serial_println!("ssh: authenticated with publickey (ssh-ed25519)");
                ok = true;
            }
            ssh_wire::SSH_MSG_USERAUTH_FAILURE => {
                // A registered-but-unauthorized key, or GitHub's
                // attempt limit: the crypto path is correct either way.
                match ssh_wire::parse_userauth_failure(p) {
                    Ok(f) => {
                        if f.partial_success {
                            fatal("signed publickey request returned partial_success");
                        }
                        let mut mbuf = [0u8; SANITIZE_CAP];
                        let methods = sanitize(f.methods, &mut mbuf);
                        serial_println!("ssh: auth methods offered: {methods}");
                    }
                    Err(err) => {
                        serial_println!("ssh: malformed USERAUTH_FAILURE: {err:?}");
                        crate::halt();
                    }
                }
                serial_println!("ssh: signed publickey request refused");
            }
            other => {
                serial_println!("ssh: unexpected message {other} after the signed request");
                crate::halt();
            }
        }
    }
    wire.consume();
    ok
}

/// S5b (docs/git-ssh-deps.md §B.4 row S5): the harness' `exec` leg.
/// Open a `session` channel, send `exec <command>`, collect the
/// returned channel data (bounded), read `exit-status` and the close,
/// then print the output and the `SSHD_EXEC_OK` marker **only when**
/// the expected token came back with status 0. Any other shape is
/// fail-closed (`FATAL`) — this leg exists to prove bytes crossed the
/// channel, not to be lenient about what crossed it.
///
/// The channel mechanics live in [`Channel`]/[`Stream`] (shared with
/// the G7 push, [`crate::git_ssh`]): this function is only the
/// verdicts specific to the echo proof.
pub(super) fn exec_step(stack: &mut Stack, wire: &mut AuthWire<'_, '_>, command: &[u8]) {
    const WINDOW: u32 = 64 * 1024;
    const MAX_PACKET: u32 = 32 * 1024;
    const OUT_CAP: usize = 1024;

    let mut out = [0u8; OUT_CAP];
    let mut stream = Stream::new(&mut out);
    let mut channel = Channel::open(stack, wire, WINDOW, MAX_PACKET);
    if let Err(e) = channel.exec(stack, wire, command) {
        fatal(e);
    }

    loop {
        let closed = match channel.recv(stack, wire, &mut stream) {
            Event::Success => {
                serial_println!("ssh: exec request accepted");
                false
            }
            Event::Failure => fatal("server refused the exec request"),
            Event::Closed => true,
            // Data/EOF/exit-status/ignored messages need no verdict
            // here (the exit-status is recorded on the channel);
            // stderr was already printed sanitized inside `recv`.
            Event::Data(_) | Event::Eof | Event::Stderr | Event::Ignored | Event::ExitStatus(_) => {
                false
            }
        };
        if closed {
            // RFC4254 §5.3: answer the peer's close with ours.
            channel.close(stack, wire);
            break;
        }
    }

    let mut sbuf = [0u8; SANITIZE_CAP];
    let text = sanitize(stream.bytes(), &mut sbuf);
    serial_println!("ssh: exec output: {text}");
    match channel.exit_status() {
        Some(0) => {}
        Some(status) => {
            serial_println!("ssh: exec exit-status {status}");
            crate::halt();
        }
        None => fatal("exec closed without an exit-status"),
    }
    if !stream
        .bytes()
        .windows(b"SSHD_EXEC_OK".len())
        .any(|w| w == b"SSHD_EXEC_OK")
    {
        fatal("exec output does not contain SSHD_EXEC_OK");
    }
    // machine-checked by `cargo xtask smoke-ssh`
    serial_println!("SSHD_EXEC_OK");
}
