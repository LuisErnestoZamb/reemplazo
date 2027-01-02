//! The account service of the lanes (issue #35). Codes work once and accounts
//! are real, so no lane talks to the real service.
//!
//! The lane's kernel (feature `lane-account`) differs from the one for people
//! in two things: it looks for the service at 10.0.2.2, the container itself,
//! and its certificate has to end in a root made for this run. Everything else
//! is checked as always: the name, the dates, the chain. `iso-user` refuses an
//! image with such a kernel ([`for_people`]).
//!
//! The server is `openssl s_server` in the container, one for each request. It
//! only does the TLS; what it answers comes from here.

use std::io::{BufRead, BufReader};
use std::process::ChildStdin;
use std::sync::OnceLock;

use driver_wire::request::{self, PciId};

use super::*;

/// The kernel says it when its console opens, and an image for people must not
/// have it. As in `kernel/src/account.rs`.
const LANE_MARK: &str = "account: LANE SERVER, not an image for people";
/// Name of the lane's root, as its certificate has it.
const LANE_ROOT: &str = "reemplazo lane root";
/// The real root, which every image for people has.
const SERVICE_ROOT: &str = "kernel/src/gts_root_r4.der";
const HOST: &str = "api.nidevaina.com";

/// The email the lanes type.
pub(crate) const EMAIL: &str = "lane.user@example.org";
/// Codes the lanes type. None of them means anything to the real service.
pub(crate) const GOOD: &str = "XQ7ZK4";
pub(crate) const SECOND: &str = "HW9TB2";
pub(crate) const WRONG: &str = "VVN3J8";
/// What somebody types to sign in, which must not come out anywhere.
pub(crate) const TYPED: [&str; 4] = [EMAIL, GOOD, SECOND, WRONG];
/// What an older system left on a disk. Not a credential of anything.
pub(crate) const OLD_CREDENTIAL: &str = "lane.old-session.0000";

/// The only device without a driver of the lanes' usual machine: QEMU's screen.
pub(crate) const VGA: PciId = PciId {
    vendor: 0x1234,
    device: 0x1111,
    subsystem_vendor: 0x1af4,
    subsystem: 0x1100,
    class: 3,
    subclass: 0,
    prog_if: 0,
    revision: 2,
};

/// The body of a login, to the last byte.
fn login_json(code: &str) -> String {
    format!(r#"{{"email":"{EMAIL}","enrollment_code":"{code}"}}"#)
}

/// What the server grants, new in each run: 43 characters, as the real one.
pub(crate) fn credential() -> &'static str {
    static CREDENTIAL: OnceLock<String> = OnceLock::new();
    CREDENTIAL.get_or_init(|| {
        let mut random = [0u8; 43];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut random))
            .expect("random bytes");
        const DIGITS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        random
            .iter()
            .map(|b| char::from(DIGITS[usize::from(b % 64)]))
            .collect()
    })
}

/// Refuse to call `image` one for people if it could sign in to a lane's
/// server, or could not to the real one.
pub(crate) fn for_people(root: &Path, image: &[u8]) -> Result<(), String> {
    let has = |bytes: &[u8]| image.windows(bytes.len()).any(|w| w == bytes);
    for text in [LANE_MARK, LANE_ROOT] {
        if has(text.as_bytes()) {
            return Err(format!("it has the lanes' account server ({text:?})"));
        }
    }
    let service = std::fs::read(root.join(SERVICE_ROOT))
        .map_err(|e| format!("cannot read {SERVICE_ROOT}: {e}"))?;
    if service.is_empty() || !has(&service) {
        return Err("it does not have the service's root certificate".into());
    }
    Ok(())
}

const OPENSSL_CONFIG: &str = "\
[req]
distinguished_name = root_name
prompt = no
[leaf_req]
distinguished_name = leaf_name
prompt = no
[root_name]
CN = reemplazo lane root
[leaf_name]
CN = reemplazo lane server
[root]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
subjectKeyIdentifier = hash
[leaf]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:api.nidevaina.com
";

