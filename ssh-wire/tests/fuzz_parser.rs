//! Deterministic, seeded fuzz-style host tests for `ssh-wire`'s parsers
//! (D-57: no network-facing parser lands without its fuzz target).
//!
//! No external fuzz dependency: a xorshift64* PRNG drives a fixed number of
//! inputs per parser, half pure noise and half mutations of a well-formed
//! seed built by the crate's own encoders, so the loops reach past the first
//! length check instead of dying on it. The invariant under test is the one
//! that matters in ring 0: **never panics** on any byte slice. A panic here
//! is a remote denial of service on the target, so this test is the
//! panic-scan made executable.
//!
//! Every input is deterministic from its seed constant. On failure the
//! helper prints the seed, the iteration number and the exact bytes, so one
//! line reproduces the crash.

use ssh_wire::{
    BANNER_MAX, BLOCK_SIZE, BannerStep, ED25519_KEY_LEN, EXEC_COMMAND_MAX, EXT_INFO_MAX,
    MAX_PACKET_LENGTH, MIN_PADDING, PacketStep, SSH_MSG_CHANNEL_EOF, base64_decode, base64_encode,
    channel_data_payload, channel_exit_status_payload, channel_number_payload,
    channel_open_session_payload, channel_request_exec_payload, decode_banner, decode_packet,
    decode_packet_block, ed25519_key_blob, kexdh_init_payload, packet_total, parse_authorized_key,
    parse_channel_data, parse_channel_exit_status, parse_channel_number, parse_channel_open,
    parse_channel_open_confirmation, parse_channel_request, parse_ed25519_key_blob,
    parse_ed25519_signature_blob, parse_ext_info, parse_kexdh_init, parse_kexdh_reply,
    parse_kexinit, parse_seed_hex, parse_service_accept, parse_service_request,
    parse_userauth_banner, parse_userauth_failure, parse_userauth_pk_ok, parse_userauth_request,
    parse_userauth_success, service_accept_payload, service_request_payload,
    userauth_banner_payload, userauth_failure_payload, userauth_none_payload,
    userauth_pk_ok_payload, userauth_publickey_payload,
};

// ---------------------------------------------------------------------------
// The deterministic PRNG and the panic-capturing runner
// ---------------------------------------------------------------------------

/// xorshift64* — tiny, deterministic and reproducible from one `u64` seed.
/// Not cryptographic: this only has to spread bytes around.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        // A zero state is a fixed point of xorshift: substitute the golden
        // ratio-derived constant so no seed can freeze the generator.
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }

    fn below(&mut self, n: usize) -> usize {
        debug_assert!(n > 0);
        (self.next_u64() % n as u64) as usize
    }

    fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            *b = self.byte();
        }
    }
}

/// Run one parser call under `catch_unwind`; a panic is re-raised with the
/// seed, the iteration and the exact input so the failure reproduces.
fn catch<T>(seed: u64, iteration: usize, input: &[u8], f: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| String::from("<non-string panic payload>"));
            panic!(
                "parser panicked: seed={seed:#018x} iteration={iteration} input={} panic={message}",
                hex(input)
            );
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&std::format!("{b:02x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// Input generators
// ---------------------------------------------------------------------------

/// Pure noise of a random length up to `max`.
fn noise(rng: &mut Rng, max: usize) -> Vec<u8> {
    let len = rng.below(max + 1);
    let mut v = vec![0u8; len];
    rng.fill(&mut v);
    v
}

/// A well-formed seed hit with a few random edits (flip, insert, delete,
/// truncate, extend) so the parser walks past its first structural check.
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut v = seed.to_vec();
    for _ in 0..1 + rng.below(4) {
        match rng.below(5) {
            0 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] = rng.byte();
            }
            1 => {
                let i = rng.below(v.len() + 1);
                v.insert(i, rng.byte());
            }
            2 if !v.is_empty() => {
                let i = rng.below(v.len());
                v.remove(i);
            }
            3 if !v.is_empty() => {
                let n = rng.below(v.len());
                v.truncate(n);
            }
            _ => {
                for _ in 0..rng.below(64) {
                    v.push(rng.byte());
                }
            }
        }
    }
    v
}

