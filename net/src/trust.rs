//! Which pinned root to try next when a server's chain does not end in the
//! last one tried. The TLS library takes one root per handshake, so a host
//! with several gets one handshake for each.

/// The next root and the ones after it, or `None` when the connection must
/// fail: `rest` is empty, or the handshake failed for another reason than the
/// certificate, which no other root mends.
#[must_use]
pub fn next_root<R: Copy>(certificate_refused: bool, rest: &[R]) -> Option<(R, &[R])> {
    if !certificate_refused {
        return None;
    }
    let (next, rest) = rest.split_first()?;
    Some((*next, rest))
}

#[cfg(test)]
mod tests {
    use super::next_root;

    #[test]
    fn a_refused_certificate_goes_through_every_root_once_in_order() {
        assert_eq!(next_root(true, &["b", "c"]), Some(("b", &["c"][..])));
        assert_eq!(next_root(true, &["c"]), Some(("c", &[][..])));
        assert_eq!(next_root::<&str>(true, &[]), None);
    }

    #[test]
    fn another_failure_tries_no_other_root() {
        assert_eq!(next_root(false, &["b", "c"]), None);
        assert_eq!(next_root::<&str>(false, &[]), None);
    }
}
