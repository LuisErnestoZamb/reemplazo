//! Socket syscalls (ABI 67–73): the server side of TCP for programs.
//!
//! `sock_open` (73) makes a listener, `sock_bind` (67) gives it a port,
//! `sock_listen` (68) says how many connections may wait, and `sock_accept` (69)
//! gives each of them a handle of its own, for `sock_send2`, `sock_recv2` and
//! `sock_close2` (70–72). A program can have as many listeners and connections as
//! there is memory for (issue #87).
//!
//! In smoltcp the socket that listens becomes the connection, and there is no
//! backlog: a connection needs a socket that listens already. So a listener has
//! some of them, and `sock_accept` adds one before it hands one out.
//! `socktable::programs` has the table, which these calls share with those of
//! `net.rs`, and `net::release_pid` ends what a process leaves behind.

use core::sync::atomic::{AtomicU64, Ordering};

use smoltcp::socket::tcp;
use socktable::TCP_FRAMES;
use socktable::programs::Refused;

use crate::netstack::Stack;
use crate::{clock, heap, memory};

use super::net::{EAGAIN, programs, settle, socket};
use super::sched::current_pid;
use super::syscall::{EFAULT, EINVAL, ENOMEM, EPERM};
use super::{turn, userptr};

// --- Netstack access --------------------------------------------------------

/// Give this module access to the kernel-owned network stack. Called from
/// `main.rs`, after the stack is built. The pointer is stored as an integer.
static STACK_PTR: AtomicU64 = AtomicU64::new(0);

/// Register the netstack for use by socket syscalls. Called once from
/// `kernel/src/main.rs` after `netstack::Stack::new()`.
pub fn register(stack: &mut Stack) {
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
}

pub(crate) fn with_stack<R>(f: impl FnOnce(&mut Stack) -> R) -> Option<R> {
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    if ptr == 0 {
        return None;
    }
    // SAFETY: single core, and the int 0x80 gate runs with IF=0. A network
    // wait does let the timer in, but `services::tick_timer` leaves the stack
    // alone while `netstack::in_use`. The sign-in calls this from the boot path
    // with interrupts on, and holds the stack (`netstack::hold`) meanwhile. So
    // nothing else uses the stack during `f`. An open TLS session (`net.rs`)
    // only has a reference to it inside that module's own system calls.
    unsafe { Some(f(&mut *(ptr as *mut Stack))) }
}

// --- Socket syscalls --------------------------------------------------------

fn errno(refused: Refused) -> i64 {
    match refused {
        Refused::Handle => EPERM,
        Refused::Memory => ENOMEM,
        Refused::Port => EINVAL,
    }
}

/// `sock_open()` (73).
///
/// A new listener without a port: `sock_bind` is next. Returns its handle, or
///
/// - `-12` ENOMEM: there is no memory for one more
/// - `-13` EPERM: the netstack is not registered (the neutral boot)
pub fn sys_open() -> i64 {
    let pid = current_pid();
    if pid == 0 || STACK_PTR.load(Ordering::Relaxed) == 0 {
        return EPERM;
    }
    let made = programs(|programs| programs.listener(pid, heap::admits_for_program));
    made.unwrap_or_else(errno)
}

/// `sock_bind(handle, ip_ptr, ip_len, port)` (67).
///
/// Listen on the port: a connection that comes from now on waits for
/// `sock_accept`. The IP is read from user memory and must have 4 bytes, but this
/// machine always listens on its own address. `port` is a value, not a pointer.
///
/// Returns 0 on success, or a negative errno:
///
/// - `-1` EINVAL: invalid IP/port length, somebody listens on the port, or this
///   listener has one
/// - `-2` EFAULT: user pointer not in valid VMA
/// - `-12` ENOMEM: there is no memory for the socket that waits
/// - `-13` EPERM: not a listener of this process, no netstack registered, or a
///   port of the SSH service
pub fn sys_bind(handle: i64, ip_ptr: u64, ip_len: u64, port: u64) -> i64 {
    let pid = current_pid();
    if programs(|programs| programs.find_listener(handle, pid)).is_none() {
        return EPERM;
    }
    if ip_len != 4 {
        return EINVAL;
    }
    if userptr::validated_slice(ip_ptr, ip_len as usize).is_err() {
        return EFAULT;
    }
    let port = match u16::try_from(port) {
        Ok(port) if port != 0 => port,
        _ => return EINVAL,
    };
    if !crate::sshd::may_bind(pid, port) {
        return EPERM;
    }
    with_stack(|stack| {
        let bound = programs(|programs| {
            let listener = (handle, pid);
            programs.bind(&mut stack.sockets, listener, port, heap::admits_for_program)
        });
        if let Err(refused) = bound {
            return errno(refused);
        }
        // Nobody can reach a machine without an address of its network, and a
        // fixed one may belong to another. It listens already, so a peer that
        // knows the fixed address does not wait for the answer.
        stack.online();
        0
    })
    .unwrap_or(EPERM) // no registered netstack (the neutral boot)
}