/// Make a root and a certificate for the service's name in `dir`, for two days.
pub(crate) fn certificates(dir: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let write = |name: &str, text: &str| {
        std::fs::write(dir.join(name), text).map_err(|e| format!("cannot write {name}: {e}"))
    };
    write("openssl.cnf", OPENSSL_CONFIG)?;
    let leaf_config =
        OPENSSL_CONFIG
            .replacen("[req]", "[root_req]", 1)
            .replacen("[leaf_req]", "[req]", 1);
    write("leaf.cnf", &leaf_config)?;
    for step in [
        "ecparam -name prime256v1 -genkey -noout -out root.key",
        "ecparam -name prime256v1 -genkey -noout -out leaf.key",
        "req -x509 -new -key root.key -sha256 -days 2 -config openssl.cnf -extensions root -out root.pem",
        "x509 -in root.pem -outform DER -out root.der",
        "req -new -key leaf.key -sha256 -config leaf.cnf -out leaf.csr",
        "x509 -req -in leaf.csr -CA root.pem -CAkey root.key -set_serial 2 -days 2 -sha256 -extfile openssl.cnf -extensions leaf -out leaf.pem",
    ] {
        let made = Command::new("openssl")
            .args(step.split(' '))
            .current_dir(dir)
            .output()
            .map_err(|e| format!("cannot run openssl: {e}"))?;
        if !made.status.success() {
            let why = String::from_utf8_lossy(&made.stderr);
            return Err(format!("openssl {step}: {why}"));
        }
    }
    Ok(())
}

pub(crate) fn dir(root: &Path) -> PathBuf {
    root.join("target/lane-account")
}

/// Build the kernel that trusts this run's root, and put it in the ISO's tree
/// in place of the one there. The ISO still has to be packed.
pub(crate) fn stage_lane_kernel(root: &Path) -> bool {
    let dir = dir(root);
    let public = dir.join("driver.pub");
    if let Err(e) = certificates(&dir).and_then(|()| {
        std::fs::write(&public, driver_service::public_key())
            .map_err(|e| format!("cannot write the key of its drivers: {e}"))
    }) {
        eprintln!("xtask: the lanes' account server: {e}");
        return false;
    }
    let built = Command::new("cargo")
        .args(["build", "-p", "kernel", "--release"])
        .args(["--target", "x86_64-unknown-none"])
        .args(["--features", "lane-account"])
        .env("REEMPLAZO_LANE_ROOT", dir.join("root.der"))
        .env("REEMPLAZO_LANE_DRIVER_KEY", &public)
        .current_dir(root)
        .status();
    if !built.is_ok_and(|status| status.success()) {
        eprintln!("xtask: cannot build the lanes' kernel");
        return false;
    }
    let kernel = root.join("target/x86_64-unknown-none/release/kernel");
    let staged = std::fs::read(&kernel)
        .map_err(|e| e.to_string())
        .and_then(|elf| {
            // Otherwise the lane would go on to call the real service.
            if for_people(root, &elf).is_ok() {
                return Err("cargo left the kernel for people there".into());
            }
            std::fs::write(root.join("target/iso-root/boot/kernel.elf"), elf)
                .map_err(|e| e.to_string())
        });
    if let Err(e) = staged {
        eprintln!("xtask: the lanes' kernel: {e}");
        return false;
    }
    true
}

/// Longer than any lane: a machine that sent its list would otherwise ask for
/// drivers in the middle of something else.
const QUIET_S: u32 = 3600;

/// What the server does with one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    /// 200 to a code, with [`credential`].
    Grant,
    /// 200 to a code, with a credential too long to be kept.
    GrantTooLong,
    /// 200 to a list, with every device being prepared, and nothing to ask
    /// for the rest of the lane.
    Preparing,
    Status(u16),
    /// 429, to wait these seconds.
    TooMany(u32),
    /// Hang up without a word, once the request is in.
    Cut,
}