/// A legal unencrypted packet framing `payload`.
fn framed(payload: &[u8], pad: usize) -> Vec<u8> {
    let packet_length = 1 + payload.len() + pad;
    let mut v = Vec::new();
    v.extend_from_slice(&(packet_length as u32).to_be_bytes());
    v.push(pad as u8);
    v.extend_from_slice(payload);
    v.extend(std::iter::repeat_n(0xAAu8, pad));
    v
}

/// One KEXINIT payload with all ten lists filled legally.
fn kexinit_payload() -> Vec<u8> {
    let lists: [&[u8]; 10] = [
        b"curve25519-sha256,ext-info-c",
        b"ssh-ed25519",
        b"aes128-ctr,aes256-ctr",
        b"aes128-ctr,aes256-ctr",
        b"hmac-sha2-256",
        b"hmac-sha2-256",
        b"none",
        b"none",
        b"",
        b"",
    ];
    let mut v = vec![ssh_wire::SSH_MSG_KEXINIT];
    v.extend_from_slice(&[0x42; 16]);
    for list in lists {
        v.extend_from_slice(&(list.len() as u32).to_be_bytes());
        v.extend_from_slice(list);
    }
    v.push(0);
    v.extend_from_slice(&0u32.to_be_bytes());
    v
}

/// `string alg || string body` (the key/signature blob shape).
fn ed_blob(alg: &[u8], body: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&(alg.len() as u32).to_be_bytes());
    v.extend_from_slice(alg);
    v.extend_from_slice(&(body.len() as u32).to_be_bytes());
    v.extend_from_slice(body);
    v
}

/// A legal `SSH_MSG_KEXDH_REPLY` payload.
fn kexdh_reply_payload() -> Vec<u8> {
    let mut v = vec![ssh_wire::SSH_MSG_KEXDH_REPLY];
    for field in [
        ed_blob(b"ssh-ed25519", &[0x11; 32]),
        [0x22; 32].to_vec(),
        ed_blob(b"ssh-ed25519", &[0x33; 64]),
    ] {
        v.extend_from_slice(&(field.len() as u32).to_be_bytes());
        v.extend_from_slice(&field);
    }
    v
}

// ---------------------------------------------------------------------------
// The identification banner (RFC4253 §4.2)
// ---------------------------------------------------------------------------

const BANNER_SEEDS: &[&[u8]] = &[
    b"SSH-2.0-OpenSSH_9.6\r\n",
    b"SSH-1.99-legacy_1.0\r\n",
    b"SSH-2.0-reemplazo_0.1 Debian comment\r\n",
    b"SSH-2.0-",
    b"\r\n",
    b"SSH-2.0-x\r",
];

#[test]
fn fuzz_banner_never_panics() {
    const SEED: u64 = 0x5EED_0001_0000_0001;
    let mut rng = Rng::new(SEED);
    for iteration in 0..20_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 300)
        } else {
            let index = rng.below(BANNER_SEEDS.len());
            mutate(&mut rng, BANNER_SEEDS[index])
        };
        catch(SEED, iteration, &input, || match decode_banner(&input) {
            BannerStep::Done { consumed, ident } => {
                // The bound is structural: CRLF included, within BANNER_MAX.
                assert!(consumed <= BANNER_MAX, "consumed {consumed}");
                assert_eq!(ident.len() + 2, consumed);
                assert_eq!(&input[..ident.len()], ident);
                assert!(
                    ident.starts_with(b"SSH-2.0-") || ident.starts_with(b"SSH-1.99-"),
                    "accepted a foreign prefix"
                );
                // Only printable US-ASCII can survive validation.
                assert!(ident.iter().all(|&b| (0x20..=0x7E).contains(&b)));
                // A Done line is only ever complete: one byte short must not
                // also parse as Done.
                assert!(!matches!(
                    decode_banner(&input[..consumed - 1]),
                    BannerStep::Done { .. }
                ));
            }
            BannerStep::Incomplete => {
                // Incomplete means no CRLF was seen inside the window.
                assert!(input.len() < BANNER_MAX);
            }
            BannerStep::Failed(_) => {}
        });
    }
}

