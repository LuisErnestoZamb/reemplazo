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
---

## §9 Critic amendments (2026-12-06, Iceman Contributor Free — verdict NOT-READY; 6 blockers, folded)

1. **F1 — the ABI numbers collide with D-15**: 42-46 are RESERVED (clock ×3,
   random, fs_seek) and 58's spawn_path name matches but the contract differs.
   The socket syscalls renumber **>60 per the D-40 rule** (the D-15 amendment
   names the actual block) + a `sock_close` (the packet listed 5 numbers for
   6 ops while `NR_SOCK_CLOSE=20` exists).
2. **F2 — the smoltcp fixed-socket model**: the `SocketSet` is 15 static
   slots (`netstack.rs:346,413,458-496,577-641`); a BSD accept needs a free
   socket pool + an accept-handoff design. The packet must specify the pool
   (or scope the first slice to ONE accepted connection per listen handle —
   the current sshd's own model).
3. **F3 — the fd/socket lifetime**: exit/kill must reap net handles (today
   only `mm::teardown_pid` + `console::release_pid` run; `Process.fds` is
   reserved-unused). The crash-survival promise depends on the F1-0
   machinery — make the dependency explicit and gate on it.
4. **F4 — `spawn_path` is not minimal-honest**: today's spawn is
   `(path,argv)` for a hardcoded `/GIT.ELF` from `module::hello_bytes()`;
   envp format, fd_map encoding, and FS-backed ELF loading are UNSPECIFIED.
   Scope them or cut them (a no-envp first slice is acceptable; sshd's needs
   define the minimum).
5. **F5 — the compiled-in key fallback is REJECTED** (a shared secret —
   D-35/D-41): the fail-closed default stays (no staged key ⇒ no listener).
6. **F6 — the cutover sequencing is MANDATORY**: the ring-0 sshd keeps
   serving until the ring-3 sshd passes the FULL `smoke-ssh` interop chain;
   only then flips. The operator's live loop (192.168.1.79:2222) must never
   go dark mid-arc.
7. **F7 — NR 61 reboot**: a general ring-3-callable reboot is a privilege
   widening with no capability model — the reboot stays POST-AUTH inside the
   sshd protocol (the ring-3 sshd performs it after userauth, exactly as the
   ring-0 one does), no new syscall.
8. **F8 — the gates re-specced**: the crash-isolation proof = the ring-3
   sshd's fault → its process dies → the shell lives → the NEXT ssh
   connection works (mechanical, no signals); `smoke-ssh`'s marker set
   preserved on the ring-3 side.
9. **F9 — the honest size**: the `ssh-wire` re-link is the easy 10%; the
   861-line `sshd.rs` port (its netstack/clock/power/keyfile coupling) is
   the real work — the increments re-scope accordingly.
10. **F10 — the metadata fixes** (the line count, the doc path, the
    `ssh-wire` path).
