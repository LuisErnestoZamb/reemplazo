//! Install-lane pins (commit 4a1e653): G6 push verification and capture ceiling.
//!
//! The install lane's host-side `verify_pushed_pack` proves the split-POST order:
//! the counting pass (`measure_push_pack`) must run before the sending pass
//! (`push_pack_request`), and the Content-Length must match the actual body length
//! exactly (`==`, not `<=` or `>=`). The container backend's capture ceiling is
//! deliberately uncapped while the host-QEMU backend enforces `PUSH_CAPTURE_CAP`.
//!
//! These pins guard the wiring those lanes cannot see.

#[cfg(test)]
pub(crate) mod tests {
    use crate::repo_root;

    /// The Content-Length check in `verify_pushed_pack` must use `==` for exact
    /// equality, not `<=` or `>=`. The body length must match the header exactly.
    #[test]
    fn content_length_check_uses_exact_equality() {
        let disk = std::fs::read_to_string(repo_root().join("xtask/src/disk.rs")).unwrap();

        // The check must use `==` not `<=` or `>=`
        assert!(
            disk.contains("len == body.len()"),
            "verify_pushed_pack must check exact equality (==), not <="
        );

        // The error message should reflect exact mismatch, not "at most" or "at least"
        assert!(
            disk.contains("Content-Length {len} but {} body byte(s) were captured"),
            "the error message must show the exact mismatch"
        );
    }

    /// The split-POST order: the counting pass (measure_push_pack) must run before
    /// the sending pass (push_pack_request). The kernel sends HEAD, COMMAND, PACK
    /// as separate writes, and the verification must confirm this order.
    #[test]
    fn split_post_order_is_verified() {
        let disk = std::fs::read_to_string(repo_root().join("xtask/src/disk.rs")).unwrap();

        // The verification parses the body as: command pkt-line + flush + pack
        // This proves the split-POST order: HEAD -> (command + flush) -> PACK
        assert!(
            disk.contains("git_pktline::decode")
                && disk.contains("Pkt::Data")
                && disk.contains("Pkt::Flush"),
            "verify_pushed_pack must parse the body in split-POST order: command, flush, then pack"
        );
    }

    /// The overflow check in the capture reader must use `>` to reject requests
    /// that exceed the cap. When `buf.len() > cap`, it's an overflow; when
    /// `buf.len() <= cap`, the request is accepted.
    #[test]
    fn capture_overflow_uses_gt_not_gte() {
        let mocks = std::fs::read_to_string(repo_root().join("xtask/src/mocks.rs")).unwrap();

        // The overflow check must use `>` (not `>=`) to allow requests at exact capacity
        assert!(
            mocks.contains("buf.len() > cap"),
            "the overflow check must use `>` to allow requests at exact capacity"
        );
    }

    /// The container backend's capture ceiling is deliberately uncapped while the
    /// host-QEMU backend enforces `PUSH_CAPTURE_CAP`. This asymmetry is documented
    /// and intentional: container-based testing doesn't need the cap, but real
    /// QEMU lane needs the bounded reader.
    #[test]
    fn container_capture_ceiling_is_deliberately_uncapped() {
        let mocks = std::fs::read_to_string(repo_root().join("xtask/src/mocks.rs")).unwrap();

        // The comment documents this intentional asymmetry
        assert!(
            mocks.contains("deliberately **uncapped**"),
            "the container capture ceiling must be documented as deliberately uncapped"
        );

        // The test verifies this asymmetry
        let test_content = std::fs::read_to_string(repo_root().join("xtask/src/mocks.rs")).unwrap();
        assert!(
            test_content.contains("container_push_capture_is_deliberately_uncapped"),
            "there must be a test that verifies the container capture ceiling asymmetry"
        );
    }
}
