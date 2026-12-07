use super::*;

// ---------------------------------------------------------------------------
// A3 chat mock (docs/ai-client.md §7, row A3): the guest posts to
// 10.0.2.2:8099; libslirp maps that onto QEMU's *host* loopback
// (`sotranslate_out4` in libslirp: guest→gateway connects connect to
// 127.0.0.1 of the machine QEMU runs on). QEMU runs inside the
// `reemplazo-tools` container during the smoke, so the mock must be a
// process in that container — see [`mock_loop`]. The host-QEMU
// backend (no host QEMU exists today) gets the same mock as a child
// process ([`spawn_chat_mock`]) so both paths stay consistent.
// ---------------------------------------------------------------------------

/// Canned mock chat completion: a complete `HTTP/1.1 200` with
/// `application/json` and a **computed** `Content-Length` (never
/// hand-counted), carrying a realistic OpenAI-style completion. The
/// reply text is byte-identical to `CANNED_REPLY` in
/// `kernel/src/apps/ai.rs` — duplicated like `DISK_MAGIC`, because
/// xtask cannot depend on the `no_std` kernel crate.
fn chat_mock_response() -> Vec<u8> {
    const BODY: &str = concat!(
        r#"{"id":"chatcmpl-reemplazo-mock","object":"chat.completion","#,
        r#""created":1763712000,"model":"reemplazo-mock","#,
        r#""choices":[{"index":0,"message":{"role":"assistant","#,
        r#""content":"reemplazo: mock reply ok"},"finish_reason":"stop"}],"#,
        r#""usage":{"prompt_tokens":12,"completion_tokens":8,"total_tokens":20}}"#
    );
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        BODY.len()
    );
    let mut response = head.into_bytes();
    response.extend_from_slice(BODY.as_bytes());
    response
}

/// Canned mock **streaming** completion (A4): a `text/event-stream`
/// body with three `delta.content` fragments and the `[DONE]`
/// terminator, served verbatim with a computed `Content-Length` (the
/// guest's parser needs a framed body — `nc` never closes before the
/// client does, so close-delimited would deadlock). The concatenated
/// fragments are byte-identical to `STREAM_REPLY` in
/// `kernel/src/apps/ai.rs` (duplicated like `CANNED_REPLY`).
fn chat_mock_sse_response() -> Vec<u8> {
    const BODY: &str = concat!(
        "data: {\"id\":\"chatcmpl-reemplazo-mock-sse\",\"object\":\"chat.completion.chunk\",",
        "\"created\":1763712000,\"model\":\"reemplazo-mock\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-reemplazo-mock-sse\",\"object\":\"chat.completion.chunk\",",
        "\"created\":1763712000,\"model\":\"reemplazo-mock\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"reemplazo: \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-reemplazo-mock-sse\",\"object\":\"chat.completion.chunk\",",
        "\"created\":1763712000,\"model\":\"reemplazo-mock\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"streamed \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-reemplazo-mock-sse\",\"object\":\"chat.completion.chunk\",",
        "\"created\":1763712000,\"model\":\"reemplazo-mock\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"reply ok\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
         Cache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        BODY.len()
    );
    let mut response = head.into_bytes();
    response.extend_from_slice(BODY.as_bytes());
    response
}

/// Write `chat-mock-response.txt` into the ISO dir (bind-mounted at
/// `/iso` in the container, plain file for the host backend). Called
/// from [`qemu_invocation`], i.e. after `iso()` has wiped the dir (the
/// `disk.img` precedent) and before the VM starts — so it is never
/// inside the ISO itself, just beside it. A4 adds the SSE variant for
/// the streaming proof on `:8098`.
pub(crate) fn write_chat_mock(iso_dir: &Path) -> std::io::Result<()> {
    std::fs::write(iso_dir.join("chat-mock-response.txt"), chat_mock_response())?;
    std::fs::write(
        iso_dir.join("chat-mock-sse-response.txt"),
        chat_mock_sse_response(),
    )
}

