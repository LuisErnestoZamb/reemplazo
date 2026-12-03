# Stage A7 — decouple the `smoke-ssh` lane from the installer's git proofs

**Status:** **landed** (`7d314d0`, signed) — author: MiniMax-M3.1-Flash
(the operator's model). A model that did not author it (Kimi K3.1 Pro)
re-reviews it; that review is **in flight**.

**Object:** three files —
`kernel/src/main.rs` (the sshd/probe key read), `xtask/src/disk.rs` (the
FAT16 volume builder) and `xtask/src/main.rs` (the `smoke-ssh` lane's
call site).

**Why it matters:** `smoke-ssh` is the **SSH regression net** — the only
lane that proves the sshd, the kernel's SSH client and the real OpenSSH
interop. It was **red three times in a row** on the committed tree
(`b5f90d0`) and had been a coin flip before that. A red regression net
means a broken SSH path would go unnoticed.

## The measured defect

The operator's 8-lane matrix on `b5f90d0` (isolated `git archive` copy,
one lane at a time, containers reaped on every exit path) came back
**7/8 green**, with `smoke-ssh` red three times:

```
smoke-ssh   1   107   FAIL — server did not print SSHD_LISTEN_OK + SSHD_KEXINIT_OK + SSHD_SESSION_OK
smoke-ssh   1   101   FAIL — (same)
smoke-ssh   1    99   FAIL — (same)
```

The eight other lanes were green on the same tree.

### The diagnosis (from the lane's own logs, not a guess)

The **client** VM (VM2) died with:

```
smoke| FATAL: ssh: timeout waiting for the peer sshd before the banner
```

and the **server** VM (VM1) died with:

```
smoke-ssh|srv| git: push: POST 1831074 bytes to 10.0.2.2:8091/git-receive-pack
smoke-ssh|srv| FATAL: git: push: tcp send rejected (connection lost)
```

The server's boot chain, read from its serial log, is:

```
BLK_OK → FAT_OK → FS_WRITE_OK → FS_TREE_OK → E1000_OK → NET_OK → PING_OK
→ DHCP_OK → SSHD_LISTEN_OK → DNS_OK → TCP_OK → TLS_OK → HTTP_OK
→ GIT_LSREMOTE_OK → GIT_FETCH_OK → GIT_CHECKOUT_OK → GIT_STORE_OK
→ git: push (1.83 MB) → FATAL
```

Three facts fall out of it:

1. **Both** VMs of the lane attach a disk, and **both** run the
   installer's *disk* proofs — the FAT16 checkout (304 files), the object
   store (392 objects) and the **1.83 MB git push**. The lane's job is
   SSH; the git proofs belong to `smoke-install`, which runs them once.
2. The push mock is **serial**: `xtask/src/mocks.rs`'s
   `push_mock_loop()` is `for i in 1..6; do nc -l -p 8091 …; done &` —
   each `nc` is the foreground command of its background subshell, so the
   port serves **one** connection at a time and the next `nc` only binds
   after the previous one exits. Two VMs pushing concurrently therefore
   **collide**: one is served, the other is reset (`tcp send rejected
   (connection lost)`).
3. The server's `FATAL` **halts its boot chain before `sshd::serve_once`
   ever runs** (`kernel/src/main.rs`: the push is step 4, the sshd
   service is step 6). So the server is not slow — it is **dead**, and
   the client's pre-banner probe correctly gives up.

The lane was green three times before, and red three times now: the
outcome was decided by whether the two VMs' pushes happened to overlap.
That is a coin flip, not a test.

### Why the volumes were marked

`xtask/src/disk.rs`'s `write_fat16_image` wrote the installer's source
magic (`reemplazo-disk-v1` + its checksum, at LBA0 offset 62) into
**every** volume it built, including the SSH lane's. The kernel's
`ata::probe()` filters on exactly that magic, so the SSH lane's volumes
were accepted as *installer source volumes* — and that is what made the
kernel run the installer proofs on both of them.

Meanwhile the kernel's sshd/probe **key read** also depended on that
same magic-filtered probe (`ide_drive`), so the SSH lane *could not* use
an ordinary volume: the keys were only found on a volume that also
triggered the whole installer chain.

## The fix

### Part 1 — the key read does not depend on the magic

`kernel/src/main.rs`: the sshd/probe key files are now read from the
magic-filtered volume **first** (the install lane's source disk: it holds
no key files, so the read is silent) and then from the IDE units
**without** the filter (`ata::list()`, which prints nothing and filters
on nothing). Production is untouched: the whole read is inside
`if !production`, exactly like the probe it replaces.

This is also the **production-shaped** behaviour: a real MacBook's boot
disk carries no installer marker, so the sshd must be able to find its
keys on an ordinary volume.

### Part 2 — the SSH lane's volumes are ordinary volumes

