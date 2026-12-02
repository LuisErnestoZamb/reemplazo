# Stage A5 — the `smoke-ssh` accept-window fragility

**Status:** not started. **This lane is currently red, and the cause is the
lane's own design, not the OS.**

**Found:** 2026-12-02, during the operator's lane matrix on `c119e85`.
`smoke-ssh` exited 1; the other seven lanes exited 0. It failed **twice in a
row** with an identical signature, so it is not a one-off flake.

## The evidence that it is not a regression

- `git diff --stat 90c6463 HEAD -- kernel/ user/ userlib/ mmpolicy/` is
  **empty**: the OS binary is byte-identical to the tree where the operator's
  8/8 matrix was green. The four commits since are two docs commits, a
  docstring in `xtask/src/disk.rs`, and `xtask/src/abi.rs` — a
  `#[cfg(test)]`-only module that is not compiled into the binary.
- The failure signature is a **timing** signature, not a behaviour signature:
  the server logs `sshd: no client within 45 s; not serving`.

## The mechanism, exactly

Read the code, not the log — the log hides the part that matters.

### Defect 1 — the server's accept window opens at the wrong point in the chain

`kernel/src/main.rs:563` calls `serve_once` **right after `DHCP_OK`** and
**before** the whole external-network phase:

```rust
stack.wait_lease();                       // DHCP_OK
if let Some(cfg) = sshd_config.as_ref() {
    crate::sshd::serve_once(stack, cfg);  // SSHD_LISTEN_OK  ← window opens HERE
}
let Some(github_ip) = stack.resolve("github.com") else { … };
stack.plain_get_smoke(github_ip, "github.com");   // TCP_OK
tls::https_smoke(stack, github_ip, "github.com"); // TLS_OK + HTTP_OK
let head = git::ls_remote(stack, github_ip);      // GIT_LSREMOTE_OK
git_fetch::fetch(stack, github_ip, head, …);       // GIT_FETCH_OK + GIT_CHECKOUT_OK
crate::git_push::push(stack, drive);               // GIT_PUSH_OK
ssh::kex_smoke(stack, github_ip);                  // SSH_KEXINIT_OK + SSH_KEX_OK
if let Some(seed) = probe_seed {
    ssh::probe_server(stack, seed);               // SSHD_OK + SSHD_EXEC_OK  ← client dials HERE
}
```

The **client** dials `10.0.2.2:2222` at the **end** of that same chain
(`kernel/src/main.rs:599`), after a real DNS + TLS + a **1.35 MB GitHub
fetch** + a 297-file FAT checkout + a push to the mock + an SSH kex against
GitHub itself. The two VMs run the same chain, so the client's arrival is
**~60 s after** the server's window opened — past the 45 s deadline
(`ACCEPT_DEADLINE_MS`, `kernel/src/sshd.rs:88`).

### Defect 2 — the client retries the wrong failure

`probe_server` (`kernel/src/ssh.rs:205`) *does* retry, for
`PROBE_RETRY_MS = 20_000` ms (`kernel/src/ssh.rs:114`) — but **only around
`connect()`**:

```rust
loop {
    match connect(stack, &ep) {
        Ok(()) => break,
        Err(e) => { … retry … }
    }
}
session(stack, &ep, AuthKey::Seed(seed), false, Some(b"echo SSHD_EXEC_OK"));
```

The observed failure is **not** a connect failure. slirp's `hostfwd`
**accepts the TCP connection on the host side even when the guest has no
listener**, then closes it because it has no guest socket to forward to. So
the handshake completes (`Established`), `connect()` returns `Ok`, the retry
loop is **never entered**, and the failure surfaces one step later inside
`session`:

```rust
// kernel/src/ssh.rs:375
Chunk::Closed => fatal("connection closed before the server banner"),
```

`session` has ~35 internal `fatal()` calls (`kernel/src/ssh.rs:167-815`), so
turning it into a `Result` is a large refactor — and the comment above
`probe_server` is explicit about the policy: *"Everything after the TCP
handshake keeps S2/S3's fail-closed `FATAL` policy — a broken handshake must
fail the smoke loudly, not be retried."* **That policy is correct and must
survive.**

### Defect 3 — the server gives up its listener for good

`kernel/src/sshd/accept.rs:145-153`: when window 0 expires with no client,

```rust
if !connected {
    if window == 0 {
        serial_println!("sshd: no client within {} s; not serving", …);
        return false;              // ← the listener is gone for the rest of the boot
    }
    …
}
```

So the server never opens a **second** window (window 1 is the OpenSSH
interop slot, reached only when window 0 succeeded). The lane therefore
loses **both** the client session and the third-party-peer interop net.

### The combined effect

The server is deaf from t≈5 s onward. The client dials at t≈65 s. The
handshake succeeds, the banner read gets `Closed`, `fatal` halts the guest,
the lane reports *"client missing SSHD_OK + SSHD_EXEC_OK"* and *"interop
skipped"*.

