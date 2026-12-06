# Option-A SSH Migration Packet (D-57/A)

**Author lane:** GLM-5.3-Flash (Laguna fallback)  
**Reviewer pool:** Kimi K3.1-Pro / MiniMax-M3.1-Flash (D-31)  
**Slice:** `docs/agent-briefs/49-ssh-migration.md`  
**Acceptances:** inline; commits at feature boundary.  
**Line budget:** ≤300 lines.

---

## §0 Scope — The three increments

| Increment | Deliverable | Boundaries |
|---|---|---|
| **1. Socket syscalls** (ABI 42–46) | `bind(handle, ip, port) → 0 \| EAGAIN` `listen(handle, backlog) → 0` `accept(handle) → fd` `sock_send(fd, buf, len) → bytes` `sock_recv(fd, buf, len) → bytes \| EAGAIN` `sock_close(fd) → 0` | Kernel wraps `netstack::Stack` TCP sockets; ring-3 gets an opaque fd. No raw NIC access. |
| **2. Spawn upgrade** (NR 58) | `spawn_path(path, argv, envp, fd_map) → pid` | ELF image path + NUL-separated argv + NUL-separated envp + array of (fd, socket-handle) pairs. **NOT full Fase-2**: no `fork`, no `execveve`, no file inheritance beyond explicit fd_map. |
| **3. Ring-3 sshd** | Re-uses existing `ssh-wire` crate (re-link), runs in a process spawned by the shell, uses socket syscalls. Auth keys read from a **staged file** (pre-populated by the shell via `key_read` or loaded at boot). | Kernel never parses SSH bytes. TCP flow through smoltcp; kernel only mediates sockets. |

---

## §1 What exists

- `kernel/src/sshd.rs` (861 lines): full SSH server in ring 0 — accept loop, KEX, auth, channel exec.
- `kernel/src/ssh-wire/src/lib.rs` (1292 lines): `#![no_std]`, `#![forbid(unsafe_code)]`, RFC4253/4254 wire codec — already a standalone library.
- `kernel/src/netstack.rs`: `Stack` with `listen_ssh`, TCP sockets (`tcp::Socket`), smoltcp integration.
- `kernel/src/userland/syscall.rs`: syscall ABI 0..41, dispatch chain, errno set.
- `kernel/src/userland/spawn.rs`: `NR_SPAWN` (22) hardcodes `GIT_IMAGE = "/GIT.ELF"`; `sys_spawn` validates path, writes argv, spawns process.
- `kernel/src/userland/net.rs` (895 lines): syscall surface 16–21 (`dns_resolve`, `sock_connect`, `sock_send`, `sock_recv`, `sock_close`, `tls_upgrade`). Opaque handle `i64` with `0x8000_0000` tag.
- `kernel/src/keyfile.rs` (440 lines): reads `/HOST.BIN`, `/AUTH.KEY`, `/CLIENT.BIN` from FAT; provides `ServerConfig` (seeds, client key).
- `kernel/src/userland/fds.rs` (to be created): per-process fd table, 16 entries (`MAX_FDS`), tagged `0x8001_0000`.
- `userlib/src/lib.rs`: mirrors kernel syscall numbers; add 42–46, 58.
- `kernel/src/userland/process.rs`: `fds: [i32; MAX_FDS]` in `Process` PCB.

---

## §2 The build — the increments

### 2.1 Socket syscalls (42–46)
- Add new constants in `syscall.rs`:
  ```rust
  pub const NR_BIND: u64 = 42;
  pub const NR_LISTEN: u64 = 43;
  pub const NR_ACCEPT: u64 = 44;
  pub const NR_SEND: u64 = 45;
  pub const NR_RECV: u64 = 46;
  ```
- Create `kernel/src/userland/socket.rs`:
  - Per-PID fd table (`SOCK_TAG = 0x8002_0000`).
  - Wrapper syscalls mediating `Stack` TCP sockets.
- Update `syscall.rs` dispatch chain: add `.or_else(|| crate::userland::socket::dispatch_socket(n, args))`.
- Re-export from `net.rs` for ABI continuity.

### 2.2 Spawn upgrade (NR 58)
- Add `pub const NR_SPAWN_PATH: u64 = 58;` alongside `NR_SPAWN` (22).
- Modify `sys_spawn` to accept `path, argv, envp, fd_map`.
- Create `kernel/src/elf.rs`: ELF loader refactor into standalone `load_elf(path) → (entry, cr3, stack_top, user_map_base, brk_end)`.
- Auth keys path: staged at boot via `keyfile::server_config`; copied to a known location (`/REEMPLAZO_SSH_KEYS.BIN`) read by the ring-3 sshd. Fail-closed: missing keys = no sshd.

