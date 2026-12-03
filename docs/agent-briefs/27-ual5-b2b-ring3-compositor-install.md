# Stage B2b — install the compositor on the ring-3 path (the B2 gap)

**Status:** ready to launch once **B1-F2** has landed (it changes the
accessor this slice uses). **Independent of B3** (B3 *uses* the result) and
of the `std` track.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

## The gap, in one paragraph

`gfx::install_compositor()` has **exactly one call site**: the `wm` lane's
`gfx::wm::boot_proof()` (`kernel/src/gfx/wm.rs`). The **ring-3** path never
calls it, so the three window syscalls (`gfx_window_create` / `present` /
`destroy`, numbers **37–39**, landed in `c0d99c0`) always return **`ENOSYS`**
for a ring-3 client. B2's commit message says this plainly ("the committed
`b94ed09` installs the compositor only in the `wm` lane, not in the ring-3
loader, so ring-3 window calls return `ENOSYS` until that installation gap
is closed"), and B3's packet assumes the gap is closed. **This slice closes
it.**

## 0. The facts you need (all measured, not remembered)

### 0.1 The ring-3 entry points — there are **three**, and they share one seam

| # | call site | reached by |
|---|---|---|
| 1 | `kernel/src/main.rs:540` (`crate::userland::boot_proof();`) | **desktop** mode |
| 2 | `kernel/src/main.rs:570` (`crate::userland::boot_proof();`) | **demo** mode |
| 3 | `kernel/src/shell.rs:190` (`crate::userland::boot_proof();` inside `run_inner`, `launch_user = true`) | the **plain** path — `shell::run` at `main.rs:698` |

All three call **`kernel/src/userland/mod.rs:37` → `load::boot_proof()`**
(`kernel/src/userland/load.rs:182`). **That is the single seam.** Do not add
three call sites; add one.

**The `wm` lane is not one of them.** The `wm` branch (`main.rs:471-498`)
returns to `shell::run_bare` (`main.rs:494`), and `run_bare` calls
`run_inner(..., launch_user = false)` — so the `wm` lane **never** reaches
ring-3 and **never** calls `install_compositor()` twice. That is what keeps
the `wm` lane's nine PPM frames untouched.

### 0.2 Where the install must go — **`load::boot_proof()`, after the module check**

`load::boot_proof()` begins:

```rust
pub(crate) fn boot_proof() {
    // M1: the user process is about to be watched on the panel.
    crate::fb::enable_mirror();
    let Some(raw) = module::hello_bytes() else {
        crate::logdisk::log(0xE1, b"no user module");
        return;                       // <-- the plain `smoke` lane stops here
    };
    ...
}
```

**Install after that `let Some(raw) = ... else { return; }`.** If the install
goes *before* it, the plain 27-marker `smoke` lane (which stages **no** user
module) would install a compositor and print the install line — a change to
a lane that must stay untouched. **After** it, the plain lane never even
attempts the install.

### 0.3 The framebuffer is present, and it is exactly the target's panel size

Measured from the operator's `smoke-user` lane log:

```text
mbi: framebuffer 0xfd000000 1280x800x32 pitch=5120 kind=1
fb: 1280x800x32 pitch=5120 scale=2
FB_OK
```

`install_compositor()` accepts `800 ≤ width ≤ 1280` and `600 ≤ height ≤ 800`
(`kernel/src/gfx/mod.rs:59-65`), so **1280×800 is accepted** — and it is
exactly `BACK_BUFFER_WIDTH × BACK_BUFFER_HEIGHT` (the compositor's back
buffer is sized for the MacBook's real panel). `FB_OK` (without the
`(text mode)` suffix) proves `fb::init` succeeded, i.e. there **is** a
direct-RGB 32bpp framebuffer in the lanes.

**No GRUB change is needed.** The base `iso/boot/grub/grub.cfg` sets no
`gfxmode`, and GRUB's own mode is what the multiboot2 tag reports. Do **not**
touch the GRUB config: that would change every lane's boot path.

### 0.4 The back buffer is **one-shot**

`install_compositor()` takes the back buffer through a
`compare_exchange(false, true)` (`kernel/src/gfx/mod.rs:113-115`), so a
**second** call fails with `CompositorError::BackBufferUnavailable` **even
though a compositor is installed and working**.

Reachable? Today, no: every path calls `load::boot_proof()` at most once
per boot (`load::boot_proof()` does not return when a user module is
present — `enter_user` hands the CPU to the process and the exit path
halts — so the `demo` mode's `main.rs:570` call never falls through to
`shell::run`). But **the slice must not depend on that** for correctness:
make the install **idempotent**, and **prove** the call graph.

### 0.5 B1-F2 has already changed the accessor you will call

The `compositor_mut()` safe accessor that returned `&'static mut` is gone.
The replacement is:

