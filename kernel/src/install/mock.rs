//! Mock/network-installer download and its boot/shell entry points.

use super::*;

// --- I2: the payload download -------------------------------------------

/// Payload URL — plain HTTP on the slirp gateway: xtask's in-container
/// `nc` responder listens on the *container's* loopback `:8080`
/// (guest→`10.0.2.2:8080` lands there, exactly like the chat mock on
/// `:8099`; docs §7.2). IP taken from `net::SLIRP_GATEWAY`, never
/// re-typed by hand.
const PAYLOAD_PORT: u16 = 8080;
const PAYLOAD_PATH: &str = "/payload.tar";
/// [`Stack`]'s fifth TCP socket + its local port — the `apps::ai`
/// exchange owns `tcp5`/49163 and leaves it TimeWait/Closed (what
/// `connect` accepts, `ai.rs`'s documented observation), so the
/// payload GET reuses it the same way the `ai` builtin does.
const PAYLOAD_HANDLE_LOCAL_PORT: u16 = 49163;
/// Byte bound on the whole download — the `payload.tar` the builder
/// emits is kernel + a README; the kernel has grown past 2 MiB with
/// the AI/TUI milestones (≈2.06 MB at the time of writing), so
/// the cap is 4 MiB: still a refusal (never a truncation) for a
/// hostile or misbehaving server, with headroom for further growth
/// before this needs revisiting.
pub(super) const DOWNLOAD_CAP: usize = 4 * 1024 * 1024;
/// Per-read staging for `ResponseParser::feed` — the `ai.rs`
/// `SCRATCH` value (feed requires `body_out ≥ input.len()`).
pub(super) const NET_SCRATCH: usize = 1460;
/// Connect/send/read deadlines: the read gets three [`OP_DEADLINE_MS`]
/// windows because it moves ~1.7 MB through a 4 KiB socket buffer;
/// still bounded, still far inside the smoke's total budget.
const NET_DEADLINE_MS: u64 = OP_DEADLINE_MS * 3;

/// The downloaded `payload.tar` — streamed here by [`download`],
/// parsed in place by [`parse_tar`]. Single-use static (the `tls.rs`/
/// `ai.rs` `READ_STORAGE` idiom): written only from `netprove` on the
/// single core; the PIT handler never touches it.
pub(super) static mut DOWNLOAD: [u8; DOWNLOAD_CAP] = [0; DOWNLOAD_CAP];
/// The payload HTTP parser (`net::http::ResponseParser` is ~8 KiB —
/// static, never on the boot stack; `reset()` per response like every
/// other sequential exchange in the kernel).
static mut NET_PARSER: ResponseParser = ResponseParser::new();
/// Per-read staging for `ResponseParser::feed` (see `ai.rs`'s
/// `STAGING`): `feed` writes into `body_out` from here, then the bytes
/// are appended to [`DOWNLOAD`].
static mut NET_STAGING: [u8; NET_SCRATCH] = [0; NET_SCRATCH];
/// Serialized GET request.
static mut NET_REQ: [u8; 256] = [0; 256];

// ---------------------------------------------------------------------------
// I2: network installer
// ---------------------------------------------------------------------------

/// Network install (`NETINST_OK`): acquire the target, fetch
/// `payload.tar` over our own stack, walk it, run the same
/// [`install_payload`], print `NETINST_OK`. Requires the NIC (called
/// after the boot network chain) and a *marked* target — silent
/// otherwise, like every other proof here.
///
/// The boot contract is unchanged: every refusal still ends in
/// `FATAL: install: …` + halt, with the same messages I2 always
/// printed. The fallible core the shell's `netinstall` builtin shares
/// is [`netinstall_run`].
pub(crate) fn netprove(stack: &mut Stack, target: Option<&ata::Disk>, payloads: &Payloads) {
    let Some(target) = target else {
        return; // no marked target → no network noise either
    };
    // Report line first, exactly where `prepare_target` printed it
    // (before `netinstall: GET …`), then the install itself.
    if let Err(e) = prepare(target) {
        fatal_msg(&e);
    }
    if let Err(e) = netinstall_run(stack, target, payloads) {
        fatal_msg(&e);
    }
    serial_println!("NETINST_OK"); // machine-checked by `cargo xtask smoke-install`
}

