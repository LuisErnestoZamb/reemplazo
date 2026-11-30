//! Shared SSH transport: bounded TCP I/O, key derivation, cipher directions,
//! plaintext/encrypted packet framing, and RFC8308 extension handling.

use super::SANITIZE_CAP;
use crate::clock;
use crate::netstack::{OP_DEADLINE_MS, Stack};
use aes::cipher::{KeyIvInit, StreamCipher};
use aes::{Aes128, Aes256};
use ctr::Ctr128BE;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use ssh_wire::PacketProtector;

pub(super) fn fatal(msg: &str) -> ! {
    serial_println!("FATAL: ssh: {msg}");
    crate::halt()
}

/// Copy `bytes` into `buf` as printable ASCII, returning the str —
/// raw wire bytes never reach the serial log (or the VGA mirror).
pub(crate) fn sanitize<'a>(bytes: &[u8], buf: &'a mut [u8]) -> &'a str {
    let n = bytes.len().min(buf.len());
    for (slot, &b) in buf[..n].iter_mut().zip(&bytes[..n]) {
        *slot = if b.is_ascii_graphic() || b == b' ' {
            b
        } else {
            b'?'
        };
    }
    // ASCII by construction → valid UTF-8; `unwrap_or` is fail-closed
    // anyway (a `?`-only string can never fail this).
    core::str::from_utf8(&buf[..n]).unwrap_or("?")
}

/// A negotiated choice for the log: every field is checked by
/// `ssh_wire::check_must_have` before printing, but stay defensive.
pub(super) fn choice_bytes(choice: Option<&'static str>) -> &'static [u8] {
    match choice {
        Some(name) => name.as_bytes(),
        None => b"(none)",
    }
}

/// What one bounded read attempt saw.
pub(crate) enum Chunk {
    /// `n` bytes copied into the caller's destination.
    Ready(usize),
    /// The peer closed (FIN with nothing queued) or reset — the
    /// caller was waiting for data that will never come.
    Closed,
    /// Nothing ready this poll — the caller checks its deadline.
    Idle,
}

/// One stack poll + whatever the socket has ready for `dst`. Every
/// network wait in this module goes through it, so every wait is
/// bounded by a deadline check in the caller's loop.
pub(crate) fn recv_ready(stack: &mut Stack, handle: SocketHandle, dst: &mut [u8]) -> Chunk {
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
            .recv_slice(dst)
            .unwrap_or(0);
        Chunk::Ready(n)
    } else if closed || (!may_recv && queued == 0) {
        Chunk::Closed
    } else {
        Chunk::Idle
    }
}

/// Send every byte of `data`, or `fatal` — the same bounded send loop
/// as `netstack::plain_get_smoke`.
pub(super) fn send_all(stack: &mut Stack, handle: SocketHandle, data: &[u8]) {
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    let mut sent = 0usize;
    while sent < data.len() {
        stack.poll();
        match stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .send_slice(&data[sent..])
        {
            Ok(n) => sent += n,
            Err(_) => fatal("tcp send rejected (connection lost)"),
        }
        if clock::now_ms() > deadline {
            fatal("tcp send timeout");
        }
    }
}

/// Random padding for outgoing packets, drawn from the kernel CSPRNG
/// (RFC4253 §6: padding "SHOULD be random" — a hard requirement once
/// it rides inside the ciphertext). S1's KEXINIT encoder still
/// zero-fills: that packet is plaintext and carries no secrets.
pub(crate) fn fill_random(buf: &mut [u8]) {
    for chunk in buf.chunks_mut(4) {
        let word = crate::entropy::boot_entropy().to_le_bytes();
        chunk.copy_from_slice(&word[..chunk.len()]);
    }
}

/// Feed `bytes` into the exchange hash as an RFC4251 `string`
/// (uint32 length prefix + bytes). The impossible length overflow is
/// fail-closed — never an unwrap.
pub(crate) fn hash_string(hasher: &mut Sha256, bytes: &[u8]) {
    let Ok(n) = u32::try_from(bytes.len()) else {
        fatal("string too long for the exchange hash");
    };
    hasher.update(n.to_be_bytes());
    hasher.update(bytes);
}

/// One negotiated cipher direction as AES-CTR: the keystream object
/// (continuous across packets — RFC4253 §6.3 says IVs pass from one
/// packet to the next, so it is never re-created per packet) plus the
/// HMAC-SHA256 key. `aes128-ctr` and `aes256-ctr` are both negotiable
/// (§B.3), hence the two arms.
pub(crate) enum AesCtr {
    C128(Ctr128BE<Aes128>),
    C256(Ctr128BE<Aes256>),
}

impl AesCtr {
    fn new(key: &[u8], iv: &[u8]) -> Option<Self> {
        match key.len() {
            16 => Ctr128BE::<Aes128>::new_from_slices(key, iv)
                .ok()
                .map(Self::C128),
            32 => Ctr128BE::<Aes256>::new_from_slices(key, iv)
                .ok()
                .map(Self::C256),
            _ => None,
        }
    }