// ---------------------------------------------------------------------------
// G6 push mock (docs/git-ssh-deps.md §A.4 row G6; milestone G5 in the
// plan): a **static** receive-pack responder. The advertisement is a
// canned smart-HTTP reply, the POST answer is the v0 `report-status`
// every git client expects, and the received request bytes are appended
// to `/iso/push-capture.bin` for the host-side pack check that runs
// after QEMU exits. Two ports, because one `nc` loop cannot choose its
// canned response by request method (documented deviation: a real
// server serves both on one origin).
// ---------------------------------------------------------------------------

/// The advertised `old` id. A real server advertises its own HEAD, which
/// a static in-container `nc` cannot know; the client echoes this
/// **obviously synthetic** placeholder as the command's `old` (the
/// protocol requires echoing the advertisement) and sends the local
/// commit's graph — exactly what a server already holding the fetched
/// head would need. The mock is not a repository; the pack is validated
/// for real on the host (`verify_pushed_pack`).
pub(crate) const PUSH_OLD_OID: &str = "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00";

/// One pkt-line data packet (fixed small payloads: 4 hex + payload).
fn pkt_line(payload: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; payload.len() + 4];
    match git_pktline::encode_data(payload, &mut buf) {
        Some(len) => {
            buf.truncate(len);
            buf
        }
        None => Vec::new(),
    }
}

/// Canned `HTTP/1.1 200` with a computed `Content-Length` (never
/// hand-counted — the `chat_mock_response` rule).
fn canned_http(content_type: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut response = head.into_bytes();
    response.extend_from_slice(body);
    response
}

/// `# service=git-receive-pack` + flush + one ref with `report-status`
/// + flush (http-protocol advertisement, v0).
fn push_advertisement() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&pkt_line(b"# service=git-receive-pack\n"));
    body.extend_from_slice(b"0000");
    let mut line = Vec::new();
    line.extend_from_slice(PUSH_OLD_OID.as_bytes());
    line.extend_from_slice(b" refs/heads/main\0report-status\n");
    body.extend_from_slice(&pkt_line(&line));
    body.extend_from_slice(b"0000");
    canned_http("application/x-git-receive-pack-advertisement", &body)
}

/// `unpack ok` / `ok refs/heads/main` / flush — the report the kernel
/// asserts before it prints `GIT_PUSH_OK`.
fn push_ack() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&pkt_line(b"unpack ok\n"));
    body.extend_from_slice(&pkt_line(b"ok refs/heads/main\n"));
    body.extend_from_slice(b"0000");
    canned_http("application/x-git-receive-pack-result", &body)
}

/// Write the two canned push responses beside the ISO. The capture file
/// is *not* touched here (the `nc` loop appends to it), so a later
/// invocation (the installed-disk boot phase) cannot wipe the evidence
/// of the first one before it is validated.
pub(crate) fn write_push_mock(iso_dir: &Path) -> std::io::Result<()> {
    std::fs::write(iso_dir.join("push-advertisement.txt"), push_advertisement())?;
    std::fs::write(iso_dir.join("push-ack.txt"), push_ack())
}

/// Build the I2 payload the guest fetches with its own stack:
/// stage the **actual built kernel** (`target/x86_64-unknown-none/
/// release/kernel` — the system payload of docs/installer.md §6.1)
/// plus `README.TXT`, pack both into `payload.tar` with the host's
/// `tar --format ustar` (the format `install::parse_tar` walks — its
/// header bytes were pinned against exactly this tool, see
/// docs/installer.md §8.4), and wrap the tar in a canned
/// `HTTP/1.1 200` response (`payload-http.txt`) that the
/// in-container `nc` responder on `:8080` serves verbatim — the chat
/// mock's pattern with a real body. Called from [`qemu_invocation`]
/// (after `iso()`), so every boot path has it; nobody connects unless
/// the network installer runs.
pub(crate) fn write_payload_mock(root: &Path, iso_dir: &Path) -> std::io::Result<()> {
    let staging = iso_dir.join("payload-staging");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    std::fs::copy(
        root.join("target/x86_64-unknown-none/release/kernel"),
        staging.join("kernel.elf"),
    )?;
    std::fs::write(staging.join("README.TXT"), README_CONTENT)?;

    let tar_path = iso_dir.join("payload.tar");
    let status = Command::new("tar")
        .args(["--format", "ustar", "-cf"])
        .arg(&tar_path)
        .arg("-C")
        .arg(&staging)
        // Arg order = entry order: README first (tiny), kernel second.
        .args(["README.TXT", "kernel.elf"])
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "tar --format ustar failed with {status}"
        )));
    }

    let tar = std::fs::read(&tar_path)?;
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        tar.len()
    );
    let mut response = head.into_bytes();
    response.extend_from_slice(&tar);
    std::fs::write(iso_dir.join("payload-http.txt"), response)
}