/// `sock_listen(handle, backlog)` (68).
///
/// Let `backlog` connections wait besides the next one that is accepted. Without
/// this call only that one can.
///
/// Returns 0 on success, or a negative errno:
///
/// - `-12` ENOMEM: there is no memory for so many; as many wait as before
/// - `-13` EPERM: not a listener of this process, or it has no port
pub fn sys_listen(handle: i64, backlog: u64) -> i64 {
    let pid = current_pid();
    let (missing, turn) =
        programs(|programs| (programs.missing(handle, pid, backlog), programs.next_turn()));
    match missing {
        // Not even their buffers fit: do not begin.
        Ok(missing)
            if missing.saturating_mul(TCP_FRAMES as u64) > memory::available_for_programs() =>
        {
            return ENOMEM;
        }
        Ok(_) => {}
        Err(refused) => return errno(refused),
    }
    loop {
        let step = with_stack(|stack| {
            programs(|programs| {
                let listener = (handle, pid);
                programs.wait_for(
                    &mut stack.sockets,
                    listener,
                    backlog,
                    heap::admits_for_program,
                )
            })
        });
        match step {
            Some(Ok(true)) => return 0,
            Some(Ok(false)) => {
                // There can be many. Whoever ran meanwhile may have the stack.
                turn::share();
                if !crate::netstack::wait_until_free() {
                    return EAGAIN; // it was ended, and `release_pid` ends them all
                }
            }
            Some(Err(refused)) => {
                programs(|programs| programs.disarm(handle, pid, turn));
                settle();
                return errno(refused);
            }
            None => return EPERM,
        }
    }
}

/// `sock_accept(handle)` (69).
///
/// Give the connection that waits for longest a handle of its own. The listener
/// goes on listening, also while there are accepted connections, and they go on
/// when it is closed.
///
/// Returns the new handle on success, or a negative errno:
///
/// - `-11` EAGAIN: no connection waits
/// - `-12` ENOMEM: there is no memory for the socket that listens in its place;
///   the connection goes on waiting
/// - `-13` EPERM: not a listener of this process, or it has no port
pub fn sys_accept(handle: i64) -> i64 {
    let pid = current_pid();
    with_stack(|stack| {
        stack.poll();
        crate::hwtest::probe(stack);
        let (accepted, lost) = programs(|programs| {
            let listener = (handle, pid);
            let accepted = programs.accept(&mut stack.sockets, listener, heap::admits_for_program);
            (accepted, programs.take_lost())
        });
        for _ in 0..lost {
            crate::serial_println!("sock: peer gone before accept, listening again");
        }
        let connection = match accepted {
            Ok(Some(connection)) => connection,
            Ok(None) => return EAGAIN,
            Err(refused) => return errno(refused),
        };
        // Report accepted connection for smoke testing
        let index = programs(|programs| programs.find_accepted(connection, pid));
        let peer = index
            .and_then(socket)
            .and_then(|socket| stack.sockets.get::<tcp::Socket>(socket).remote_endpoint());
        if let Some(peer) = peer {
            crate::serial_println!("SOCK_ACCEPT_OK from {}", peer);
        }
        connection
    })
    .unwrap_or(EPERM)
}

/// The accepted connection that `fd` names, if it is of this process.
fn accepted(fd: i64) -> Option<usize> {
    programs(|programs| programs.find_accepted(fd, current_pid()))
}

/// `sock_send2(fd, buf, len)` (70).
///
/// Sends up to `len` bytes from the user buffer on the connected socket.
///
/// Returns bytes sent on success (may be less than requested), or a negative errno:
///
/// - `-1` EINVAL: more than 64 KiB
/// - `-2` EFAULT: bad user pointer
/// - `-11` EAGAIN: no progress possible (would block)
/// - `-13` EPERM: not an accepted connection of this process
pub fn sys_send(fd: i64, buf: u64, len: u64) -> i64 {
    // Validate handle
    let Some(index) = accepted(fd) else {
        return EPERM;
    };

    // Validate buffer
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    let bytes = match userptr::validated_slice(buf, len as usize) {
        Ok(b) => b,
        Err(e) => return e,
    };

    // Get the socket handle
    let Some(sock_handle) = socket(index) else {
        return EPERM;
    };

    let sent = with_stack(|stack| {
        stack.poll();
        let sock = stack.sockets.get_mut::<tcp::Socket>(sock_handle);
        let sent = sock.send_slice(bytes).unwrap_or(0);
        if sent == 0 && !bytes.is_empty() && sock.state() != tcp::State::Closed {
            return EAGAIN;
        }
        // Offer it to the wire now: the caller may close right away. Nagle can
        // still hold it behind unacknowledged data.
        stack.poll();
        sent as i64
    });

    sent.unwrap_or(EAGAIN)
}

