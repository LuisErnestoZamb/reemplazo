//! The part of the lanes' account service that has drivers (issue #44): one
//! `openssl s_server` for many requests. It answers every list, and gives the
//! packages, by what the lane says now.
//!
//! The packages are written here from the protocol in `driver-wire/src/lib.rs`, apart from the
//! code that reads them, and signed with a key made for each run. Their module
//! is no driver, and the system stores it and refuses to start it, unless the
//! lane brings a real one of `driver_module` (`smoke-trial`).

use std::sync::{Arc, Mutex, OnceLock};

use driver_wire::request::PciId;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

use super::account_mock::{Listener, Request, credential, header};
use super::*;

/// As the lane's kernel has it (`kernel/src/account.rs`).
const KEY_ID: u32 = 1;

/// The same for the system's own checks, on this computer.
pub(crate) fn trusted() -> driver_wire::package::Key {
    driver_wire::package::Key {
        id: KEY_ID,
        public: public_key(),
    }
}

fn key() -> &'static SigningKey {
    static KEY: OnceLock<SigningKey> = OnceLock::new();
    KEY.get_or_init(|| {
        let mut seed = [0u8; 32];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut seed))
            .expect("random bytes");
        SigningKey::from_bytes(&seed)
    })
}

/// What the lane's kernel checks packages with.
pub(crate) fn public_key() -> [u8; 32] {
    key().verifying_key().to_bytes()
}

/// How a package goes wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    None,
    /// The signature is of something else.
    Signature,
    /// The connection breaks in the middle, once.
    Cut,
    /// The service sends more than it announced.
    Size,
}

/// A driver for one device.
#[derive(Clone, Debug)]
pub(crate) struct Offer {
    pub(crate) name: &'static str,
    pub(crate) vendor: u16,
    pub(crate) device: u16,
    pub(crate) build: u64,
    pub(crate) channel: &'static str,
    pub(crate) fault: Fault,
    /// A real driver. It has every byte, so the service needs
    /// `account_mock::listen_any_bytes`, and [`Fault::Cut`] does not work there.
    pub(crate) module: Option<Arc<[u8]>>,
}

/// Of a package's module: three pieces of the disk, and not a whole sector.
const MODULE: usize = 100_001;

impl Offer {
    fn path(&self) -> String {
        format!("/drivers/packages/{}/{}/x86_64/1", self.name, self.build)
    }

    /// The bytes of its package.
    pub(crate) fn package(&self) -> Vec<u8> {
        // `s_server` takes a letter at the start of what it reads for a command
        // of its own, so the module has no letters.
        let none = || {
            (0..MODULE)
                .map(|at| 0x80 | (at as u64 * 31 + at as u64 / 251 + self.build) as u8)
                .collect()
        };
        let module = self.module.clone().unwrap_or_else(none);
        pack(&Contents {
            name: self.name,
            build: self.build,
            driver_abi: 1,
            device: (self.vendor, self.device),
            channel: self.channel,
            module: &module,
            signature_is_good: self.fault != Fault::Signature,
        })
    }
}

pub(crate) struct Contents<'a> {
    pub(crate) name: &'a str,
    pub(crate) build: u64,
    pub(crate) driver_abi: u32,
    /// The PCI vendor and device it is for.
    pub(crate) device: (u16, u16),
    pub(crate) channel: &'a str,
    pub(crate) module: &'a [u8],
    pub(crate) signature_is_good: bool,
}

/// The bytes of a package.
pub(crate) fn pack(contents: &Contents<'_>) -> Vec<u8> {
    let Contents {
        name,
        build,
        driver_abi,
        device: (vendor, device),
        channel,
        module,
        signature_is_good,
    } = *contents;
    let hash: String = Sha256::digest(module)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let manifest = format!(
        r#"{{"name":"{name}","build":{build},"driver_abi":{driver_abi},"arch":"x86_64","module_sha256":"{hash}","module_size":{},"match":[{{"bus":"pci","vendor_id":"{vendor:04x}","device_id":"{device:04x}"}}],"uses":["mmio","dma","irq"],"channel":"{channel}","commit":"{}"}}"#,
        module.len(),
        "a1".repeat(20),
    );
    let mut head = KEY_ID.to_le_bytes().to_vec();
    head.extend((manifest.len() as u32).to_le_bytes());
    head.extend((module.len() as u32).to_le_bytes());
    let mut signed = b"reemplazo-driver-v1\n".to_vec();
    signed.extend(&head);
    signed.extend(manifest.as_bytes());
    if !signature_is_good {
        signed.push(b' ');
    }
    let signature = key().sign(&signed).to_bytes();
    [
        b"RZDRV001",
        &head[..],
        &signature,
        manifest.as_bytes(),
        module,
    ]
    .concat()
}

