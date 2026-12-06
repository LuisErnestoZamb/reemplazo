# 48 — the userland-repository split (D-56): the ABI handshake, the fetch path, the first movers (D-47 feature packet)

**Status:** ready for dispatch, **gated on §6's three operator answers.**
**Source decisions:** D-56 (this split), D-55 (the migration order: sshd →
installer → git → net → compositor), D-52 (the cloud drivers — the same fetch
infrastructure), D-38 (the Fase-2 process model gates the runtime decoupling),
D-40/D-44 (the tab-shell product line), D-41/D-42 (the real push: the kernel's
own SSH+git transport is silicon-proven), D-35/D-41 (the secret boundary —
**extended here** to the userland repository's URL/name), D-9, D-47 (one
author, every file, one review, lanes once at the boundary).

**Packet provenance.** Authored 2026-12-06 by **GLM-5.3-Flash**
(`nvidia/z-ai/glm-5.3-flash`, D-30 — packet 46's author). The code it
describes is authored by the D-30 author (or the recorded chain) and reviewed
by a different family (D-13). This is not a decision record: the ledger wins.

**Anchor note.** Every `file:line` was re-read at **`cffd4fa`**. The tree is
dirty (the D-54 fix slice in flight; the uncommitted D-51..D-56 ledger
entries); no anchor below depends on an uncommitted hunk. **No Docker/QEMU
lane was run by this author** — every lane claim is a plan. Three corrections
against the dispatch and the tree:

1. **CORRECTED:** the kernel's git client is `kernel/src/git*.rs` (top level:
   `git.rs`, `git_fetch.rs`, `git_push.rs`, `git_ssh.rs`, `git_store.rs`) —
   **not** `kernel/src/userland/git*`; `kernel/src/userland/` has no git file.
2. **CORRECTED:** the download cap is **4 MiB** (`kernel/src/install/mock.rs:25`
   `DOWNLOAD_CAP`), not 2 MiB; the "bounded 2 MiB" in `install.rs:42`'s module
   doc is stale.
3. **CONFIRMED ABSENT:** no ABI version exists anywhere (grep over
   `kernel/src`, `userlib`, `xtask`): `mbi::check_module` (`mbi/src/lib.rs:116`)
   validates only null/reversed/empty/too-large. The handshake is genuinely new.

**Re-verification pass (2026-12-06, at `c1336fa`).** The re-dispatched author
(GLM-5.3-Flash) re-read every §1 anchor and every §0(c)/(d) claim at HEAD:
all hold — ABI `0..=41`, no version concept anywhere; `HELLO_MODULE_CAP`
4 MiB on both sides (`module.rs:16` / `build.rs:759`); `DOWNLOAD_CAP` 4 MiB
(`mock.rs:25`); `MAX_PAYLOAD_FILES = 8` (`payload.rs:5`);
`user/hello/src/main.rs` = 29 lines; `GIT_IMAGE = b"/GIT.ELF"` (`spawn.rs:66`);
`netprove_https` opt-in only (`install.rs:864`); the runtime-staged URL +
redaction pattern (`git_real.rs`); D-48/D-50 as cited; `Cargo.toml:3,11`.
Secret-boundary grep over this file: zero URL/name matches. No lane was run.

## §0 Scope — the split design

### (a) The crate inventory

**Move with the repository's creation (the first tenants — all ring-3, no
kernel-side twin):** `userlib` (the ABI mirror, `userlib/src/lib.rs:22-45`),
`user/hello` (the 29-line canary), `user/tabshell`, `user/desktop`,
`user/gpui` (already workspace-excluded, D-28: root `Cargo.toml:11`), plus the
standalone ring-3 crates `user/edit`, `user/logger`, `user/net`, `user/git`
(the hito-6 IPC-proof crate, `user/git/src/main.rs:1-9`), `user/stdhello`,
`user/stdpal`, and `user/shell` (retired from staging per D-40; it moves or
dies with its host gate). Structurally this is cheap: the root workspace
members include only `user/hello` and `userlib` (`Cargo.toml:3`) — every other
userland crate is **already a standalone workspace**, so the move is a
directory move plus the root's member/exclude lists and the xtask builders'
paths (`xtask/src/build.rs:311-528`).