/// `sock_recv2(fd, buf, len)` (71).
///
/// Receives up to `len` bytes into the user buffer from the connected socket.
///
/// Returns bytes received on success (may be 0 on orderly close), or a negative errno:
///
/// - `-1` EINVAL: more than 64 KiB
/// - `-2` EFAULT: bad user pointer
/// - `-11` EAGAIN: no data available yet
/// - `-13` EPERM: not an accepted connection of this process
pub fn sys_recv(fd: i64, buf: u64, len: u64) -> i64 {
    // Validate handle
    let Some(index) = accepted(fd) else {
        return EPERM;
    };

    // Validate buffer
    if len > userptr::MAX_IO_LEN as u64 {
        return EINVAL;
    }
    if let Err(e) = userptr::validate(buf, len as usize) {
        return e;
    }

    // Get the socket handle
    let Some(sock_handle) = socket(index) else {
        return EPERM;
    };

    // Bounded internal polling (≤64 iterations / 2 ms): short enough to
    // stay non-blocking from the process's point of view, long enough that
    // a just-received reply normally arrives in the same syscall.
    // Use internal staging buffer to avoid holding mutable ref across poll.
    const STAGING_CAP: usize = 2048;
    static mut STAGING: [u8; STAGING_CAP] = [0; STAGING_CAP];

    let (received, finished) = with_stack(|stack| {
        let deadline = clock::now_ms().saturating_add(10);
        for _ in 0..64 {
            stack.poll();
            // SAFETY: STAGING is a static buffer only accessed in this function
            // with IF=0 (interrupts masked), so no other code can touch it.
            let staging = unsafe { &mut STAGING[..STAGING_CAP.min(len as usize)] };
            let n = stack
                .sockets
                .get_mut::<tcp::Socket>(sock_handle)
                .recv_slice(staging)
                .unwrap_or(0);
            let fin = !stack.sockets.get::<tcp::Socket>(sock_handle).may_recv()
                && stack.sockets.get::<tcp::Socket>(sock_handle).recv_queue() == 0;

            // Copy to user buffer
            if n > 0 {
                // SAFETY: userptr::validate proved the range is in a user VMA
                unsafe {
                    core::ptr::copy_nonoverlapping(staging.as_ptr(), buf as *mut u8, n);
                }
            }

            if n > 0 || fin || clock::now_ms() > deadline {
                return (n as i64, fin);
            }
        }
        (0, false)
    })
    .unwrap_or((0, false));

    if received > 0 {
        received
    } else if finished {
        0 // Orderly close
    } else {
        EAGAIN
    }
}

/// `sock_close2(fd)` (72).
///
/// Closes a connection, or a listener together with the connections that nobody
/// accepted yet; those that were accepted go on.
///
/// Returns 0 on success, or `-1` EINVAL for invalid handle.
pub fn sys_close(fd: i64) -> i64 {
    let pid = current_pid();
    let Some(index) = programs(|programs| programs.find_server(fd, pid)) else {
        return EINVAL;
    };
    // Queued data goes first, and then `settle` puts the reset on the wire: the
    // peer would wait forever for a socket that is gone.
    with_stack(|stack| stack.poll());
    programs(|programs| programs.close(index));
    settle();
    0
}

/// Dispatch one socket syscall. `None` means "not mine".
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_socket(nr: u64, args: [u64; 6]) -> Option<i64> {
    let _operation = match nr {
        67..=72 => match super::net::enter(matches!(nr, 67 | 68 | 72)) {
            Some(operation) => operation,
            None => return Some(EAGAIN),
        },
        _ => None,
    };
    let ret = match nr {
        73 => sys_open(),
        67 => sys_bind(args[0] as i64, args[1], args[2], args[3]),
        68 => sys_listen(args[0] as i64, args[1]),
        69 => sys_accept(args[0] as i64),
        70 => sys_send(args[0] as i64, args[1], args[2]),
        71 => sys_recv(args[0] as i64, args[1], args[2]),
        72 => sys_close(args[0] as i64),
        _ => return None,
    };
    Some(ret)
}