/// The G6 push mock: advertisement on `:8090`, the receive-pack ACK on
/// `:8091`, each a **bounded** loop of one-shot `nc` servers on the
/// container's loopback (two ports — see the section note above). The
/// ACK server **appends** every POST request to
/// `/iso/push-capture.bin`, which the host decodes after QEMU exits.
/// Both loops run for six connections: `smoke-install` needs one pair and the
/// remaining iterations are bounded retry headroom. The container backend's
/// `nc >> push-capture.bin` capture is deliberately **uncapped**; the derived
/// `PUSH_CAPTURE_CAP` below belongs only to the host-QEMU backend. `smoke-ssh`
/// never calls this function: its two VMs boot ordinary key volumes, push
/// nothing, and deliberately leave `:8090`/`:8091` closed.
pub(crate) fn push_mock_loop() -> String {
    "for i in 1 2 3 4 5 6; do \
     nc -l -s 127.0.0.1 -p 8090 < /iso/push-advertisement.txt > /dev/null 2>&1 || true; \
     done & \
     for i in 1 2 3 4 5 6; do \
     nc -l -s 127.0.0.1 -p 8091 < /iso/push-ack.txt >> /iso/push-capture.bin 2>/dev/null || true; \
     done & "
        .to_string()
}

/// Write a D-56 UREPO payload mock (packet 48) as `payload-http.txt`.
/// The tar contains `UREPO.MF` (manifest) + `hello.elf` (the canary).
/// `abi_version` controls the manifest version (wrong version => refusal).
pub(crate) fn write_urepo_payload_mock(
    root: &Path,
    iso_dir: &Path,
    abi_version: u32,
) -> std::io::Result<()> {
    let staging = iso_dir.join("urepo-staging");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let mut candidates = vec![
        root.join("target/x86_64-unknown-none/release/user-hello"),
        root.join("target/x86_64-unknown-none/release/hello"),
        root.join("boot/hello.elf"),
    ];
    if let Ok(uroot) = crate::lane_common::userland_root(root) {
        candidates.push(uroot.join("user/hello/target/x86_64-unknown-none/release/user-hello"));
        candidates.push(uroot.join("user/hello/target/x86_64-unknown-none/release/hello"));
    }
    let hello_src = candidates.iter().find(|p| p.is_file()).ok_or_else(|| {
        std::io::Error::other("urepo mock: hello ELF not found (run iso/build first)")
    })?;
    let hello_bytes = std::fs::read(hello_src)?;
    std::fs::write(staging.join("hello.elf"), &hello_bytes)?;

    let manifest = format!("hello.elf {} {}\n", abi_version, hello_bytes.len());
    std::fs::write(staging.join("UREPO.MF"), manifest.as_bytes())?;

    let tar_path = iso_dir.join("urepo-payload.tar");
    let status = Command::new("tar")
        .args(["--format", "ustar", "-cf"])
        .arg(&tar_path)
        .arg("-C")
        .arg(&staging)
        .args(["UREPO.MF", "hello.elf"])
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "tar --format ustar failed with {status}"
        )));
    }

    let tar = std::fs::read(&tar_path)?;
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        tar.len()
    );
    let mut response = head.into_bytes();
    response.extend_from_slice(&tar);
    // Reuse the same filename the payload mock server serves on :8080.
    std::fs::write(iso_dir.join("payload-http.txt"), response)
}

