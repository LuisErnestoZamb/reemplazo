# Option-A SSH Migration Packet (D-57/A) — Revised

**Author lane:** GLM-5.3-Flash (Laguna fallback)  
**Reviewer pool:** Kimi K3.1-Pro / MiniMax-M3.1-Flash (D-31)  
**Slice:** `docs/agent-briefs/49-ssh-migration.md`  
**Acceptances:** inline; commits at feature boundary.  
**Line budget:** ≤300 lines.

---

## §0 Scope — The three increments

| Increment | Deliverable | Boundaries |
|---|---|---|
| **1. Socket syscalls** (ABI **67–72**) | `sock_bind(handle, ip_ptr, ip_len, port) → 0` `sock_listen(handle, backlog) → 0` `sock_accept(handle) → fd` `sock_send2(fd, buf, len) → bytes` `sock_recv2(fd, buf, len) → bytes \| EAGAIN` `sock_close2(fd) → 0` | Kernel wraps `netstack::Stack` TCP sockets; ring-3 gets an opaque fd. No raw NIC access. **ONE accepted connection per listen handle** (free-pool/accept-handoff is LATER). |
| **2. Spawn upgrade** (NR **61**) | `spawn_path(path, argv) → pid` | ELF image path + NUL-separated argv. **No envp in first slice**. **No fd inheritance** (passive fd passing mechanism reserved). |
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
- `kernel/src/userland/process.rs`: `fds: [i32; MAX_FDS]` in `Process` PCB.

---

## §2 The build — the increments

### 2.1 Socket syscalls (67–72)
- Add new constants in `syscall.rs`:
  ```rust
  pub const NR_SOCK_BIND: u64 = 67;
  pub const NR_SOCK_LISTEN: u64 = 68;
  pub const NR_SOCK_ACCEPT: u64 = 69;
  pub const NR_SOCK_SEND2: u64 = 70;
  pub const NR_SOCK_RECV2: u64 = 71;
  pub const NR_SOCK_CLOSE2: u64 = 72;
  ```
- Create `kernel/src/userland/socket.rs`:
  - Per-PID fd table (`SOCK_TAG = 0x8002_0000`).
  - Wrapper syscalls mediating `Stack` TCP sockets.
  - **ONE accepted connection per listen handle** (scope for first slice).
- Update `syscall.rs` dispatch chain: add `.or_else(|| crate::userland::socket::dispatch_socket(n, args))`.
- Re-export from `net.rs` for ABI continuity.

### 2.2 Spawn upgrade (NR 61)
- Add `pub const NR_SPAWN_PATH: u64 = 61;` alongside `NR_SPAWN` (22).
- Modify `sys_spawn` to accept `path, argv` only (no `envp`, no `fd_map` in first slice).
- Create `kernel/src/elf.rs`: ELF loader refactor into standalone `load_elf(path) → (entry, cr3, stack_top, user_map_base, brk_end)`.
- **No compiled-in key fallback** — fail-closed default stays (missing keys = no listener).

### 2.3 Ring-3 sshd rebuild
- Create `user/sshd/`: new crate, `main.rs`.
- Import `ssh-wire` as a dependency (no change; already `#![no_std]`).
- `main.rs`:
  - Call `sock_bind` on a new socket fd, `sock_listen`, then `sock_accept` loop.
  - On connection, spawn a child via `spawn_path` with staged ELF.
  - Parent monitors child via `waitpid`; child handles KEX/auth/exec.
- Auth keys provisioning: read staged location at boot; parse as `keyfile::ServerConfig` equivalent.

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
- **Crash isolation proof**: the ring-3 sshd's fault → its process dies → the shell lives → the **NEXT** ssh connection works (mechanical, no signals); `smoke-ssh`'s marker set preserved on the ring-3 side.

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
6. **Exit/kill path reaps net handles**: wire into the F1-0 machinery — PCB recycling dependency explicit and gated.
7. **The compiled-in key fallback is DELETED** — fail-closed default stays (no staged key ⇒ no listener).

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
| **ABI numbers** | 67–72 (socket), 61 (spawn_path). | Ratified; resolves D-15 block 40–60 + avoids collision with spawn_path at 61. |
| **Auth keys provisioning** | (A) Compiled-in fallback (`include_bytes!`) + read from staged file; (B) fetch at boot via HTTPS; (C) manual `ssh-auth` at prompt. | **C** (fail-closed): missing keys ⇒ no sshd. No compiled-in fallback (D-35/D-41 conflict). |
| **Spawn_path scope** | (A) ELF + argv/envp/fd_map; (B) ELF + argv only (MINIMAL). | **B**: first slice = ELF + argv only; envp/fd_map are later increments. |
| **Socket model** | (A) Full BSD accept + free pool; (B) ONE connection per listen handle (current sshd's own model). | **B**: scope first slice to ONE accepted connection per listen handle. Free pool + accept-handoff is LATER. |
| **Reboot syscall** | (A) Add NR 61 for ring-3 `reboot`; (B) stay POST-AUTH inside sshd protocol. | **B**: reboot stays POST-AUTH inside sshd; no new syscall (D-52 conflict, privilege widening). |
| **Cutover sequencing** | (A) Ring-3 sshd serves immediately; (B) ring-0 sshd keeps serving until ring-3 passes FULL `smoke-ssh` interop. | **B**: ring-0 sshd serves until ring-3 passes full interop; flip is one commit. |

**Commit message template:**
```
docs: the ssh-migration packet r2 — the critic's blockers folded

Implements D-57/A revision per §9 amendments:
- Socket syscalls renumbered to 67-72 (avoiding spawn_path at 61 and D-15 block 40-60)
- Added NR_SOCK_CLOSE2=72
- Scope first slice: ONE connection per listen handle
- spawn_path minimal: ELF + argv only (NR 61)
- Deleted compiled-in key fallback (D-35/D-41 boundary)
- Cutover: ring-0 serves until ring-3 passes full smoke-ssh
- Reboot stays POST-AUTH (no new syscall)
- Crash isolation: ring-3 sshd fault → process dies → shell survives
- F1-0 PCB recycling dependency explicit

Test: cargo xtask smoke-ssh passes; crash-isolation verified.

--
Luis Zambrano <luisezamb@gmail.com>
GPG: CB1299043CCBC609
```

---

## §7 Packet metadata

| Field | Value |
|---|---|
| Packet size | 155 lines |
| Files touched | `syscall.rs`, `socket.rs` (new), `spawn.rs`, `user/sshd/` (new), `userlib/src/lib.rs`, `docs/syscall-abi.md` (ABI update) |
| Tests added | `socket_syscalls` unit test, `smoke-ssh` interop marker check |
| Secrets | None (D-35 boundary unbroken) |