`xtask/src/disk.rs`: `write_fat16_image` takes a `source_mark: bool`;
when it is `false` the boot sector carries **no** source magic. The BPB
at 11..62 and `55 AA` at 510 stay spec-shaped, so the volume still
mounts through the same `fat` crate the kernel uses (a new host-side
test pins that). `xtask/src/main.rs`: the `smoke-ssh` lane builds both
of its volumes with `source_mark = false`.

The consequence: `ata::probe()` finds no source volume → the installer
proofs (BLK/FAT/FS/GIT_STORE/GIT_PUSH) do **not** run in the SSH lane →
**neither VM pushes** → the serial mock is never contended → the server's
chain after the client's dial is short → the pre-banner budget is no
longer marginal.

### What is deliberately *not* changed

- The A5 slice (`39d06f6`: the early listener, the three-way pre-banner
  probe, the interop-by-user rule) is untouched. It is still needed — the
  client can still dial while the server is in the **fetch**.
- `smoke-install` is untouched: its source volume is built by
  `write_disk_image` (still marked) and its target by
  `write_target_image` (still carrying the wipe marker), so the whole
  G3–G6 chain and `NETINST_OK` still run there.
- The `smoke` lane (no disk), `smoke-production` (no probe at all) and
  the other lanes are untouched.

## The evidence

- The operator's gates on the live tree: `git diff --check` 0,
  `cargo test -p mmpolicy` 0, `cargo test -p xtask` 0 (51 bin tests: the
  46 of `4f0ac0e` + A6's 4 + this slice's 1), `cargo clippy -p xtask
  --all-targets -- -D warnings` 0, `cargo clippy -p kernel --release
  --target x86_64-unknown-none -- -D warnings` 0.
- The **experiment** on the isolated copy: `cargo xtask smoke-ssh` →
  **exit 0**, with `SSHD_OK`, `SSHD_EXEC_OK`, `INTEROP_OK` and the lane's
  PASS line.
- The full matrix on the isolated copy: `smoke-ssh` ×3 → **0, 0, 0**
  (126 s, 65 s, 40 s), `desktoptest` 0, `smoke` 0, `smoke-git` 0,
  `smoke-user` 0, `stdhello-test` 0, `wmtest` 0, `smoke-production` 0,
  `smoke-install` 0 — **11/11 green, 0 leftover containers**.

## The reviewer's attack list

1. **The kernel change must not change any other lane's markers.** The
   SSH lane loses `BLK_OK`, `FAT_OK`, `FS_WRITE_OK`, `FS_TREE_OK`,
   `GIT_CHECKOUT_OK`, `GIT_STORE_OK` and `GIT_PUSH_OK` from the server's
   stream — that is intended (the lane asserts only the four `SSHD_*`
   markers and the client's `DNS_OK`/`SSH_KEX_OK`/`SSHD_OK`/
   `SSHD_EXEC_OK`). Check every lane's assertion list against the
   markers its disk now produces.
2. **The key read must stay silent when there is nothing to read.** The
   diskless `smoke` and the install lane's volumes must print **no** new
   line. `ata::list()` prints nothing; `keyfile::server_config` prints
   only when a key file exists but is malformed. Check the install lane's
   and the production lane's serial logs for a new line.
3. **The production path must be untouched.** `production` must skip both
   the probe and the list — the "no fixture requirement" rule in
   `AGENTS.md`. Prove it: the `smoke-production` lane must be
   byte-identical to before.
4. **The marked volume must still work.** `write_disk_image` (the
   install lane's source) is unchanged and still marked; the install
   lane's `GIT_PUSH_OK` and `NETINST_OK` must still be asserted.
5. **The unmarked volume must really be unmarked** and still mount: the
   new host-side test pins the magic's absence, the mountability, the
   BPB and the signature. Check that the test would fail if the magic
   were written anyway.
6. **The serial-mock race must be gone, not just less likely.** Prove
   that in the SSH lane **neither** VM pushes: the server's serial log
   must contain no `GIT_PUSH_OK` and no `git: push:` line at all. Then
   argue whether the *installer* lane could ever hit the same race (it
   has one VM, so it cannot) — and say so explicitly.
7. **Is the race still latent elsewhere?** The push mock's serial loop
   is a shared resource. Enumerate every lane that pushes and check that
   no two pushes can overlap. If one can, say so as an open finding.
8. **The A5 interaction.** With the chain shortened, is the A5 fix still
   *necessary*? Argue it: the client can still dial while the server is
   in the 1.4 MB fetch, and the early listener is what keeps the SYN
   from being RST'd.
9. **Anything else.** Look for: a volume that is *both* the marked source
   and the key volume (the install lane's source disk carries no key
   files — confirm); the `break` in the scan loop (a volume with both a
   server config and a client seed); `ata::list()`'s extra `IDENTIFY` on
   both units (bounded port I/O, no side effect — confirm); the
   `source_mark` parameter's default (there is none — every call site
   must pass it explicitly).