/// The fallible core of the network install — [`netprove`] above and
/// the shell's `netinstall <device> yes` builtin (docs/installer.md
/// §7.1) run exactly this: capacity + module pre-flight (soft `Err`,
/// nothing written), then the `payload.tar` download over our own
/// stack, the ustar walk, and the same [`install_payload`] as `INST_OK`
/// and the guided `install`. [`netprove`] wraps it with `FATAL:` +
/// halt so the boot chain's fail-closed contract is untouched; the
/// shell prints the `Err` and returns to the prompt. A *disk* failure
/// inside [`install_payload`] still halts — see [`guided_install`].
pub(crate) fn netinstall_run(
    stack: &mut Stack,
    target: &ata::Disk,
    payloads: &Payloads,
) -> Result<(), alloc::string::String> {
    // Plain HTTP with no signature, from QEMU's own gateway address. On a real
    // network whoever answers for that address would choose the kernel.
    if stack.dev.kind() != "e1000" {
        return Err(alloc::string::String::from(
            "this download is unauthenticated and only for the QEMU lab",
        ));
    }
    check_size(target)?;
    if payloads.grub().is_none() {
        return Err(alloc::string::String::from(
            "no GRUB artifacts captured (boot the installer ISO, not the installed system)",
        ));
    }

    let gw = net::SLIRP_GATEWAY;
    let host = alloc::format!("{}.{}.{}.{}", gw[0], gw[1], gw[2], gw[3]);
    serial_println!("netinstall: GET {host}:{PAYLOAD_PORT}{PAYLOAD_PATH}");
    let n = download(stack, &host).map_err(alloc::string::String::from)?;
    serial_println!("netinstall: {n} bytes received");

    // SAFETY: `download` wrote exactly `n` bytes into the single-use
    // static (module note); `n ≤ DOWNLOAD_CAP` is its contract.
    let archive: &'static [u8] =
        unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(DOWNLOAD) as *const u8, n) };
    let mut files = [PayloadFile {
        name: "",
        data: &[],
    }; MAX_PAYLOAD_FILES];
    let count = parse_tar(archive, &mut files).map_err(alloc::string::String::from)?;
    serial_println!("netinstall: payload carries {count} files");

    // Validate every output name and require a bootable kernel before
    // install_payload performs the first GPT/FAT write.
    preflight(&files[..count]).map_err(alloc::string::String::from)?;
    check_room(target, &files[..count], payloads)?;

    install_payload(target, &files[..count], payloads);
    Ok(())
}

/// Fetch the whole `payload.tar` into [`DOWNLOAD`] over `tcp5` —
/// plain HTTP GET (no DNS: `host` is the dotted quad from
/// `net::SLIRP_GATEWAY`), framed incrementally by
/// [`ResponseParser`] into [`NET_STAGING`], appended to the static.
/// Returns the byte count. Every failure is an `Err(&'static str)`
/// (the caller turns it into `FATAL:` + halt); the socket is torn
/// down (RST) on error so a failed install cannot wedge anything.
fn download(stack: &mut Stack, host: &str) -> Result<usize, &'static str> {
    let gw = net::SLIRP_GATEWAY;
    let ip = Ipv4Address::new(gw[0], gw[1], gw[2], gw[3]);
    download_http(stack, ip, host, PAYLOAD_PORT, PAYLOAD_PATH)
}

/// Fetch an HTTP payload (GET) into [`DOWNLOAD`] over `tcp5`.
/// Bounded by [`DOWNLOAD_CAP`]; returns the stored byte count. The
/// socket is torn down (RST) on error so a failed fetch cannot wedge
/// the shared handle.
pub(super) fn download_http(
    stack: &mut Stack,
    ip: Ipv4Address,
    host: &str,
    port: u16,
    path: &str,
) -> Result<usize, &'static str> {
    let result = run_download(stack, ip, host, port, path);
    if result.is_err() {
        teardown(stack);
    }
    result
}

fn run_download(
    stack: &mut Stack,
    ip: Ipv4Address,
    host: &str,
    port: u16,
    path: &str,
) -> Result<usize, &'static str> {
    let handle = stack.tcp5_handle;

    // (1) Request (static: `build_get` is small but the exchange
    // discipline in `ai.rs` keeps requests off the stack too).
    // SAFETY: single-use static (module note), written only here.
    let req = unsafe { &mut *addr_of_mut!(NET_REQ) };
    let req_len = http::build_get(req, host, path).ok_or("GET request does not fit")?;

    // (2) Connect — a leftover mid-handshake socket is aborted first;
    // TimeWait/Closed are what `connect` accepts (`ai.rs`'s documented
    // smoltcp observation), so the previous `ai` exchange's close is
    // no obstacle. Bounded retries: the responder is a respawnable
    // `nc` loop (rendezvous race), three refusals mean it is down.
    {
        let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
        if sock.is_open() {
            sock.abort();
        }
    }
    connect_payload(stack, handle, ip, port)?;

    // (3) Send the GET (bounded, poll-driven — `plain_get_smoke`'s
    // pattern; smoltcp owns retransmission).
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    let mut sent = 0usize;
    while sent < req_len {
        stack.poll();
        match stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .send_slice(&req[sent..])
        {
            Ok(n) => sent += n,
            Err(_) => return Err("tcp send rejected (connection lost)"),
        }
        if clock::now_ms() > deadline {
            return Err("tcp send timeout");
        }
    }

    // (4) Read + frame into [`DOWNLOAD`].
    let total = read_payload(stack, handle)?;

    // (5) Clean close: FIN → TimeWait/Closed (the `ai`/`tls` proof).
    stack.sockets.get_mut::<tcp::Socket>(handle).close();
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    loop {
        stack.poll();
        let state = stack.sockets.get::<tcp::Socket>(handle).state();
        if state == tcp::State::TimeWait || state == tcp::State::Closed {
            return Ok(total);
        }
        if clock::now_ms() > deadline {
            return Err("timeout closing connection (never reached TimeWait/Closed)");
        }
    }
}

