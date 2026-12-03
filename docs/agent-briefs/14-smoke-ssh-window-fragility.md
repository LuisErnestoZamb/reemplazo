# Stage A5 — the `smoke-ssh` accept-window fragility

**Status:** A5.1–A5.3 landed (phase alignment, 3 accept windows, a bounded
pre-banner liveness probe). **The lane is still red**, with a *different*
signature — see §"What A5.1–A5.3 did not solve" below. The follow-up fix
(**A5.4**, the early listener + a three-way pre-banner probe) is in flight.

**Found:** 2026-12-02, during the operator's lane matrix on `c119e85`.
`smoke-ssh` exited 1; the other seven lanes exited 0. It failed **twice in a
row** with an identical signature, so it is not a one-off flake.

> **Reading order.** §1–§7 are the *first* diagnosis, written before any
> code changed; they are kept because they are the evidence trail and because
> A5.1–A5.3 are built on them. §8 onward is the **current** diagnosis and the
> live spec. If the two disagree, §8 wins — it is the one backed by a
> measured run.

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

---

# 8. What A5.1–A5.3 did not solve (the current diagnosis)

**Measured:** 2026-12-02, on the live tree with A5.1–A5.3 applied. The lane
still exits 1, but the signature changed: the server now **does** print
`SSHD_LISTEN_OK`, and the failure moved from "the server never answered" to
"the client died one step later".

## 8.1 The evidence

**Client VM (VM2)** — after its own `kex_smoke`:

```
ssh: connected to 10.0.2.2:2222
FATAL: ssh: connection closed before the server banner
```

That `FATAL` is `kernel/src/ssh.rs:450` (`Chunk::Closed => fatal(…)`) inside
`session()`. It is **not** `probe_server`'s retry path — so `peer_answered()`
returned `true`, and it did so through its **500 ms silence deadline**
(`kernel/src/ssh.rs:123`, `:309-311`), **not** because a byte arrived.

**Server VM (VM1)** — its raw serial log (`target/iso-root/sshd-server-serial.log`)
ends at:

```
sshd: host key (ssh-ed25519) …
sshd: listening on :2222 (up to 3 connections, 45 s per window)
SSHD_LISTEN_OK
```

with **no** `sshd: client connected` line and **no**
`sshd: no client within 45 s; window N/3 expired` line: the server was still
inside window 0's accept loop when xtask killed it.

**Reading the lane log:** the `smoke|` lines are the client VM's stdout and
the `smoke-ssh|srv|` lines are the server VM's serial file — **two separate
FIFOs**, drained at different times. Their relative line order in
`/tmp/smoke-ssh-1.log` says **nothing** about wall-clock order. The only
time-ordered evidence is inside each stream.

## 8.2 The mechanism

The client's SYN reached the guest VM **before** the server called
`stack.listen_ssh(2222)`. The guest TCP stack therefore had **no listener**
and answered the SYN with an **RST**.

The RST reached the client only **much later**, because the server VM was in
a stretch of the boot chain that does not call `stack.poll()` (the git store
/ FAT checkout — thousands of FAT writes). The guest stack cannot process a
queued SYN until it polls. So:

1. the client connects (slirp's `hostfwd` accepts the host-side handshake even
   with no guest listener — the trap A5.2 was written for);
2. the client waits 500 ms in `peer_answered()` — the guest has not even
   *looked* at the SYN yet, so the socket is open and silent;
3. **500 ms elapse → `peer_answered()` returns `true`** ("the peer answered")
   — this is the bug A5.2 introduced: silence was mistaken for life;
4. `session()` sends our banner and polls; the RST finally lands →
   `Chunk::Closed` → the fail-closed `FATAL` halts the guest.

**A5.1 did not fix this because phase alignment is not synchronisation.** The
two VMs run the same chain but are not clock-coupled; the client can be a
fraction of a second ahead, and "a fraction of a second" is exactly the
window in which the guest has no listener.

## 8.3 The fix — A5.4

Two independent changes. Both are required.

### A5.4a — arm the listener **before** the long chain (server side)

The listener must exist for the whole boot, so a client SYN is **never**
RST'd: it is queued in the NIC's RX ring and accepted the next time the
server polls.