/// What the service says now, and what it was asked.
#[derive(Default)]
struct Now {
    /// Every device without an offer is being prepared.
    offer: Option<Offer>,
    /// It does not know the credential any more.
    signed_out: bool,
    lists: usize,
    /// The requests for packages: the path, and where they start.
    fetched: Vec<(String, usize)>,
    /// What was wrong with a request.
    wrong: Option<String>,
}

pub(crate) struct Service {
    /// Ends `openssl`, and with it the thread.
    _listener: Listener,
    now: Arc<Mutex<Now>>,
}

/// So short that a lane does not wait long, and long enough to be seen.
const RETRY_S: u32 = 3;
/// For `s_server` to read what was sent apart from the command that follows.
const APART: Duration = Duration::from_secs(1);

enum Answer {
    Whole(Vec<u8>),
    /// Send this, and break the connection.
    Cut(Vec<u8>),
}

fn answer(status: u16, headers: &str, body: &[u8], len: usize) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status} Lane\r\n{headers}Content-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    [head.as_bytes(), body].concat()
}

impl Now {
    fn answer(&mut self, request: &Request) -> Answer {
        if !request.has(credential()) {
            self.wrong = Some(format!(
                "a request without the credential: {}",
                request.path
            ));
        }
        if self.signed_out {
            self.lists += 1;
            return Answer::Whole(answer(401, "", b"", 0));
        }
        if request.path == "/drivers" {
            return Answer::Whole(self.list(request));
        }
        let from = match header(&request.head, "Range") {
            None => Some(0),
            Some(range) => range
                .strip_prefix("bytes=")
                .and_then(|range| range.strip_suffix('-')?.parse().ok()),
        };
        let offer = self.offer.as_mut().filter(|o| o.path() == request.path);
        let (Some(offer), Some(from)) = (offer, from) else {
            self.wrong = Some(format!("nobody offered {:?}", request.head));
            return Answer::Whole(answer(404, "", b"", 0));
        };
        self.fetched.push((request.path.clone(), from));
        let mut bytes = offer.package();
        let len = bytes.len();
        if offer.fault == Fault::Size {
            bytes.extend([0x80; 5]);
        }
        let Some(rest) = bytes.get(from..).filter(|rest| !rest.is_empty()) else {
            self.wrong = Some(format!("nothing is left from {from}"));
            return Answer::Whole(answer(416, "", b"", 0));
        };
        let (status, range) = match from {
            0 => (200, String::new()),
            _ => (
                206,
                format!("Content-Range: bytes {from}-{}/{len}\r\n", len - 1),
            ),
        };
        let mut whole = answer(status, &range, rest, rest.len());
        if offer.fault == Fault::Cut {
            offer.fault = Fault::None;
            whole.truncate(whole.len() / 2);
            return Answer::Cut(whole);
        }
        Answer::Whole(whole)
    }

    fn list(&mut self, request: &Request) -> Vec<u8> {
        self.lists += 1;
        if let Err(e) = request.is_list(credential()) {
            self.wrong = Some(e);
        }
        let device = |id: &PciId| {
            let ids = format!(
                r#""vendor_id":"{:04x}","device_id":"{:04x}""#,
                id.vendor, id.device
            );
            match self
                .offer
                .as_ref()
                .filter(|o| (o.vendor, o.device) == (id.vendor, id.device))
            {
                None => format!(r#"{{{ids},"status":"preparing"}}"#),
                Some(offer) => format!(
                    r#"{{{ids},"status":"available","channel":"{}","driver":{{"name":"{}","build":{},"size":{},"url":"{}"}}}}"#,
                    offer.channel,
                    offer.name,
                    offer.build,
                    offer.package().len(),
                    offer.path()
                ),
            }
        };
        let devices: Vec<_> = request.devices().iter().map(device).collect();
        let body = format!(r#"{{"schema":1,"devices":[{}]}}"#, devices.join(","));
        let headers = format!("Content-Type: application/json\r\nRetry-After: {RETRY_S}\r\n");
        answer(200, &headers, body.as_bytes(), body.len())
    }
}

impl Service {
    /// Start on a listener that takes many connections.
    pub(crate) fn start(mut listener: Listener) -> Result<Self, String> {
        let mut stdin = listener.stdin.take().ok_or("no input of openssl")?;
        let output = std::mem::replace(&mut listener.output, mpsc::channel().1);
        let now = Arc::new(Mutex::new(Now::default()));
        let shared = Arc::clone(&now);
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            // Until openssl ends.
            while let Ok(bytes) = output.recv() {
                seen.extend(bytes);
                let Some(request) = Request::find(&seen) else {
                    continue;
                };
                // The machine sends the next one once it has this answer.
                seen.clear();
                let Ok(answer) = shared.lock().map(|mut now| now.answer(&request)) else {
                    return;
                };
                let sent = match answer {
                    Answer::Whole(bytes) => stdin.write_all(&bytes).and_then(|()| stdin.flush()),
                    Answer::Cut(bytes) => stdin
                        .write_all(&bytes)
                        .and_then(|()| stdin.flush())
                        .and_then(|()| {
                            std::thread::sleep(APART);
                            // Its command to drop this connection and wait for
                            // the next.
                            stdin.write_all(b"q\n")
                        })
                        .and_then(|()| stdin.flush()),
                };
                if sent.is_err() {
                    return;
                }
            }
        });
        Ok(Service {
            _listener: listener,
            now,
        })
    }