/// The in-container mock: a **bounded** loop of `nc` one-shot servers
/// on the container's loopback — `:8099` serves the canned chat
/// response, `:8098` the A4 canned **SSE** response (three deltas +
/// `[DONE]`), `:8080` serves the canned *payload* response (I2: the
/// guest's `GET /payload.tar` over its own stack) and [`push_mock_loop`]
/// adds the G6 receive-pack pair — backgrounded, then QEMU is
/// `exec`'d, so QEMU becomes the container's main process and, when the
/// container stops (`--rm` / `docker rm -f`), every process in it dies
/// with it: no host-side orphans, which this repo checks with `ps`
/// after every run. `nc` serves the canned response the moment a
/// connection is accepted (HTTP lets the server write first; the guest
/// sends-then-reads), exits per connection when the peer closes, and
/// `|| true` keeps the loop running through a refused bind.
/// stdout/stderr of the chat/payload servers → `/dev/null` so request
/// bytes can never pollute the serial log the markers are read from.
pub(crate) fn mock_loop() -> String {
    format!(
        "{}for i in 1 2 3 4 5 6 7 8 9 10 11 12; do \
         nc -l -s 127.0.0.1 -p 8099 < /iso/chat-mock-response.txt > /dev/null 2>&1 || true; \
         done & \
         for i in 1 2 3 4 5; do \
         nc -l -s 127.0.0.1 -p 8098 < /iso/chat-mock-sse-response.txt > /dev/null 2>&1 || true; \
         done & \
         for i in 1 2 3 4 5; do \
         nc -l -s 127.0.0.1 -p 8080 < /iso/payload-http.txt > /dev/null 2>&1 || true; \
         done & exec qemu-system-x86_64 \"$@\"",
        push_mock_loop()
    )
}

/// The `xtask chat-mock` subcommand (host-QEMU backend): serve
/// [`chat_mock_response`] on 127.0.0.1:8099, the I2 payload response on
/// 127.0.0.1:8080 and the G6 push responses on 8090/8091 (the container
/// backend's [`mock_loop`] does the same four ports with `nc`), for a
/// bounded number of connections and a bounded lifetime, so a wedged
/// guest can never leave this process running on its own. The 8091
/// server reads the POST body and appends it to
/// `target/iso-root/push-capture.bin` — the host backend's equivalent of
/// `nc >> /iso/push-capture.bin`. Spawned as a child by
/// [`qemu_invocation`] and killed in `stop_vm`; also reachable manually
/// for debugging against a host VM.
pub(crate) fn serve_chat_mock(root: &Path) {
    let iso_dir = root.join("target/iso-root");
    let file = iso_dir.join("chat-mock-response.txt");
    let chat = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask chat-mock: cannot read {}: {e}", file.display());
            exit(1);
        }
    };
    let sse_file = root.join("target/iso-root/chat-mock-sse-response.txt");
    let sse = match std::fs::read(&sse_file) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask chat-mock: cannot read {}: {e}", sse_file.display());
            exit(1);
        }
    };
    let payload = match std::fs::read(root.join("target/iso-root/payload-http.txt")) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask chat-mock: cannot read payload-http.txt: {e}");
            exit(1);
        }
    };
    let push_adv = match std::fs::read(iso_dir.join("push-advertisement.txt")) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask chat-mock: cannot read push-advertisement.txt: {e}");
            exit(1);
        }
    };
    let push_ack = match std::fs::read(iso_dir.join("push-ack.txt")) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("xtask chat-mock: cannot read push-ack.txt: {e}");
            exit(1);
        }
    };
    let mut listeners = Vec::new();
    for port in [8099u16, 8098, 8080, 8090, 8091] {
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                if listener.set_nonblocking(true).is_err() {
                    exit(1);
                }
                listeners.push((port, listener));
            }
            Err(e) => {
                eprintln!("xtask chat-mock: cannot bind 127.0.0.1:{port}: {e}");
                exit(1);
            }
        }
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut served = 0usize;
    while served < 24 && Instant::now() < deadline {
        let mut connected = false;
        for (port, listener) in &listeners {
            let (mut stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => {
                    eprintln!("xtask chat-mock: accept failed: {e}");
                    continue;
                }
            };
            connected = true;
            let _ = stream.set_nonblocking(true); // no client can wedge us
            match *port {
                8098 => {
                    let _ = stream.write_all(&sse);
                    drain_briefly(&mut stream);
                }
                8099 => {
                    let _ = stream.write_all(&chat);
                    drain_briefly(&mut stream);
                }
                8080 => {
                    let _ = stream.write_all(&payload);
                    drain_briefly(&mut stream);
                }
                8090 => {
                    let _ = stream.write_all(&push_adv);
                    drain_briefly(&mut stream);
                }
                _ => {
                    // Read the whole POST before answering, so the
                    // capture has the pack (the `nc` redirect's job in
                    // the container backend).
                    if let Some(request) = read_http_request(&mut stream) {
                        append_capture(&iso_dir.join("push-capture.bin"), &request);
                    }
                    let _ = stream.write_all(&push_ack);
                    drain_briefly(&mut stream);
                }
            }
            served += 1;
        }
        if !connected {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Host-QEMU whole-request capture ceiling: derived from the same `git-pack`
/// constant the kernel imports, plus 1 MiB for the HTTP head and receive-pack
/// pkt-lines. The observing mock must never be tighter than the contract it
/// observes. This bound does not apply to the deliberately uncapped container
/// `nc` backend documented in [`push_mock_loop`].
const PUSH_CAPTURE_CAP: usize = git_pack::PackWriter::PUSH_PACK_CAP + 1024 * 1024;

#[derive(Debug)]
struct CaptureOverflow {
    observed: usize,
    cap: usize,
}

impl std::fmt::Display for CaptureOverflow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "xtask push-mock: POST exceeded the capture cap ({} bytes > {} bytes) — \
             the capture was dropped",
            self.observed, self.cap
        )
    }
}