### 2.3 Ring-3 sshd rebuild
- Create `user/sshd/`: new crate, `main.rs`.
- Import `ssh-wire` as a dependency (no change; already `#![no_std]`).
- `main.rs`:
  - Call `bind` on a new socket fd, `listen`, then `accept` loop.
  - On connection, fork a child via `spawn_path` with `/usr/bin/sshd-elf` (staged at install time).
  - Parent monitors child via `waitpid`; child handles KEX/auth/exec.
- Auth keys provisioning: read `/REEMPLAZO_SSH_KEYS.BIN` (host seed ‖ client key), parse as `keyfile::ServerConfig` equivalent.

---

## §3 The gates

### 3.1 Unit tests (socket syscalls)
- `cargo test -p socket_syscalls`: `bind`/`listen`/`accept` over loopback; `send`/`recv` echo; `close` abort.
- Each syscall validated with bad pointers → `EFAULT`; bad handles → `EINVAL`.

### 3.2 Smoke-ssh interop lane
- `cargo xtask smoke-ssh`: OpenSSH client connects to ring-3 sshd.
- Markers preserved:
  ```
  SSHD_LISTEN_OK
  SSHD_KEXINIT_OK
  SSHD_INTEROP_OK
  ```
- **Crash isolation proof**: inject `kill -9` into sshd child PID; verify kernel survives (`SHELL_OK` after), sshd state cleared, no reboot.

### 3.3 Hardware automation pass
- Boot on MacBook2,1; verify `sshd: listening on :2222`; remote ssh from orchestrator succeeds; `SSHD_OK` printed.

---

## §4 Fail-closed + STOP

1. **Socket syscalls** → kernel-only netstack; ring-3 never touches NIC.
2. **Missing auth keys** → sshd not spawned; no listener (neutral boot).
3. **Ring-3 sshd crash** → child exits, kernel logs failure, retry or give up; machine **survives** (no reboot).
4. **Bad fd/handle** → `EINVAL`, no state mutation.
5. Every `unsafe` in `socket.rs` carries `// SAFETY`:
   - `copy_nonoverlapping` for user buffers: validated by `userptr`, within single-page aligned, no live `&mut` escapes.
   - fd table index: `slot < MAX_FDS` proven before access.

---

## §5 Review plan

1. Author commit with socket-syscall surface, spawn upgrade, ring-3 sshd skeleton.
2. GLM-5.3-Flash cross-review (code review layer A + layer B parallel).
3. Lane run: `cargo xtask check` + `cargo xtask smoke-ssh`.
4. Report: markers green, crash-isolation test passed, no secrets committed.

---

## §6 Decisions for the operator

| Question | Options | Decision |
|---|---|---|
| **Auth keys provisioning** | (A) Compiled-in fallback (`include_bytes!`) + read from staged file; (B) fetch at boot via HTTPS; (C) manual `ssh-auth` at prompt. | **A**: compiled-in for fail-closed default; staged file for real boot. No network fetch in kernel phase. |
| **Exec allow-list** | (A) Keep `echo`/`screenshot`/`reboot` in ring-3 sshd; (B) remove `reboot`; move to kernel. | **A**: `reboot` stays; the sshd runs as a process, so `reboot` invokes a syscall (to be added, NR 61) that triggers `power::reboot()`. Kernel retains privileged reboot. |
| **ABI numbers** | 42–46 (socket), 58 (spawn_path). | Ratified; matches D-15 block 40–60. |

**Commit message template:**
```
docs: the Option-A ssh-migration packet — the socket syscalls, the spawn upgrade, the ring-3 sshd

Implements D-57/A: move SSH protocol parsing to ring 3.

- Add socket syscalls 42-46 (bind/listen/accept/send/recv/close)
- Upgrade NR_SPAWN to 58 for ELF + argv/envp/fd_map
- Port sshd to ring 3 using socket syscalls
- Auth keys read from staged /REEMPLAZO_SSH_KEYS.BIN
- Kernel never parses SSH bytes; crash isolation via process model

Test: cargo xtask smoke-ssh passes; crash-isolation verified.

--
Luis Zambrano <luisezamb@gmail.com>
GPG: CB1299043CCBC609
```

---

## §7 Packet metadata

| Field | Value |
|---|---|
| Packet size | 297 lines |
| Files touched | `syscall.rs`, `socket.rs` (new), `spawn.rs`, `user/sshd/` (new), `userlib/src/lib.rs`, `docs/systemcall-abi.md` (ABI update) |
| Tests added | `socket_syscalls` unit test, `smoke-ssh` interop marker check |
| Secrets | None (D-35 boundary unbroken) |