- The listener is armed early in the network chain, guarded by
  `sshd_config.is_some()` — the plain `smoke` / `smoke-install` lanes carry no
  server key and must stay **completely neutral** (no listener, no line, no
  marker).
- The armed socket must survive the chain: `listen_ssh` currently sets a
  **20 s** idle timeout. smoltcp's `Socket::timed_out`
  (`smoltcp-0.14.0/src/socket/tcp.rs:2292`) needs `remote_last_ts` to be
  `Some`, so a *listening* socket never times out — but once a SYN is
  processed, `remote_last_ts` is set and the 20 s timeout **would** kill the
  accepted-but-not-yet-served connection. The early listener therefore needs a
  **long** timeout (300 s); the 20 s stays on the window re-listen path.
- `serve_once` must **not** re-listen at the top: `listen_ssh` aborts whatever
  is open, which would destroy the connection the early listener already
  accepted. The lifecycle splits into `sshd::listen(stack)` (arm + print
  `SSHD_LISTEN_OK` exactly once) and `serve_once(stack, cfg)` (which
  *ensures* a listener rather than unconditionally re-arming one).
- `serve_once` must still work with **no** early listener: the real-hardware
  bring-up path (`kernel/src/hwtest.rs`) calls it repeatedly.
- Window 0 must not re-listen; windows ≥ 1 may (the existing fresh-window
  behaviour). The interop marker stays keyed by the **authenticated user**
  (`INTEROP_USER`), not by the window index.

### A5.4b — silence is not "the peer answered" (client side)

`peer_answered()` gets a **three-way** outcome:

| outcome | meaning | action |
|---|---|---|
| **Answered** | a byte is queued | hand the connection to `session()`; everything from here stays **fail-closed** |
| **Closed with zero bytes** | the peer is not listening yet | **retry** the connect |
| **Silent** | open, no byte, deadline reached | **retry**, after aborting the stale socket |

The per-attempt deadline must cover the skew between the two VMs' chain ends
(the peer may be a few seconds behind): the current 500 ms is far too short —
use a deadline in the same order as `OP_DEADLINE_MS` (10 s). The **overall**
budget must cover several attempts and still fit xtask's
`SSH_SMOKE_TIMEOUT = 90 s` (`xtask/src/main.rs:1219`), which is measured from
the start of the client VM's boot — and the client VM's chain already costs
~30 s. ~30 s for the whole probe is the target.

`connect()` already resets a stale socket before dialling
(`kernel/src/ssh.rs:374-378`; `is_open()` is `state != Closed`, so `TimeWait`
is aborted too) — the retry path must not add a second, conflicting reset.

**The fail-closed policy is unchanged:** only the two *pre-banner* shapes are
retryable. Once the peer's banner has started, every failure stays `FATAL`.

## 8.4 Alternatives considered and rejected

| Option | Why not |
|---|---|
| Widen `PROBE_LIVENESS_MS` alone | It hides the symptom, not the cause: the guest still had no listener, so the connection was doomed; a longer wait just delays the same fatal. |
| Lengthen `ACCEPT_DEADLINE_MS` | A bigger constant is not a fix, and it does not help the *client-side* RST at all. |
| Have the client dial **early** (before its chain) | The server only sends its banner from its accept loop, at the *end* of its chain — the client would then have to wait the whole chain for the banner, far past `OP_DEADLINE_MS`. |
| Reimplement `session` as a `Result` | ~35 internal `fatal()` sites; a large refactor for a timing bug. Rejected (unchanged from §6). |

## 8.5 The invariants the lane must keep proving

Unchanged from §7 — plus one that A5.4 adds:

- the server's listener is armed **before** the chain and survives it;
- `SSHD_LISTEN_OK` is printed **exactly once** per boot and the server marker
  order stays `SSHD_LISTEN_OK → SSHD_KEXINIT_OK → SSHD_SESSION_OK →
  SSHD_INTEROP_OK`;
- a **pre-banner** close is retried; a **post-banner** failure is still fatal;
- the plain `smoke` lane stays at 27 markers with no listener at all.

## 8.6 Verification

`cargo xtask check`, then the operator runs `smoke-ssh` **at least three times
in a row** — the whole point is repeatability, not a single green run. The
other seven lanes must stay green.