// ---------------------------------------------------------------------------
// Binary packet framing (RFC4253 §6) — D-57's length-trust target
// ---------------------------------------------------------------------------

/// Declared `packet_length` values around every decision boundary.
const DECLARED_LENGTHS: [u32; 15] = [
    0,
    1,
    4,
    5,
    6,
    7,
    8,
    12,
    13,
    34_996,
    34_999,
    35_000,
    35_001,
    40_004,
    u32::MAX,
];

fn packet_input(rng: &mut Rng) -> Vec<u8> {
    match rng.below(3) {
        0 => {
            // Header-focused: a boundary (or random) declared length, a
            // random padding byte and a random body.
            let declared = if rng.below(2) == 0 {
                DECLARED_LENGTHS[rng.below(DECLARED_LENGTHS.len())]
            } else {
                rng.next_u64() as u32
            };
            let body = rng.below(80);
            let mut v = Vec::with_capacity(5 + body);
            v.extend_from_slice(&declared.to_be_bytes());
            v.push(rng.byte());
            for _ in 0..body {
                v.push(rng.byte());
            }
            v
        }
        1 => mutate(rng, &framed(b"hello", 6)),
        _ => noise(rng, 200),
    }
}

#[test]
fn fuzz_packet_never_panics_and_trusts_no_declared_length() {
    const SEED: u64 = 0x5EED_0002_0000_0002;
    let mut rng = Rng::new(SEED);
    for iteration in 0..20_000 {
        let input = packet_input(&mut rng);
        catch(SEED, iteration, &input, || {
            match decode_packet(&input) {
                PacketStep::Done { consumed, payload } => {
                    let declared =
                        u32::from_be_bytes(input[..4].try_into().expect("4 header bytes"));
                    assert_eq!(consumed, 4 + declared as usize);
                    assert_eq!(consumed % BLOCK_SIZE, 0);
                    assert!(declared as usize <= MAX_PACKET_LENGTH as usize);
                    let padding = usize::from(input[4]);
                    assert!(padding >= MIN_PADDING);
                    assert_eq!(payload.len(), consumed - 4 - 1 - padding);
                    assert!(!payload.is_empty());
                    assert_eq!(payload, &input[5..5 + payload.len()]);
                }
                PacketStep::Incomplete => {}
                PacketStep::Failed(_) => {}
            }
            // The block-size generalisation: any block, including the
            // degenerate zero, is total and Done stays aligned.
            let block = [0usize, 1, 3, 8, 16, 32, 64][rng.below(7)];
            match decode_packet_block(&input, block) {
                PacketStep::Done { consumed, payload } => {
                    assert!(block != 0);
                    assert_eq!(consumed % block, 0);
                    assert!(!payload.is_empty());
                }
                PacketStep::Incomplete | PacketStep::Failed(_) => {}
            }
            // The header-only length probe: bounded before any body wait.
            let head = &input[..input.len().min(8)];
            match packet_total(head, block) {
                Ok(Some(total)) => {
                    assert!(block != 0);
                    assert_eq!(total % block, 0);
                    assert!((9..=4 + MAX_PACKET_LENGTH as usize).contains(&total));
                    let declared =
                        u32::from_be_bytes(head[..4].try_into().expect("4 header bytes"));
                    assert_eq!(total, 4 + declared as usize);
                }
                Ok(None) => assert!(head.len() < 4),
                Err(_) => {}
            }
        });
    }
}

// ---------------------------------------------------------------------------
// User-auth messages (RFC4252): failure, banner, PK_OK, success, request
// ---------------------------------------------------------------------------

