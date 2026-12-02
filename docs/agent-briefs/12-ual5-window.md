# Stage B — UAL-5: a ring-3 window over the native compositor

**Status:** blueprint in flight (MiniMax-M3.1-Flash). This brief records the
operator's corrections to that blueprint; when the blueprint lands, merge its
detail into this file before writing code.

**Goal:** a ring-3 process owns a **window** that the kernel compositor draws.
The compositor keeps its existing clients and gains one more variant; it is
extended, never replaced.

## Why this stage is next

UAL-4b gave ring 3 a shared pixel **surface** (a kernel-owned frame buffer a
process can write into). It is the substrate: the kernel already owns the
frames, already samples them by physical address, and already has independent
surface budgets. UAL-5 is the step that makes a surface *appear on screen*.

## The operator's corrections (these are decisions, not suggestions)

1. **The compositor's client type becomes a variant.**
   `kernel/src/gfx/compositor.rs:157` currently has `Client { Terminal, Info }`.
   UAL-5 adds a third variant carrying the user's surface handle. The shape
   must make the ownership explicit: the compositor holds a **kernel-owned**
   handle (a surface registry handle, not a user pointer), and the frames stay
   owned by the surface registry. The compositor never frees them.
2. **The registry stays where it is.** `kernel/src/userland/gfx_surface.rs`
   owns the registry; do **not** move it into `kernel/src/gfx/`. The registry
   is a userland-subsystem service; `kernel/src/gfx/` is the kernel-mode
   compositor and does not know about user handles. Moving it would create a
   dependency inversion and duplicate the ownership rules the cross-review of
   `bf6e7a3` just validated.
3. **The blit path runs under the compositor's CR3.** The compositor samples
   the user's frames by **physical address through the 4 GiB identity map** —
   the same mechanism `gfx_surface_read` already uses. It must not map the
   user's pages into the compositor's address space, and it must not run in
   the user's context.
4. **New syscall numbers start at 37** and must land in **all three**
   representations in the same change — the kernel dispatch, the `userlib`
   mirror, and the §4 table in `docs/syscall-abi.md` — or the ABI drift guard
   (`xtask/src/abi.rs`) fails the build. Do not renumber anything that exists.
5. **The redraw cost is bounded and measured.** A full 1280×800 redraw copies
   4 MiB. On a 2.16 GHz Core2 that is not free, and a redraw loop that
   redraws the whole screen every iteration is exactly the 100 %-CPU busy-loop
   the USB idle fix removed. The design must pace: redraw **only on change**,
   and the ring-3 side must not busy-poll.
6. **The `USER_WINDOW_OK` marker goes into `smoke-user`**, between
   `USER_SURFACE_OK` and `USER_NET_OK`, and `desktoptest` gains **pixel
   assertions** — not just a marker, but actual rendered-cell checks, the way
   the desktop lane already checks its tab state.

## The sub-stages

Each is one PR-sized slice with its own review. Do not merge them.

| Sub-stage | What lands | Gate |
|---|---|---|
| **B1** | The compositor's `Client` gains the user variant; the blit path samples the user's frames by physical address under the compositor's CR3. No new syscall yet — drive it from a kernel-side test surface. | The compositor renders the user's pixels; `cargo xtask check` green; the existing `desktoptest` chain unchanged. |
| **B2** | The new syscalls (37+): window create / destroy / maybe present. Mirrored in `userlib` and `docs/syscall-abi.md` §4 **in the same change**. | The ABI drift guard passes; the docs summary count and range match the table; a stale handle and a foreign handle fail closed. |
| **B3** | The ring-3 proof: a user process creates a surface, maps it, writes pixels, asks the compositor to present, and the marker `USER_WINDOW_OK` is printed. | `smoke-user` green at 36 markers with the new marker in the right position. |
| **B4** | `desktoptest` pixel assertions for the ring-3 window. | The desktop lane asserts the rendered cells, not only the marker. |

## The fail-closed matrix the design must satisfy

For every new call, decide and document: pid 0 → `EPERM`; a malformed handle →
`EINVAL`; a stale handle → `EINVAL`; a live handle owned by another process →
`EPERM`; a handle whose frames are gone → `EINVAL`; a surface that was never
mapped → `EINVAL`; a width/height out of range → `EINVAL`; a budget overflow →
`ENOMEM`. **Every refusal must leave the state unchanged** — the same property
the UAL-4b registry was reviewed for.

## The risks, with their falsifiers

| Risk | How it would show up | Falsifier |
|---|---|---|
| The blit path reads stale frames because the user's writes are not visible by physical address | the window shows the zero-fill, not the pattern | the ring-3 proof writes a known pattern and the compositor's output must contain it |
| A full-screen redraw at every tick pins a core | the guest's idle duty cycle rises back towards the pre-fix 86 % | measure with `target/measure-idle-cpu.sh` under the `wm` profile; a redraw-on-change design must stay near the current 19.88 % |
| The new syscall numbers collide with the `std` plan's proposals | the ABI drift guard fails | the plan's proposals start at 37; **the two plans must agree on who owns 37+** — resolve this before B2 |
| The compositor's CR3 and the user's CR3 fight over the same page tables | a crash or a corrupted frame under concurrent access | the compositor must sample through the identity map, never by loading the user's CR3; prove it by reading the blit code |
| The ring-3 side busy-polls for "the window was presented" | 100 % CPU in the guest | the ring-3 proof must block or sleep between frames, not spin |

## Files likely to change

`kernel/src/gfx/compositor.rs`, `kernel/src/gfx/{surface,wm,mod}.rs`,
`kernel/src/userland/gfx_surface.rs`, `kernel/src/userland/syscall.rs`,
`userlib/src/lib.rs`, `docs/syscall-abi.md`, `user/net/src/surface.rs` (or a
new user crate), `xtask/src/main.rs` (the marker list), `xtask/src/desktop.rs`
(the pixel assertions), `docs/roadmap.md` (the UAL-5 row).

**Confirm the exact list with the operator before editing** — this brief is a
plan, not a permission slip.

## Verification

`cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask`, then the
operator runs `smoke-user` and `desktoptest` (exclusive lanes). A cross-model
review by a model that did not author the slice is required before UAL-5 may be
described as verified.