/// Establish the payload connection with bounded retries — the
/// `ai::connect` pattern (SYN+RST lands in `Closed`; retry, but three
/// refusals mean the responder is down → fail closed).
fn connect_payload(
    stack: &mut Stack,
    handle: SocketHandle,
    ip: Ipv4Address,
    port: u16,
) -> Result<(), &'static str> {
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    let mut attempts = 0u8;
    loop {
        {
            let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
            if let Err(e) =
                sock.connect(stack.iface.context(), (ip, port), PAYLOAD_HANDLE_LOCAL_PORT)
            {
                serial_println!("netinstall: connect rejected: {e:?}");
                return Err("tcp connect rejected");
            }
        }
        loop {
            stack.poll();
            match stack.sockets.get::<tcp::Socket>(handle).state() {
                tcp::State::Established => return Ok(()),
                tcp::State::Closed => break, // refused/RST → retry below
                _ => {}
            }
            if clock::now_ms() > deadline {
                return Err("tcp connect timeout");
            }
        }
        attempts += 1;
        if attempts >= 3 {
            return Err("connection refused by the payload server (nc loop down?)");
        }
        serial_println!("netinstall: connect refused, retrying ({attempts}/3)");
    }
}

/// Frame the payload response into [`DOWNLOAD`]: status 200 and a
/// `Content-Length` that exactly equals the received body, both
/// asserted fail-closed; the body may never exceed
/// [`DOWNLOAD_CAP`]. Returns the stored byte count.
fn read_payload(stack: &mut Stack, handle: SocketHandle) -> Result<usize, &'static str> {
    // SAFETY: single-use statics (module notes). Reset first: a
    // half-read previous response must never validate this one.
    // SAFETY: as above.
    let parser = unsafe { &mut *addr_of_mut!(NET_PARSER) };
    parser.reset();
    let staging = unsafe { &mut *addr_of_mut!(NET_STAGING) };
    // SAFETY: as above; `n` is bounded by the contract below.
    let body = unsafe { &mut *addr_of_mut!(DOWNLOAD) };

    let mut stored = 0usize;
    let mut head_checked = false;
    // Input scratch on the stack (1460 B — the `ai.rs` split: `feed`
    // takes `input` and `body_out` as distinct buffers).
    let mut scratch = [0u8; NET_SCRATCH];
    let deadline = clock::now_ms() + NET_DEADLINE_MS;
    loop {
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
                .recv_slice(&mut scratch)
                .unwrap_or(0);
            let progress = parser
                .feed(&scratch[..n], staging)
                .map_err(|_| "payload response refused")?;
            // Head assertions as soon as it parses (once per response).
            if !head_checked && let Some(status) = parser.status() {
                if status != 200 {
                    return Err("unexpected HTTP status (expected 200)");
                }
                if parser.content_length().is_none() {
                    return Err("payload response has no Content-Length");
                }
                head_checked = true;
            }
            if progress.body > 0 {
                // `progress.body ≤ staging` (feed never expands), so
                // this copy is in-bounds once the cap check passes —
                // a server pushing more than the bound fails here,
                // never truncates silently.
                if stored + progress.body > DOWNLOAD_CAP {
                    return Err("payload exceeds the byte bound");
                }
                body[stored..stored + progress.body].copy_from_slice(&staging[..progress.body]);
                stored += progress.body;
            }
            if progress.complete {
                break;
            }
            continue;
        }
        if (!may_recv && queued == 0) || closed {
            // Server FIN: completes a Content-Length-framed response
            // already done, fails a truncated one.
            parser.eof().map_err(|_| "truncated payload response")?;
            break;
        }
        if clock::now_ms() > deadline {
            return Err("timeout waiting for the payload");
        }
    }
    if !head_checked {
        return Err("payload response head never parsed");
    }
    let declared = parser
        .content_length()
        .ok_or("payload response has no Content-Length")?;
    if declared != stored as u64 {
        return Err("payload shorter than Content-Length");
    }
    Ok(stored)
}

/// Best-effort teardown of a failed download: abort (RST) so the next
/// connection finds `tcp5` connectable — TimeWait/Closed need nothing.
fn teardown(stack: &mut Stack) {
    let handle = stack.tcp5_handle;
    let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
    if sock.is_open() {
        sock.abort();
    }
}