    fn apply(&mut self, buf: &mut [u8]) {
        match self {
            Self::C128(c) => c.apply_keystream(buf),
            Self::C256(c) => c.apply_keystream(buf),
        }
    }
}

/// One direction's live keys (RFC4253 §7.2 output + §6.4 MAC).
pub(crate) struct Direction {
    ctr: AesCtr,
    mac_key: [u8; 32],
}

/// Build a [`Direction`] from its derived key/IV, or `fatal` — every
/// length here comes from our own KDF, so a rejection is a bug, not a
/// wire condition, but it still halts instead of unwrapping.
pub(crate) fn direction(key: &[u8], iv: &[u8], mac_key: [u8; 32]) -> Direction {
    let ctr = match AesCtr::new(key, iv) {
        Some(ctr) => ctr,
        None => fatal("AES-CTR rejected the derived key/IV length"),
    };
    Direction { ctr, mac_key }
}

impl PacketProtector for Direction {
    fn block_size(&self) -> usize {
        ssh_wire::ENC_BLOCK
    }

    fn open(&mut self, buf: &mut [u8]) {
        self.ctr.apply(buf);
    }

    fn seal(&mut self, buf: &mut [u8]) {
        self.ctr.apply(buf);
    }

    fn tag(&mut self, seq: u32, packet: &[u8]) -> [u8; ssh_wire::TAG_LEN] {
        // RFC4253 §6.4: MAC(key, sequence_number || unencrypted_packet).
        let mut mac = match Hmac::<Sha256>::new_from_slice(&self.mac_key) {
            Ok(mac) => mac,
            Err(_) => fatal("HMAC-SHA256 rejected the derived MAC key"),
        };
        mac.update(&seq.to_be_bytes());
        mac.update(packet);
        mac.finalize().into_bytes().into()
    }
}

/// Every key material byte from one key exchange, plus the negotiated
/// per-direction cipher-key lengths (`aes128-ctr` = 16,
/// `aes256-ctr` = 32; IVs are always the 16-byte AES block, MAC keys
/// always the 32-byte HMAC-SHA256 output).
pub(crate) struct Derived {
    pub(crate) iv_c2s: [u8; 16],
    pub(crate) iv_s2c: [u8; 16],
    pub(crate) key_c2s: [u8; 32],
    pub(crate) key_s2c: [u8; 32],
    pub(crate) mac_c2s: [u8; 32],
    pub(crate) mac_s2c: [u8; 32],
    pub(crate) key_len_c2s: usize,
    pub(crate) key_len_s2c: usize,
}

/// RFC4253 §7.2 with `HASH = SHA-256`, fed to the audited `sha2`
/// crate — the glue (mpint(K) || H || X || session_id chaining) is
/// `ssh_wire::kdf`, tested against a known-answer vector on the host.
pub(super) fn kdf_or_fatal(letter: u8, k: &[u8], h: &[u8], out: &mut [u8]) {
    let hash = |data: &[u8]| -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(data);
        hasher.finalize().into()
    };
    if let Err(e) = ssh_wire::kdf(hash, k, h, letter, h, out) {
        serial_println!("ssh: key derivation refused: {e:?}");
        crate::halt();
    }
}

/// The same derivation without the client's halt policy, so the
/// server (which drops a connection instead of dying) can share it.
/// A refusal here can only be a bug on our side — every input comes
/// from our own KDF call sites.
pub(crate) fn kdf_checked(
    letter: u8,
    k: &[u8],
    h: &[u8],
    out: &mut [u8],
) -> Result<(), ssh_wire::KdfError> {
    let hash = |data: &[u8]| -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(data);
        hasher.finalize().into()
    };
    ssh_wire::kdf(hash, k, h, letter, h, out)
}

/// Wait for the next **plaintext** (pre-`NEWKEYS`) packet; returns the
/// payload's range in `rx` and the packet's total wire length. The
/// caller parses inside the borrow, then calls [`consume_plain`].
/// Every read is deadline-bounded and split-tolerant (smoltcp hands
/// over whatever is ready).
pub(super) fn recv_plain(
    stack: &mut Stack,
    handle: SocketHandle,
    rx: &mut [u8],
    got: &mut usize,
    block: usize,
) -> (usize, usize, usize) {
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    loop {
        match ssh_wire::decode_packet_block(&rx[..*got], block) {
            ssh_wire::PacketStep::Done { consumed, payload } => {
                // The packet always sits at the buffer front: every
                // consume shifts the remainder down (payload follows
                // the 4-byte length + padding_length byte).
                return (5, 5 + payload.len(), consumed);
            }
            ssh_wire::PacketStep::Incomplete => {
                if *got >= rx.len() {
                    fatal("server packet exceeds the receive buffer");
                }
            }
            ssh_wire::PacketStep::Failed(e) => {
                serial_println!("ssh: bad server packet: {e:?}");
                crate::halt();
            }
        }
        if clock::now_ms() > deadline {
            fatal("timeout waiting for a server packet");
        }
        match recv_ready(stack, handle, &mut rx[*got..]) {
            Chunk::Ready(n) => *got += n,
            Chunk::Closed => fatal("connection closed while waiting for a server packet"),
            Chunk::Idle => {}
        }
    }
}

