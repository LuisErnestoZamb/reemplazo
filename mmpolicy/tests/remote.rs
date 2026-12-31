//! The SSH service's ports.

use mmpolicy::remote::may_bind;

/// Those that the kernel passes (`kernel/src/sshd/ring3.rs`): the service, the
/// log and the screenshot.
const TRUSTED: [u16; 3] = [22, 2224, 2226];

#[test]
fn only_the_service_gets_its_ports() {
    let service = Some(7);
    for port in TRUSTED {
        assert!(may_bind(service, 7, &TRUSTED, port), "{port}");
        assert!(!may_bind(service, 8, &TRUSTED, port), "{port}");
        assert!(may_bind(None, 8, &TRUSTED, port), "{port}: no service");
    }
    // 2222 was the service's once.
    for port in [1, 23, 2222, 2223, 2225, 8080] {
        assert!(may_bind(service, 8, &TRUSTED, port), "{port}");
    }
}