```rust
pub fn with_compositor<R>(f: impl FnOnce(&mut Compositor) -> R) -> Option<R>;
```

`None` means **no compositor is installed**; `Some(Err(e))` means the
closure ran and refused. **Use `with_compositor` to test whether a
compositor already exists** — `with_compositor(|_| ()).is_some()` — rather
than adding a second "is installed" flag. (B1-F2's Miri model already
proves the accessor's soundness: `tools/run-compositor-miri.sh` exits 0.)

## 1. What lands

### 1.1 The install, idempotent, loud, non-fatal

```rust
// in load::boot_proof(), after the `hello_bytes()` check
// and before the ELF is loaded
```

The shape the packet recommends (adapt it, but keep the four properties):

1. **Idempotent** — if `with_compositor(|_| ()).is_some()`, a compositor is
   already installed: do **not** call `install_compositor()` again (the
   one-shot back buffer would refuse it) and do **not** print the install
   line a second time. Take the "already installed" path.
2. **Loud** — on a *successful* install, print exactly one serial line that
   names the fact. On a **refusal**, print exactly one serial line that
   names the reason. **No `FATAL:` and no halt** (see §1.3).
3. **Before the user process runs** — the install must happen before the
   first ring-3 instruction, so the very first `gfx_window_create` can
   succeed.
4. **Once per boot** — the "already installed" path makes a second call a
   no-op even if the call graph changes later.

### 1.2 The serial line — and why it must be observable

**This slice has no other observable effect.** Without a line, "the
compositor is installed" is a claim nobody can check, and B3 would be the
first place the claim could fail — which is exactly the "a slice that
changes behaviour with no observable difference is unverifiable" trap.

So B2b must print a line and the **`smoke-user` lane must assert it**. The
`wm` lane already sets this precedent: its expectation list contains the
non-marker strings `"hw: wm mode"` and `"mouse: i8042 AUX ready"`
(`xtask/src/wmtest.rs:24-25`) alongside `WM_OK`.

Requirements on the line and the assertion:

- The line must **not** look like a marker (no `_OK` suffix): it is a
  *diagnostic*, and the 35-marker chain of `smoke-user` must **not** grow.
- The `smoke-user` lane's expectation list gains the string, in the right
  place relative to the markers it follows (it is printed just before the
  user process is spawned, i.e. **after `ELF_OK`** and **before
  `USER_RUN_OK`** — read `load::boot_proof()`'s order and place it
  correctly).
- The **plain `smoke` lane must not print it** (no user module → the
  install is never attempted). The operator will grep the lane's serial log
  and confirm the line is **absent**; say so in the report.
- The `desktoptest` lane **does** reach ring-3 (desktop mode), so the line
  **will** appear there. Its rendered-cell assertions must stay
  **byte-identical** (the compositor only writes the hardware framebuffer on
  `present()`, and nothing presents in this slice).

### 1.3 The failure mode — **non-fatal**, and why

If `install_compositor()` refuses (no framebuffer, unsupported geometry, or
the back buffer already taken):

- **Do not halt.** The compositor is an *optional* service, and B2 already
  defines the answer for "no compositor": the window syscalls return
  **`ENOSYS`**. A machine with no pixel framebuffer (a serial-only target)
  must still boot and run its userland.
- **Do print** one line naming the refusal, so the failure is visible.
- **Do not** change any syscall's behaviour: `ENOSYS` is already the
  documented answer, and the errno set is ABI.

> **The one exception to "non-fatal":** if the refusal is
> `BackBufferUnavailable` **while no compositor is installed**, that is an
> internal inconsistency (the back buffer was taken without a compositor) —
> a genuine bug, not a missing service. The packet's recommendation is to
> print a **`FATAL:`** line and halt in that case, because it means the
> one-shot invariant is broken. Say which you chose and why.

## 2. Files you may touch, and no others

- `kernel/src/userland/load.rs` — the install (one call site).
- `kernel/src/userland/mod.rs` — only if you need to widen the seam's
  visibility.
- `xtask/src/main.rs` — the `smoke-user` expectation list (the string
  only; **do not** add a marker, **do not** touch the other lanes' lists).
- `xtask/src/wmtest.rs` — **only** if you must keep the `wm` lane's
  expectation list consistent (it should not need to: the `wm` lane never
  reaches ring-3).

**Not** `kernel/src/gfx/**` (B1-F2's, landed), **not**
`kernel/src/userland/gfx_window.rs` (B2's, landed), **not** `userlib/**`,
**not** `mmpolicy/**`, **not** `user/**`, **not** `docs/syscall-abi.md`,
**not** `docs/std-port-plan.md`, **not** `docs/agent-briefs/**` (the
operator owns those), **not** the ISO/GRUB configuration.

**If something outside this list must change, stop and report it.**

## 3. The gate

### 3.1 Host-side (the author runs these)

- `cargo xtask check` → 0.
- `cargo test -p mmpolicy` → 0.
- `cargo test -p xtask` → 0 (the count will move: you are touching the
  expectation list, and you may add a host test).
- `cargo clippy --workspace --all-targets -- -D warnings` → **101,
  pre-existing** (`user/hello`: *"unwinding panics are not supported without
  std"*; reproduce it on the parent — **not** this slice's finding; do
  **not** fix it as a side effect).
- `cargo clippy -p kernel --release --target x86_64-unknown-none -- -D
  warnings` → 0.
- `cargo fmt --all -- --check` → 0.
- `git diff --check` → 0.
- `tools/run-compositor-miri.sh` → 0 (B1-F2's; you did not change it, but
  say it still passes).

### 3.2 The operator's lanes (the operator runs these, **not** the author)

| lane | expected |
|---|---|
| `cargo xtask smoke-user` | **35 markers, unchanged**; the new install line **present**, between `ELF_OK` and `USER_RUN_OK` |
| `cargo xtask wmtest` | **PASS**, and all **nine** PPM frames **byte-identical** to the committed baseline (SHA-256 unchanged) |
| `cargo xtask desktoptest` | **PASS**, rendered-cell assertions unchanged; the install line present |
| `cargo xtask smoke` | **27 markers, unchanged**, and the install line **absent** from the serial log |

**The operator owns the Docker/QEMU lanes.** Do not run `cargo xtask
smoke*`, `desktoptest`, `wmtest`, `stdhello-test`; do not start or stop a
container.

## 4. The reviewer's attack list

1. **The call graph.** Prove that the install runs **exactly once** before
   the first ring-3 instruction, on **every** ring-3 path (desktop, demo,
   plain-with-module), and **never** on a path that must stay untouched
   (plain `smoke` without a module, the `wm` lane, the `production` mode).
   Enumerate the paths and say which one covers which.
2. **The idempotence.** Construct the "called twice" case and show it does
   **not** produce a `BackBufferUnavailable` refusal and does **not** print
   the line twice. If the code relies on "it cannot happen", say so and
   justify it — and say what would happen if it *did*.
3. **The refusal path.** Force each refusal (no framebuffer; unsupported
   geometry; back buffer taken) and show: the kernel does **not** halt, the
   line names the reason, and the window syscalls would return **`ENOSYS`**.
   A refusal that halts is an F2. A silent refusal is an F2.
4. **The wm lane's independence.** Prove by reading the code that the `wm`
   lane cannot reach the install (and that `install_compositor()` is not
   called twice). The operator's nine byte-identical PPMs are the runtime
   evidence; the reviewer must confirm the *mechanism*.
5. **The desktop lane's independence.** Prove that installing the
   compositor does not write to the hardware framebuffer (only `present()`
   does) and that nothing in this slice presents. Otherwise the desktop's
   rendered cells change — and the desktop's own pixel assertions
   (`desktoptest`) would fail.
6. **The `smoke-user` expectation change.** Check that the **35-marker
   chain did not grow** and that no marker was renamed, reordered or
   removed. A chain change disguised as an "expectation string" is an F2.
   Also check the new string cannot be produced by an unrelated line.
7. **Neutrality.** Check the plain `smoke` lane's serial log cannot contain
   the new string (the install is after the module check). If the author
   cannot prove it from the code, the lane is not neutral.
8. **The `ENOSYS` contract.** Check the syscall path still maps "no
   compositor" to `ENOSYS` (B2's `with_compositor(...).ok_or(ENOSYS)?`) and
   that this slice did not change the errno set.
9. **Scope.** The diff must be exactly the files in §2. Confirm. No
   syscall number, no `userlib` change, no ABI document change, no
   `mmpolicy` change, no ISO/GRUB change, no new marker.
10. **General.** Look for: a `FATAL:`/halt on a path that must not halt; an
    `unwrap`/`expect`/indexing that can panic on the refusal path; a
    `let _ =` that swallows the refusal; an install that happens *after* the
    user process is spawned (the first `gfx_window_create` would still see
    `ENOSYS`); a docstring that overstates what the code guarantees.

## 5. What the report must contain

1. The **exact** call site (file:line) and the exact code.
2. The **call-graph proof** for §4.1 — the enumeration, not a summary.
3. The **serial lines** (success and each refusal), verbatim.
4. How the **idempotence** is implemented and how it was exercised.
5. The **failure-mode decision** (fatal or not, and the
   `BackBufferUnavailable`-without-a-compositor exception), with the reason.
6. The **xtask expectation-list diff** (the string only) and the proof that
   the 35-marker chain is unchanged.
7. Every gate's exit code.
8. What you could **not** verify (the VM lanes are the operator's).
