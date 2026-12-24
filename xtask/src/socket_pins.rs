//! Host-side source pins for the socket slot lifecycle (ABI 73, issue #13).
//!
//! The kernel is never host-tested (D-11) and its own `#[cfg(test)]` module
//! does not run in any gate, so `sock_open`'s slot bookkeeping had no
//! executed guard: deleting `mark_used(slot)` left every gate green while
//! `decode_socket` rejected the very handle `sock_open` had just minted, so
//! `sock_bind` returned EPERM for the rest of the process's life.
//!
//! These pins project `kernel/src/userland/socket.rs` through the shared
//! comment- and literal-aware projection (`f15_pins`): a comment or a string
//! cannot satisfy a needle, and brace matching scopes each check to the
//! function it names. They pin **where** the lifecycle calls are, not that
//! the netstack behaves — that stays the QEMU lane's job.

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    /// `sock_open` must refuse a live slot, then publish the handle **and**
    /// mark the slot used before returning it. Without `mark_used`, the
    /// returned handle is already dead: `sock_bind` → `decode_socket` sees
    /// `used == 0` and refuses with EPERM. ABI 73 must also stay wired to it.
    #[test]
    fn sock_open_marks_its_slot_used_before_returning_the_handle() {
        let source = code("kernel/src/userland/socket.rs");
        let body = block_after(&source, "pub fn sys_open()", "socket.rs");
        let guard = index_of(
            body,
            ".any(|entry| entry.used.load(Ordering::Relaxed) == 1)",
            "sys_open",
        );
        let store = index_of(body, "store_handle(slot, listen_handle)", "sys_open");
        let used = index_of(body, "mark_used(slot)", "sys_open");
        assert!(
            guard < store && store < used,
            "sys_open must refuse a live slot, then store the handle and mark the slot used"
        );
        assert!(
            body.contains(
                "encode_socket(slot, SOCK_TABLE[slot].generation.load(Ordering::Relaxed))"
            ),
            "sys_open must return the slot's own generation-tagged handle"
        );
        let dispatch = block_after(&source, "pub fn dispatch_socket(", "socket.rs");
        assert!(
            dispatch.contains("73 => sys_open(),"),
            "ABI 73 must dispatch to sys_open"
        );
    }

    /// The slot must be released on both exits the ring-3 sshd relies on —
    /// `sock_close2` and process reaping — and retirement must clear `used`
    /// **and** bump the generation, which is what makes a re-`open` after a
    /// session a fresh handle instead of a reused retired one.
    #[test]
    fn the_slot_is_released_on_close_and_on_exit() {
        let source = code("kernel/src/userland/socket.rs");
        let close = block_after(&source, "pub fn sys_close(", "socket.rs");
        assert!(
            close.contains("release_socket(index)"),
            "sock_close2 must retire the slot it was handed"
        );
        let reap = block_after(&source, "pub fn release_pid(", "socket.rs");
        assert!(
            reap.contains("release_socket(slot)"),
            "a dying process must release its socket slot"
        );
        let retire = block_after(&source, "fn release_socket(", "socket.rs");
        assert!(
            retire.contains("entry.used.store(0")
                && retire.contains("entry.generation.fetch_add(1"),
            "retirement must clear `used` and bump the generation"
        );
    }
}