/// Read one HTTP request (head + `Content-Length` body) from a
/// nonblocking stream, bounded in bytes and time. The request remains all or
/// nothing; an oversized request is dropped loudly so the later missing-
/// capture failure explains itself. The caller still sends `push_ack`.
fn read_http_request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    match read_http_request_capped(stream, PUSH_CAPTURE_CAP) {
        Ok(request) => request,
        Err(overflow) => {
            eprintln!("{overflow}");
            None
        }
    }
}

/// The bounded reader with its cap and overflow reason exposed to host tests.
fn read_http_request_capped(
    stream: &mut TcpStream,
    cap: usize,
) -> Result<Option<Vec<u8>>, CaptureOverflow> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut want: Option<usize> = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > cap {
                    return Err(CaptureOverflow {
                        observed: buf.len(),
                        cap,
                    });
                }
                if want.is_none()
                    && let Some(sep) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    && let Some(len) = header_content_length(&buf[..sep])
                {
                    let Some(total) = sep.checked_add(4).and_then(|head| head.checked_add(len))
                    else {
                        return Ok(None);
                    };
                    want = Some(total);
                }
                if let Some(total) = want
                    && buf.len() >= total
                {
                    buf.truncate(total);
                    return Ok(Some(buf));
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    Ok(None)
}

/// `Content-Length` from a complete HTTP head (the xtask mock's own
/// request reader; the kernel does not use this). Lines without a colon
/// (the request line) and the terminating empty line are skipped.
pub(crate) fn header_content_length(head: &[u8]) -> Option<usize> {
    for line in head.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        if line[..colon].eq_ignore_ascii_case(b"content-length") {
            return std::str::from_utf8(&line[colon + 1..])
                .ok()?
                .trim()
                .parse()
                .ok();
        }
    }
    None
}

/// Append a captured request to `path` (the `nc >> file` equivalent).
fn append_capture(path: &Path, bytes: &[u8]) {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(bytes);
    }
}