#[test]
fn fuzz_userauth_failure_never_panics() {
    const SEED: u64 = 0x5EED_0003_0000_0003;
    let mut rng = Rng::new(SEED);
    let mut encoded = [0u8; 64];
    let n = userauth_failure_payload(b"publickey,password", false, &mut encoded).expect("fits");
    let seed = encoded[..n].to_vec();
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 120)
        } else {
            mutate(&mut rng, &seed)
        };
        catch(SEED, iteration, &input, || {
            if let Ok(failure) = parse_userauth_failure(&input) {
                // The boolean is the payload's last byte (all fields consumed).
                assert_eq!(
                    failure.partial_success,
                    input.last() == Some(&1),
                    "partial_success must be the trailing boolean"
                );
                // An accepted name-list is non-empty names of RFC4251 chars.
                assert!(!failure.methods.is_empty());
                assert!(!failure.methods.starts_with(b","));
                assert!(!failure.methods.ends_with(b","));
                assert!(!failure.methods.windows(2).any(|w| w == b",,"));
                assert!(failure.methods.iter().all(|&b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'@' | b',')
                }));
            }
        });
    }
}

#[test]
fn fuzz_userauth_banner_never_panics() {
    const SEED: u64 = 0x5EED_0004_0000_0004;
    let mut rng = Rng::new(SEED);
    let mut out = [0u8; 64];
    let n = userauth_banner_payload(b"welcome", &mut out).expect("fits");
    let seed = out[..n].to_vec();
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 120)
        } else {
            mutate(&mut rng, &seed)
        };
        catch(SEED, iteration, &input, || {
            if let Ok(banner) = parse_userauth_banner(&input) {
                // Both fields are slices of the caller's payload.
                let start = input.as_ptr() as usize;
                for field in [banner.message, banner.language] {
                    let at = field.as_ptr() as usize;
                    assert!(at >= start && at + field.len() <= start + input.len());
                }
            }
        });
    }
}

#[test]
fn fuzz_userauth_pk_ok_and_success_never_panic() {
    const SEED: u64 = 0x5EED_0005_0000_0005;
    let mut rng = Rng::new(SEED);
    let key = [0x44u8; ED25519_KEY_LEN];
    let mut blob = [0u8; 4 + 11 + 4 + ED25519_KEY_LEN];
    let blob_len = ed25519_key_blob(&key, &mut blob).expect("fits");
    let mut out = [0u8; 128];
    let n = userauth_pk_ok_payload(&blob[..blob_len], &mut out).expect("fits");
    let pk_ok_seed = out[..n].to_vec();
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 120)
        } else if iteration % 4 == 1 {
            mutate(&mut rng, &pk_ok_seed)
        } else {
            mutate(&mut rng, &[52]) // SUCCESS is a bare message byte
        };
        catch(SEED, iteration, &input, || {
            if let Ok(ok) = parse_userauth_pk_ok(&input) {
                assert_eq!(ok.algorithm, b"ssh-ed25519");
                assert!(parse_ed25519_key_blob(ok.key_blob).is_ok());
            }
            assert_eq!(
                parse_userauth_success(&input).is_ok(),
                input == [ssh_wire::SSH_MSG_USERAUTH_SUCCESS]
            );
        });
    }
}