    fn now<T>(&self, f: impl FnOnce(&mut Now) -> T) -> Result<T, String> {
        let mut now = self.now.lock().map_err(|_| "the service broke")?;
        match now.wrong.take() {
            Some(wrong) => Err(format!("the service was asked: {wrong}")),
            None => Ok(f(&mut now)),
        }
    }

    /// From now on it has this one.
    pub(crate) fn offer(&self, offer: Offer) -> Result<(), String> {
        self.now(|now| now.offer = Some(offer))
    }

    pub(crate) fn sign_out(&self) -> Result<(), String> {
        self.now(|now| now.signed_out = true)
    }

    /// Lists so far.
    pub(crate) fn lists(&self) -> Result<usize, String> {
        self.now(|now| now.lists)
    }

    /// Where the requests for `build` started, in their order.
    pub(crate) fn fetched(&self, build: u64) -> Result<Vec<usize>, String> {
        let build = build.to_string();
        self.now(|now| {
            let of_it = now
                .fetched
                .iter()
                .filter(|(asked, _)| asked.split('/').nth(4) == Some(&build));
            of_it.map(|&(_, from)| from).collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use driver_wire::package::{Context, Key, Purpose, Refusal, verify};
    use driver_wire::{ARCH, DRIVER_ABI, answer};

    const HDA: PciId = PciId {
        vendor: 0x8086,
        device: 0x2668,
        subsystem_vendor: 0x1af4,
        subsystem: 0x1100,
        class: 4,
        subclass: 3,
        prog_if: 0,
        revision: 1,
    };

    fn offer(fault: Fault) -> Offer {
        Offer {
            name: "hda",
            module: None,
            vendor: HDA.vendor,
            device: HDA.device,
            build: 7,
            channel: "experimental",
            fault,
        }
    }

    fn request(line: &str, headers: &str, body: &str) -> Request {
        let text = format!(
            "x\n{line} HTTP/1.1\r\nHost: api.nidevaina.com\r\nAuthorization: Bearer {}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            credential(),
            body.len()
        );
        Request::find(text.as_bytes()).expect("a request")
    }

    fn split(answer: &[u8]) -> (String, &[u8]) {
        let end = answer
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("a head");
        let head = String::from_utf8_lossy(&answer[..end]).into_owned();
        (head, &answer[end + 4..])
    }

    /// The system's own checks take a package written here, and see the fault.
    #[test]
    fn the_packages_are_what_the_system_checks() {
        let keys = [Key {
            id: KEY_ID,
            public: public_key(),
        }];
        let context = Context {
            keys: &keys,
            revoked_keys: &[],
            revoked_builds: &[],
            set_aside: &[],
            installed: &[],
            arch: ARCH,
            driver_abi: DRIVER_ABI,
            device: HDA,
            purpose: Purpose::Install,
        };
        let good = offer(Fault::None).package();
        assert!(verify(&good, &context).is_ok());
        let bad = offer(Fault::Signature).package();
        assert!(matches!(verify(&bad, &context), Err(Refusal::Signature)));
        assert!(good[good.len() - MODULE..].iter().all(|b| b >> 7 == 1));
    }

    #[test]
    fn the_service_answers_what_the_lane_says() {
        let mut now = Now::default();
        let mut body = [0; driver_wire::request::BODY_CAP];
        let len = driver_wire::request::body(&[HDA], "0.1.0", &mut body).expect("a body");
        let list = request(
            "POST /drivers",
            "",
            std::str::from_utf8(&body[..len]).expect("text"),
        );
        let whole = |answer: Answer| match answer {
            Answer::Whole(bytes) => bytes,
            Answer::Cut(_) => panic!("cut"),
        };
        let first = whole(now.answer(&list));
        let parsed = answer::parse(split(&first).1, &[HDA]).expect("an answer");
        assert!(matches!(parsed.devices[..], [answer::Status::Preparing]));

        now.offer = Some(offer(Fault::Cut));
        let second = whole(now.answer(&list));
        let parsed = answer::parse(split(&second).1, &[HDA]).expect("an answer");
        let answer::Status::Available(found) = &parsed.devices[0] else {
            panic!("not offered");
        };
        let package = offer(Fault::None).package();
        assert_eq!((found.build, found.size), (7, package.len()));

        // Half of it, once, and then the rest.
        let get = format!("GET {}", found.url);
        assert!(matches!(now.answer(&request(&get, "", "")), Answer::Cut(_)));
        let rest = whole(now.answer(&request(&get, "Range: bytes=32768-\r\n", "")));
        let (head, rest) = split(&rest);
        assert!(head.starts_with("HTTP/1.1 206 "));
        assert!(head.contains(&format!(
            "bytes 32768-{}/{}",
            package.len() - 1,
            package.len()
        )));
        assert_eq!(rest, &package[32768..]);
        assert_eq!(now.fetched.len(), 2);
        assert_eq!((now.lists, &now.wrong), (2, &None));
        now.answer(&request("GET /other", "", ""));
        assert!(now.wrong.is_some());
    }

    /// The server itself, with a client of this computer, as in
    /// `account_mock`: one openssl for all, also after a cut.
    #[test]
    #[ignore = "needs OpenSSL 3 on this computer"]
    fn one_server_gives_everything() {
        let dir = std::env::temp_dir().join(format!("reemplazo-drivers-{}", std::process::id()));
        account_mock::certificates(&dir).expect("certificates");
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect(name);
        let pem = dir.join("lane.pem");
        std::fs::write(&pem, read("leaf.pem") + &read("leaf.key")).expect("lane.pem");
        let port = 40_010 + (std::process::id() % 20_000) as u16;
        let pem = pem.display().to_string();
        let ask = |port: u16, line: &str, headers: &str| {
            let mut peer = Command::new("openssl")
                .args(["s_client", "-quiet", "-verify_return_error"])
                .args(["-connect", &format!("127.0.0.1:{port}")])
                .arg("-CAfile")
                .arg(dir.join("root.pem"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("a client");
            let mut stdin = peer.stdin.take().expect("its input");
            let bearer = format!("Authorization: Bearer {}\r\n", credential());
            let text =
                format!("{line} HTTP/1.1\r\nHost: api.nidevaina.com\r\n{bearer}{headers}\r\n");
            stdin.write_all(text.as_bytes()).expect("sent");
            let mut heard = Vec::new();
            let mut stdout = peer.stdout.take().expect("its output");
            let mut piece = [0; 4096];
            while let Ok(n @ 1..) = stdout.read(&mut piece) {
                heard.extend_from_slice(&piece[..n]);
                // Hang up with the whole answer, as the kernel does.
                let end = heard.windows(4).position(|w| w == b"\r\n\r\n");
                let whole = end.is_some_and(|end| {
                    let head = String::from_utf8_lossy(&heard[..end]).into_owned();
                    let len = header(&head, "Content-Length").and_then(|len| len.parse().ok());
                    len.is_some_and(|len: usize| heard.len() >= end + 4 + len)
                });
                if whole {
                    break;
                }
            }
            let _ = peer.kill();
            let _ = peer.wait();
            heard
        };
        let listener =
            account_mock::serve(Command::new("openssl"), &pem, port, 100).expect("a server");
        let service = Service::start(listener).expect("the service");
        service.offer(offer(Fault::Cut)).expect("an offer");
        let package = offer(Fault::None).package();
        let get = format!("GET {}", offer(Fault::None).path());
        let cut = ask(port, &get, "");
        let part = split(&cut).1;
        assert!(part.len() < package.len() && package.starts_with(part));
        assert!(part.len() > 32768, "{}", part.len());
        let rest = ask(port, &get, "Range: bytes=32768-\r\n");
        assert_eq!(split(&rest).1, &package[32768..]);
        assert_eq!(split(&ask(port, &get, "")).1, package);
        assert_eq!(service.fetched(7), Ok(vec![0, 32768, 0]));
        drop(service);

        // Another server, for a driver full of what would be commands.
        let port = port + 1;
        let taken = || std::net::TcpListener::bind(("127.0.0.1", port)).is_err();
        let listener =
            account_mock::serve_any_bytes(Command::new("openssl"), &pem, port, 100, taken)
                .expect("a server");
        let service = Service::start(listener).expect("the service");
        for letter in *b"QqPRrKkcSB\n" {
            let real = Offer {
                module: Some(vec![letter; 200_000].into()),
                ..offer(Fault::None)
            };
            service.offer(real.clone()).expect("an offer");
            assert!(split(&ask(port, &get, "")).1 == real.package(), "{letter}");
        }
        drop(service);
        std::fs::remove_dir_all(&dir).expect("the test's own directory");
    }
}