/// Best-effort drain of a request, bounded in time (closing with unread
/// inbound data sends RST, which can discard the response).
fn drain_briefly(stream: &mut TcpStream) {
    let mut buf = [0u8; 512];
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break, // peer finished — clean close
            Ok(_) => {}
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

/// Spawn [`serve_chat_mock`] as this xtask's child (host-QEMU
/// backend). `stderr` inherits so a bind failure is visible; stdout
/// is silent. Killed in `stop_vm` — the orphan discipline applies to
/// it as much as to QEMU.
pub(crate) fn spawn_chat_mock(root: &Path) -> Option<Child> {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("xtask: cannot locate self for chat-mock: {e}");
            return None;
        }
    };
    match Command::new(exe)
        .arg("chat-mock")
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
    {
        Ok(child) => Some(child),
        Err(e) => {
            eprintln!("xtask: cannot spawn chat-mock: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post_request(body: &[u8]) -> Vec<u8> {
        let mut request = format!(
            "POST /git-receive-pack HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(body);
        request
    }

    fn connected_pair() -> (TcpStream, TcpStream) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        server.set_nonblocking(true).unwrap();
        (server, client)
    }

    #[test]
    fn push_capture_cap_stays_above_kernel_pack_cap() {
        const {
            assert!(PUSH_CAPTURE_CAP > git_pack::PackWriter::PUSH_PACK_CAP);
        }
        // Pin today's policy as well as the relationship: changing the shared
        // constant cannot silently change both sides and leave this test green.
        assert_eq!(PUSH_CAPTURE_CAP, 9 * 1024 * 1024);
        assert_eq!(git_pack::PackWriter::PUSH_PACK_CAP, 8 * 1024 * 1024);
    }

    #[test]
    fn push_pack_measurement_comment_is_binary_safe_and_corrected() {
        let store = include_str!("../../kernel/src/git_store.rs");
        for required in ["2,100,572 B", "3,420 B", "git cat-file --batch"] {
            assert!(
                store.contains(required),
                "the binary-safe pack re-derivation lost {required}"
            );
        }
        for stale in ["2,101,002", "3,850"] {
            assert!(
                !store.contains(stale),
                "the lossy measurement artifact returned: {stale}"
            );
        }
    }

    #[test]
    fn container_push_capture_is_deliberately_uncapped() {
        let script = push_mock_loop();
        assert!(script.contains(">> /iso/push-capture.bin"));
        let source = include_str!("mocks.rs");
        assert!(source.contains("deliberately **uncapped**"));
        assert!(source.contains("Host-QEMU whole-request capture ceiling"));
    }

    #[test]
    fn kernel_push_streams_without_pack_sized_request_buffers() {
        let push = include_str!("../../kernel/src/git_push.rs");
        let store = include_str!("../../kernel/src/git_store.rs");
        assert!(push.contains("crate::git_store::measure_push_pack"));
        assert!(push.contains("crate::git_store::stream_push_pack"));
        assert!(push.contains("http::build_post_head"));
        assert!(store.contains("PackWriter::new_sink"));
        for forbidden in [
            "try_reserve_exact(REQUEST_CAP)",
            "post_scratch(request.len())",
            "http::build_post(&mut wire",
        ] {
            assert!(
                !push.contains(forbidden),
                "the push regressed to a pack-sized request/envelope allocation: {forbidden}"
            );
        }
    }

    /// Drive the actual bounded reader with a complete loopback POST. The
    /// refusal must carry both sizes into the diagnostic printed by the public
    /// wrapper instead of degrading to an unexplained missing capture.
    #[test]
    fn oversized_push_post_is_refused_and_reports_sizes() {
        const CAP: usize = 128;
        let request = post_request(&[0xA5; 256]);
        let (mut server, mut client) = connected_pair();
        client.write_all(&request).unwrap();
        drop(client);

        let overflow = read_http_request_capped(&mut server, CAP)
            .expect_err("a POST beyond the capture cap must be refused");

        assert!(overflow.observed > CAP);
        assert_eq!(overflow.cap, CAP);
        assert_eq!(
            overflow.to_string(),
            format!(
                "xtask push-mock: POST exceeded the capture cap ({} bytes > {CAP} bytes) — \
                 the capture was dropped",
                overflow.observed
            )
        );
    }

    /// A binary pack body below the ceiling is neither truncated nor altered.
    #[test]
    fn push_post_within_capture_cap_is_returned_byte_exact() {
        let body = [0x00, 0xFF, 0x50, 0x41, 0x43, 0x4B, 0x00, 0x80];
        let request = post_request(&body);
        let (mut server, mut client) = connected_pair();
        // The kernel's streaming POST sends the head and body as two writes on
        // one connection; the bounded reader must reassemble them exactly.
        let head_end = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("POST head terminator")
            + 4;
        client.write_all(&request[..head_end]).unwrap();
        client.write_all(&request[head_end..]).unwrap();
        drop(client);

        let captured = read_http_request_capped(&mut server, PUSH_CAPTURE_CAP)
            .expect("an in-cap POST must not overflow")
            .expect("the complete in-cap POST must be returned");

        assert_eq!(captured, request);
        assert_eq!(&captured[captured.len() - body.len()..], &body);
    }
}