/// Drop the plaintext packet [`recv_plain`] just returned.
pub(super) fn consume_plain(rx: &mut [u8], got: &mut usize, consumed: usize) {
    rx.copy_within(consumed..*got, 0);
    *got -= consumed;
}

/// Wait for the next **encrypted** packet: decrypts up to the
/// ciphertext boundary as bytes arrive, verifies the MAC over the
/// plaintext with `seq`, and returns the payload's range in
/// `enc_rx.bytes()` — read it, then call `enc_rx.consume()`. Refusals
/// are fail-closed (`FATAL: ssh: …` + halt): a bad MAC, a hostile
/// declared length, a full buffer, a timeout.
pub(super) fn recv_enc(
    stack: &mut Stack,
    handle: SocketHandle,
    enc_rx: &mut ssh_wire::EncryptedRx<'_>,
    dir: &mut Direction,
    seq: u32,
) -> (usize, usize) {
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    loop {
        match enc_rx.next(dir, seq) {
            Ok(Some(range)) => return range,
            Ok(None) => {}
            Err(ssh_wire::OpenError::Packet(e)) => {
                serial_println!("ssh: bad encrypted packet: {e:?}");
                crate::halt();
            }
            Err(ssh_wire::OpenError::MacMismatch) => {
                fatal("encrypted packet MAC verification failed")
            }
            Err(ssh_wire::OpenError::Full) | Err(ssh_wire::OpenError::TooLarge) => {
                fatal("encrypted packet exceeds the receive buffer")
            }
        }
        if clock::now_ms() > deadline {
            fatal("timeout waiting for an encrypted packet");
        }
        // Read more into the free space — the borrow of `enc_rx`
        // ends with this statement, before `commit` takes it again.
        let n = match enc_rx.spare() {
            Ok(space) => match recv_ready(stack, handle, space) {
                Chunk::Ready(n) => Some(n),
                Chunk::Closed => fatal("connection closed while waiting for an encrypted packet"),
                Chunk::Idle => None,
            },
            Err(_) => fatal("receive buffer full before the packet completed"),
        };
        if let Some(n) = n {
            enc_rx.commit(n);
        }
    }
}

/// Frame `payload` (random padding) for the plaintext phase and send
/// it — `SSH_MSG_KEXDH_INIT`, `SSH_MSG_NEWKEYS`.
pub(super) fn send_plain(stack: &mut Stack, handle: SocketHandle, payload: &[u8], block: usize) {
    let mut buf = [0u8; 512];
    let Some(n) = ssh_wire::encode_packet(payload, block, fill_random, &mut buf) else {
        fatal("outgoing packet does not fit the transmit buffer");
    };
    send_all(stack, handle, &buf[..n]);
}

/// Seal `payload` for the encrypted phase (frame → MAC the plaintext
/// with `seq` → AES-CTR → append the tag) and send it.
pub(super) fn send_sealed(
    stack: &mut Stack,
    handle: SocketHandle,
    payload: &[u8],
    dir: &mut Direction,
    seq: u32,
) {
    let mut buf = [0u8; 512];
    let Some(n) = ssh_wire::seal_packet(payload, fill_random, dir, seq, &mut buf) else {
        fatal("sealed outgoing packet does not fit the transmit buffer");
    };
    send_all(stack, handle, &buf[..n]);
}

/// Parse and record an `SSH_MSG_EXT_INFO` (RFC8308): `server-sig-algs`
/// is printed sanitized (values are wire bytes — log-injection rules
/// apply); other extensions are counted, never logged raw. The count
/// and every string are bounded by `ssh-wire`'s parser.
pub(super) fn handle_ext_info(payload: &[u8]) {
    let mut info = match ssh_wire::parse_ext_info(payload) {
        Ok(info) => info,
        Err(e) => {
            serial_println!("ssh: malformed EXT_INFO: {e:?}");
            crate::halt();
        }
    };
    let mut buf = [0u8; SANITIZE_CAP];
    loop {
        match info.next_entry() {
            Ok(Some((name, value))) => {
                if name == b"server-sig-algs" {
                    // Sanitize before the macro: serial macros
                    // evaluate their arguments twice.
                    let v = sanitize(value, &mut buf);
                    serial_println!("ssh: ext-info server-sig-algs: {v}");
                }
            }
            Ok(None) => break,
            Err(e) => {
                serial_println!("ssh: malformed EXT_INFO entry: {e:?}");
                crate::halt();
            }
        }
    }
    if let Err(e) = info.finish() {
        serial_println!("ssh: malformed EXT_INFO trailer: {e:?}");
        crate::halt();
    }
}