**Note on reading the log:** the marker strings `SSHD_SESSION_OK` /
`SSHD_INTEROP_OK` that appear in the lane's output are **not** successes —
they are part of the failure message ("the server did not print
`SSHD_LISTEN_OK + SSHD_KEXINIT_OK + SSHD_SESSION_OK + SSHD_INTEROP_OK` in
order"). A grep for marker names alone will mislead; a real marker is on its
own line.

## The fix

Three small changes, in the kernel, all inside the existing bounds. They are
independent; A5.1 alone fixes today's failure, A5.2 and A5.3 make it robust.

### A5.1 — phase-align the server's accept window (the primary fix)

Move the `serve_once` call from `kernel/src/main.rs:563` to the **mirror
position** of the client's dial: immediately after
`ssh::kex_smoke(stack, github_ip)` and just before the `probe_server` block
(`kernel/src/main.rs:597-599`). Both VMs then reach the SSH leg at the same
point in their nearly-identical chains, so the server's 45 s window covers
the client's arrival with a skew of seconds, not a minute.

**Constraints:**

- The server VM must still reach the SSH leg **before** it blocks in
  `serve_once`; the client's `probe_server` is in the same block, so the two
  VMs stay symmetric.
- The plain `smoke` lane has **no** `sshd_config` → no listener → no marker
  → the 27-marker chain is untouched.
- The server's marker **order** (`SSHD_LISTEN_OK → SSHD_KEXINIT_OK →
  SSHD_SESSION_OK → SSHD_INTEROP_OK`) does not change; only its **position**
  in the log does. `xtask` asserts order, not position.

### A5.2 — retry only the "peer is not listening yet" signature

In `probe_server`, after `connect()` returns `Ok`, add a **bounded liveness
probe** before calling `session`:

- poll for up to a small bounded window (a few hundred ms is enough);
- if the socket reaches `Closed`/`TimeWait` **and no byte was received**
  (`sock.recv_buffer_size() == 0`, checked without consuming the data),
  the peer is not listening yet → close the socket and **retry the whole
  connect** inside the existing `PROBE_RETRY_MS` budget;
- otherwise (a byte arrived, or the socket is still open) → call `session()`
  **unchanged**.

This keeps the fail-closed policy exactly: only a connection that closed
**before a single byte** is retryable. Every failure after the peer's banner
started is still `fatal`. The retry is bounded by the existing deadline, and
the log line must say what it is doing (`sshd-probe: peer closed before the
banner; retrying`) so a future failure is diagnosable.

**Why this is safe:** `connect()` already has the sibling case — a RST
*before* establishment returns `Err("tcp connection reset before
establishment")` and is already retried (`kernel/src/ssh.rs:318-324`). A5.2
closes the *other* half of the same signature: the close that arrives
*after* establishment.

### A5.3 — do not throw the listener away when window 0 expires

With A5.1 the window should catch the client, but if the client is still
late, the server must not be deaf forever — that is what cost the lane its
interop net. Recommended: when window 0 expires with no client, **re-listen**
and keep a further bounded window instead of `return false`, and let the
OpenSSH interop use the **last** window. This needs the session budget
(`SESSIONS_PER_CALL`, `kernel/src/sshd.rs:96`) and the interop marker
condition (`window == 1`, `kernel/src/sshd/accept.rs:178`) to be adjusted
consistently — **and** the interop client must still be guaranteed a window:
`xtask` starts it only after the client VM's markers, so the ordering is
"VM2's client first, interop second". If A5.2 makes the client retry, it
cannot arrive *after* the interop.

**If A5.3 turns out to need more surgery than it is worth, it may be left
out** — but then the lane must state in its log that the interop window is
best-effort. Do **not** leave it half-done.

### Alternatives considered and rejected

| Option | Why not |
|---|---|
| Lengthen `ACCEPT_DEADLINE_MS` to 120 s | It keeps the coupling to `api.github.com` and only widens the race. A bigger constant is not a fix. |
| Make the lane use the in-container mocks instead of GitHub | Durable, but it changes what the lane proves (the real-network path) and is a much larger change. Keep as the fallback if A5.1+A5.2 prove insufficient on a slow link. |
| Have `xtask` start the client VM only after the server's `SSHD_LISTEN_OK` | It fixes the *server-late* direction only, and it still leaves the client's whole 60 s chain running against a 45 s window. |
| Reimplement `session` as a `Result` | ~35 internal `fatal()` sites; a large refactor for a timing bug. Rejected. |

## The invariants the lane must keep proving

- the guest client authenticates and execs against the guest sshd
  (`SSHD_OK`, `SSHD_EXEC_OK`);
- the **real OpenSSH client** from the tools container authenticates and execs
  against the same sshd (`INTEROP_OK`, `SSHD_INTEROP_OK`) — this is the
  regression net for the 2026-11-22 live-hardware finding;
- the server's marker order is
  `SSHD_LISTEN_OK → SSHD_KEXINIT_OK → SSHD_SESSION_OK → SSHD_INTEROP_OK`;
- both QEMUs are reaped on every exit path;
- the plain `smoke` lane's 27 markers are unchanged.

## Files likely to change

`kernel/src/main.rs` (the listen position), `kernel/src/ssh.rs` (the client
retry), `kernel/src/sshd/accept.rs` + `kernel/src/sshd.rs` (the window budget,
only for A5.3). **Not** `xtask/src/main.rs`: the marker lists and their order
do not change. **Confirm the exact list with the operator before editing.**

## Verification

`cargo xtask check`, then the operator runs `smoke-ssh` **at least three
times in a row** — the whole point is that it must be repeatable, not that it
passed once. The other seven lanes must stay green.

## While this is open

`smoke-ssh` is the regression net for the SSH userauth finding. Until it is
green again, **no SSH-related change may be described as verified**, and the
other seven lanes are the coverage that remains.