**Move LATER, with their D-55 kernel-side migration slices (each its own
feature, not with the repo creation):** the sshd half (`kernel/src/sshd*`),
the installer (`kernel/src/install*`), git (`kernel/src/git*.rs`), the network
stack (smoltcp + DHCP/TLS/HTTP), the compositor (`kernel/src/gfx`). The
repository gains each one when its ring-0 twin retires — the repo is the
*destination*, D-55 is the *schedule*.

### (b) The coupling contract, made explicit

The kernel↔userland contract is today the syscall ABI **0..=41**
(`docs/syscall-abi.md:1-10`) plus the `userlib` wrapper surface, enforced as
D-4's three representations by `xtask/src/abi.rs` — which reads
`kernel/src/userland/`, `userlib/src/lib.rs` and the doc **from one checkout**
(`abi.rs:5-9`). The split breaks that premise: after the move, no single
checkout holds all three. Therefore:

1. **A version word.** `ABI_VERSION: u32 = 1` (initial value; bumped only by a
   ratified ledger amendment — D-15's block rule) defined once in
   `kernel/src/userland/mod.rs` and once in `userlib/src/lib.rs`, pinned equal
   by `abi.rs` as a fourth checked fact, and documented in
   `docs/syscall-abi.md`. The ABI numbers themselves stay 0..=41.
2. **The staged path needs no runtime handshake.** The `hello` module is a raw
   ELF classified by its GRUB name (`kernel/src/bootinfo.rs:218-223`) and
   captured into the 4 MiB static (`kernel/src/userland/module.rs:16,26,42`).
   One checkout builds both sides — consistency is by construction, the
   `abi.rs` gate is the enforcer. No ELF wrapper, no header, no cap change.
3. **The fetched path gets the runtime handshake.** When the two sides come
   from different checkouts, the payload's **manifest** carries the version:
   one text file in the `payload.tar` (ustar, checksummed by its header) with
   one line per artifact — `name abi-version len`. The kernel parses it,
   compares every line against its own `ABI_VERSION`, and **refuses the whole
   payload** on any mismatch (fail-closed, loud). The tar path already bounds
   and checksum-validates files (`kernel/src/install/payload.rs:5`
   `MAX_PAYLOAD_FILES = 8`); the manifest uses one of those slots, and a
   userland payload larger than **4 MiB total** (`DOWNLOAD_CAP`,
   `mock.rs:25`) is refused by the existing download bound — the cost is
   named here per D-37.

### (c) The fetch mechanism — the two proven paths compared

| | HTTPS `payload.tar` | the kernel's git fetch |
|---|---|---|
| Proven | `NETINST_OK` (the mock, `kernel/src/install.rs:35-57`); the real-GitHub entry point exists (`netprove_https`, `install.rs:864`, over the committed `NETINSTALL_REAL_URL` constant, `install.rs:179-180`) | `GIT_FETCH_OK` real over HTTPS; the G7 SSH chain (`kernel/src/git_ssh.rs`, markers at `xtask/src/git_real.rs:96`) is silicon-proven both directions (D-42/D-48) |
| Versioning | one coherent release per tar; replaced, not history-tracked | refs/tags = versioned snapshots, atomic by ref |
| Cost | bounded 4 MiB download, ≤ 8 files, no object store | object store + pack decode on the fixed heap (D-25's caps) |
| Durability | survives D-55: when git leaves the kernel, HTTPS remains | dies with the kernel's git client — a fetched userland would then need a ring-3 git to fetch itself |

**Recommendation: HTTPS `payload.tar` first** (the netinstall machinery is the
bounded, proven path and the durable one under D-55); the git-clone fetch is a
D-55-later step at best. **Secret-boundary consequence:** the existing
`NETINSTALL_REAL_URL` is a *committed constant* pointing at this repo — that
pattern cannot continue. The userland repository's URL/name must **never**
appear in this repo (D-35/D-41 extended): the fetch URL is **runtime-staged**
(lane environment variable / staged disk file, the `REALGIT_URL` pattern of
`xtask/src/git_real.rs:26-30`), absent-URL fails closed to vendor mode, and
nothing is ever fetched from an unstaged URL.

### (d) Build/lane integration — fetch-or-vendor

- **Vendor = the offline default.** While a crate is still in-tree, vendor
  means build-from-tree (today's behavior, byte-identical ISOs). After it
  moves, vendor means the **committed last-known-good ELF** (a bounded binary
  artifact in-tree, refreshed only at verified milestones) — the only mode
  that keeps every lane green on a clean offline checkout, at the cost of
  binary blobs in-tree during the transition.
- **Fetch = opt-in for hardware sessions** (the D-50/D-53 automation loop):
  the lane stages the URL, downloads, version-checks, stages the ELFs. On any
  fetch failure it **degrades to vendor**, never errors the lane.
- **The `abi.rs` gate in split terms:** in vendor mode it reads the vendored
  material (in-tree today; the committed ELFs' manifest later); with no
  userland material present it **refuses** — only userland-free ISOs (the
  main 27-marker smoke) are exempt.

## §1 What exists (verified at `cffd4fa`)

| Concern | Anchor | State |
|---|---|---|
| ABI surface | `docs/syscall-abi.md:1-10`, dispatch chain `:60-69` | live, 0..=41, no version concept |
| The three-representation gate | `xtask/src/abi.rs:5-9`, name divergences `:17-25` | host tests, single-checkout premise |
| `userlib` mirror | `userlib/src/lib.rs:22-45` | `NR_*` constants |
| Kernel constants | `kernel/src/userland/syscall.rs:38,40` | `NR_WRITE=0`, `NR_EXIT=1` |
| Module capture | `kernel/src/userland/module.rs:16,19,26,42` | one 4 MiB `HELLO` static, `mbi::check_module` (no header) |
| Module classification | `kernel/src/bootinfo.rs:213-228` | exact-name match, `hello`/`tabshell`/`desktop`/… |
| xtask module cap mirror | `xtask/src/build.rs:757-759`; per-lane checks `:372,405,433,476,506` | `4 MiB`, "keep both in sync" |
| The staged ISO writers | `xtask/src/build.rs:311-341,600-616,683-751` | `stage_hello_module`, desktop/tabshell/stdhello variants |
| Netinstall fetch | `kernel/src/install.rs:35-57,907-915`; `install/mock.rs:25,38,297` | smoltcp + `net::http` into the 4 MiB `DOWNLOAD` static, cap-checked |
| Tar walk | `kernel/src/install/payload.rs:5,89` | `MAX_PAYLOAD_FILES = 8`, checksum-validated |
| Real-GitHub fetch entry | `kernel/src/install.rs:167-184,864` | committed `NETINSTALL_REAL_URL` + release-asset scan; explicit invocation only |
| ELF load from a slice | `kernel/src/userland/load.rs:100` (`load(raw: &[u8])`) | parse+map any buffer — the fetch-and-run entry |
| Spawn surface | `docs/syscall-abi.md:167-169`; `kernel/src/userland/spawn.rs` | `spawn` resolves only the one registered `/GIT.ELF` |
| The real-push lane | `xtask/src/git_real.rs:1-58,96` | the `REALGIT_URL` runtime-staged pattern; the secret boundary in code |
| Lane modules | `xtask/src/lane_{smoke,install,ssh,tabshell,user}.rs` | the M3 split: one lane = one file |
| Workspace shape | root `Cargo.toml:3,11,14` | only `user/hello`+`userlib` are members; `gpui`+`tabshell` excluded; the rest standalone |
| ABI version | — | **does not exist** (grep-verified) — increment 1 creates it |

## §2 The build — four increments, one D-47 feature

1. **The ABI-version handshake** (the smallest honest contract). `ABI_VERSION:
   u32 = 1` in `kernel/src/userland/mod.rs` and `userlib/src/lib.rs`; `abi.rs`
   pins both sides + a new `docs/syscall-abi.md` §0 row; the manifest format
   (`name abi-version len`, one text file per payload) with its parser and the
   compare-and-refuse policy as **pure, host-testable functions in `mmpolicy`**
   (D-12 — the kernel never builds for the host). Fail-closed semantics: any
   mismatch, malformed line, or missing manifest refuses the payload.
2. **The fetch path — HTTPS payload.tar.** Reuse `install::payload`'s
   `parse_tar`/`preflight`/`qualify`; the URL runtime-staged (never committed);
   **fetch-and-run**: download into the bounded `DOWNLOAD` static → manifest
   version check → `load(&[u8])` (`load.rs:100`) directly from the buffer —
   **no disk write at all**, the strongest D-9 form. The release-publish flow
   on the userland repository's side is operator-held, out-of-tree.
3. **The first movers.** The repository is created with the §0(a) tenant list
   (D-56: the tabshell/apps are the first tenants). The **fetch-proof crate is
   `user/hello`** — the 29-line canary, minimal lane churn. tabshell/desktop/
   gpui follow as tenants immediately; their fetch-and-run proof is the
   hardware session's business, not this slice's CI.
4. **The lane integration.** One xtask switch: vendor (default, byte-identical
   ISOs — asserted by a lane) or fetch (URL staged via env; any failure
   degrades to vendor). The `abi.rs` gate refuses a userland-bearing ISO with
   no vendored material.

Order 1 → 2 → 3 → 4; the author commits 3-5 increments; the review unit is the
whole feature diff.

## §3 Acceptance gates

- **Host:** `abi.rs` pins `ABI_VERSION` (kernel + userlib + the doc); the
  manifest parser's unit tests in `mmpolicy` (well-formed / malformed /
  missing / wrong version → refuse, each way); the URL-absent fail-closed test
  (no URL staged → vendor mode, no fetch attempted).
- **QEMU:** (i) **the handshake rejects a mismatched ABI version** — boot a
  payload whose manifest says a different version → the loud refusal marker,
  and the ELF never enters the loader (fail-closed; a second run with a
  matching manifest runs, proving the refusal is the version check and not a
  broken fetch); (ii) the fetched `hello` runs end-to-end from the downloaded
  tar (the fetch-and-run proof); (iii) **vendor-mode identical output**: the
  ISO artifacts byte-identical with the switch in either mode.
- **Hardware (the automation loop, D-50/D-53):** the OS on the MacBook fetches
  its userland over its own sky2+DHCP network and runs it (the tabshell from
  the fetched artifact), verified through the existing remote loop (sshd :2222
  + the :2226 screenshot). This is the D-56 end state's first hardware proof.

## §4 Fail-closed + STOP

- **A fetched userland with a wrong ABI version is REFUSED — never run, never
  installed.** The refusal is a loud marker; its meaning never softens
  (AGENTS.md; the fail-closed rule).
- **A fetch failure degrades to the vendor-built modules** — today's staged
  behavior is the fallback; a fetch is an enhancement, never a boot
  dependency, until §6(c) decides otherwise.
- **No secrets:** the userland repository's URL/name never enters this repo —
  no file, log, commit, lane script or doc, the D-35/D-41 class; fetched
  artifacts carry no credentials; the release flow's tokens are operator-held
  out-of-tree and the fetch uses no committed constant.
- **D-9 untouched:** the fetch-and-run proof writes no disk; any future
  installer-carrying variant keeps the `reemplazo-target-v1` refusal and the
  explicit-confirmation gate unchanged.
- **The ABI stays 0..=41** until a ratified D-15 amendment; `ABI_VERSION`
  bumps only the same way.

## §5 The review plan

One cross-model review of the whole feature diff (D-47/D-13): the reviewer
from the D-43-M2 pool, never the author's family (D-31). The slice touches the
boot/module-capture path (increment 2's buffer handoff into `load`) — if the
diff includes `unsafe` or the capture path, it takes the **two-layer parallel
review** (D-43 M2). The author and reviewer are recorded in the milestone
report; nothing is described as verified before it.

## §6 Decisions for the operator (blocking)

**(a) The first movers / the fetch-proof crate.** Proposed: the repository's
tenant list = `userlib` + the §0(a) ring-3 set; the fetch-and-run proof uses
`user/hello`. Alternative: a minimal `userlib`+`hello`-only start, everything
else following per crate.

**(b) The fetch transport — and where the URL lives.** Proposed: HTTPS
`payload.tar` release first (the netinstall machinery; the durable path once
git leaves the kernel), git-clone fetch deferred. Ratification needed for the
deviation: the fetch URL is **runtime-staged, never a committed constant**
(the `REALGIT_URL` pattern), because the userland repository's name must never
enter this tree.

**(c) The fallback end-state.** Proposed: the embedded vendor fallback
(committed last-known-good ELFs) lasts through the whole D-55 transition so
every lane stays green offline. The open question: is the embedded fallback
**forever**, or does the end state make fetch-failure mean a **shell-only
boot** (the kernel keeps its own console; no userland)? The latter trims the
ISO and the tree but makes the network a boot requirement — a D-37-class
trade the operator owns.
