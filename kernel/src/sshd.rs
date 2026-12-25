//! The SSH server (D-57): the protocol runs in ring 3 (`user/sshd`), and this
//! module holds what stays in the kernel. `ring3` starts the service and
//! serves its two system calls; `exec` runs the remote commands.
//!
//! There is no SSH server in ring 0: a boot without the `sshd3` module has no
//! remote access, and says so.

mod exec;
mod ring3;

pub(crate) use ring3::{
    dispatch_sshd3 as dispatch_ring3, has_the_devices, may_listen, note_listening, run, service_up,
    spawn_beside_shell, stage_beside_shell,
};

/// The port the service listens on (`LISTEN_PORT` in `user/sshd`).
pub(crate) const LISTEN_PORT: u16 = 2222;