impl Reply {
    /// `None` hangs up.
    fn bytes(self, request: &Request) -> Option<String> {
        let (status, header, body) = match self {
            Reply::Cut => return None,
            Reply::Status(status) => (status, String::new(), String::new()),
            Reply::TooMany(seconds) => (429, format!("Retry-After: {seconds}\r\n"), String::new()),
            Reply::Grant | Reply::GrantTooLong => {
                let long = "a".repeat(aiwire::account::CREDENTIAL_CAP + 1);
                let granted = if self == Reply::Grant {
                    credential()
                } else {
                    &long
                };
                let body = format!(r#"{{"access_token":"{granted}","token_type":"Bearer"}}"#);
                (200, String::new(), body)
            }
            Reply::Preparing => {
                let device = |id: &PciId| {
                    format!(
                        r#"{{"vendor_id":"{:04x}","device_id":"{:04x}","status":"preparing"}}"#,
                        id.vendor, id.device
                    )
                };
                let devices: Vec<_> = request.devices().iter().map(device).collect();
                let body = format!(r#"{{"schema":1,"devices":[{}]}}"#, devices.join(","));
                (200, format!("Retry-After: {QUIET_S}\r\n"), body)
            }
        };
        Some(format!(
            "HTTP/1.1 {status} Lane\r\nContent-Type: application/json\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ))
    }
}

/// One request as it arrived.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) path: String,
    pub(crate) head: String,
    body: String,
}

impl Request {
    /// Find a whole request in what `s_server` printed, which has the
    /// connection's details before it.
    pub(crate) fn find(output: &[u8]) -> Option<Request> {
        let text = String::from_utf8_lossy(output);
        let start = ["POST /", "GET /"]
            .iter()
            .filter_map(|m| text.find(m))
            .min();
        let (head, rest) = text[start?..].split_once("\r\n\r\n")?;
        let mut line = head.split(' ');
        let (method, path) = (line.next()?, line.next()?);
        let len: usize = match method {
            "GET" => 0,
            _ => header(head, "Content-Length")?.parse().ok()?,
        };
        Some(Request {
            path: path.into(),
            head: head.into(),
            body: rest.get(..len)?.into(),
        })
    }

    /// It exchanges exactly this code with the email, and nothing else.
    pub(crate) fn is_login(&self, code: &str) -> Result<(), String> {
        let want = login_json(code);
        let right = self.path == "/login"
            && self.body == want
            && header(&self.head, "Host") == Some(HOST)
            && header(&self.head, "Authorization").is_none();
        // The body is not printed: it has the email and the code.
        right
            .then_some(())
            .ok_or(format!("not the login expected, on {}", self.path))
    }

    /// The devices of a list, sent with `credential` and in the protocol's
    /// format to the last byte.
    pub(crate) fn is_list(&self, credential: &str) -> Result<Vec<PciId>, String> {
        if self.path != "/drivers" || !self.has(credential) {
            return Err(format!("not a list with the credential, on {}", self.path));
        }
        let devices = self.devices();
        let mut body = vec![0; request::BODY_CAP];
        let len = request::body(&devices, &self.word("version"), &mut body).unwrap_or(0);
        if body[..len] != *self.body.as_bytes() {
            return Err(format!("the list is not in the format: {}", self.body));
        }
        Ok(devices)
    }

    /// The credential goes with it, to the right host.
    pub(crate) fn has(&self, credential: &str) -> bool {
        header(&self.head, "Authorization") == Some(&format!("Bearer {credential}"))
            && header(&self.head, "Host") == Some(HOST)
    }

    /// The first text field called `name`.
    fn word(&self, name: &str) -> String {
        self.words(name).into_iter().next().unwrap_or_default()
    }

    fn words(&self, name: &str) -> Vec<String> {
        let start = format!(r#""{name}":""#);
        self.body
            .split(start.as_str())
            .skip(1)
            .filter_map(|rest| Some(rest.split_once('"')?.0.into()))
            .collect()
    }

    pub(crate) fn devices(&self) -> Vec<PciId> {
        let field = |name: &str, at: usize| {
            let text = self.words(name).get(at).cloned().unwrap_or_default();
            u16::from_str_radix(&text, 16).unwrap_or(0)
        };
        (0..self.words("vendor_id").len())
            .map(|at| PciId {
                vendor: field("vendor_id", at),
                device: field("device_id", at),
                subsystem_vendor: field("subsystem_vendor_id", at),
                subsystem: field("subsystem_id", at),
                class: field("class", at) as u8,
                subclass: field("subclass", at) as u8,
                prog_if: field("prog_if", at) as u8,
                revision: field("revision", at) as u8,
            })
            .collect()
    }
}

pub(crate) fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// A server that waits for requests, one after another.
pub(crate) struct Listener {
    pub(crate) child: Child,
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) output: mpsc::Receiver<Vec<u8>>,
}

const START_TIMEOUT: Duration = Duration::from_secs(10);

/// Listen on port 443 of `container`, which the machine sees as 10.0.2.2.
/// Returns once it takes connections, and stops after `count` of them.
pub(crate) fn listen(root: &Path, container: &str, count: u32) -> Result<Listener, String> {
    give_certificate(root, container)?;
    serve(in_container(container), IN_CONTAINER, 443, count)
}

/// The same, for answers with any byte in them: see [`serve_any_bytes`].
pub(crate) fn listen_any_bytes(
    root: &Path,
    container: &str,
    count: u32,
) -> Result<Listener, String> {
    give_certificate(root, container)?;
    // It listens on port 443 (hexadecimal), on the container's loopback.
    let listens = || {
        Command::new("docker")
            .args(["exec", container, "grep", "-q"])
            .args([":01BB 00000000:0000 0A", "/proc/net/tcp"])
            .status()
            .is_ok_and(|status| status.success())
    };
    serve_any_bytes(in_container(container), IN_CONTAINER, 443, count, listens)
}

/// Where the container has the certificate and its key.
const IN_CONTAINER: &str = "/tmp/lane.pem";

fn in_container(container: &str) -> Command {
    let mut command = Command::new("docker");
    command.args(["exec", "-i", container, "openssl"]);
    command
}

fn give_certificate(root: &Path, container: &str) -> Result<(), String> {
    let dir = dir(root);
    let read = |name: &str| {
        std::fs::read_to_string(dir.join(name)).map_err(|e| format!("cannot read {name}: {e}"))
    };
    let pem = format!("{}{}", read("leaf.pem")?, read("leaf.key")?);
    // It goes in through the pipe: the ISO's tree, which the container sees,
    // is no place for a key.
    let mut copy = Command::new("docker")
        .args(["exec", "-i", container])
        .args(["sh", "-c", "umask 077; cat > /tmp/lane.pem"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start docker: {e}"))?;
    let sent = copy
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(pem.as_bytes()).is_ok());
    if !sent || !copy.wait().is_ok_and(|status| status.success()) {
        return Err("cannot give the container its certificate".into());
    }
    Ok(())
}

/// `openssl` is the command that runs it, wherever that is.
pub(crate) fn serve(
    openssl: Command,
    pem: &str,
    port: u16,
    count: u32,
) -> Result<Listener, String> {
    let mut listener = start(openssl, pem, port, count, &[])?;
    let ready = |seen: &[u8]| seen.windows(6).any(|w| w == b"ACCEPT").then_some(());
    listener
        .wait(START_TIMEOUT, ready)
        .map_err(|e| format!("the account server did not start: {e}"))?;
    Ok(listener)
}

/// A server that sends whatever it is given: with `-quiet` openssl takes no
/// commands from its input, whose letters a real driver has too. It does not
/// say either when it listens, so `listens` finds that out.
pub(crate) fn serve_any_bytes(
    openssl: Command,
    pem: &str,
    port: u16,
    count: u32,
    listens: impl Fn() -> bool,
) -> Result<Listener, String> {
    let listener = start(openssl, pem, port, count, &["-quiet"])?;
    let deadline = Instant::now() + START_TIMEOUT;
    while !listens() {
        if Instant::now() >= deadline {
            return Err("the account server did not start".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(listener)
}

fn start(
    mut openssl: Command,
    pem: &str,
    port: u16,
    count: u32,
    more: &[&str],
) -> Result<Listener, String> {
    let mut child = openssl
        .args(["s_server", "-accept", &format!("127.0.0.1:{port}")])
        .args(["-naccept", &count.to_string()])
        .args(["-tls1_3", "-num_tickets", "0"])
        .args(["-ciphersuites", "TLS_AES_128_GCM_SHA256"])
        .args(["-cert", pem, "-key", pem])
        .args(more)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start openssl: {e}"))?;
    let stdin = child.stdin.take();
    let mut stdout = BufReader::new(child.stdout.take().ok_or("no output of openssl")?);
    let (tx, output) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(bytes) = stdout.fill_buf().map(<[u8]>::to_vec) {
            stdout.consume(bytes.len());
            if bytes.is_empty() || tx.send(bytes).is_err() {
                return;
            }
        }
    });
    Ok(Listener {
        child,
        stdin,
        output,
    })
}

impl Listener {
    /// Wait until `find` finds something in what openssl says from now on.
    fn wait<T>(&mut self, limit: Duration, find: impl Fn(&[u8]) -> Option<T>) -> Result<T, String> {
        let deadline = Instant::now() + limit;
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => seen.extend(bytes),
                Err(mpsc::RecvTimeoutError::Timeout) => return Err("nothing in time".into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("openssl ended".into()),
            }
            if let Some(found) = find(&seen) {
                return Ok(found);
            }
        }
    }

    /// Wait for the next request, which [`Self::send`] is to answer.
    pub(crate) fn request(&mut self, limit: Duration) -> Result<Request, String> {
        self.wait(limit, Request::find)
            .map_err(|e| format!("no request: {e}"))
    }

    fn send(&mut self, reply: Reply, request: &Request) -> Result<(), String> {
        if let (Some(bytes), Some(stdin)) = (reply.bytes(request), &mut self.stdin) {
            // One write: openssl reads commands of its own at the start of each.
            stdin
                .write_all(bytes.as_bytes())
                .and_then(|()| stdin.flush())
                .map_err(|e| format!("cannot answer: {e}"))?;
        }
        Ok(())
    }

    /// Wait for the next request, answer it with `reply`, and go on listening.
    pub(crate) fn answer_next(&mut self, reply: Reply, limit: Duration) -> Result<Request, String> {
        let request = self.request(limit).map_err(|e| format!("{reply:?}: {e}"))?;
        self.send(reply, &request)?;
        Ok(request)
    }

    /// Wait for the last request, answer it with `reply`, and stop listening.
    pub(crate) fn answer(mut self, reply: Reply, limit: Duration) -> Result<Request, String> {
        let request = self.request(limit).map_err(|e| format!("{reply:?}: {e}"))?;
        self.finish(reply, &request)?;
        Ok(request)
    }

    /// Answer the last request with `reply`, and stop listening.
    pub(crate) fn finish(mut self, reply: Reply, request: &Request) -> Result<(), String> {
        self.send(reply, request)?;
        if reply != Reply::Cut {
            // The machine hangs up when it has the answer. Until then the end
            // of the input would cut it short.
            let deadline = Instant::now() + START_TIMEOUT;
            while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // openssl hangs up when its input ends.
        self.stdin = None;
        let deadline = Instant::now() + START_TIMEOUT;
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() >= deadline {
                return Err("the account server did not end".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrived(path: &str, header: &str, body: &str) -> Vec<u8> {
        format!(
            "-----BEGIN SSL SESSION PARAMETERS-----\nCIPHER is X\nPOST {path} HTTP/1.1\r\nHost: {HOST}\r\n{header}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[test]
    fn an_image_for_people_signs_in_to_the_real_service_only() {
        let root = repo_root();
        let service = std::fs::read(root.join(SERVICE_ROOT)).expect("the service's root");
        let image = [b"..", &service[..], b".."].concat();
        assert_eq!(for_people(&root, &image), Ok(()));
        assert!(for_people(&root, b"....").is_err());
        assert!(for_people(&root, &image[..service.len()]).is_err());
        for lane in [LANE_MARK, LANE_ROOT] {
            let image = [&image[..], lane.as_bytes()].concat();
            assert!(for_people(&root, &image).is_err(), "{lane}");
        }
    }

    /// What `for_people` looks for is what a lane's kernel has, and the other
    /// kernel has nothing of it.
    #[test]
    fn the_lanes_root_is_only_in_a_build_that_says_so() {
        let root = repo_root();
        let read = |path: &str| std::fs::read_to_string(root.join(path)).expect(path);
        let account = read("kernel/src/account.rs");
        let lane = "#[cfg(feature = \"lane-account\")]\npub(crate) const ";
        let people = "#[cfg(not(feature = \"lane-account\"))]\npub(crate) const ";
        assert!(account.contains(&format!("{lane}LANE_MARK: &str = \"{LANE_MARK}\";")));
        assert!(account.contains(&format!(
            "{people}ROOT_CA: &[u8] = include_bytes!(\"gts_root_r4.der\");"
        )));
        assert!(account.contains(&format!(
            "{lane}ROOT_CA: &[u8] = include_bytes!(env!(\"REEMPLAZO_LANE_ROOT\"));"
        )));
        assert_eq!(account.matches("REEMPLAZO_LANE_ROOT").count(), 1);
        // No key signs drivers for people yet, so their system takes none. A
        // lane's key comes only from outside, with the lane's mark.
        assert!(account.contains(&format!(
            "{people}DRIVER_KEYS: &[driver_wire::package::Key] = &[];"
        )));
        assert!(account.contains(&format!(
            "{lane}DRIVER_KEYS: &[driver_wire::package::Key] = "
        )));
        assert_eq!(account.matches("DRIVER_KEYS").count(), 2);
        assert_eq!(account.matches("REEMPLAZO_LANE_DRIVER_KEY").count(), 1);
        // Without a key nothing is downloaded, and nothing else checks one.
        let work = read("kernel/src/userland/driver_work.rs");
        let guard = "_ if account::DRIVER_KEYS.is_empty() => Next::Refuse(Reason::NoKey),";
        assert_eq!(work.matches(guard).count(), 1);
        assert_eq!(work.matches("keys: account::DRIVER_KEYS,").count(), 1);
        assert_eq!(work.matches("DRIVER_KEYS").count(), 3);
        assert!(OPENSSL_CONFIG.contains(LANE_ROOT));
        // Nobody else turns the feature on, and nothing skips a check with it.
        assert!(read("kernel/Cargo.toml").contains("\nlane-account = []\n"));
        assert!(!read("kernel/Cargo.toml").contains("default = ["));
        assert!(!read("kernel/src/tls.rs").contains("feature"));
        let tls = read("kernel/src/tls.rs");
        assert_eq!(tls.matches("crate::account::ROOT_CA").count(), 1);

        // The image for people is built without it, and checked before it gets
        // its name.
        let build = read("xtask/src/build.rs");
        let user = &build[build.find("pub(crate) fn iso_user(").expect("iso_user")..];
        let user = &user[..user.find("\n}\n").expect("its end")];
        let at = |text: &str| user.find(text).expect(text);
        assert!(at("account_mock::for_people(root, &bytes)") < at("target/reemplazo.iso"));
        assert!(!user.contains("lane_kernel"));
        let kernel = &build[build.find("fn build_kernel(").expect("build_kernel")..];
        assert!(!kernel[..kernel.find("\n}\n").expect("its end")].contains("features"));
    }

    /// The roots in the kernel are the files whose hash `tls.rs` states, tried
    /// in that order, and the account's host has only its own. ISRG Root X1
    /// signs with RSA, so without `rsa` it would match no chain.
    #[test]
    fn the_pinned_roots_are_the_documented_ones() {
        use sha2::{Digest, Sha256};
        let root = repo_root();
        let read = |path: &str| std::fs::read_to_string(root.join(path)).expect(path);
        let tls = read("kernel/src/tls.rs");
        for (name, file) in [
            ("ROOT_CA", "usertrust_ecc_ca.der"),
            ("ISRG_ROOT_X1", "isrg_root_x1.der"),
        ] {
            let der = std::fs::read(root.join("kernel/src").join(file)).expect(file);
            let hash: String = Sha256::digest(der)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let pin =
                format!("/// sha256 = {hash}\nconst {name}: &[u8] = include_bytes!(\"{file}\");");
            assert_eq!(tls.matches(&pin).count(), 1, "{file}");
        }
        assert_eq!(tls.matches("include_bytes!").count(), 2);
        assert!(tls.contains("(crate::account::ROOT_CA, &[])"));
        assert!(tls.contains("(ISRG_ROOT_X1, &[ROOT_CA])"));
        let manifest = read("kernel/Cargo.toml");
        let line = manifest
            .lines()
            .find(|line| line.starts_with("embedded-tls = "))
            .expect("embedded-tls");
        assert!(line.contains("\"rsa\""));
    }

    #[test]
    fn a_request_is_read_once_it_is_whole() {
        let body = login_json(GOOD);
        let output = arrived("/login", "", &body);
        for cut in 0..output.len() {
            assert_eq!(Request::find(&output[..cut]), None);
        }
        let request = Request::find(&output).expect("a request");
        assert_eq!(request.is_login(GOOD), Ok(()));
        assert!(request.is_login(SECOND).is_err());
        assert!(request.is_list(credential()).is_err());
    }

    #[test]
    fn a_list_is_read_back_to_the_last_byte() {
        let mut body = [0; request::BODY_CAP];
        let len = request::body(&[VGA, VGA], "0.1.0", &mut body).expect("a body");
        let body = std::str::from_utf8(&body[..len]).expect("text");
        let bearer = format!("Authorization: Bearer {}\r\n", credential());
        let request = Request::find(&arrived("/drivers", &bearer, body)).expect("a request");
        assert_eq!(request.is_list(credential()), Ok(vec![VGA, VGA]));
        assert!(request.is_list(OLD_CREDENTIAL).is_err());
        let more = body.replacen("\"bus\"", "\"mac\":\"52:54\",\"bus\"", 1);
        let request = Request::find(&arrived("/drivers", &bearer, &more)).expect("a request");
        assert!(request.is_list(credential()).is_err());
    }

    #[test]
    fn the_answers_are_the_services() {
        let mut body = [0; request::BODY_CAP];
        let len = request::body(&[VGA], "0.1.0", &mut body).expect("a body");
        let body = std::str::from_utf8(&body[..len]).expect("text");
        let request = Request::find(&arrived("/drivers", "", body)).expect("a request");
        let reply = |reply: Reply| reply.bytes(&request);
        let list = reply(Reply::Preparing).expect("an answer");
        let (head, json) = list.split_once("\r\n\r\n").expect("a head");
        assert_eq!(header(head, "Retry-After"), Some("3600"));
        assert!(driver_wire::answer::parse(json.as_bytes(), &[VGA]).is_ok());
        let busy = reply(Reply::TooMany(5)).expect("an answer");
        assert!(busy.starts_with("HTTP/1.1 429 ") && busy.contains("\r\nRetry-After: 5\r\n"));
        assert_eq!(reply(Reply::Cut), None);
        assert_eq!(credential().len(), 43);
        assert!([GOOD, SECOND, WRONG].iter().all(|code| {
            code.len() == mmpolicy::setup::CODE_LEN
                && code
                    .chars()
                    .all(|c| mmpolicy::setup::code_char(c) == Some(c as u8))
        }));
    }

    #[test]
    fn the_certificates_are_made_for_the_services_name() {
        let dir = std::env::temp_dir().join(format!("reemplazo-lane-{}", std::process::id()));
        certificates(&dir).expect("certificates");
        let root = std::fs::read(dir.join("root.der")).expect("root");
        assert!(
            root.windows(LANE_ROOT.len())
                .any(|w| w == LANE_ROOT.as_bytes())
        );
        let checked = Command::new("openssl")
            .args(["verify", "-CAfile", "root.pem", "-purpose", "sslserver"])
            .arg("leaf.pem")
            .current_dir(&dir)
            .output()
            .expect("openssl");
        std::fs::remove_dir_all(&dir).expect("the test's own directory");
        assert!(checked.status.success());
    }

    /// The server itself, with a client of this computer. It is by hand because
    /// it needs OpenSSL 3, which macOS does not bring; the lanes use the
    /// container's.
    #[test]
    #[ignore = "needs OpenSSL 3 on this computer"]
    fn the_server_answers_and_hangs_up() {
        let dir = std::env::temp_dir().join(format!("reemplazo-server-{}", std::process::id()));
        certificates(&dir).expect("certificates");
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect(name);
        let pem = dir.join("lane.pem");
        std::fs::write(&pem, read("leaf.pem") + &read("leaf.key")).expect("lane.pem");
        let pem = pem.display().to_string();
        let limit = Duration::from_secs(20);
        // Another client can be tried with `LANE_CLIENT=<program>`, which gets
        // the port, the root's file and the body.
        let client = std::env::var("LANE_CLIENT").ok();
        let body = login_json(GOOD);
        for (at, (reply, wanted)) in [
            (Reply::Grant, credential()),
            (Reply::TooMany(5), "Retry-After: 5"),
            (Reply::Status(401), "HTTP/1.1 401"),
            (Reply::Cut, ""),
        ]
        .into_iter()
        .enumerate()
        {
            let port = 20_000 + (std::process::id() % 20_000) as u16 + at as u16;
            let listener = serve(Command::new("openssl"), &pem, port, 1).expect("a server");
            let mut command = match &client {
                Some(program) => {
                    let mut command = Command::new(program);
                    command.arg(port.to_string()).arg(dir.join("root.der"));
                    command.arg(&body);
                    command
                }
                None => {
                    let mut command = Command::new("openssl");
                    command.args(["s_client", "-quiet", "-verify_return_error"]);
                    command.args(["-connect", &format!("127.0.0.1:{port}")]);
                    command.args(["-verify_hostname", HOST, "-CAfile"]);
                    command.arg(dir.join("root.pem"));
                    command
                }
            };
            let mut peer = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("a client");
            let request = arrived("/login", "", &body);
            let start = request
                .windows(5)
                .position(|w| w == b"POST ")
                .expect("POST");
            let mut stdin = peer.stdin.take().expect("its input");
            let _ = stdin.write_all(&request[start..]);
            let heard = std::thread::spawn(move || {
                let mut heard = Vec::new();
                let mut stdout = peer.stdout.take().expect("its output");
                let mut piece = [0; 4096];
                // Hang up with the whole answer, as the kernel does.
                while let Ok(n @ 1..) = stdout.read(&mut piece) {
                    heard.extend_from_slice(&piece[..n]);
                    if heard.ends_with(b"}") || heard.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let _ = peer.kill();
                let _ = peer.wait();
                String::from_utf8_lossy(&heard).into_owned()
            });
            let begun = Instant::now();
            let request = listener.answer(reply, limit).expect("a request");
            assert_eq!(request.is_login(GOOD), Ok(()));
            let heard = heard.join().expect("the client");
            println!("{reply:?} in {:?}: {heard:?}", begun.elapsed());
            assert!(heard.contains(wanted), "{reply:?}: {heard:?}");
            assert_eq!(heard.contains("HTTP/1.1"), reply != Reply::Cut);
        }
        std::fs::remove_dir_all(&dir).expect("the test's own directory");
    }
}