#[test]
fn fuzz_userauth_request_never_panics() {
    const SEED: u64 = 0x5EED_0006_0000_0006;
    let mut rng = Rng::new(SEED);
    let mut out = [0u8; 128];
    let n = userauth_none_payload(&mut out).expect("fits");
    let none_seed = out[..n].to_vec();
    let key = [0x55u8; ED25519_KEY_LEN];
    let mut blob = [0u8; 4 + 11 + 4 + ED25519_KEY_LEN];
    let blob_len = ed25519_key_blob(&key, &mut blob).expect("fits");
    let n = userauth_publickey_payload(b"git", &blob[..blob_len], None, &mut out).expect("fits");
    let probe_seed = out[..n].to_vec();
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 160)
        } else if iteration % 4 == 1 {
            mutate(&mut rng, &none_seed)
        } else {
            mutate(&mut rng, &probe_seed)
        };
        catch(SEED, iteration, &input, || {
            if let Ok(request) = parse_userauth_request(&input) {
                assert!(!request.user.is_empty());
                let start = input.as_ptr() as usize;
                let at = request.signed_prefix.as_ptr() as usize;
                assert!(at >= start && at + request.signed_prefix.len() <= start + input.len());
                if request.has_signature {
                    assert!(!request.signature.is_empty());
                } else {
                    assert!(request.signature.is_empty());
                }
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Key exchange: KEXINIT, KEXDH_REPLY / INIT, EXT_INFO
// ---------------------------------------------------------------------------

#[test]
fn fuzz_kexinit_never_panics() {
    const SEED: u64 = 0x5EED_0007_0000_0007;
    let mut rng = Rng::new(SEED);
    let seed = kexinit_payload();
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 300)
        } else {
            mutate(&mut rng, &seed)
        };
        catch(SEED, iteration, &input, || {
            if let Ok(kex) = parse_kexinit(&input) {
                // Every list points into the payload and is a legal
                // name-list (or an empty language list).
                assert_eq!(kex.cookie.len(), 16);
                for list in [
                    kex.kex_algorithms,
                    kex.server_host_key_algorithms,
                    kex.encryption_algorithms_c2s,
                    kex.encryption_algorithms_s2c,
                    kex.mac_algorithms_c2s,
                    kex.mac_algorithms_s2c,
                    kex.compression_algorithms_c2s,
                    kex.compression_algorithms_s2c,
                    kex.language_c2s,
                    kex.language_s2c,
                ] {
                    assert!(!list.starts_with(b","));
                    assert!(!list.ends_with(b","));
                    assert!(!list.windows(2).any(|w| w == b",,"));
                }
                for required in [
                    kex.kex_algorithms,
                    kex.server_host_key_algorithms,
                    kex.encryption_algorithms_c2s,
                    kex.encryption_algorithms_s2c,
                    kex.mac_algorithms_c2s,
                    kex.mac_algorithms_s2c,
                    kex.compression_algorithms_c2s,
                    kex.compression_algorithms_s2c,
                ] {
                    assert!(!required.is_empty());
                }
            }
        });
    }
}

#[test]
fn fuzz_kexdh_never_panics() {
    const SEED: u64 = 0x5EED_0008_0000_0008;
    let mut rng = Rng::new(SEED);
    let reply_seed = kexdh_reply_payload();
    let mut out = [0u8; 64];
    let n = kexdh_init_payload(&[0x66; 32], &mut out).expect("fits");
    let init_seed = out[..n].to_vec();
    for iteration in 0..10_000 {
        let input = match iteration % 3 {
            0 => noise(&mut rng, 200),
            1 => mutate(&mut rng, &reply_seed),
            _ => mutate(&mut rng, &init_seed),
        };
        catch(SEED, iteration, &input, || {
            if let Ok(reply) = parse_kexdh_reply(&input) {
                assert_eq!(reply.f.len(), 32);
                assert_eq!(reply.host_key_bytes.len(), 32);
                assert_eq!(reply.signature_bytes.len(), 64);
            }
            if let Ok(e) = parse_kexdh_init(&input) {
                assert_ne!(e, [0u8; 32], "the all-zero point must be refused");
            }
        });
    }
}

