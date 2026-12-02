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

1. The **server VM** boots and its sshd starts listening **early** in its boot
   chain: `sshd: listening on :2222 (up to 2 connections, 45 s per window)` →
   `SSHD_LISTEN_OK`. The accept window starts there.
2. The **client VM** cannot reach `10.0.2.2:2222` until it has finished its
   own chain, and that chain includes the **real external network**: DNS →
   TCP → TLS → HTTP → `GIT_LSREMOTE_OK` → a **1.35 MB `GIT_FETCH_OK` from
   GitHub** → `GIT_CHECKOUT_OK` (297 files written to a FAT volume) →
   `GIT_PUSH_OK` (to the in-container mock) → an SSH attempt against GitHub
   itself (which is expected to be refused: no credentials).
3. If the client has not arrived within the server's **45 s** window, the
   server's sshd gives up (`not serving`) and closes its listener. The client
   then connects: slirp's `hostfwd` accepts the TCP connection on the host but
   has no guest listener to forward to, so it closes. The client reports
   `ssh: connection closed before the server banner` and the chain dies with
   `FATAL`.
4. Because the client chain failed, xtask prints `interop skipped (the client
   VM's chain failed first)` and the **OpenSSH interop phase never runs** — so
   the lane loses its third-party-peer regression net as well.

Both VMs fail the same way, because **both** run the SSH smoke phase in this
lane (the plain `smoke` lane does not: it only does the GitHub SSH phase, and
it is green).

**Note:** the marker strings `SSHD_SESSION_OK` / `SSHD_INTEROP_OK` that appear
in the lane's log are **not** successes — they are part of the failure
message ("the server did not print SSHD_LISTEN_OK + SSHD_KEXINIT_OK +
SSHD_SESSION_OK + SSHD_INTEROP_OK in order"). A grep for marker names alone
will mislead; the interop marker is `SSHD_INTEROP_OK` **on its own line**.

## Why the lane passed before

The window is 45 s and the client's arrival depends on the **real internet**.
When GitHub is fast, the client arrives inside the window; when it is slow,
it does not. The lane is therefore **coupled to an external service it does
not control**, which is exactly what a regression net must not be.

## The fix, and the options

**The invariant to restore:** the SSH regression net must not depend on the
latency of `api.github.com`. The two VMs' chains are near-identical, so the
right alignment is to make the server's accept window cover the **same phase**
of the chain in which the client arrives.

| Option | What it does | Trade-off |
|---|---|---|
| **F1 (recommended)** — move the server's sshd listen to the **end** of its boot chain | The window then opens right after the server's own network phase, which is when the client is about to arrive. The skew between the two VMs is far smaller than 45 s. | The kernel's boot order changes; the `SSHD_LISTEN_OK` marker moves later in the server's log. The lane's marker *order* assertion is per-VM, so it must be checked. |
| **F2** — lengthen the accept window | A longer bounded window (for example 120 s) covers a slow GitHub. | Keeps the coupling to the network; a slower link still breaks it. A larger constant is not a fix, it is a bigger race. |
| **F3** — have the client attempt the SSH phase **before** its network phase | The client arrives at the sshd early, as the server does. | The client would need the server's sshd to be up at that moment — it is, but the ordering becomes load-bearing and brittle in the other direction. |
| **F4** — decouple the lane from the real network entirely | The `smoke-ssh` lane's VMs use the **in-container mocks** (as `smoke-install` does) instead of GitHub for the ls-remote/fetch phase. | The largest change: the lane's boot profile changes, and the real-network proof in the plain `smoke` lane is what currently covers GitHub. |

**F1 is the recommended change**: it removes the race without weakening the
bound and without touching what the lane proves. If F1 proves insufficient on a
slow link, F4 is the durable answer.

Whatever is chosen, the lane must keep proving:

- the guest client authenticates and execs against the guest sshd
  (`SSHD_OK`, `SSHD_EXEC_OK`);
- the **real OpenSSH client** from the tools container authenticates and execs
  against the same sshd (`INTEROP_OK`, `SSHD_INTEROP_OK`) — this is the
  regression net for the 2026-11-22 live-hardware finding;
- the server's marker order is
  `SSHD_LISTEN_OK → SSHD_KEXINIT_OK → SSHD_SESSION_OK → SSHD_INTEROP_OK`;
- both QEMUs are reaped on every exit path.

## Files likely to change

`kernel/src/userland/sshd.rs` (the listen point and/or the window), possibly
`kernel/src/userland/sched.rs` (the boot-chain order), and
`xtask/src/main.rs` (the lane's assertions and timeouts). **Confirm the exact
list with the operator before editing.**

## Verification

`cargo xtask check`, then the operator runs `smoke-ssh` **at least three times
in a row** — the whole point is that it must be repeatable, not that it passed
once. The other seven lanes must stay green.

## While this is open

`smoke-ssh` is the regression net for the SSH userauth finding. Until it is
green again, **no SSH-related change may be described as verified**, and the
other seven lanes are the coverage that remains.
