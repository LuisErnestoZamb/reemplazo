//! Host-side source pins for the server sockets of programs (ABI 67-73, issues
//! #13 and #87).
//!
//! Which program has which socket is host-tested in `socktable`, with real
//! connections. The kernel itself is never host-tested (D-11): these pins say
//! that its system calls ask that table, and in the right order. They project
//! `kernel/src/userland/socket.rs` through the shared comment- and literal-aware
//! projection (`f15_pins`), so a comment or a string cannot satisfy a needle.

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    /// Every call names what its handle must be, for the calling process.
    #[test]
    fn every_socket_call_asks_whose_handle_it_is() {
        let source = code("kernel/src/userland/socket.rs");
        for (call, asks) in [
            (
                "pub fn sys_open(",
                "programs.listener(pid, heap::admits_for_program)",
            ),
            ("pub fn sys_bind(", "programs.find_listener(handle, pid)"),
            (
                "pub fn sys_listen(",
                "programs.missing(handle, pid, backlog)",
            ),
            ("pub fn sys_accept(", "let listener = (handle, pid);"),
            ("pub fn sys_send(", "= accepted(fd) else {"),
            ("pub fn sys_recv(", "= accepted(fd) else {"),
            ("pub fn sys_close(", "programs.find_server(fd, pid)"),
        ] {
            index_of(block_after(&source, call, "socket.rs"), asks, call);
        }
        let accepted = block_after(&source, "fn accepted(", "socket.rs");
        index_of(
            accepted,
            "programs.find_accepted(fd, current_pid())",
            "accepted",
        );
        let dispatch = block_after(&source, "pub fn dispatch_socket(", "socket.rs");
        index_of(dispatch, "73 => sys_open(),", "dispatch_socket");
        // The listener and the connection are two things.
        for gone in [
            "listen_handle",
            "next_handle",
            "SOCK_HANDLES",
            "static mut SOCK",
        ] {
            assert!(!source.contains(gone), "{gone} is back");
        }
    }

    /// `sock_listen` lets the others run between two steps, and they may use the
    /// network then. What it cannot finish it takes back.
    #[test]
    fn a_long_backlog_neither_stops_the_machine_nor_stays_half_done() {
        let source = code("kernel/src/userland/socket.rs");
        let listen = block_after(&source, "pub fn sys_listen(", "socket.rs");
        let fits = index_of(listen, "> memory::available_for_programs()", "sys_listen");
        let step = index_of(listen, "programs.wait_for(", "sys_listen");
        let share = index_of(listen, "turn::share();", "sys_listen");
        let free = index_of(listen, "netstack::wait_until_free()", "sys_listen");
        assert!(fits < step && step < share && share < free);
        let undo = index_of(listen, "programs.disarm(handle, pid, turn)", "sys_listen");
        assert!(
            undo < index_of(
                listen,
                "return errno(refused);\n            }\n            None",
                "sys_listen"
            )
        );
    }

    /// The end of a process ends all its sockets, whatever they are.
    #[test]
    fn a_dying_process_leaves_no_socket() {
        let spawn = code("kernel/src/userland/spawn.rs");
        assert_eq!(spawn.matches("net::release_pid(pid);").count(), 1);
        let net = code("kernel/src/userland/net.rs");
        let release = block_after(&net, "pub fn release_pid(", "net.rs");
        index_of(release, "programs.release(pid)", "release_pid");
    }
}