#[test]
fn fuzz_ext_info_never_panics() {
    const SEED: u64 = 0x5EED_0009_0000_0009;
    let mut rng = Rng::new(SEED);
    let mut seed = vec![ssh_wire::SSH_MSG_EXT_INFO];
    seed.extend_from_slice(&2u32.to_be_bytes());
    for (name, value) in [
        (b"server-sig-algs".as_slice(), b"ssh-ed25519".as_slice()),
        (b"ping@openssh.com".as_slice(), b"0".as_slice()),
    ] {
        seed.extend_from_slice(&(name.len() as u32).to_be_bytes());
        seed.extend_from_slice(name);
        seed.extend_from_slice(&(value.len() as u32).to_be_bytes());
        seed.extend_from_slice(value);
    }
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 160)
        } else {
            mutate(&mut rng, &seed)
        };
        catch(SEED, iteration, &input, || {
            if let Ok(mut info) = parse_ext_info(&input) {
                // Bounded drive: the declared count is capped at
                // EXT_INFO_MAX, and every call consumes or stops.
                for _ in 0..=EXT_INFO_MAX {
                    match info.next_entry() {
                        Ok(Some((name, _value))) => assert!(!name.is_empty()),
                        Ok(None) => {
                            let _ = info.finish();
                            break;
                        }
                        Err(_) => break,
                    }
                }
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Service messages, channel messages (RFC4254) and key material encodings
// ---------------------------------------------------------------------------

#[test]
fn fuzz_service_messages_never_panic() {
    const SEED: u64 = 0x5EED_000A_0000_000A;
    let mut rng = Rng::new(SEED);
    let mut out = [0u8; 64];
    let n = service_accept_payload(b"ssh-userauth", &mut out).expect("fits");
    let accept_seed = out[..n].to_vec();
    let n = service_request_payload(&mut out).expect("fits");
    let request_seed = out[..n].to_vec();
    for iteration in 0..10_000 {
        let input = match iteration % 3 {
            0 => noise(&mut rng, 80),
            1 => mutate(&mut rng, &accept_seed),
            _ => mutate(&mut rng, &request_seed),
        };
        catch(SEED, iteration, &input, || {
            if let Ok(name) = parse_service_accept(&input) {
                // The parser returns the string field verbatim (the caller
                // checks it names "ssh-userauth"): it must be the input's
                // own bytes at 1 + 4.
                assert_eq!(name, &input[5..5 + name.len()]);
            }
            if let Ok(name) = parse_service_request(&input) {
                assert_eq!(name, &input[5..5 + name.len()]);
            }
        });
    }
}

#[test]
fn fuzz_channel_messages_never_panic() {
    const SEED: u64 = 0x5EED_000B_0000_000B;
    let mut rng = Rng::new(SEED);
    let mut out = [0u8; 128];
    let mut seeds: Vec<Vec<u8>> = Vec::new();
    let n = channel_open_session_payload(1, 1 << 20, 32 * 1024, &mut out).expect("fits");
    seeds.push(out[..n].to_vec());
    let n = channel_number_payload(SSH_MSG_CHANNEL_EOF, 7, &mut out).expect("fits");
    seeds.push(out[..n].to_vec());
    let n = channel_request_exec_payload(7, b"echo hi", true, &mut out).expect("fits");
    seeds.push(out[..n].to_vec());
    let n = channel_data_payload(7, b"payload", &mut out).expect("fits");
    seeds.push(out[..n].to_vec());
    let n = channel_exit_status_payload(7, 0, &mut out).expect("fits");
    seeds.push(out[..n].to_vec());
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 160)
        } else {
            let index = rng.below(seeds.len());
            mutate(&mut rng, &seeds[index])
        };
        catch(SEED, iteration, &input, || {
            if let Ok(open) = parse_channel_open(&input) {
                assert!(open.initial_window > 0);
                assert!((64..=32 * 1024).contains(&open.max_packet));
            }
            if let Ok(confirm) = parse_channel_open_confirmation(&input) {
                let _ = confirm;
            }
            if let Ok(request) = parse_channel_request(&input)
                && request.request_type == b"exec"
            {
                assert!(!request.exec_command.is_empty());
                assert!(request.exec_command.len() <= EXEC_COMMAND_MAX);
            }
            if let Ok(channel) = parse_channel_number(&input, SSH_MSG_CHANNEL_EOF) {
                let _ = channel;
            }
            if let Ok((channel, data)) = parse_channel_data(&input) {
                let _ = (channel, data);
            }
            if let Ok((channel, status)) = parse_channel_exit_status(&input) {
                let _ = (channel, status);
            }
        });
    }
}

