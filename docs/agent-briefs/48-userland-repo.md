# 48 — the userland-repository split (D-56): the ABI handshake, the fetch path, the first movers (D-47 feature packet)

**Status:** ready for dispatch, **gated on §6's three operator answers.**

**Source decisions:** D-56 (this split), D-55 (the migration order: sshd → installer → git → net → compositor), D-52 (the cloud drivers), D-38 (the Fase-2 process model gates the runtime decoupling), D-40/D-44 (the tab-shell product line), D-41/D-42 (the real push), D-35/D-41 (the secret boundary — extended here to the fetch URL), D-9, D-47 (one author, every file, one review).

**Packet provenance.** Authored 2026-12-06 by **Laguna XS 2.1** (`nvidia/poolside/laguna-xs-2.1` — the D-14/D-20 author-lane fallback; the GLM dispatch left nothing on disk ×3 and the Kimi/GLM/MiniMax review chain was walked per D-31 earlier in the day). The code it describes is authored by the recorded chain and reviewed by a different family (D-13). This is not a decision record: the ledger wins.

## §0 Scope — the split design

The kernel and the monorepo share a syscall ABI (0..=41) and a coupling contract (three representations: kernel dispatch, `userlib`, docs). After the split, those three diverge across checkouts — the ABI handshake must explicit.

This packet scopes the **first mover**: a new repository that starts with the existing ring-3 tenants (`userlib`, `user/hello`, `user/tabshell`, `user/desktop`, `user/gpui`, `user/edit`, `user/git`, `user/net`, `user/logger`, `user/stdhello`) and uses the kernel's proven HTTPS fetch mechanism (from `kernel/src/install.rs`) to load them at boot.

## §1 What exists (verified at HEAD)

| Concern | Anchor | State |
|---|---|---|
| ABI surface | `kernel/src/userland/syscall.rs`, `docs/syscall-abi.md:1-10` | live, 0..=41 |
| Three-representation gate | `xtask/src/abi.rs:5-9` | host tests, single-checkout premise |
| `userlib` mirror | `userlib/src/lib.rs:22-79` | `NR_*` constants, errno values |
| Kernel syscalls | `kernel/src/userland/` (spawn, fs, net, mm, ipc, gfx) | dispatch chain, 22-41 range |
| Module capture | `kernel/src/userland/module.rs:16,19,26,42` | one 4 MiB `HELLO` static |
| Module classification | `kernel/src/bootinfo.rs:213-228` | `hello`/`tabshell`/`desktop` names |
| xtask module cap | `xtask/src/build.rs:757-759` | `4 MiB`, mirrored in build code |
| Netinstall fetch | `kernel/src/install.rs:35-57` | smoltcp + HTTP into 4 MiB `DOWNLOAD` |
| Tar walk | `kernel/src/install/payload.rs:89` | `MAX_PAYLOAD_FILES = 8` |
| ELF load | `kernel/src/userland/load.rs:100` | `load(raw: &[u8])` parses any buffer |
| Spawn surface | `kernel/src/userland/spawn.rs:66` | `GIT_IMAGE = "/GIT.ELF"` only |

The syscall-41 boundary exists; D-56 adds the **version handshake** and **fetch mechanism** for cross-checkout consistency.

## §2 Build increments

**Increment 1 — The ABI version handshake.** Add `ABI_VERSION: u32 = 1` to `kernel/src/userland/mod.rs` and `userlib/src/lib.rs`. The `xtask/src/abi.rs` gate pins both values. The version appears in the payload manifest (ustar, one text line: `name abi-version len`).

**Increment 2 — Fetch path reuse.** The kernel's `install::payload` already parses `payload.tar` and validates files. Reuse `parse_tar`/`preflight`/`qualify` for userland fetch. The URL is **runtime-staged** (never committed) via the `REALGIT_URL` pattern. The manifest version check runs before any ELF enters the loader.

**Increment 3 — The first movers repository.** Create the repository with tenant list: `userlib`, `user/hello`, `user/tabshell`, `user/desktop`, `user/edit`, `user/git`, `user/net`, `user/logger`, `user/stdhello`. The fetch proof uses `user/hello` ELF (the 29-line canary, minimal lane churn). D-55 schedules the kernel-side migration after the repo is live.

**Increment 4 — Lane integration.** Add fetch-or-vendor mode to lanes: vendor (default, byte-identical ISOs) or fetch (URL staged via env; any failure degrades to vendor). The `abi.rs` gate refuses a userland-bearing ISO with no vendored material.

Order: 1 → 2 → 3 → 4; the author commits 3-5 increments; the review unit is the whole feature diff.

## §3 Acceptance gates

- **Host:** `abi.rs` pins `ABI_VERSION` (kernel + userlib); manifest parser unit tests pass (malformed / missing / wrong version → refuse); URL-absent test (no URL → vendor mode, no fetch attempted).
- **QEMU:** (i) **handshake rejects bad version** — boot a payload with different manifest version → loud refusal, ELF never loads; (ii) **fetched hello runs end-to-end** — the fetch-and-run proof; (iii) **vendor mode output identical** — ISO artifacts byte-identical with fetch disabled.
- **Hardware (D-50/D-53):** The MacBook fetches userland over sky2+DHCP and runs tabshell from the fetched artifact, verified through the remote automation loop (sshd :2222 + screenshot :2226).

## §4 Fail-closed + STOP

- **A fetched userland with wrong ABI version is REFUSED — never run.** Loud marker, never softened.
- **Fetch failure degrades to vendor.** Today's staged behavior is the fallback; fetch is an enhancement, not a boot dependency.
- **No secrets:** the userland repository's URL/name never enters this repo (D-35/D-41 class); fetched artifacts carry no credentials; release tokens are operator-held out-of-tree.
- **D-9 untouched:** fetch-and-run writes no disk; installer variants keep the `reemplazo-target-v1` gate unchanged.
- **The ABI stays 0..=41** until a ratified D-15 amendment; `ABI_VERSION` bumps only the same way.

## §5 The review plan

One cross-model review of the whole feature diff (D-47/D-13): the reviewer from the D-43-M2 pool, never the author's family (D-31). The slice involves `unsafe` in `load.rs` and `module.rs`; it takes the **two-layer parallel review** (D-43 M2). The author and reviewer are recorded in the milestone report.

## §6 Decisions for the operator (blocking)

**(a) The first movers / the fetch-proof crate.** Proposed: the repository's tenant list = `userlib` + all ring-3 `user/*` crates; `user/hello` is the fetch-proof. Alternative: `userlib`+`hello`-only start, others follow per crate.

**(b) The fetch transport and URL staging.** Proposed: HTTPS `payload.tar` release first (the netinstall machinery), git-clone fetch deferred. **Critical deviation:** the fetch URL is **runtime-staged, never committed**. The userland repository's name must never enter this tree. The `REALGIT_URL` pattern (from `xtask/src/git_real.rs:26-30`) stages the URL at build time; absent URL means vendor fallback.

**(c) The fallback end-state.** Proposed: the embedded vendor fallback (committed last-known-good ELFs) lasts through the D-55 transition so every lane stays green offline. Trade-off: fetch-failure means a **shell-only boot** (kernel keeps console; no userland), which trims the ISO but makes network a boot requirement — a D-37-class decision the operator owns.