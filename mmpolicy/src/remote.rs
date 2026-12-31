//! What the SSH service has for itself.

/// May `pid` listen on `port`? Once there is a `service`, the `trusted` ports are
/// for it alone, also while nobody listens on them.
pub fn may_bind(service: Option<u32>, pid: u32, trusted: &[u16], port: u16) -> bool {
    service.is_none_or(|service| service == pid) || !trusted.contains(&port)
}