#[test]
fn fuzz_key_material_encodings_never_panic() {
    const SEED: u64 = 0x5EED_000C_0000_000C;
    let mut rng = Rng::new(SEED);
    let key = [0x77u8; ED25519_KEY_LEN];
    let mut blob = [0u8; 4 + 11 + 4 + ED25519_KEY_LEN];
    let blob_len = ed25519_key_blob(&key, &mut blob).expect("fits");
    let key_seed = blob[..blob_len].to_vec();
    let mut sig = [0u8; 4 + 11 + 4 + 64];
    let sig_len = ssh_wire::ed25519_signature_blob(&[0x88; 64], &mut sig).expect("fits");
    let sig_seed = sig[..sig_len].to_vec();
    let seed_hex = *b"00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    for iteration in 0..10_000 {
        let input = match iteration % 4 {
            0 => noise(&mut rng, 120),
            1 => mutate(&mut rng, &key_seed),
            2 => mutate(&mut rng, &sig_seed),
            _ => mutate(&mut rng, &seed_hex),
        };
        catch(SEED, iteration, &input, || {
            if let Ok(key) = parse_ed25519_key_blob(&input) {
                let _ = key;
            }
            if let Ok(sig) = parse_ed25519_signature_blob(&input) {
                let _ = sig;
            }
            let mut seed = [0u8; ED25519_KEY_LEN];
            if parse_seed_hex(&input, &mut seed).is_ok() {
                // Ok implies exactly 64 hex digits after whitespace trimming.
                let trimmed: &[u8] = {
                    let is_space = |b: &u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
                    let start = input.iter().take_while(|b| is_space(b)).count();
                    let end = input
                        .iter()
                        .rposition(|b| !is_space(b))
                        .map_or(start, |i| i + 1);
                    &input[start..end]
                };
                assert_eq!(trimmed.len(), ED25519_KEY_LEN * 2);
                assert!(trimmed.iter().all(|b| b.is_ascii_hexdigit()));
            }
            let mut decoded = [0u8; 128];
            if let Some(n) = base64_decode(&input, &mut decoded) {
                assert!(n <= decoded.len());
            }
            // The encoder is total too; round-tripping its output through
            // the decoder must never panic on the produced text.
            let mut encoded = [0u8; 256];
            if let Some(n) = base64_encode(&input, true, &mut encoded) {
                let mut roundtrip = [0u8; 256];
                let _ = base64_decode(&encoded[..n], &mut roundtrip);
            }
            let mut authorized = [0u8; ED25519_KEY_LEN];
            if parse_authorized_key(&input, &mut authorized).is_ok() {
                let _ = authorized;
            }
        });
    }
}

/// A valid `authorized_keys` seed line for `parse_authorized_key` to mutate.
#[test]
fn fuzz_authorized_keys_never_panics() {
    const SEED: u64 = 0x5EED_000D_0000_000D;
    let mut rng = Rng::new(SEED);
    let key = [0x99u8; ED25519_KEY_LEN];
    let mut blob = [0u8; 4 + 11 + 4 + ED25519_KEY_LEN];
    let blob_len = ed25519_key_blob(&key, &mut blob).expect("fits");
    let mut body = [0u8; 128];
    let body_len = base64_encode(&blob[..blob_len], true, &mut body).expect("fits");
    let mut seed = b"ssh-ed25519 ".to_vec();
    seed.extend_from_slice(&body[..body_len]);
    seed.extend_from_slice(b" comment\n");
    for iteration in 0..10_000 {
        let input = if iteration % 2 == 0 {
            noise(&mut rng, 200)
        } else {
            mutate(&mut rng, &seed)
        };
        catch(SEED, iteration, &input, || {
            // The invariant is totality: any line the parser accepts is a
            // validated ed25519 key, and no input may panic.
            let mut out = [0u8; ED25519_KEY_LEN];
            let _ = parse_authorized_key(&input, &mut out);
        });
    }
}
