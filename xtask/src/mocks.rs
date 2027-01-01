use super::*;

// ---------------------------------------------------------------------------
// A3 chat mock: the guest posts to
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

/// Build the I2 payload the guest fetches with its own stack:
/// stage the **actual built kernel** (`target/x86_64-unknown-none/
/// release/kernel` — the system payload)
/// plus `README.TXT`, pack both into `payload.tar` with the host's
/// `tar --format ustar` (the format `install::parse_tar` walks — its
/// header bytes were pinned against exactly this tool), and wrap the tar in a canned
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
/// guest's `GET /payload.tar` over its own stack) — backgrounded, then QEMU is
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
    "for i in 1 2 3 4 5 6 7 8 9 10 11 12; do \
         nc -l -s 127.0.0.1 -p 8099 < /iso/chat-mock-response.txt > /dev/null 2>&1 || true; \
         done & \
         for i in 1 2 3 4 5; do \
         nc -l -s 127.0.0.1 -p 8098 < /iso/chat-mock-sse-response.txt > /dev/null 2>&1 || true; \
         done & \
         for i in 1 2 3 4 5; do \
         nc -l -s 127.0.0.1 -p 8080 < /iso/payload-http.txt > /dev/null 2>&1 || true; \
         done & exec qemu-system-x86_64 \"$@\""
        .to_string()
}

/// The `xtask chat-mock` subcommand (host-QEMU backend): serve
/// [`chat_mock_response`] on 127.0.0.1:8099, its SSE variant on 8098 and the
/// I2 payload response on 8080 (the container backend's [`mock_loop`] does
/// the same three ports with `nc`), for a
/// bounded number of connections and a bounded lifetime, so a wedged
/// guest can never leave this process running on its own. Spawned as a child by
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
    let mut listeners = Vec::new();
    for port in [8099u16, 8098, 8080] {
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
                _ => {
                    let _ = stream.write_all(&payload);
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
