# Stage B1-F2 — close the compositor accessor's soundness hole (B1's F2-1)

**Status:** ready to launch. **Blocks** B2's *verification* (B2 calls the
accessor from three syscall handlers) and B3's ring-3 proof.

**Author:** Kimi K3.1 Pro. **Reviewer:** a model that did not author it.

## The defect (F2-1, confirmed by MiniMax-M3.1-Flash's cross-review of `b94ed09`)

`kernel/src/gfx/mod.rs:59-65`:

```rust
pub fn compositor_mut() -> Option<&'static mut Compositor> {
    unsafe { (*core::ptr::addr_of_mut!(COMPOSITOR)).as_mut() }
}
```

The accessor is **`pub` and safe**, yet it hands out a `&'static mut`. A
`&'static mut` is a *permanent* unique loan, so two such references can never
coexist — not even "sequentially". The exclusivity invariant is stated only in
a **doc comment**, and a comment is not a contract the compiler checks. Safe
code can therefore create two aliasing `&mut Compositor` with **zero**
diagnostics, and the aliasing extends to the back-buffer pixels themselves
(`Compositor.surface: Surface<'static>` → `pixels: &'static mut [u32]` into
the kernel's static `BACK_BUFFER`).

The reviewer reproduced it under **Miri** with a line-for-line host model:

```
error: Undefined Behavior: attempting a read access using <595> at alloc1[0x10],
       but that tag does not exist in the borrow stack for this location
help: <595> was later invalidated at offsets [0x0..0x18] by a Unique
       function-entry retag inside this call
```

Two **safe** calls. The compiler's own verdict on the direct form is
`E0133`: *"mutable statics can be mutated by multiple threads: aliasing
violations or data races will cause undefined behavior"*. The
`addr_of_mut!` form is lint-clean under `-D static_mut_refs` — the lint is
not the issue; the **semantics** are.

**Why F2 and not F3:** no current call site overlaps (the `wm` event loop and
B2's `int 0x80` handlers are mutually exclusive by construction), so there is
no live UB today — but B2 is landing on this API *right now* from **three**
separate syscall handlers (`kernel/src/userland/gfx_window.rs:207`, `:264`,
`:278`), and a fourth call site, or a helper that re-enters the accessor,
becomes silently UB with no compiler output.

**The defect is in the blueprint's design, not the author's execution:**
`docs/agent-briefs/15-ual5-b1-window-machinery.md:118-122` explicitly says
*"State this in the code comments at the accessor"*, and the author did
exactly that. So this slice amends the brief **and** the code.

## The fix — make the bug impossible, not documented

**Prefer Option B (a scoped closure).** It makes the aliasing *unrepresentable*
rather than forbidden, so the compiler enforces it forever:

```rust
/// Run `f` with exclusive access to the installed compositor.
///
/// The borrow cannot escape the closure, so two `&mut Compositor` can never
/// coexist: the aliasing invariant is enforced by the borrow checker, not by
/// a comment.
pub fn with_compositor<R>(f: impl FnOnce(&mut Compositor) -> R) -> Option<R> {
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(COMPOSITOR) };
    slot.as_mut().map(f)
}
```

The reviewer verified both candidates under Miri (exit 0). **Option A** —
making the accessor `pub unsafe fn` with a `# Safety` section — is acceptable
if the scoped closure is impractical at a call site, but it is **weaker**: it
pushes the obligation onto every caller.

**The choice must be recorded in the report**, with the reason.

### The call sites that must change

| site | file:line | change |
|---|---|---|
| the WM event loop | `kernel/src/gfx/wm.rs:217` | `with_compositor(\|c\| { … })?` |
| B2's create | `kernel/src/userland/gfx_window.rs:207` | `with_compositor(\|c\| …)` |
| B2's present | `kernel/src/userland/gfx_window.rs:264` | `with_compositor(\|c\| …)` |
| B2's destroy | `kernel/src/userland/gfx_window.rs:278` | `with_compositor(\|c\| …)` |

> **B2 is in flight.** If B2 has already landed, this slice edits B2's file.
> If B2 is still in flight, coordinate: this slice may **not** touch
> `kernel/src/userland/gfx_window.rs` concurrently. Wait for B2 to land, or
> land this first and let B2 adapt. The operator sequences them.

**Watch for the `None` case.** `with_compositor` returns `Option<R>` — a
missing compositor is `None`, which the syscall path maps to `ENOSYS` and the
WM path maps to `WmError::BackBufferUnavailable`. **The `None` case must stay
distinct from "the closure ran and refused"**: a closure that returns
`Result<_, E>` and a closure that never ran must not be conflated. Design
the return type so the two are distinguishable (e.g. `Option<Result<R, E>>`),
and say so in the report.

## The gate

### 1. The soundness proof — a **host model under Miri**

The repository has **no** Miri lane today (`grep -rn miri docs/` → 0 hits).
This slice adds one, small and self-contained:

- a host model of the singleton (a `static mut Option<Compositor>` behind an
  accessor), in its own crate under `kernel/src/gfx/` tests or a `tools/`
  script;
- a **Miri** run proving that two acquisitions cannot produce two live
  `&mut` — with the scoped closure, the model's *old* two-call form must be
  a **compile error** or the closure form must be Miri-clean;
- the Miri invocation must be reproducible from a documented command.

**The pin the repo rule demands:** the *API change itself* is the primary pin
(the compiler now rejects the aliasing shape), plus the Miri model.

**Gate:** the Miri run exits **0**, and the old two-safe-call shape is
**rejected by the compiler** (a compile-fail assertion, or the model's
rewrite). Record both exit codes.

### 2. The repository's gates

- `cargo xtask check` → 0
- `cargo test -p mmpolicy` → 0
- `cargo test -p xtask` → 0
- `cargo clippy --workspace --all-targets -- -D warnings` → **101, pre-existing**
  (`user/hello`: `no_std` unwinding / duplicate `panic_impl`; reproduced
  identically on the parent — **not** this slice's finding; do **not** fix it
  as a side effect)
- `cargo fmt --all -- --check` → 0
- `git diff --check` → 0

### 3. The operator's lanes (the operator runs these, not the author)

`wmtest` (the nine PPMs must stay **byte-identical**), `desktoptest`,
`smoke-user` (35 markers), and the rest of the matrix.

## The F3 findings this slice may also close (cheap, and the reviewer asked)

The reviewer listed ten F3s. **F3-1, F3-2 and F3-3 are worth doing in this
slice** because they touch the same code and the same discipline:

- **F3-1** — the *refusing* resolver stays installed after `prove_user_window`
  returns: there is no `clear_user_blit`, and `set_user_blit` only accepts a
  `UserBlit`, so "no resolver" is unexpressible once one is installed. Add
  `pub fn clear_user_blit(&mut self)` (or make `set_user_blit` take
  `Option<UserBlit>`) and call it at the end of `prove_user_window`
  (`kernel/src/gfx/wm.rs:183`).
- **F3-2** — `core::ptr::write(addr_of_mut!(COMPOSITOR), Some(compositor))`
  (`kernel/src/gfx/mod.rs:49`) **overwrites** without dropping the old value,
  and the SAFETY comment justifies it with the back-buffer one-shot rather
  than with "`COMPOSITOR` is still `None`". Assert `COMPOSITOR.is_none()`
  before the write (or use `ptr::replace` and assert the old value was
  `None`).
- **F3-3** — the temporary window is removed **only on the success path**
  (`kernel/src/gfx/wm.rs:204`); every earlier `?` leaves it live. Safe in
  practice (`boot_proof` propagates the error, so `seed_proof_windows()` is
  never reached), but not exception-safe. Use a scope guard or move the
  removal into a `Drop` helper.

The remaining F3s (F3-4 … F3-10) are the reviewer's "at the author's
discretion" list. **Do not** expand this slice's scope beyond F3-1..F3-3
without the operator's agreement: a narrow slice is reviewable.

## The rules

- **Never weaken a fail-closed marker.**
- **The ABI is untouched by this slice** — no new syscall number, no
  `userlib` change, no `docs/syscall-abi.md` change. (B2's 37–39 are B2's.)
- **`mmpolicy` is untouched** unless a *new* policy rule is needed; if it is,
  the rule must be `const fn`/`Option`-shaped and host-testable, and
  `mmpolicy` stays `#![no_std]` + `#![forbid(unsafe_code)]` + dependency-free.
- The **operator owns the Docker/QEMU lanes** — the author runs **none**.
- Do **not** commit and do **not** push; leave the change in the working tree
  and report.

## The report must contain

1. The **exact** API change and the **reason** for choosing Option A or B.
2. The **Miri** command, its exit code, and the **compile-fail** proof that
   the old shape is rejected.
3. How the `None`-compositor case stays distinct from a refusing closure.
4. The F3-1/F3-2/F3-3 closures with their file:line.
5. Every gate's exit code.
6. What you could **not** verify (the VM lanes are the operator's).
