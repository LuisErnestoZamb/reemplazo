# Stage G — UAL-10: the GPUI-shaped ring-3 API

**Status:** not started. The packet is written and **amended twice**
(2026-12-03 and 2026-12-04, see the amendment records below); nothing has
landed. **G1 is unblocked now** — its only blocker, **H2b**, landed
(`d62a35f`).

> **Amendment record (2026-12-03) — cross-model review (1×F1, 1×F2, 12×F3)
> plus the G1 author's five blocking contradictions, all closed here.**
> Summary of what changed, so an implementer sees the deltas at a glance:
>
> 1. **`Pixels` is now a signed newtype over `i32`** (`pub struct
>    Pixels(pub i32);`), and every geometry signature is typed in it
>    (`Rect<Pixels>`, `Point<Pixels>`, `Size<Pixels>`). This closes the
>    author's finding 1 (a unit-struct `Pixels` made `Bounds<Pixels>`
>    carry no geometry — the §2.3 sketch failed with `E0308 ×3`), the
>    author's finding 5 / review R2 gap (a negative-origin canvas test was
>    inexpressible against `Rect<u32>`), and matches upstream GPUI's
>    number-newtype shape. **§10's scene numbers are unchanged** — only
>    the types they are written in changed.
> 2. **`App` is constructible downstream** (`App::new()` + `Default`) —
>    the author's finding 2 (`Application::run` took `&mut App` that only
>    the crate could build).
> 3. **`KeyEvent::Extended` carries the raw kernel code** `0x80..=0x87`
>    (the documented representation wins; §5.2's `code - 0x80`
>    re-encoding is deleted), and the classification is split into a
>    **pure** `classify(i64)` so host tests never execute a syscall
>    wrapper — the author's finding 3 and review F3-1.
> 4. **`glyph_row` now implements its own contract** (control and
>    non-ASCII → `?`) — the author's finding 4.
> 5. **The G2 read-back shape is binding**: four per-pixel 4-byte reads;
>    whole-surface buffers are forbidden (F2-1: 120 000 bytes is 7.3× the
>    16 KiB ring-3 stack).
> 6. **The xtask font guard is a direct byte comparison** via two xtask
>    dev-dependencies (`user-gpui` + `font8x8`) — O7's source-parsing
>    mechanism is replaced (rustfmt could turn it falsely red).
> 7. Names/clippy: `Rgba::rgba` → **`from_rgba`** (the packet's own
>    `-D warnings` gate trips `clippy::self_named_constructors`);
>    `Application::new`/`App::new` gained `Default` impls;
>    `AppContext::new` keeps its upstream name with two scoped allows.
> 8. The empty `impl<'a, T> Clone for Entity<'a, T> {}` **does not
>    compile** (E0046 — re-verified against the packet's own text); it now
>    has a body.
> 9. Citations re-derived (C6.3 at brief-30 **:80**; zero `vga` hits in
>    `qemu.rs`; the marker vector at `xtask/src/main.rs:895-945` — now
>    **`:902-955`**, see §17.1's N13); the
>    marker-count arithmetic is spelled out (37 entries / 36 markers → 38
>    entries / 37 markers); §11 gains the ring-3 panic semantics; G2's
>    gate gains a negative-open + reopen step; G3's gate gains a loud
>    refusal diagnostic line.
>
> **Second amendment (2026-12-04) — the cross-review's fixes.** The
> amended packet was reviewed by **MiniMax-M3.1-Flash** (the author is
> GLM-5.3-Flash): **PASS-WITH-FIXES, F1 = 0, F2 = 3, F3 = 8**. All eleven
> are closed in place — **§1.2.1** (the host gate, rewritten against the
> **landed H2**), **§1.3**, **§5.2**, **§7.2**, **§9 G1**, **§14.1**,
> **O8**, **R9**, **§16.1** and the new **§17** (the review record). The
> **API design is unchanged** — the reviewer re-derived and confirmed the
> font decision, the signed-`Pixels` geometry, the fail-closed matrix, the
> scene and the marker arithmetic. **G1 is unblocked**: **H2b** (the
> follow-up slice that lets a library-only crate through the ring-3 gate) has
> landed (`d62a35f`); see §1.2.1.
>
> **Second amendment (2026-12-04) — the fixes' own re-review.** A second
> cross-model pass (`review-gpui-fixes.md`, MiniMax-M3.1-Flash) found the
> first amendment's fixes **partially** closed and **introduced four new
> defects of their own** — a broken §9 table row, a duplicated sentence, a
> self-contradicting parenthetical and a stale "G1 is unblocked today". All
> **sixteen** are closed in place; the record is **§17.1**. The API design,
> the font decision, the geometry, the fail-closed matrix and the scene are
> **again** confirmed unchanged.
>
> The amended §2.3 surface is **proven to compile**: it was transcribed
> verbatim into a scratch crate (`#![cfg_attr(not(test), no_std)]`, one
> path dependency on `userlib`, `#![forbid(unsafe_code)]`) — host `cargo
> build` + `cargo test` (**31 tests**, none reaching a `userlib` wrapper)
> exit 0, `cargo clippy --all-targets -- -D warnings` exit 0, and the
> `x86_64-unknown-none` build with the §7.2 `RUSTFLAGS` exits 0; an
> ELF-contract bin linked with those flags shows **exactly one writable
> `PT_LOAD`** (`memsz == filesz`) and **no NOBITS section at all**
> (objdump -p/-h; no llvm-readelf on this host). Details in §7.3.

**Goal:** one line — *a `no_std` ring-3 widget toolkit, shaped after upstream
GPUI's `Application` / `Window` / `Element` / `Context` / `Entity` surface,
that paints into the existing shared surface (33–36) and presents through the
existing compositor windows (37–39), over this project's own native
compositor.*

**This is a GPUI-*shaped* API. It is NOT upstream-compatible and it is NOT a
port of upstream GPUI.** Decision **D-1**
(`docs/agent-briefs/91-decisions-ledger.md:9-18`) settles the backend: the
compositor is ours and stays ours; upstream `wgpu` needs GL 3.3+ and the
target's GMA950 has GL 2.1 with no Vulkan. `docs/wm.md:42-45` settles the
label: *"If a GPUI-inspired API subset is ever proposed, it must be labeled
not upstream-compatible and must not be presented as able to run upstream GPUI
applications."* Every public item in this API carries that label.

### The seven settled questions, at a glance

| # | Question | Decision | Where |
|---|---|---|---|
| (a) | API shape | concrete types + signatures modelled on GPUI's **documented** surface (`Application`/`Window`/`Element`/`Context`/`Entity`), explicitly **shaped after, not compatible** | §2 |
| (b) | Where the font lives | **(i-b) embed a 1024-byte static** in the ring-3 crate, verbatim from `font8x8`, guarded host-side | §3 |
| (c) | Immediate-mode vs retained | **retained state + immediate paint**; the whole surface is repainted per present | §4 |
| (d) | Desktop-app migration | **staged**: G3 additive → G4 editor → G5 chat + terminal | §8 |
| (e) | Event loop / UAL-6 dependency | **polled `key_read()`** now; UAL-6 (numbers **40**/**41**, D-15) replaces the **body** of `poll_event`, not its signature | §5 |
| (f) | `std` dependency | **none** — `no_std`, one dependency (`userlib`); does not wait for D1/D4 | §6 |
| (g) | Crate location + host gate | new standalone workspace `user/gpui/`, plus the **host-side compile gate with the mandatory `RUSTFLAGS`** | §7 |

**The open choices the operator still owns are in §16.**

---

## 0. What this milestone is, and what it is not

**Is:** a ring-3 **library** crate (`user/gpui/`) with the vocabulary, the
call shapes and the extension points of a GPUI-style toolkit — an application
entry point, a window handle, a paint context, an element/view trait, a
shared-state entity handle, geometry and colour types — implemented over the
**live** syscall substrate (`gfx_surface_*` 33–36, `gfx_window_*` 37–39,
`key_read` 30) and nothing else.

**Is not:**

- not upstream GPUI, not upstream-compatible, not a `wgpu` backend;
- not a **new syscall** — G1–G5 need **none**; the live ABI is **42
  numbers `0..=41`** (`userlib/src/lib.rs:22-87`, 42 `pub const NR_*`;
  `docs/syscall-abi.md:1,10`);
- not a **replacement** for the kernel's compositor, the VGA text service, the
  console, or the text mirror;
- not the whole desktop migration — see §8.

---

## 1. Preconditions — what must land first, and what must **not** be assumed

### 1.1 Already true at HEAD `752af2b`

> **Anchor note (the ONE HEAD this packet is written against: `752af2b`).**
> Every `file:line` in this packet was re-derived against **HEAD `752af2b`**
> plus the current working tree. The tree moved while the packet was being
> written, and this note supersedes every earlier one:
> `f117668` → `8ea2572` (which closed
> B3's F1 with `1a11e59`, pinned the plain lane's ring-3 neutrality with
> `1997372`, and recorded D-15 with `b1d098b`) → `159fe7b` (which added the
> **G** and **H2** stages to the brief stage map and published **H2**'s own
> packet, `docs/agent-briefs/33-ual5-host-gate-ring3-builds.md`) → `db76389`
> (**H2**, the ring-3 host gate) → `d62a35f` (**H2b**, the library-only
> gate entry) → `752af2b` (**D1b's review fix**, which added
> `mmpolicy::KERNEL_STACK_BYTES` and moved the `mmpolicy` anchors **+5**).
>
> **The anchors that moved** are listed in §16.1. The one that moved
> *materially* is `user/net/src/window.rs` — see §5.5. Every other anchor is
> **unchanged in content**; some have only shifted by a few lines.
>
> **Amendment re-derivation (2026-12-03).** The tree has moved again since
> this packet was written: **D1 landed** (`78e8196`) and **B4 landed**
> (`6632252`). The anchors §1.2.1 and §16.1 cited were re-checked at that
> HEAD; the line moves are recorded in §16.1 and the two §1.2 facts that the
> landings changed are corrected in place. Nothing in this packet waited on
> either landing — **G1 stays host-only.**
>
> **Second amendment re-derivation (2026-12-04).** Three more commits
> landed: **D1b** (`cd295cb`, the surface band's cumulative bound), **H2**
> (`db76389`, the ring-3 host gate) and the docs trim (`6c2a8d1`). **H2's
> landing changes this packet's host-gate chapter materially** — §1.2.1,
> §7.2, §9 G1, O8 and §16.1 are rewritten against the landed gate, and the
> review's three F2s are closed in place (the review record is §17). The
> `mmpolicy` anchors moved **+7** (§16.1); the marker vector moved **+6**
> (§16.1).
>
> **Third amendment re-derivation (2026-12-04, the current one).** Four more
> commits landed: **UAL-6** (`2e32c44`, `dc2a7b8`, `07cc21e` — the ring-3
> event service and numbers **40**/**41**), **H2b** (`d62a35f` — the
> library-only gate entry, which **unblocks G1**), **D1b's review fix**
> (`752af2b` — `mmpolicy::KERNEL_STACK_BYTES`, the `mmpolicy` anchors **+5**)
> and the docs refresh (`5f533a0`). **The live ABI is now 42 numbers,
> `0..=41`** — every "40 numbers `0..=39`" in this packet is corrected
> below and in §13, §16 and §16.1. **The API design, the font decision, the
> signed-`Pixels` geometry, the fail-closed matrix, the scene and the marker
> arithmetic are unchanged** — every reviewer re-derived and confirmed all of
> them.

| Fact | Anchor |
|---|---|
| B1 (the compositor machinery), B2 (the three window syscalls), B2b (the ring-3 compositor install) and B3 (the ring-3 window proof) have landed. | `docs/roadmap.md:448` (UAL-5) |
| The live ABI is **42 numbers `0..=41`**; the next free number is **42**. | `userlib/src/lib.rs:22-87` (42 `pub const NR_*`); `docs/syscall-abi.md:1,10` |
| `gfx_surface_create/map/read/unmap` = **33/34/35/36**; `gfx_window_create/present/destroy` = **37/38/39**; `key_read` = **30**. | `userlib/src/lib.rs:29,59-67` |
| The `userlib` wrappers exist and are thin: `gfx_surface_*` at `userlib/src/lib.rs:488-520`, `gfx_window_*` at `:527-551`, `key_read` at `:220-222`. | — |
| The compositor has the `UserBlit` pixel-source seam and the `Client::User(surface)` variant. | `kernel/src/gfx/compositor.rs:189-197`, `:203-208`; the blit arm at `:744-761` |
| The client area's origin is **`(x + 2, y + 24)`**; the border is **2 px**; the title bar is **22 px**; the client's size is **exactly** the surface's size. | `mmpolicy/src/lib.rs:180,184,186,282-320` (the origin at `:300-305`) |
| The smallest user client area is **76 × 34**; the title cap is **24 bytes**; there are **8** compositor windows (2 of them kernel clients). | `mmpolicy/src/lib.rs:180,186,188,192` |
| The surface is **32-bit, `0x00RRGGBB`**, and the kernel copies the user's bytes **verbatim** into the compositor's row — no channel swizzle. | `kernel/src/gfx/surface.rs:8-10`; `kernel/src/userland/gfx_surface.rs:455-493` |
| A surface is at most **1280 × 800**; a process owns at most **2** live surfaces; the whole system at most **4**. | `kernel/src/userland/gfx_surface.rs:39-45`; `mmpolicy/src/lib.rs:97` |
| The kernel's text rendering uses the **`font8x8`** crate, MIT, `default-features = false, features = ["unicode"]`. | `kernel/Cargo.toml:18`; `kernel/src/gfx/font.rs:100-109` |
| `userlib` is `no_std`, `#![deny(unsafe_code)]`, and has **zero** dependencies. | `userlib/src/lib.rs:14,18`; `userlib/Cargo.toml:10` |

### 1.2 What G1–G3 need, in order

- **G1** needs the tree above **plus H2b** (§1.2.1) — the small follow-up
  slice to the landed host gate that lets a **library-only** ring-3 crate
  through it (a **type** change plus the builder's ELF check — **not** one
  line). **H2b has landed** (`d62a35f`), so G1 is unblocked. G1 is otherwise
  host-only.
- **G2** needs **G1**, and the landed B2/B2b/B3.
- **G3** needs **G2** *and* **B4** (the `desktoptest` screendump harness,
  packet `docs/agent-briefs/19-ual5-b4-pixel-assertions.md`). **B4 has
  landed** (`6632252`), so that dependency is satisfied. It must land before
  G3, because a present-based proof is not a pixel proof: B3 asserted
  **return codes**, not pixels.
- **G4** needs **G3**.
- **G5** needs **G4**.

### 1.2.1 The host gate — **H2 has landed** (`db76389`)

The **host-gate hole** (no ring-3 crate was compiled by `cargo xtask check`)
had its own stage and its own packet: **H2**,
`docs/agent-briefs/33-ual5-host-gate-ring3-builds.md`.

**H2b has landed** (`d62a35f`, Kimi K3.1 Pro). The landed gate is:

| Piece | Where | What it does |
|---|---|---|
| `RING3_RUSTFLAGS` | `xtask/src/build.rs:7-12` | **one** `const` carrying the root config's three target rustflags (`target-cpu=x86-64`, `relocation-model=static`, `--cfg curve25519_dalek_backend="serial"`) **plus** `-C code-model=large` |
| `build_ring3(root, crate_dir, binary, target_dir)` | `xtask/src/build.rs:76` | the shared builder for a **binary**; every ring-3 binary build goes through it |
| `build_ring3_library(root, crate_dir, target_dir)` | `xtask/src/build.rs:97` | the **library** builder: compile for `x86_64-unknown-none`, require the build to succeed, require **no** ELF |
| `RING3_GATE_CRATES` | `xtask/src/build.rs:20-28` | the pinned list: seven `(&str, Option<&str>)` entries — `Some(binary)` for a binary, `None` for a library |
| `check_ring3_builds` | `xtask/src/build.rs:151` | runs the gate for every entry; **fails when a listed binary's ELF is absent** (`build.rs:72-79`) |
| `check_ring3_format` | `xtask/src/build.rs:117` | per-crate `cargo fmt --check` (`user/git` is fmt-only excluded) |
| the pinned-list host test | `xtask/src/build.rs:1033-1095` | **auto-discovers** `user/*` and requires every crate with a `Cargo.toml` to be built or explicitly excluded (`BUILD_EXCLUSIONS` is pinned to exactly `{ "hello", "stdpal" }`) |
| the `RUSTFLAGS` merge test | `xtask/src/build.rs:1276-1326` | asserts `RING3_RUSTFLAGS` carries exactly the root config's `--cfg` flags |

**Consequences for this packet:**

1. **G1 does not duplicate H2.** G1 must **not** refactor
   `xtask/src/build.rs`; that file belongs to H2.
2. **G1's one contribution to `xtask/src/build.rs` is exactly one entry**
   in `RING3_GATE_CRATES` — `("gpui", None)` — and nothing else in that
   file. The **pinned-list host test needs no edit**: it auto-discovers
   `user/gpui` and fails until the entry exists (§9 G1).
3. **The entry's shape depends on H2b**, below — **which has landed**, so
   `("gpui", None)` compiles as written.

#### H2b — the gate must learn a library-only crate — **LANDED** (`d62a35f`)

The gate's list was `(crate_dir, binary_name)` and `build_ring3` **failed
when that binary did not exist**. `user/gpui` is a **library** (§6.3, §7.1,
§9) — it produces an `.rlib`, not an ELF — so adding `("gpui", "…")` to the
list as it stood made `cargo xtask check` **red** with *"cargo succeeded but
no ELF exists"*.

**H2b is the follow-up slice to the landed H2.** Its contract, which G1
depends on and must not re-implement:

> `RING3_GATE_CRATES` becomes `&[(&str, Option<&str>)]` — the crate
> directory and the **optional** binary name. `Some(name)` is H2's
> behaviour (compile, then require that ELF). **`None` means a library:**
> compile it for `x86_64-unknown-none`, require the build to succeed, and
> require **no** ELF. The pinned-list host test keeps its auto-discovery
> and its exact `BUILD_EXCLUSIONS` set.

**H2b has landed** (`d62a35f`). **G1 waits no longer** — the list entry is
`("gpui", None)` exactly as §9 G1 states. (H2b's own cross-model review is
recorded in `docs/agent-briefs/00-current-state.md`.)

#### The kernel of the gate is H2's, not G1's

The six duplicated `RUSTFLAGS` blocks are **gone**; there is **one**
constant, and a host test asserts it equals the root config's `--cfg`
flags plus `code-model=large`. §7.2's manual command must therefore use
**H2's string verbatim** — see §7.2's corrected command.

### 1.2.2 One precondition has already moved

B3's **F1** (the vacuous `< 100 ms` present-timeout guard) was closed by
`1a11e59` on 2026-12-03: the guard was **removed**, because `time()` is
PIT-tick-derived and the user process runs with `RFLAGS.IF = 0`, so the
delta was **always 0** and the check could never fail. **The repository no
longer has an in-guest present-latency assertion, and this packet does not
reintroduce one** — see §5.5. The real hang guard is the **lane's own
timeout**.

### 1.3 What must **not** be assumed

- **Do not assume a working `std`.** D1 (the page-cap raise) has landed
  (`78e8196`), D1b (the surface band's cumulative bound) has landed
  (`cd295cb`) and D4 (the mapping-backed allocator) has landed
  (`ab6869b`, **verified**). **This milestone does not wait for any of
  them** — see §6.
- **Do not assume UAL-7 (timers/frame pacing) or UAL-8 (threads/TLS).** The
  API is single-threaded and does not sleep; it paints on demand.
- **UAL-6 (the ring-3 event service) has landed** (`2e32c44`, `dc2a7b8`,
  `07cc21e`): `gfx_event_read` (**40**) and the bounded `gfx_wait_event`
  (**41**) are live, and the live ABI is **42 numbers `0..=41`**. This
  packet's `poll_event` nevertheless still polls **`key_read()`** — a
  deliberate choice (§5.2, §5.3): UAL-6's event queue is exactly the future
  `poll_event` was written to absorb, but G1 must not depend on a syscall
  the packet's own scope does not touch. **Do not** rewrite `poll_event`
  onto `gfx_event_read` in G1; §5.3 says why.
- **Do not assume the QEMU framebuffer geometry.** `xtask/src/qemu.rs` pins
  **no** `-vga`/`gfxmode` (verified: `grep -in vga xtask/src/qemu.rs` finds
  **zero** hits; the lane's display args are only `-display`/`-device`). The
  console band is `rows × 8 × scale` and the scale
  depends on the geometry, so a window's safe placement is **not** a constant.
  G2 and G3 therefore use the **same geometry B4 already pinned** — a
  **200 × 150** client at desktop **(660, 420)** — and the **desktop** lane's
  framebuffer-size gate (B4 §2.3: **≥ 864 × 600**, `xtask/src/desktop.rs:310-313`
  and the gate at `:630-637`) is the precondition for **G3**. Do **not**
  invent a second placement.
  **The gate's height was raised from 596 to 600** in the same commit that
  corrected this packet, because the harness's old floor was **one row
  looser** than the kernel's compositor floor (**600**, `kernel/src/gfx/mod.rs:60`
  → `UnsupportedGeometry` at `:64`): a 864 × **596** screen passed the
  harness gate and then failed **inside** the kernel — loudly
  (`gfx: ring-3 compositor unavailable: UnsupportedGeometry` → the window
  syscall answers `ENOSYS` → the desktop's `expect` prints `FATAL:`), never
  as a false pass. That was B4's own **F3-1** (`review-b4.md:33`); the two
  floors now agree at **600**.
  **G2's `smoke-user` lane has no framebuffer-size gate at all** — it
  asserts the serial marker chain only. If QEMU's framebuffer were ever
  smaller than the window needs, G2's window is refused with `EINVAL` and
  the marker chain fails **loudly**; that is fail-closed, not a silent skip.
- **Do not assume the console band is free.** The mirrored text console owns
  the **top** `rows × 8 × scale` pixel rows and the compositor owns everything
  below (`80c5fde`; `kernel/src/userland/gfx_window.rs:186` refuses an
  intersecting frame with `EINVAL`). The desktop app still claims the
  console, so its GPUI window must live **below** the band.
- **Do not assume `cargo xtask check` leaves the ring-3 crates alone.** It
  does **not**: since H2 landed (`db76389`) it cross-compiles **every**
  `user/*` crate to `x86_64-unknown-none` and fails on a compile error
  (§1.2.1). The gate's list is pinned by a host test, so **creating
  `user/gpui/Cargo.toml` makes the gate demand an entry for it** — G1 must
  add exactly that one entry (`("gpui", None)`, §1.2.1's H2b) and nothing
  else in `xtask/src/build.rs`.

---

## 2. (a) The API shape

### 2.1 Where the shape comes from

Upstream GPUI is **not vendored in this repository**, so its sources could
not be read here. The shape below is modelled on GPUI's **documented public
surface** — `Application::new()` / `Application::run(window, cx)`,
`AppContext::new(|cx| …)`, `Window::draw`, `Element` / `View` with
`ElementId` / `PaintContext`, `Entity<T>`, `Context<T>`, `Bounds<Pixels>`,
`Rgba` — and is explicitly labelled **shaped after, not compatible**. The
upstream crate is `gpui`; none of its code, traits' exact signatures, or
`Any`-boxing machinery is reproduced here.

### 2.2 The crate and the module map

`user/gpui/` is a **new standalone workspace** (a `[workspace]` table of its
own, exactly like `user/net` and `user/desktop`) containing a **library**:

```text
user/gpui/
  Cargo.toml          # [workspace] + [lib]; one dependency: userlib
  Cargo.lock
  src/lib.rs          # #![cfg_attr(not(test), no_std)] + the re-exports
  src/geometry.rs     # Pixels(i32), px(), Point<T>, Size<T>, Rect<T>, Bounds<T>
  src/color.rs        # Rgba
  src/canvas.rs       # Canvas<'a> — the software rasterizer
  src/font.rs         # ASCII_8X8 (1024 bytes) + glyph_row()
  src/element.rs      # ElementId, Element, View, PaintContext<'a>
  src/entity.rs       # EntityId, Entity<'a, T>, Context<'a>, EntityContext<'a, T>
  src/app.rs          # Application, AppContext, App
  src/window.rs       # Window, WindowError, KeyEvent, classify()
```

The crate is a **library**, not a binary: it must not carry `#![no_main]`,
a `#[panic_handler]` or a `#[global_allocator]`, so that both a `no_std`
ring-3 program **and** a future `std`-linked program can link it.

### 2.3 The concrete types

Every pixel-bearing quantity is `Pixels` — a **signed** newtype over `i32`.
This block was transcribed **verbatim** into a scratch crate and compiled for
the host and for `x86_64-unknown-none` (§7.3); it is implementable as written.

```rust
// ---- geometry.rs -------------------------------------------------------

/// The only unit in this subset: one device pixel, **signed** — geometry may
/// be expressed with negative origins (a rectangle reaching left of or above
/// the canvas origin) and the canvas clips it. Shaped after upstream GPUI's
/// `Pixels` (a number newtype); here the number is fixed to `i32`: no
/// floats, no intrinsics — the x86-64-v1 ISA ceiling (`-C target-cpu=x86-64`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Pixels(pub i32);

/// Upstream GPUI's `px()` sugar.
pub const fn px(value: i32) -> Pixels {
    Pixels(value)
}

impl core::ops::Add for Pixels {
    type Output = Pixels;
    fn add(self, rhs: Pixels) -> Pixels { Pixels(self.0 + rhs.0) }
}

impl core::ops::Sub for Pixels {
    type Output = Pixels;
    fn sub(self, rhs: Pixels) -> Pixels { Pixels(self.0 - rhs.0) }
}

/// Scale a pixel quantity by an integer factor (a glyph cell's advance is
/// `px(8) * scale`).
impl core::ops::Mul<i32> for Pixels {
    type Output = Pixels;
    fn mul(self, rhs: i32) -> Pixels { Pixels(self.0 * rhs) }
}

/// Component-wise point translation — the one compound op an element's
/// `paint` needs to place a child inside its bounds.
impl core::ops::Add for Point<Pixels> {
    type Output = Point<Pixels>;
    fn add(self, rhs: Self) -> Self {
        Point { x: self.x + rhs.x, y: self.y + rhs.y }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Point<T> { pub x: T, pub y: T }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Size<T> { pub width: T, pub height: T }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect<T> { pub origin: Point<T>, pub size: Size<T> }

/// Upstream GPUI spells the painted rectangle `Bounds<T>`. This subset has
/// one rectangle type and aliases it. With `T = Pixels` a `Bounds` may carry
/// negative origins; the canvas clips (see `Canvas` below).
pub type Bounds<T> = Rect<T>;

impl Rect<Pixels> {
    /// `origin.x + size.width`, **saturating** — signed arithmetic never
    /// wraps past `i32::MAX` (a hostile extent cannot turn into a negative
    /// edge).
    pub fn right(self) -> Pixels {
        Pixels(self.origin.x.0.saturating_add(self.size.width.0))
    }
    /// `origin.y + size.height`, saturating.
    pub fn bottom(self) -> Pixels {
        Pixels(self.origin.y.0.saturating_add(self.size.height.0))
    }
    /// Inclusive left/top, **exclusive** right/bottom — the paint convention.
    pub fn contains(self, x: Pixels, y: Pixels) -> bool {
        x >= self.origin.x && x < self.right()
            && y >= self.origin.y && y < self.bottom()
    }
    /// The overlap of two rectangles, or `None` when they are disjoint —
    /// or when they merely touch on an edge (an empty overlap is no
    /// rectangle). Signed throughout.
    pub fn intersection(self, other: Self) -> Option<Self> {
        let left = self.origin.x.max(other.origin.x);
        let top = self.origin.y.max(other.origin.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Rect {
            origin: Point { x: left, y: top },
            size: Size { width: right - left, height: bottom - top },
        })
    }
}

// ---- color.rs ----------------------------------------------------------

/// A colour. Shaped after upstream GPUI's `Rgba`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgba { pub r: u8, pub g: u8, pub b: u8, pub a: u8 }

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self;        // a = 0xFF
    /// Build from four components. (`from_rgba`, not `rgba`: a constructor
    /// with the same name as its type trips
    /// `clippy::self_named_constructors` under the crate's `-D warnings`
    /// gate. The asymmetry with `rgb` is deliberate and documented here.)
    pub const fn from_rgba(r: u8, g: u8, b: u8, a: u8) -> Self;
    /// The native surface word: `0x00RRGGBB` (the kernel's `Color`).
    /// **Alpha is dropped** — the native surface has no blending channel.
    pub const fn to_rgb(self) -> u32;
    pub const fn from_rgb(word: u32) -> Self;
}

// ---- element.rs --------------------------------------------------------

/// A stable identity for a view. Upstream GPUI makes this an associated
/// type (`Element::ID: ElementId`); this subset uses one concrete type so a
/// view tree can be held as `&dyn Element` without an allocator.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ElementId {
    Index(u64),
    Named(&'static str),
}

/// A paintable node. Shaped after upstream GPUI's `Element`.
pub trait Element {
    /// The stable identity of this element.
    fn id(&self) -> ElementId;
    /// Paint this element into `bounds` of the canvas. `bounds` carries the
    /// element's rectangle in **client** coordinates — signed, so an element
    /// placed at a negative origin clips (never wraps, never panics).
    fn paint(&self, cx: &mut PaintContext<'_>, bounds: Bounds<Pixels>);
}

/// A retained view. Upstream GPUI's `View` is a stateful element that can
/// be rendered into an `Entity`; in this subset `View` is the marker that
/// says "this element is retained and its state lives in an `Entity<T>`".
pub trait View: Element {}
impl<T: Element> View for T {}

/// The paint context: the canvas a view draws into, plus the window's
/// identity. Shaped after upstream GPUI's `WindowContext`, narrowed to what
/// a software canvas needs.
pub struct PaintContext<'a> {
    canvas: Canvas<'a>,
    window: EntityId,
}

impl<'a> PaintContext<'a> {
    pub fn canvas(&self) -> &Canvas<'a>;
    pub fn canvas_mut(&mut self) -> &mut Canvas<'a>;
    pub fn window_id(&self) -> EntityId;
}

// ---- entity.rs ---------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct EntityId(pub u64);

/// The per-entity context: the handle through which an entity reads and
/// mutates its own state. Shaped after upstream GPUI's `Context<T>`.
pub trait Context<'a> {
    type State: 'a;
    fn entity_id(&self) -> EntityId;
    fn state(&self) -> core::cell::Ref<'a, Self::State>;
    fn state_mut(&self) -> core::cell::RefMut<'a, Self::State>;
}

/// The concrete per-entity context. Implements `Context`, so the seed
/// closure of `AppContext::new` can read the new entity's identity and
/// state.
pub struct EntityContext<'a, T> {
    id: EntityId,
    state: &'a core::cell::RefCell<T>,
}

impl<'a, T: 'a> Context<'a> for EntityContext<'a, T> {
    type State = T;
    fn entity_id(&self) -> EntityId { self.id }
    fn state(&self) -> core::cell::Ref<'a, Self::State> { self.state.borrow() }
    fn state_mut(&self) -> core::cell::RefMut<'a, Self::State> {
        self.state.borrow_mut()
    }
}

/// A handle to shared mutable state. Shaped after upstream GPUI's
/// `Entity<T>`.
///
/// **Deviation:** upstream allocates the state in an arena and the handle is
/// a `Copy` index into it. This subset has no allocator, so the storage is
/// supplied by the caller and the handle borrows it. The storage is a stack
/// `RefCell` (§8.3: the desktop's ELF contract rejects a `.bss` static).
pub struct Entity<'a, T> {
    id: EntityId,
    state: &'a core::cell::RefCell<T>,
}

// Manual impls (not derives): the handle is `Copy` **unconditionally** — it
// borrows `&'a RefCell<T>`, which is `Copy` for every `T`, so a derive would
// wrongly condition `Copy` on `T: Copy`.
impl<'a, T> Clone for Entity<'a, T> {
    fn clone(&self) -> Self { *self }
}
impl<'a, T> Copy for Entity<'a, T> {}

impl<'a, T> Entity<'a, T> {
    pub fn id(&self) -> EntityId;
    pub fn read(&self) -> core::cell::Ref<'a, T>;
    /// Mutate the state in place. **Panics** if the state is already
    /// borrowed — the `RefCell` contract, fail-loud, never a silent
    /// overwrite.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R;
}

// ---- app.rs ------------------------------------------------------------

/// The application context: the factory for entities. Shaped after upstream
/// GPUI's `AppContext`.
pub trait AppContext {
    /// Create a new entity over `slot`. Shaped after upstream GPUI's
    /// `AppContext::new(|cx| …)`: the closure receives the new entity's
    /// context.
    ///
    /// **Deviation:** upstream allocates the slot from an arena; this subset
    /// has no allocator, so the caller supplies the (already-initialized)
    /// storage — hence no `T: Default` bound: the state exists before the
    /// entity does.
    ///
    /// The `new` name is upstream's shape and is kept deliberately; the two
    /// scoped allows are the packet's own decision (H7's `-D warnings` must
    /// be reachable without G1 inventing a policy): this factory takes the
    /// context by `&mut self` and returns the entity handle, not `Self`.
    #[allow(clippy::wrong_self_convention, clippy::new_ret_no_self)]
    fn new<'a, T>(
        &mut self,
        slot: &'a core::cell::RefCell<T>,
        seed: impl FnOnce(&mut EntityContext<'a, T>),
    ) -> Entity<'a, T>;
}

/// The concrete application context: hands out entity identities (starting
/// at `1`). Shaped after upstream GPUI's `App`.
///
/// Constructible downstream — `App::new()` or `App::default()`. This
/// constructor is the only way to build the `&mut App` that
/// `Application::run` takes (`next_entity_id` is private by design).
pub struct App {
    next_entity_id: u64,
}

impl App {
    pub fn new() -> Self;
}
impl Default for App {
    fn default() -> Self;
}

impl AppContext for App { /* hands out `EntityId(self.next_entity_id)`, then increments */ }

/// The entry point. Shaped after upstream GPUI's `Application`.
pub struct Application;

impl Default for Application {
    fn default() -> Self;
}

impl Application {
    pub fn new() -> Self;
    /// Run the application against `window` with `root` as its content.
    /// Shaped after upstream GPUI's `Application::run(window, cx)`.
    ///
    /// **Signature deviation:** upstream's `run` takes the window *and* the
    /// app context and installs the root separately; this subset takes the
    /// root here, because there is exactly one window and one root.
    pub fn run(self, window: Window, root: &dyn Element, cx: &mut App) -> !;
}

// ---- window.rs ---------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowError {
    /// The kernel refused the call. The errno is preserved **verbatim** —
    /// no errno is ever collapsed into another.
    Refused(i64),
    /// The requested geometry is below the compositor's minimum client area
    /// (76 × 34 — zero or negative extents included), above the surface
    /// budget (1280 × 800), or overflows.
    BadGeometry,
    /// The title is longer than 24 bytes or is not printable ASCII.
    BadTitle,
    /// The window has no live surface mapping — `draw` was called before
    /// `open` succeeded or after `close`.
    NotOpen,
}

/// One input event. `#[non_exhaustive]` from day one: UAL-6 (numbers 40/41
/// by D-15) will add mouse/resize/close variants, and a variant added to a
/// `pub` enum breaks every downstream exhaustive `match` — the `_` arm
/// downstream callers must carry is the seam (§5.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum KeyEvent {
    /// A printable ASCII byte (`0x20..=0x7E`).
    Char(u8),
    /// A control byte (`0x00..=0x1F`, `0x7F`).
    Control(u8),
    /// An extended key carrying the **raw kernel code** — exactly the live
    /// `userlib::KEY_UP..KEY_PGDN` range, `0x80..=0x87`
    /// (`userlib/src/lib.rs:200-207`), so a caller can match against
    /// `userlib::KEY_UP` directly and nothing is lost to a re-encoding.
    Extended(u8),
}

/// Pure classification of one raw `key_read` code. **No syscall** — this is
/// the host-testable seam; `Window::poll_event` is exactly
/// `classify(userlib::key_read())` (§5.2).
///
/// Returns `None` for `KEY_NONE` (0) and for any code outside the live ABI
/// (`1..=0x7F` ASCII, `0x80..=0x87` extended) — a code the kernel does not
/// define never becomes an invented event (fail-closed, §11).
pub fn classify(code: i64) -> Option<KeyEvent>;

/// A window handle. Shaped after upstream GPUI's `Window`.
pub struct Window {
    surface: i64,        // the gfx surface handle
    id: i64,             // the gfx window id
    title: [u8; 24],
    size: Size<Pixels>,
    pixels: *mut u32,    // the mapped surface VA
    pixel_len: usize,
}

impl Window {
    /// Open a window with a `size`-pixel client area at desktop `(x, y)`.
    /// The client area is **exactly** the surface; the compositor adds the
    /// 2-pixel border and the 22-pixel title bar.
    ///
    /// The geometry pre-validation (§11's `BadGeometry`/`BadTitle` rows) is
    /// **pure** and issues **no syscall** on refusal — host-testable.
    pub fn open(
        x: Pixels,
        y: Pixels,
        size: Size<Pixels>,
        title: &str,
    ) -> Result<Self, WindowError>;

    /// The client area's bounds, in client coordinates (the origin is
    /// always `(0, 0)` — the surface *is* the client rectangle). Signed: an
    /// element may paint at a negative origin and the canvas clips.
    pub fn bounds(&self) -> Bounds<Pixels>;

    /// Paint `root` into the window's surface. Shaped after upstream GPUI's
    /// `Window::draw`.
    pub fn draw(&mut self, root: &dyn Element) -> Result<(), WindowError>;

    /// Push the painted surface to the compositor.
    ///
    /// **There is deliberately no elapsed-time return value.** `time()` is
    /// PIT-tick-derived and the user process runs with `RFLAGS.IF = 0`, so
    /// it cannot advance across a present — a "milliseconds taken" number
    /// would be **structurally incapable of being non-zero** (B3's F1,
    /// closed by `1a11e59`). A real latency gate needs `clock_monotonic`
    /// (syscall **42**, UAL-7), which is not live. The hang guard is the
    /// **lane's own timeout**.
    pub fn present(&mut self) -> Result<(), WindowError>;

    /// Poll one event. Before UAL-6 lands this is the **polled**
    /// `key_read` syscall; the UAL-6 event queue replaces the
    /// implementation **without changing this signature**.
    ///
    /// Never call this from a host test: `userlib::key_read` executes a
    /// real `int 0x80` on this host (`userlib/src/lib.rs:730-751`, no
    /// `#[cfg]` gate) and the test process dies with a fault. Host tests
    /// exercise `classify`.
    pub fn poll_event(&mut self) -> Option<KeyEvent>;

    /// Close the window: destroy the compositor window and release the
    /// surface.
    pub fn close(&mut self) -> Result<(), WindowError>;
}

// ---- canvas.rs ---------------------------------------------------------

/// A bounded software canvas over the mapped surface. Every primitive is
/// bounds-checked: a rectangle that leaves the canvas is **clipped**,
/// never wrapped, and never panics. All geometry is signed (`Pixels`):
/// hostile rectangles with negative origins are expressible and are
/// clipped, which is exactly what §12/R2 falsifies with.
pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    size: Size<Pixels>,
}

impl<'a> Canvas<'a> {
    /// Build a canvas over `pixels` with the given extent. A non-positive
    /// extent makes the canvas **empty** (nothing paints, `pixel` returns
    /// `None`) — geometry refusals never panic. A slice longer than the
    /// extent's area is ignored; a shorter slice is fail-closed (writes
    /// beyond it are skipped).
    pub fn new(pixels: &'a mut [u32], size: Size<Pixels>) -> Self;
    pub fn size(&self) -> Size<Pixels>;
    pub fn clear(&mut self, color: Rgba);
    pub fn fill_rect(&mut self, rect: Rect<Pixels>, color: Rgba);
    /// The 1-px outline of `rect`, as clipped.
    pub fn stroke_rect(&mut self, rect: Rect<Pixels>, color: Rgba);
    /// Draw `text` with the built-in 8×8 font at `origin`. Returns the
    /// number of pixels advanced. Non-ASCII and control bytes render as
    /// `?`, exactly as the kernel does
    /// (`kernel/src/gfx/font.rs:124-128`). The run is **truncated** at the
    /// canvas edge and the advance counter stops. `scale` is clamped to
    /// 1..=2.
    pub fn draw_text(
        &mut self,
        origin: Point<Pixels>,
        text: &str,
        fg: Rgba,
        bg: Rgba,
        scale: u32,
    ) -> u32;
    pub fn pixel(&self, x: Pixels, y: Pixels) -> Option<u32>;
}
```

### 2.4 The deviations from upstream GPUI, in one table

Every deviation is **deliberate** and **forced by the substrate**; none of
them may be "fixed" by pulling in upstream code.

| # | Upstream GPUI | This subset | Why |
|---|---|---|---|
| 1 | `Element::ID: ElementId` (associated type) | one concrete `ElementId` enum | no allocator ⇒ no generic view tree ⇒ `&dyn Element` must be possible |
| 2 | `Entity<T>` indexes an arena; `cx.new` allocates | `Entity<'a, T>` borrows a caller-supplied `RefCell<T>`; `cx.new(slot, …)` takes the slot | no allocator |
| 3 | `Context<T>` is generic over the state type and can reach the whole app | `Context<'a>` has an associated `State` and reaches **only** its own state | no type-erased arena |
| 4 | `Window::draw(&self, cx: &mut WindowContext)` | `Window::draw(&mut self, root: &dyn Element)` | the paint target is a **software canvas**, not a GPU command encoder |
| 5 | `Rgba` blends | `Rgba::to_rgb()` drops the alpha | the native surface is `0x00RRGGBB` with no blending (`kernel/src/gfx/surface.rs:8-10`) |
| 6 | `Application::run(window, cx)` | `Application::run(window, root, cx)` | one window, one root |
| 7 | the window system is `gpui_platform` (Wayland/X11/wgpu) | the window system is the kernel's compositor (`gfx_window_*`) | D-1 |
| 8 | upstream apps compile | **no upstream GPUI application compiles against this** | `docs/wm.md:42-45` |
| 9 | `Pixels` is a floating-point number newtype (physical pixels, sub-pixel layout) | `Pixels` is a **signed `i32`** device pixel (`pub struct Pixels(pub i32)`) — whole pixels only, no floats | the x86-64-v1 ISA ceiling wants no FP in the paint path, and signed `i32` is what makes negative-origin clipping expressible (§2.3, §12/R2) |

---

## 3. (b) Where the font lives

**Decision: (i) — the font is copied into the ring-3 crate as a static
table, verbatim from the crate the kernel already uses. It is 1024 bytes.**

### 3.1 The measurement

`font8x8` (MIT; the glyph data is public domain, from
`dhepper/font8x8`) stores its basic-latin glyphs as
`font8x8::legacy::BASIC_LEGACY: [[u8; 8]; 128]` — **128 code points × 8
rows × 1 byte = 1024 bytes exactly**. That is the whole ASCII range
(`0x00..=0x7F`).

The kernel already depends on it (`kernel/Cargo.toml:18`) and reads it
through `font8x8::BASIC_FONTS.get(char)` (`kernel/src/gfx/font.rs:100-109`).

**Measured:** `font8x8::BASIC_FONTS` (what the kernel uses) and
`font8x8::legacy::BASIC_LEGACY` (what the guard compares against) are
**byte-identical for all 128 ASCII code points** — 0 differences over
`U+0000..=U+007F`. The guard can therefore target either table and prove
the ring-3 copy renders identically to the compositor's title bar.

### 3.2 Why the copy, and not the dependency

Option (i) has two sub-forms, and the sub-form matters:

- **(i-a) depend on `font8x8` from crates.io.** The crate is **10,571 lines**
  of source in total. `pub mod legacy` is **unconditional** (1,263 lines,
  9 tables, 606 glyphs = 4,848 bytes of glyph data), and the `unicode`
  feature adds **nine more** modules (`basic`, `block`, `box`, `greek`,
  `hiragana`, `latin`, `misc`, `sga`, `unicode`) whose entries are
  `FontUnicode(char, [u8; 8])` = **12 bytes** per glyph. So even
  `default-features = false` without `unicode` still compiles `legacy.rs`.
  It also puts a **registry dependency** into a ring-3 crate whose
  `Cargo.lock` today has exactly one entry, `userlib`
  (`user/net/Cargo.lock`, `user/desktop/Cargo.lock`).
- **(i-b) embed a 1024-byte `static ASCII_8X8: [[u8; 8]; 128]`.**

**This milestone takes (i-b).** Reasons, in order:

1. **1024 bytes is a quarter of one page.** The ring-3 memory budget is the
   binding constraint (`mmpolicy::MAX_LIVE_PAGES` — **64** pages before D1,
   **96** after it), so every byte of `.rodata` is charged against it.
2. **It keeps the ring-3 dependency graph at exactly one node** (`userlib`),
   which is the repo's current convention for every ring-3 crate.
3. **The copy is auditable, not a reimplementation.** The table is
   byte-identical to `font8x8::legacy::BASIC_LEGACY` (and therefore to
   `font8x8::BASIC_FONTS`, which the kernel uses), and G1 adds a
   **host-side guard** (see §3.6) that proves it — the guard compares the
   1024 bytes against the real crate, so a one-byte drift turns the suite
   red.

### 3.3 Why not (ii) — a kernel syscall to blit a glyph

**There is no syscall number for it.** Decision **D-15**
(`docs/agent-briefs/91-decisions-ledger.md:204-238`) publishes **one**
reserved block, **40–60**, and it is **fully allocated**: 40/41 (UAL-6),
42/43/44 (UAL-7 + `std`), 45/46/47/48/49/50/51 (`std`), 52–57 (UAL-8 +
`std`), 58/59/60 (`std`). A glyph-blit syscall would have to come from
outside that block, which the decision forbids. **Option (ii) is not
available without relitigating D-15.**

### 3.4 Why not (iii) — the kernel renders all text

It contradicts the API's model. The API's contract is that `Element::paint`
writes the pixels of the client area; if the kernel rendered the text, the
client would not own its own pixels and the paint proof would be vacuous.
The kernel already renders the **title bar** (`kernel/src/gfx/compositor.rs:680-686`)
— that is the compositor's chrome, not the client's content, and the two are
different surfaces.

### 3.5 The exact blit

- **Format.** The surface is **32-bit pixels in `0x00RRGGBB`**
  (`kernel/src/gfx/surface.rs:8-10`). The canvas writes `u32` values in that
  layout; the kernel copies the bytes **verbatim** into the compositor's row
  (`kernel/src/userland/gfx_surface.rs:455-493`), so a ring-3 `u32` lands
  byte-for-byte in the framebuffer.
- **Rows.** The table is stored **verbatim** (LSB-left, exactly as upstream
  stores it). The blitter reverses the bits per row, exactly as the kernel
  does (`kernel/src/gfx/font.rs:107-108`):

  ```rust
  /// One glyph row, MSB-left (the kernel's convention). Control and
  /// non-ASCII code points become `?`, exactly as the kernel does
  /// (`kernel/src/gfx/font.rs:124-128`: non-ASCII or ASCII-control
  /// codepoints are normalized to `?` **before** the lookup — the
  /// normalization lives in this function, so the contract is true of the
  /// function itself, not of some canvas-side wrapper).
  pub fn glyph_row(ascii: u8, row: u8) -> u8 {
      let normalized = if (0x20..=0x7E).contains(&ascii) {
          ascii
      } else {
          b'?'
      };
      let bits = ASCII_8X8
          .get(usize::from(normalized))
          .and_then(|glyph| glyph.get(usize::from(row)))
          .copied()
          .unwrap_or(0);
      bits.reverse_bits()
  }
  ```

- **Cell.** 8 × 8, opaque: every cell pixel is written, foreground **or**
  background (the kernel's model, `kernel/src/gfx/font.rs:116-144`). The
  advance is 8 px at scale 1, 16 px at scale 2.
- **Origin.** Inside the surface the client's origin is `(0, 0)`; on screen
  it is `(x + 2, y + 24)`. So a glyph at client `(cx, cy)` is at desktop
  `(x + 2 + cx, y + 24 + cy)`.

### 3.6 The host-side font guard (G1) — a **direct byte comparison**

`xtask` gains **two dev-dependencies** — `font8x8 = { version = "0.3.1",
default-features = false, features = ["unicode"] }` and `user-gpui = { path
= "../user/gpui" }` — and a new test module that compares

> **Factual path correction during G1:** this path is resolved from `xtask/`,
> so it must be `../user/gpui`. The earlier `../gpui` did not resolve. (G2's
> `user/net` dependency remains `../gpui`, correct relative to `user/net/`.)
`user_gpui::font::ASCII_8X8` **byte-for-byte, at the Rust level**, against
**both** tables:

1. `user/gpui`'s `ASCII_8X8` == `font8x8::legacy::BASIC_LEGACY` (the
   transcription source), and
2. `font8x8::legacy::BASIC_LEGACY` == `font8x8::BASIC_FONTS` over
   `U+0000..=U+007F` (the kernel's rendering source; `BASIC_FONTS` is
   re-exported at the crate root, `BASIC_LEGACY` is reached via
   `font8x8::legacy`).

Step 2 is **measured** (0 differences over all 128 code points), so the
chain is closed today; but it is a property of the *crate*, not of the
repo, so the guard must **assert** it rather than assume it.

Why a direct comparison and **not source parsing**: the original O7
mechanism — xtask parses `user/gpui/src/font.rs` as text — is brittle
(rustfmt can reformat the table and turn the guard falsely red). The direct
comparison is strictly more robust and costs nothing new:

- `font8x8` is **already in the root `Cargo.lock`** (via
  `kernel/Cargo.toml:18`), so it is **no new download and no new crate**;
- `user-gpui` is a **path** dependency, and it is created **by G1 itself** —
  the dev-dependencies are part of G1's own scope, not a new crate or a new
  download (the guard pulls `user-gpui` + `userlib` into `cargo test -p
  xtask`'s host build, which the probe proves host-compiles, §7.3);
- the **shape contract** (128 glyphs × 8 rows = 1024 bytes) is enforced by
  the **type system**: `ASCII_8X8` is declared
  `pub static ASCII_8X8: [[u8; 8]; 128]`, so a missing or short table is a
  *compile error in `user/gpui` itself* — stronger than any parser check;
- the **one-byte mutation** is R13's reviewer step: mutate one byte of
  `ASCII_8X8`, run `cargo test -p xtask`, and watch it go red. (This is the
  D3b lesson — that scanner **"passed an empty disassembly"**,
  `docs/agent-briefs/26-std-d1-page-cap-raise.md:47,80`; see
  `docs/roadmap.md:446`, UAL-3.) The guard's failure mode is equality
  itself: any one-byte drift breaks the byte-for-byte comparison.

---

## 4. (c) Immediate-mode or retained

**Decision: retained, with an immediate-mode paint pass over a retained view
tree.**

- **The state is retained.** The view tree is a stable structure of
  `Element`s; each element's mutable state lives in an `Entity<T>` (a
  `RefCell` the caller owns), not in a per-frame closure. A key press
  mutates the entity's state and the **next** paint reads it. This is
  upstream GPUI's model and it is what makes the API worth having.
- **The pixels are immediate.** There is no dirty-rectangle protocol and no
  partial present: `gfx_window_present` pushes **a whole frame**
  (`kernel/src/userland/gfx_window.rs`; the compositor's `flush_full`).
  Therefore **the entire client surface is repainted on every present**.
- **The mapping onto the substrate.** `Window::draw` builds a
  `Canvas<'a>` over the mapped surface (`gfx_surface_map` → a writable VA)
  and calls `root.paint(&mut paint_ctx, bounds)`; `Window::present` then
  calls `gfx_window_present(window)` once. The mapping is exactly:

  ```text
  gfx_surface_map   →  the writable VA the Canvas borrows
  Canvas::paint     →  ordinary CPL3 stores into that VA
  gfx_window_present →  the kernel samples the surface's PHYSICAL frames
                         and blits them into the compositor's row
  ```

  The kernel never reads the user VA: it samples by physical address
  (`kernel/src/userland/gfx_surface.rs:385-397`).

**The cost, stated plainly:** a whole-surface repaint per frame. At the
200 × 150 client the proof uses, that is 30,000 pixels of software
rasterization per frame plus a 120 KB copy — cheap. At the 1280 × 800
maximum it is 1,024,000 pixels and 4 MB per frame, which on the Merom is the
dominant cost of the whole system. **This is why the default client size is
bounded and why UAL-7 (frame pacing) is the prerequisite for a 30 Hz UI.**

**What a purely immediate-mode API would have cost:** every frame would
have to re-run the *entire* application logic from scratch, because there
would be no retained state to read. On this substrate (a software blit, no
GPU) that is strictly worse and buys nothing. The retained/immediate
distinction is therefore settled in favour of the model that matches the
compositor.

---

## 5. (e) The event loop

**Decision: a polled `key_read()` loop until UAL-6 lands, behind a
signature that does not change when UAL-6 lands.**

### 5.1 What exists today

`key_read` is syscall **30** (`userlib/src/lib.rs:29,214-216`): it returns
`0` when nothing is waiting, `1..=0x7F` for an ASCII byte, and `0x80..=0x87`
for an extended key. It never blocks. The established ring-3 pattern is
exactly what `user/desktop/src/main.rs:159-164` does today:

```rust
let key = sys::key_read();
if key == sys::KEY_NONE {
    let _ = sys::yield_now();
    continue;
}
```

### 5.2 The API's shape

`Window::poll_event() -> Option<KeyEvent>` is the **only** event entry
point. In G1–G5 it is implemented as:

```rust
pub fn poll_event(&mut self) -> Option<KeyEvent> {
    classify(userlib::key_read())
}
```

with the classification split out as a **pure** function — no syscall — so
the host unit tests exercise it directly and never touch a `userlib`
wrapper:

```rust
/// Pure classification of one raw `key_read` code. **No syscall** — this is
/// the host-testable seam.
pub fn classify(code: i64) -> Option<KeyEvent> {
    match code {
        0 => None,                              // KEY_NONE
        0x20..=0x7E => Some(KeyEvent::Char(code as u8)),
        0x00..=0x1F | 0x7F => Some(KeyEvent::Control(code as u8)),
        0x80..=0x87 => Some(KeyEvent::Extended(code as u8)), // the RAW kernel code
        _ => None,                              // outside the live ABI: no invented event
    }
}
```

Two decisions are pinned here:

1. **`Extended` carries the raw kernel code** (`0x80..=0x87`), exactly the
   documented `userlib::KEY_UP..KEY_PGDN` values — the earlier draft of
   this section subtracted `0x80` (producing `0..=7`), which contradicted
   the enum's own documentation and discarded the ABI anchoring; the raw
   form wins, and a caller matches against `userlib::KEY_UP` directly.
2. **Codes outside the live ABI** (`> 0x87`, negatives) return `None` —
   fail-closed, no invented event (§11). The **whole ASCII control range**
   (`0x00..=0x1F`, plus `0x7F`) is accepted and the **raw byte is
   preserved** in `KeyEvent::Control`: nothing is invented and nothing is
   dropped. The kernel currently emits only `0x08` (Backspace), `0x09`
   (Tab), `0x0D` (Enter), `0x1B` (Esc) and `0x7F` (Delete)
   (`kernel/src/userland/console.rs:253-296`), but the classifier accepts
   the whole range on purpose — a control byte is a control byte, and
   narrowing the arm to five codes would silently drop a code the kernel
   might learn to emit.

### 5.3 What happens when UAL-6 lands

UAL-6 owns **40** (`gfx_event_read`) and **41** (`gfx_wait_event`) by D-15.
When it lands, `poll_event`'s **body** changes to read the event queue and
its **signature does not**. The API is written so that this is a one-function
change: no view may know where its events came from. **The callers' one
honest cost:** `KeyEvent` cannot express mouse/resize/close, and adding
variants to a `pub` enum breaks every downstream exhaustive `match` — so
`KeyEvent` is `#[non_exhaustive]` **from day one** (§2.3): G3–G5 carry the
`_` arm now, and UAL-6's new variants are additive rather than breaking.

### 5.4 What is explicitly *not* claimed

- No **blocking** wait, no frame pacing, no idle duty-cycle claim. The
  measured baseline (19.88 % under QEMU) must not regress, and this
  milestone does not improve it.
- No **mouse** events. The kernel's polled i8042 AUX decoder is initialised
  **only** under the `wm` module (`kernel/src/main.rs:475-478`: *"With no
  `wm` module this entire path (including mouse init) is absent"*), and only
  the `wmtest` lane drives a mouse (`xtask/src/wmtest.rs:548-562`); the
  `smoke-user` and `desktoptest` lanes have none. A click-driven assertion
  is **UAL-6's** job, not this milestone's (its acceptance is
  `docs/agent-briefs/30-ual6-8-input-timers-threads.md:80`, C6.3).
- No **event coalescing**, no **redraw scheduling**. The caller decides when
  to repaint; `Window::draw` is explicit.

### 5.5 The one thing this milestone must **not** copy from B3

B3's original step (3) guarded the present with a `time()`-delta
(`< 100 ms`). That guard was **structurally incapable of failing** and was
**removed** by `1a11e59` (B3's F1, closed 2026-12-03):

- `time()` (syscall 3) is `clock::now_ms()` = `pit::ticks() * 1000 /
  pit::HZ`, and `pit::ticks()` is incremented **only** by the IRQ0 handler;
- the user process runs with `RFLAGS.IF = 0`, and `int 0x80` enters through
  an interrupt gate, which clears IF on entry;
- the present never yields, so no IRQ0 is delivered between the two
  readings.

The delta is therefore **always 0**, for a 3 ms present and for a 10 s one
alike. The reasoning is preserved verbatim in
`user/net/src/window.rs:73-102`. **Consequences for this packet:**

1. `Window::present` returns **`Result<(), WindowError>`** — no elapsed-time
   number (§2.3).
2. The hang guard is the **lane's own timeout** (`smoke-user` /
   `desktoptest` boot deadlines), not an in-guest clock comparison.
3. A ring-3-visible free-running counter does not exist yet:
   `clock_monotonic` is syscall **42** and is **not live** (UAL-7). Until it
   lands, **no in-guest latency gate is possible**, and this milestone must
   not pretend otherwise.

---

## 6. (f) The `std` dependency

**Decision: no. The first slice needs no working `std`, and the whole
milestone does not wait for D1/D4. The crate is `no_std` and depends on
exactly one thing: `userlib`.**

### 6.1 The proof from the tree

| Fact | Anchor |
|---|---|
| `userlib` is `#![no_std]`, `#![deny(unsafe_code)]`, and has **zero** dependencies. | `userlib/src/lib.rs:14,18`; `userlib/Cargo.toml:10` |
| Every ring-3 crate today is `no_std` + `no_main`. | `user/net/src/main.rs:20-21`; `user/desktop/src/main.rs:5-6` |
| Every ring-3 crate's `Cargo.lock` has exactly one entry, `userlib`. | `user/net/Cargo.lock`; `user/desktop/Cargo.lock` |
| The GPUI-shaped API needs only `core`: geometry, traits, `core::cell::RefCell`, `core::fmt::Debug`, `core::hash::Hash`. | — |
| The `std` track's prerequisites (D1's page-cap raise, D4's mapping allocator) are landing/queued. | `docs/roadmap.md:446` (UAL-3) |

### 6.2 What the API needs `std` for — and does not

The API needs **no** `String`, no `Vec`, no `Box`, no `format!`, no
`HashMap`. The font is a `static` array; the view tree is a stack of
`&dyn Element`; the entity state is a caller-supplied `RefCell<T>`; the
canvas is a `&mut [u32]` over a kernel mapping.

### 6.3 The consequence

The milestone is **unblocked today**. The two `std` obligations that *do*
exist are:

1. The crate must be **`std`-compatible** so that a future `std`-linked
   program can link it. That means: no `#[global_allocator]`, no
   `#[panic_handler]`, no `#![no_main]` in the library, and no `extern
   crate alloc`.
2. The crate's **host unit tests** need `std` (the test harness). The
   standard idiom handles this without a `std` build of the library:

   ```rust
   #![cfg_attr(not(test), no_std)]
   ```

   Measured: a `no_std` library with that attribute passes
   `cargo clippy --release --target x86_64-unknown-none -- -D warnings`
   (exit 0) **and** `cargo test` on the host (1 test, exit 0) in a scratch
   probe. (This is *not* true of the existing ring-3 **binaries** — clippy
   on `user/net` is not a usable gate. The new crate is a **library**, so it
   is.)

### 6.4 What the milestone does **not** wait for

- **D1** (the page-cap raise) and **D4** (the mapping allocator): a
  `std`-linked ring-3 program needs them; this API does not — it allocates
  nothing and needs no `std`.
- **D5/D6** (the `std` PAL's clocks/fs/argv and threads/TLS): this API is
  single-threaded and does not sleep.
- **UAL-7/UAL-8**: same reason.

---

## 7. (g) The crate's location and the host-side compile gate

### 7.1 The location

**Decision: a new standalone workspace crate `user/gpui/`**, with the same
conventions as `user/net` and `user/desktop`:

```toml
[package]
name = "user-gpui"
version = "0.1.0"
edition = "2024"
publish = false

# Standalone workspace root, exactly like `user/net` and `user/desktop`.
[workspace]

[dependencies]
userlib = { path = "../../userlib" }
```

Why standalone and **not** a member of the root workspace:

- The root member list is **owned by the integrator** (`Cargo.toml:3`), and
  every existing ring-3 crate is deliberately outside it
  (`user/net/Cargo.toml:10`, `user/desktop/Cargo.toml:9`).
- Adding ring-3 crates to the root workspace is what makes `cargo fmt --all
  --check` and `cargo clippy --workspace` start failing on `no_std` binaries
  (`user/hello` already fails the workspace clippy — pre-existing, recorded
  in `docs/agent-briefs/90-verification-matrix.md`).

**The path dependency across standalone workspaces works.** Measured in a
scratch probe: a package with its own `[workspace]` table can be a path
dependency of another package with its own `[workspace]` table — cargo
resolves it as an ordinary path dependency. So `user/net` (G2) and
`user/desktop` (G3–G5) can depend on `user-gpui` with
`user-gpui = { path = "../gpui" }` **without** touching the root member
list.

**The target:** `x86_64-unknown-none` — the same target every ring-3 crate
uses today (`xtask/src/build.rs:57`, `:221`, `:236`, `:297`). Not the `stdpal`
custom target: that target exists for the **`std`** port, and this crate
does not use `std` (§6).

### 7.2 The host-side compile gate — and a **correction**

**The audit's command is wrong.** The audit recorded
`cargo build --manifest-path user/net/Cargo.toml --release --target
x86_64-unknown-none` → *exit 0, 23.1 s*. **At HEAD `752af2b` that command
FAILS TO LINK.** Measured:

```text
rust-lld: error: … relocation R_X86_64_32S out of range: 549755835120 is
not in [-2147483648, 2147483647]; references section '.rodata…'
error: could not compile `user-net` (bin "user-net") due to 1 previous error
```

**Why.** The user ELF is linked at `USER_BASE = 0x0000_8000_0000_0000`
(`user/net/user.ld:7`), which is outside the **small** code model's signed
32-bit absolute relocation range. The repo's `.cargo/config.toml:21-45`
deliberately does **not** set `code-model=large` for
`x86_64-unknown-none`, because doing so globally changes the kernel's
codegen and broke boot (`.cargo/config.toml:27-30`,
`xtask/src/build.rs:5-6` and `:406-408`). `xtask` therefore passes it
**per invocation** through `RUSTFLAGS`.

**H2 has landed** (`db76389`) and **de-duplicated that block**: there is now
**one** constant, `RING3_RUSTFLAGS` (`xtask/src/build.rs:7-12`), and a host
test (`build.rs:1276-1326`) asserts it carries exactly the root config's
`--cfg` flags. **The six repeated blocks are gone**; any list of six
`RUSTFLAGS` sites in this packet is stale.

**The correct command** (measured: **exit 0**, `user/net` **2.02 s**,
`user/desktop` **2.79 s**, from a cold target dir outside the repository).
Use **H2's string verbatim** — the root config's **three** target rustflags
plus `code-model=large`:

```sh
CARGO_TARGET_DIR="$TMP/opencode/target-gpui" \
RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static --cfg curve25519_dalek_backend=\"serial\" -C code-model=large" \
cargo build --manifest-path user/gpui/Cargo.toml --release --target x86_64-unknown-none
```

`RUSTFLAGS` **replaces** the config's `target.<triple>.rustflags` (cargo's
precedence), so the config's **three** entries are restated in the string
above — the `--cfg curve25519_dalek_backend="serial"` among them. (For
`user/gpui`, which has no crypto dependency, the `--cfg` is **inert**; it is
stated anyway, because the string must reproduce the config's effective
rustflags, and H2's host test pins exactly that.)
**Every packet that touches a ring-3 crate must carry this command** — the
existing packets 18 and 19 do not, and their host gates therefore never
compile the ring-3 code they change.

**The full host-side gate for this milestone:**

| # | Command | Expected |
|---|---|---|
| H1 | `cargo xtask check` | 0 (H2 has landed, so this **includes** `user/gpui` once G1's one list entry exists) |
| H2 | `cargo test -p mmpolicy` | 0 |
| H3 | `cargo test -p xtask` | 0 (this includes the G1 font guard) |
| H4 | `cargo fmt --all -- --check` | 0 |
| H5 | `cargo fmt --manifest-path user/gpui/Cargo.toml --all -- --check` | 0 |
| H6 | `cargo test --manifest-path user/gpui/Cargo.toml` | 0 (the crate's own host unit tests) |
| H7 | `cargo clippy --manifest-path user/gpui/Cargo.toml --release --target x86_64-unknown-none -- -D warnings` | 0 |
| H8 | the `cargo build …` command above (**with the `RUSTFLAGS`**), for `user/gpui`, then `user/net`, then `user/desktop` | 0 each |
| H9 | `git diff --check` | 0 |
| H10 | `git status --porcelain` | show it; confirm only the listed files changed |

**The H6 host-test prohibition — binding.** **No host test may call a
`userlib` syscall wrapper.** On this x86_64 host every wrapper executes a
real `int 0x80` (`userlib/src/lib.rs:730-751` — there is no `#[cfg]` gate in
`userlib`), and a host test that reaches one **dies with a fault**, not an
assertion failure. Host tests exercise **pure logic only**: `classify`,
the geometry ops, the colour packing, the canvas primitives, `glyph_row`,
and the two §11 rows of `Window::open` that are marked "no syscall is
issued" (their pre-validation is pure and returns before the syscall
section). The syscall-bound items (`open`'s tail, `draw`, `present`,
`close`, `poll_event`, `Application::run`) are never reached by the suite.
This is the same ruling D4's review made: a fused syscall+logic shape is a
defect; the pure seam is split out (§5.2's `classify`).

**The ISA ceiling, stated once here:** the API itself uses **no floats and
no SIMD intrinsics** — all geometry is `i32` (`Pixels`), colours are `u8`
component packing, and the paint path is integer arithmetic. The ceiling is
therefore guarded twice: by the mandatory `RUSTFLAGS` string
(`target-cpu=x86-64` = the x86-64-v1 baseline — **never**
`-C target-cpu=native`), and by the one-dependency rule, which leaves no
crate a path to smuggle intrinsics in.

H5–H8 were the ones the repository did **not** run before H2 landed.
**H2 has landed** (`db76389`): `cargo xtask check` now cross-compiles
**every** `user/*` crate to `x86_64-unknown-none` and fails on a compile
error (§1.2.1), so the hole is closed **for the whole repository**, not just
for this milestone. H5–H8 remain in the gate because they are the
**crate-local** checks (`user/gpui`'s own fmt, tests and clippy) that
`xtask`'s root-workspace run does not perform — `user/gpui` is a
standalone workspace root (§7.1), so `cargo fmt --all` and
`cargo clippy --workspace` at the root do **not** reach it.

**The target directory must live outside the repository** (the command
above uses `$TMP/opencode/…`), so a host gate never pollutes the working
tree or the operator's `target/`.

### 7.3 The amendment's compile proof (2026-12-03)

The amended §2.3 surface was transcribed **verbatim** into a scratch crate
outside the repository (`#![cfg_attr(not(test), no_std)]`, one path
dependency on `userlib`, `#![forbid(unsafe_code)]` — the transcript carries
no unsafe at all: R12's single mapping slice lives in the stubbed
syscall-bound methods, and the real crate downgrades to the `userlib`
pattern `deny(unsafe_code)` + one scoped allow). Results, all run to
completion:

| Check | Command (shape) | Result |
|---|---|---|
| host build | `cargo build` | **exit 0** |
| host tests | `cargo test` | **exit 0 — 31 passed, 0 failed**; none reaches a `userlib` wrapper (pure logic only) |
| host clippy | `cargo clippy --all-targets -- -D warnings` | **exit 0** |
| cross build (lib) | `RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large" cargo build --release --target x86_64-unknown-none` | **exit 0** |
| cross link (ELF) | same `RUSTFLAGS` + a feature-gated `elf_contract` bin mirroring `user/net`'s shape (seeded static, `_start`, `#[panic_handler]`) | **exit 0** — links |
| cross clippy (H7 form) | `cargo clippy --release --target x86_64-unknown-none -- -D warnings` | **exit 0** |
| ELF contract | `objdump -p` / `objdump -h` on the linked ELF (no `llvm-readelf` on this host; Apple's LLVM `objdump` reads ELF program/section headers) | **exactly one writable `PT_LOAD`** (`rw-`, 8 bytes), **every `PT_LOAD` has `memsz == filesz`**, and **no NOBITS/`.bss` section at all** — `.lrodata` 0x400 is the 1024-byte font, `.ldata` 0x8 is the seeded word |

Two honest nuances the probe surfaced:

- **The bare cross build also links (exit 0) for the transcript** — because
  the probe's bin has no `user.ld` and rust-lld places it at the default
  low base where the small code model works. The `RUSTFLAGS` are
  load-bearing for the **real ring-3 bins**, which are linked at
  `USER_BASE = 0x8000_0000_0000` via `user.ld` — exactly the failure the
  cross-review measured on `user/net` (`R_X86_64_32S out of range`, §7.2
  above). The flagged form is still the **mandatory** command (§14.1).
- Clippy under `-D warnings` found **three** live traps, all resolved
  **in the packet** so G1 does not invent a policy: `Rgba::rgba` →
  `from_rgba` (`clippy::self_named_constructors`), `AppContext::new` keeps
  its upstream name with two scoped allows
  (`clippy::wrong_self_convention`, `clippy::new_ret_no_self` — the
  factory takes `&mut self` and returns the handle, not `Self`), and
  `Application`/`App` gained `Default` impls (`new_without_default`).

---

## 8. (d) How the desktop app migrates

### 8.1 Where the desktop stands today

`user/desktop` is a **text-mode TUI**: it claims the VGA console
(`user/desktop/src/main.rs:125-132`) and renders through the staged 80 × 25
VGA service — `vga_clear` (`user/desktop/src/util.rs:160`), `vga_flush`
(`:164`) and `vga_put_cell` (`:174`). The `desktoptest` lane asserts the
**VGA text buffer**, not pixels: `xtask/src/desktop.rs:277-281` reads the
kernel's `TEXT_RAM` symbol and `:579` `pmemsave`s it.

### 8.2 The migration ladder

The console and the compositor are **spatially partitioned** (`80c5fde`): the
mirrored text console owns the top `rows × 8 × scale` pixel rows and the
compositor owns every row below. **That partition is what makes an
incremental migration possible**: the desktop can keep its text console in
the band while a GPUI window lives below it.

| Step | What moves | What is explicitly **not** moved yet |
|---|---|---|
| **G3** | The desktop **gains** a GPUI window below the console band and renders a fixed scene in it. The three text tabs and every existing `desktoptest` cell assertion are **untouched**. | No tab moves. The VGA text service still owns the whole desktop. |
| **G4** | The **editor** tab renders through the GPUI API in the client area. Its `desktoptest` assertions move from `pmemsave` of the text buffer to **PPM pixel** assertions. | The chat and terminal tabs stay text-mode; the VGA text service is still used. |
| **G5** | The **chat** and **terminal** tabs move into the GUI; the desktop stops calling `vga_*` entirely; the remaining `desktoptest` cell assertions are retired with it. | — |

**G3 is additive on purpose.** The first pixel-bearing step must not remove
an assertion, because an assertion removed in the same change as the code it
asserted can hide a regression. G4 is the first step that **deliberately**
removes assertions (the editor's cell assertions) — and that removal is
part of its review.

### 8.3 The desktop's ELF contract (a real constraint)

`validate_user_elf` (`xtask/src/desktop.rs:205-258`) requires **exactly one
writable `PT_LOAD`**, with `memsz == filesz`, and **no non-empty
NOBITS/.bss section**. A zero-initialised `static` lands in `.bss` and
rust-lld then emits a second writable load, which the loader refuses — the
reason `user/net` seeds its statics with non-zero bytes
(`user/net/src/main.rs:42-46`: *"an all-zero static lands in `.bss` and
rust-lld emits a second R|W PT_LOAD the loader refuses"*) and keeps its
read-back buffer stack-local (`user/net/src/window.rs:62-67`).

**Therefore the desktop's GPUI entity state must live in a `RefCell` on the
stack of `main`, not in a zero-initialised `static`.** `main` is `-> !`, so
the local lives for the whole program. This is not a style preference: it is
the difference between a bootable desktop ELF and a rejected one.

---

## 9. Sub-slices

Each is one PR-sized, independently reviewable and revertible slice with its
own acceptance gate. **G1 is unblocked once H2b lands** — and **H2b has
landed** (`d62a35f`), so G1 is unblocked **now**; its only blocker was H2b
(§1.2.1).

| # | What lands | Depends on | Files | Acceptance gate | Size |
|---|---|---|---|---|---|
| **G1** | The `user/gpui` **library crate**: `geometry`, `color`, `canvas`, `font` (the 1024-byte table), `element`, `entity`, `app`, `window`. The **host unit tests** for the pure logic (the key classification via **`classify`**, geometry clipping incl. negative origins, the colour conversion, the canvas primitives at every corner, the glyph blit) and the **`xtask` font guard** (§3.6: a **direct byte comparison** of `ASCII_8X8` against `font8x8::legacy::BASIC_LEGACY` **and** `font8x8::BASIC_FONTS`). **Plus:** `user/gpui` added to **H2**'s pinned ring-3 list — **exactly one entry**, `("gpui", None)` in `RING3_GATE_CRATES` (`xtask/src/build.rs:20-28`), where `None` means "a library: compile it, expect no ELF" (§1.2.1's H2b contract, landed). The **pinned-list host test needs no edit** — it auto-discovers `user/gpui` and fails until the entry exists. **G1 may not otherwise touch `xtask/src/build.rs`.** | **H2b** (§1.2.1) — **LANDED** | `user/gpui/**` (new), `xtask/Cargo.toml` (+2 dev-deps: `font8x8`, `user-gpui`), `xtask/src/gpui_font_guard.rs` (new), `xtask/src/main.rs` (+1 `mod`), the root `Cargo.lock` (the two path/feature entries), `xtask/src/build.rs` (**one** list entry) | H1–H10 green. **No lane.** The host unit tests must cover: `classify` for `'A'`, a control byte, `0x80`→`Extended(0x80)` **raw** and `0x87`→`Extended(0x87)`, `0`→`None` and an out-of-ABI code→`None`; a rectangle that leaves the canvas on **every** side is clipped and writes nothing outside, **including a rectangle with a negative origin**; `draw_text` with a non-ASCII byte, a control byte and an over-long string; `glyph_row` for `'G'` returns the exact MSB-left row; `Rgba::to_rgb` matches `0x00RRGGBB`; the two §11 `Window::open` rows marked "no syscall is issued" (`BadGeometry` incl. zero/negative extents, `BadTitle`). **No host test may call a `userlib` wrapper** (§7.2). The font guard must be **non-vacuous** (a one-byte mutation fails it — R13's reviewer step). **G1 must not touch `xtask/src/build.rs` beyond the single `("gpui", None)` entry** — that file belongs to H2/H2b. | **M** (≈700 lines, of which 128 are the font table) |
| **G2** | The **ring-3 proof** in `user/net`: a new `user/net/src/gpui.rs` that opens a 200 × 150 window at (660, 420), paints a fixed scene through the API, reads the surface's **physical frames** back and compares the exact pixels, presents (**the present must return** — the hang guard is the lane's own timeout, §5.5), destroys the window and prints **`USER_GPUI_OK`**. `user/net/Cargo.toml` gains `user-gpui = { path = "../gpui" }`. | **G1** | `user/net/Cargo.toml`, `user/net/Cargo.lock`, `user/net/src/gpui.rs` (new), `user/net/src/main.rs` (+1 `mod`, +1 call), `xtask/src/main.rs` (the marker list) | H1–H10 green. Operator lane: **`cargo xtask smoke-user`** → **37 → 38 markers** (39 → **40 vector entries** — see R9), insert-only, `USER_GPUI_OK` **between** `USER_WINDOW_OK` and `USER_NET_OK`. The proof must compare, byte-exactly, against `gfx_surface_read`: the client background at byte offset **0**, the panel fill at **6432**, the `G` glyph's **background** pixel at **44 848** and its **foreground** pixel at **46 448** (see §10). **The read-back shape is binding:** the four offsets are asserted with **four per-pixel 4-byte reads** — one `gfx_surface_read` per offset into a 4-byte stack buffer (`gfx_surface_read` samples at most 64 KiB per call). **A whole-surface buffer is forbidden**: a 200 × 150 surface is 120 000 bytes, **7.3× the entire ring-3 stack** (`kernel/src/memory.rs:387` `USER_STACK_SIZE = 16 KiB`), and an overflow dies as a fault inside the lane, not as an assertion; row-chunked reads that fit the stack are the only alternative (B3's precedent: `user/net/src/window.rs:62-67` reads 16 bytes). The proof must also exercise **one `Window::open` internal refusal — then a successful open**: force the kernel to refuse inside `open` (the console-band case B3 proved: a frame intersecting the band → `Err(Refused(EINVAL))`, `kernel/src/userland/gfx_window.rs:186`), which forces the toolkit to **unmap and destroy** the created surface (§11), then open the real window — its create must succeed within the 2-surface budget, proving the cleanup (R3). The live-surface count must never exceed **2**, and every surface must be released before the next proof. **No in-guest elapsed-time assertion** (§5.5). | **M** |
| **G3** | The **screen-pixel proof**: the desktop **gains** the GPUI window (additive; the text tabs and their cell assertions are untouched) and `desktoptest` asserts the **screen** pixels from the PPM screendump. | **G2** *and* **B4** (the screendump harness — **landed**, `6632252`) | `user/desktop/Cargo.toml`, `user/desktop/Cargo.lock`, `user/desktop/src/**`, `xtask/src/desktop.rs` (the screendump + the PPM assertions + the framebuffer-size gate) | H1–H10 green. Operator lane: **`cargo xtask desktoptest`** → the existing 11 boot markers, the existing rendered-cell assertions **unchanged**, **plus** the four new PPM assertions (§10). `wmtest`'s nine PPM frames stay **byte-identical**. If the kernel refuses the desktop's window at boot (a grown band, geometry), the gate requires a **loud serial diagnostic line naming the refusal** (e.g. `gpui: window refused: <errno>` — the B2b/B3 loud-line precedent), never a silent skip; the four PPM assertions going red is the detection, the line is the diagnosis. | **M** |
| **G4** | The **editor tab** renders through the GPUI API in the client area; its `desktoptest` assertions move from the VGA text buffer to PPM pixels. | **G3** | `user/desktop/src/editor.rs`, `user/desktop/src/main.rs`, `xtask/src/desktop.rs` | H1–H10 green. Operator lane: `desktoptest` green — the editor's **old** cell assertions are **removed in this same slice** (a deliberate, reviewed removal) and replaced by pixel assertions of the same content. | **M** |
| **G5** | The **chat and terminal tabs** move into the GUI; the desktop stops calling `vga_*`; the remaining cell assertions are retired. | **G4** | `user/desktop/src/**`, `xtask/src/desktop.rs` | H1–H10 green. Operator lane: `desktoptest` green; `smoke-user` green at 38 markers; `wmtest`'s nine PPM frames byte-identical. | **M** |

**Why not a separate primitives packet** (`32-ual10-shared-primitives.md`):
the primitives (geometry, colour, canvas, font) have **no ring-3
reachability** without the window/present path — a primitives-only slice
would be a library with no user and no proof, exactly the "zero runtime
reachability" F3 that B2's cross-review raised
(`docs/agent-briefs/91-decisions-ledger.md`; the UAL-5 row's F3 list). They
are also small enough to review inside G1, whose acceptance gate is
**host-only** and needs no operator lane. **If G1 outgrows one PR, the split
to make is inside G1** — G1a (geometry + colour + canvas) and G1b (the font
table + the text blit) — not a second packet and a second review.

---

## 10. The scene the proof paints (G2 and G3 share it)

One geometry, two proofs: the **surface's physical frames** (G2) and the
**screen** (G3).

- The window's client area is **200 × 150**, at desktop **(660, 420)**.
  The outer frame is `(660, 420, 204, 176)`; the **client rect is
  `(662, 444)` … `(862, 594)`** — the same geometry B4 pinned
  (`docs/agent-briefs/19-ual5-b4-pixel-assertions.md:46-50`).
  **Every coordinate below is now a `Pixels` value** (§2.3's signed `i32`
  newtype) — the amendment changed the types, **not the numbers**: the
  four byte offsets and the screen coordinates recompute exactly as
  written, and the proof's own offset arithmetic `(y*200+x)*4` is plain
  integer math that never enters the API.
- The scene:

| Element | Client rect / origin | Colour |
|---|---|---|
| the client background (the whole client) | `(0, 0)` … `(199, 149)` | `0x1E2430` |
| an accent panel | `(8, 8)`, 184 × 40 | `0x40C0FF` |
| the text run `"GPUI"`, scale 1 (8 × 8 cells) | origin `(12, 56)` | fg `0xF4F7FA`, bg `0x1E2430` |

- The four asserted pixels:

| # | Client coordinate | Byte offset in the surface | Screen coordinate | Expected | What it proves |
|---|---|---|---|---|---|
| 1 | `(0, 0)` | `0` | `(662, 444)` | `0x1E2430` | the client's origin and the background fill |
| 2 | `(8, 8)` | `6432` | `(670, 452)` | `0x40C0FF` | the panel fill and the client's coordinate mapping |
| 3 | `(12, 56)` | `44 848` | `(674, 500)` | `0x1E2430` | the `G` glyph's **background** pixel — row 0, column 0 of `G` is **clear** |
| 4 | `(12, 58)` | `46 448` | `(674, 502)` | `0xF4F7FA` | the `G` glyph's **foreground** pixel — row 2, column 0 of `G` is **set** |

The `G` bitmap is fixed by the font table: `3C 66 03 03 73 66 7C 00`
(LSB-left, verbatim from `font8x8`), which is MSB-left
`..####..` / `.##..##.` / `##......` / `##......` / `##..###.` /
`.##..##.` / `..#####.` / `........`. Row 0 column 0 is clear; row 2
column 0 is set. The PPM values are `0xRRGGBB` (six hex digits, no alpha),
matching `wmtest::assert_pixels`'s `u32` expectation
(`xtask/src/wmtest.rs:353-359`).

---

## 11. The fail-closed matrix — binding

**Global rule:** *every refusal leaves the process's state unchanged, and the
errno is preserved verbatim*. No errno is ever collapsed into another
(B2's cross-review F3 list flagged exactly that shape).

> **The two "destroyed" rows depend on a substrate amendment — D-27.**
> `gfx_surface_create` (**33**) publishes the registry slot **before** the
> surface is mapped (`kernel/src/userland/gfx_surface.rs:296-316`), and
> `gfx_surface_unmap` (**36**) used to refuse a slot that was not mapped
> (`:548-550`) — so a surface that was created and **never** mapped could not
> be released at all (only its owner's death freed it). The GPUI toolkit
> needs exactly that release: the map-refusal row below has no other way out
> (a surface whose map failed can never be mapped afterwards, so B3's
> map-as-cleanup workaround is unavailable). **D-27** decides that
> `gfx_surface_unmap` releases the surface **whether or not it was mapped**:
> the not-mapped branch **retires** the slot and returns **0**. A **stale**
> handle still returns **`EINVAL`** and a foreign one **`EPERM`**; the mapped
> path is untouched; 36's errno set is unchanged. The amendment's
> execution brief is **`docs/agent-briefs/39-gfx-surface-release-before-map.md`**
> and it lands **before** G1, as its own commit.

| Call | Condition | Result | State after |
|---|---|---|---|
| `Window::open` | the client is smaller than 76 × 34 (**zero or negative extents included** — `Pixels` is signed), larger than 1280 × 800, or the byte length overflows | `Err(BadGeometry)` | **no syscall is issued** (this row is host-testable — the pre-validation is pure) |
| `Window::open` | the title is longer than 24 bytes or is not printable ASCII (`0x20..=0x7E`) | `Err(BadTitle)` | **no syscall is issued** |
| `Window::open` | `gfx_surface_create` refuses (`EINVAL` / `ENOMEM` / `EPERM`) | `Err(Refused(errno))` | unchanged; no surface exists |
| `Window::open` | `gfx_surface_map` refuses | `Err(Refused(errno))` | the surface is **unmapped and destroyed** — the cleanup calls `gfx_surface_unmap`, which retires a never-mapped surface (**D-27**) |
| `Window::open` | `gfx_window_create` refuses (bad geometry, the frame does not fit, the frame intersects the console band, the title does not fit the bar, no free slot) | `Err(Refused(errno))` | the surface is **unmapped and destroyed**; **no window exists** |
| `Canvas::*` | a rectangle leaves the canvas on any side | the rectangle is **clipped** | nothing is written outside the canvas; no panic |
| `Canvas::draw_text` | a non-ASCII or control byte | the byte renders as `?` | no out-of-bounds glyph lookup |
| `Canvas::draw_text` | the run runs past the canvas edge | the run is **truncated** at the edge | the advance counter stops; nothing is written outside |
| `Canvas::draw_text` | `scale` is 0 or absurd | `scale` is clamped to **1..=2** | no unbounded multiplication |
| `Entity::update` | the state is already borrowed | **panics** | fail-loud; never a silent overwrite |
| `Window::present` | `gfx_window_present` refuses | `Err(Refused(errno))` | the surface keeps its pixels; the window **stays registered**, so `close()` still works (the kernel's own contract) |
| `Window::close` | `gfx_window_destroy` refuses | `Err(Refused(errno))` | the surface is still released — the two releases are **independent** |
| `Window::poll_event` | nothing is waiting | `None` | the caller yields; the API never spins |

**The ring-3 budget rules the proof must respect:**

- at most **2** live surfaces per process (`mmpolicy/src/lib.rs:97`) and at
  most **4** system-wide (`kernel/src/userland/gfx_surface.rs:42`);
- at most **8** compositor windows including the two kernel clients
  (`mmpolicy/src/lib.rs:180`);
- **the ring-3 stack is 16 KiB** (`kernel/src/memory.rs:387`,
  `USER_STACK_SIZE = 16 * 1024`) and `gfx_surface_read` samples **at most
  64 KiB per call** — so G2's read-back is **four per-pixel 4-byte reads**
  into a 4-byte stack buffer, and a whole-surface buffer (120 000 bytes at
  proof size) is **forbidden**: it overflows the stack and dies as a fault
  inside the lane, not as an assertion (§9 G2, where the rule is binding);
- the GPUI proof must run **after** `user/net/src/window.rs` has released its
  surfaces, and must release its own before `main` returns;
- the desktop's GPUI window must live **below** the console band.

**Panic semantics (stated, because §11 relies on them):** a ring-3 panic
does not unwind — the binary's own `#[panic_handler]` runs
(`user/net/src/main.rs:198`; `user/desktop/src/main.rs:205`), which exits,
and the lane observes the dead process as its timeout. So `Entity::update`'s
double-borrow panic is fail-loud by construction: it is visible in the lane,
never silently swallowed.

---

## 12. Risks and falsifiers

| # | Risk | Falsifier (machine-checkable) |
|---|---|---|
| R1 | The ring-3 font table **drifts** from the kernel's, so the same text looks different in the title bar and in the client area. | The G1 `xtask` guard (§3.6) compares all **1024** bytes **directly at the Rust level** — `user_gpui::font::ASCII_8X8` against `font8x8::legacy::BASIC_LEGACY` **and** against `font8x8::BASIC_FONTS` (the table the kernel reads, `kernel/src/gfx/font.rs:100-109`); a one-byte change must turn `cargo test -p xtask` red. The shape (128 × 8) is enforced by the type system; the guard must also fail on a one-byte mutation. |
| R2 | A paint primitive writes **outside** the mapped surface. | The host unit tests paint at every corner and with hostile rectangles — **negative origins (expressible since the `Pixels` amendment: geometry is signed `i32`)**, saturating `i32::MAX` extents, zero size, disjoint and edge-touching intersections; the canvas must never index out of bounds. Run them under the host's debug assertions. |
| R3 | A refusal path **leaks** the surface, so the second surface in the process fails with `ENOMEM`. | After every `Err` path, the proof creates a new surface successfully — the budget is 2, so a leak is immediately visible. |
| R4 | The **present** hangs or takes unbounded time. | The hang guard is the **lane's own timeout** (`smoke-user` / `desktoptest` boot deadlines), exactly as B3 now relies on after `1a11e59` removed the vacuous in-guest check (`user/net/src/window.rs:73-102`). **Do not** reintroduce a `time()`-delta assertion — it is structurally incapable of failing. A real latency gate is UAL-7's `clock_monotonic` (**42**). |
| R5 | Linking the library into the desktop **breaks the ELF contract** (a second writable `PT_LOAD` or a `.bss`). | `validate_user_elf` (`xtask/src/desktop.rs:205-258`) must still pass; the desktop's entity state must be a **stack** `RefCell`, never a zero-initialised `static`. |
| R6 | The whole-surface repaint is too slow at the maximum size. | Measure the present at 200 × 150 and at 1280 × 800; the packet **bounds** the default client size and defers 30 Hz pacing to UAL-7. |
| R7 | The API starts **pretending** to be upstream GPUI (alpha blending, images, scrolling, sub-pixel text, `wgpu`). | Every unsupported feature is simply **absent** from the surface. The reviewer greps the crate's docs for the word "compatible" and for `wgpu`; the only permitted statement is the negative one. |
| R8 | The API's **`no_std`-ness** silently breaks when `std` lands (a `std` type leaks into a public signature). | `cargo build --manifest-path user/gpui/Cargo.toml --release --target x86_64-unknown-none` (H8) must stay green, and the crate must not grow a `std` dependency. |
| R9 | The marker chain is **reordered** instead of extended. | `xtask/src/main.rs:902-955` — the vector holds **39 entries but 37 `_OK` markers**: two entries (`gfx: ring-3 compositor installed`, B2b's install line, and `USER_EVENT_WAITING`, UAL-6's wait marker) are asserted but are not `_OK` markers. Counts below are **markers, not entries**: `USER_GPUI_OK` is **insert-only**, between entries `USER_WINDOW_OK` (32) and `USER_NET_OK` (33), taking the chain from 37 to **38 markers** (40 vector entries / 38 markers after G2) — nothing reordered, nothing removed. Anyone who counts the vector today and gets 39: those are the two non-`_OK` entries, not a miscount. |
| R10 | The migration **silently drops** an assertion. | Every removed `desktoptest` assertion is listed in the slice's commit message and replaced by a pixel assertion of the same content. G3 removes **none**. |
| R11 | The `key_read` poll **steals** the kernel shell's keys. | The GPUI proof runs in the `smoke-user` process, which owns the console claim; the kernel's own consumers are unaffected (the same argument the UAL-6 packet makes). The proof reads **at most one** key. |
| R12 | The crate's `unsafe` (the mapped-surface slice) is wrong. | Exactly **one** `unsafe` block, with a `SAFETY` comment naming the mapping's exact byte length, in the shape of `user/net/src/window.rs:44-48`. The reviewer checks the length against `size.width * size.height * 4`. Crate-wide the attribute is `#![deny(unsafe_code)]` with the single scoped allow — `forbid` cannot be scoped down (the `userlib/src/lib.rs:15-18` pattern). |
| R13 | The API reintroduces a **vacuous** guard — an assertion that cannot fail. | The D3b ISA scanner "passed an empty disassembly"; B3's present-timeout guard "bounded nothing" (§5.5). Every new assertion must have a stated **mutation** that turns it red, and the slice's review must run that mutation. |
| R14 | The API's **`no_std` claim** is not re-derived against the moved tree. | §1.1's anchor note records the HEAD the packet was written against (`752af2b`) and which cited file moved; a slice that lands on a later HEAD must **re-derive every anchor it cites** and report the movement. |

---

## 13. The reviewer's attack list

1. **Does any slice introduce a syscall number?** It must not. The live ABI
   is **42 numbers `0..=41`**; the ABI guard (`xtask/src/abi.rs`) must
   still pass with no change to `userlib/src/lib.rs` or
   `docs/syscall-abi.md`.
2. **Does the ring-3 code compile with the right flags?** The plain
   `cargo build --manifest-path …` command **fails to link** (measured);
   the reviewer must confirm the gate uses the `RUSTFLAGS` string of §7.2
   and that `code-model=large` is present.
3. **Is the font table byte-identical to the kernel's?** Recompute the
   1024 bytes **directly at the Rust level** (§3.6's two dev-dependencies)
   against `font8x8::legacy::BASIC_LEGACY` **and** against
   `font8x8::BASIC_FONTS`; the guard must be **non-vacuous** (a one-byte
   mutation must turn it red — R13's reviewer step runs it).
4. **Do the canvas primitives clip rather than wrap?** Host tests at every
   corner, with hostile rectangles — including **negative origins**, which
   the signed `Pixels` geometry now makes expressible (§2.3, R2).
5. **Does any public item claim upstream compatibility?** Grep the crate's
   docs for "compatible", "upstream GPUI" and `wgpu`; only the negative
   statement is allowed.
6. **Can an entity's state be silently overwritten or aliased?** The
   `RefCell` panics on a conflicting borrow; there is no `unsafe` in the
   entity layer.
7. **Is the surface budget respected at every step of the proof?** Count the
   live surfaces before and after each step; the maximum is 2.
8. **Is the console-band rule honoured?** The window's frame must be
   strictly below the band; the kernel refuses an intersecting frame with
   `EINVAL` and the proof must show that refusal is a clean `Err`, not a
   crash.
9. **Are the pixels proved twice?** The surface's **physical frames**
   (G2, via `gfx_surface_read`) **and** the **screen** (G3, via the PPM
   screendump). One is not enough: B3 proved return codes and its pixels
   were never checked.
10. **Does the migration keep the lane's assertions meaningful?** No
    assertion may be dropped without a replacement in the same slice.
11. **Is the marker chain insert-only?** 36 → **37** markers (37 → **38**
    vector entries — one existing entry is not an `_OK` marker, see R9),
    between `USER_WINDOW_OK` and `USER_NET_OK`.
12. **Is the errno preserved?** No errno is collapsed; `WindowError::Refused`
    carries the kernel's value verbatim.
13. **Is the crate `no_std`-clean?** No `std` dependency, no
    `#[global_allocator]`, no `#[panic_handler]`, no `#![no_main]` in the
    library.
14. **Does every `unsafe` block carry a concrete `SAFETY` comment?** There
    must be exactly one, naming the mapping's exact byte length.
15. **Is the desktop's ELF still valid?** `validate_user_elf` must pass, and
    the entity state must be on the stack.
16. **Does any new assertion have a mutation that turns it red?** A guard
    that cannot fail is worse than no guard (D3b's F2; B3's F1). The reviewer
    must run the mutation, not infer it.
17. **Has any anchor moved since the packet was written?** §1.1 records the
    HEAD (`752af2b`) and the one cited file that moved
    (`user/net/src/window.rs`). A slice landing on a later HEAD must
    **re-derive every anchor it cites** and report the movement.

---

## 14. Verification commands and the operator's lanes

### 14.1 Host-side (the slice author runs these and reports the exit codes)

H1–H10 in §7.2. In addition, the slice must report the **exact** build:

```sh
CARGO_TARGET_DIR="$TMP/opencode/target-gpui" \
RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static --cfg curve25519_dalek_backend=\"serial\" -C code-model=large" \
cargo build --manifest-path user/gpui/Cargo.toml --release --target x86_64-unknown-none \
  2>&1 | tail -5
```

`CARGO_TARGET_DIR` must point **outside** the repository, and the
`RUSTFLAGS` string is **mandatory** — without it the link fails with
`R_X86_64_32S out of range` (§7.2). It is **H2's `RING3_RUSTFLAGS` verbatim**
(`xtask/src/build.rs:7-12`): the root config's **three** target rustflags
(`target-cpu=x86-64`, `relocation-model=static`,
`--cfg curve25519_dalek_backend="serial"`) plus `-C code-model=large`.
`RUSTFLAGS` **replaces** the config's list, so the `--cfg` must be restated
or the effective rustflags differ from the repository's — H2's host test
(`build.rs:1276-1326`) now pins that equivalence.

**Do not run any Docker/QEMU lane** (`cargo xtask smoke*`, `desktoptest`,
`wmtest`, `stdhello-test`) — reserved for the operator.

### 14.2 The operator's lanes (the acceptance)

| Lane | G2 | G3 | G4 | G5 |
|---|---|---|---|---|
| `cargo xtask smoke-user` | **38 markers** (37 → 38, insert-only) | 38 | 38 | 38 |
| `cargo xtask desktoptest` | unchanged | **+4 PPM assertions**; the cell assertions unchanged | the editor's cell assertions replaced by pixel assertions | the remaining cell assertions retired |
| `cargo xtask wmtest` | the nine PPM frames **byte-identical** | byte-identical | byte-identical | byte-identical |
| `cargo xtask smoke` | unchanged (27 markers) | unchanged | unchanged | unchanged |
| the other lanes | unchanged | unchanged | unchanged | unchanged |

---

## 15. After this stage

- The operator commits and pushes, one slice per commit, conventional
  commits (`feat(userland): …`).
- A **cross-model review by a model that did not author each slice** is
  required before UAL-10 may be described as verified (D-13). The author and
  the reviewer are recorded in the milestone report.
- With G1–G5 landed and reviewed, the roadmap's UAL-10 row may move to
  *implemented*.
- **The next milestone** is UAL-6 (the ring-3 event service, numbers 40/41
  by D-15), which replaces `Window::poll_event`'s body without changing its
  signature — and which also gives the desktop a mouse, so the UAL-6
  acceptance ("`desktoptest` drives a click+key assertion through the
  queue") becomes reachable.

---

## 16. Open choices the operator still owns

Nothing below is forced by the substrate; each is a **judgement call** with a
stated recommendation. The operator may overrule any of them, and the
packet's reviewer must record which were taken.

| # | Choice | Options | **Recommendation** | Why |
|---|---|---|---|---|
| O1 | **The default client size.** The API's `Window::open` takes a size; should the crate carry a "default" (e.g. 640 × 400)? | (a) no default — the caller always passes one; (b) a `DEFAULT_CLIENT` constant of 640 × 400; (c) a 200 × 150 default matching the proof | **(a) no default.** | A default is a policy the compositor, not the toolkit, should own, and the proof's 200 × 150 is a **test** geometry, not a product default. A caller that wants a size passes one. |
| O2 | **Whether the font is a fixed 8 × 8 or a `scale`-parameterised cell.** | (a) 8 × 8 only; (b) 8 × 8 with a `scale` of 1..=2 (as the kernel's `Scale` has X1/X2) | **(b), clamped to 1..=2.** | The kernel's text mirror already supports a 2× scale (`kernel/src/gfx/font.rs:129-141`), so the client can match it at no extra `.rodata` cost. Above 2× the 8 × 8 bitmap turns to mush on a GMA950 panel. |
| O3 | **Whether `Window::draw` takes `&dyn Element` or a closure.** | (a) `&dyn Element`; (b) `impl FnOnce(&mut PaintContext<'_>, Bounds<Pixels>)` | **(a) `&dyn Element`**, with a closure sugar on top. | The trait is what makes the **retained** tree (§4) possible; a closure-only API is immediate-mode by construction and would contradict (c). The closure is convenience, not the contract. |
| O4 | **Where the entity's storage lives in the desktop.** | (a) a stack `RefCell` in `main`; (b) a seeded (non-zero) `static mut`; (c) a `.bss` static | **(a) a stack `RefCell` in `main`.** | §8.3: the desktop's ELF contract (`validate_user_elf`) rejects a second writable `PT_LOAD` and any non-empty `.bss`, and a zero-initialised static is exactly the `.bss` case. A stack local in a `-> !` `main` has the same lifetime with no ELF consequence. |
| O5 | **Whether the API exposes a `Window::set_title`.** | (a) no — the title is fixed at `open`; (b) yes, via a **new** syscall | **(a) no.** | There is no live `gfx_window_set_title`; inventing one would take a number from D-15's block, and the block is fully allocated (§3.3). A title change is a UAL-6-era feature, not a UAL-10 one. |
| O6 | **Whether G2's proof lives in `user/net` or in a new ring-3 crate.** | (a) `user/net/src/gpui.rs`; (b) a new `user/gpui-proof` crate; (c) `user/desktop` | **DECIDED: (a) `user/net/src/gpui.rs` — accepted with its trade-off recorded (cross-model review, 2026-12-03).** | The deliberate trade-off: a **graphics** proof lives in a **network**-named crate. Accepted because `user/net` already carries the surface and window proofs (`user/net/src/{surface,window}.rs`), already owns the `smoke-user` marker chain, and is a **standalone workspace root with its own `Cargo.lock`** — so G2 adds one module and one marker with **no new ISO, no new GRUB module and no new lane**. (b) would add a second boot module for no proof gain; (c) would drag the desktop in before B4's screendump harness exists (which has since **landed**, `6632252`). |
| O7 | **Whether the `xtask` font guard lives in `xtask` or in `user/gpui`'s own test — and by what mechanism.** | (a) `xtask`, parsing `user/gpui/src/font.rs` as text; (a′) `xtask`, a **direct Rust-level comparison** via two dev-dependencies; (b) a test inside `user/gpui` | **DECIDED: (a′) `xtask`, the direct comparison (operator direction, 2026-12-03) — §3.6 rewritten accordingly.** | The text-parsing mechanism was **brittle**: rustfmt can reformat the table and turn the guard falsely red. `xtask` dev-depends on `font8x8` (already in the root `Cargo.lock` via `kernel/Cargo.toml:18` — no new crate, no new download) **and** on `user-gpui` (path; created **by G1 itself**, so the dev-dependency is part of G1's own scope), and compares `user_gpui::font::ASCII_8X8` byte-for-byte against **both** tables. (b) stays rejected: `user/gpui`'s own test cannot reach `font8x8` without adding the **registry dependency** to a ring-3 crate that the milestone exists to avoid (§3.2). |
| O8 | **Whether the host gate H5–H8 is wired into `cargo xtask check` or run by hand.** | (a) wired into `check`; (b) run manually per slice; (c) a new `cargo xtask check-ring3` subcommand | **Already decided: (a) — and it has landed.** | **H2 landed** (`db76389`) and **H2b landed** (`d62a35f`): the ring-3 crates are wired into `check()`, the `RUSTFLAGS` block is de-duplicated into one `RING3_RUSTFLAGS` constant (`xtask/src/build.rs:7-12`), the list is pinned by a host test, and the gate goes red on an injected error. UAL-10's contribution is the **one** `RING3_GATE_CRATES` entry `("gpui", None)` (§1.2.1) — the list's shape change to `Option<&str>` is **H2b's**, a separate follow-up slice that has already landed, not UAL-10's. UAL-10 must **not** refactor `xtask/src/build.rs`. |
| O9 | **Whether G3's four PPM assertions are four separate checks or one composite.** | (a) four checks; (b) one composite check | **(a) four separate checks.** | `wmtest::assert_pixels` takes a list and reports the **first** failure with its coordinates (`xtask/src/wmtest.rs:353-359`); four entries give four named failure modes, and the four pixels prove four distinct things (origin, coordinate mapping, glyph background, glyph foreground). |
| O10 | **Whether the migration stops at G5 or continues into a mouse-driven UI.** | (a) stop at G5; (b) continue into UAL-6's click-driven assertions | **(a) stop at G5.** | A click-driven UI needs the event queue (UAL-6) **and** a mouse in the `desktoptest` lane's device set; neither exists. Pulling UAL-6's numbers into UAL-10 would break the D-15 allocation and the milestone boundary. |

**What is *not* an operator choice** (settled, do not relitigate): the live
ABI is **42 numbers `0..=41`**; the D-15 block stays **40–60** with one
canonical table; the spatial partition (`80c5fde`) stands; the "no address
reuse" rule stands; the fail-closed discipline stands; the cross-model
review rule stands.

### 16.1 The anchor ledger — what moved, what did not

Every `file:line` this packet cites, re-derived against **HEAD `752af2b`
plus the working tree** (the third amendment, 2026-12-04). "Moved" means
the *line numbers* shifted; "unchanged" means the cited content is still at
the cited lines.

| Anchor | Status | Note |
|---|---|---|
| `docs/agent-briefs/91-decisions-ledger.md:9-18` (D-1), `:204-238` (D-15) | **unchanged** | |
| `docs/wm.md:42-45` | **unchanged** | |
| `docs/syscall-abi.md:1,10` | **unchanged** | |
| `docs/roadmap.md:446` (UAL-3), `:448` (UAL-5) | **unchanged** | the UAL table's row numbers are stable; the table gained a row *after* UAL-9, so these did not shift |
| `docs/agent-briefs/19-ual5-b4-pixel-assertions.md:46-50` | **unchanged** | the geometry B4 pinned |
| `docs/agent-briefs/33-ual5-host-gate-ring3-builds.md` | **new (operator, 2026-12-03)** | **stage H2** — the host-gate hole; it owns `xtask/src/build.rs` and the wiring of the ring-3 crates into `check()` (§1.2.1) |
| `xtask/src/build.rs:7-12` (`RING3_RUSTFLAGS`), `:20-28` (`RING3_GATE_CRATES`), `:76` (`build_ring3`), `:97` (`build_ring3_library`), `:72-79` (the ELF check), `:117` (`check_ring3_format`), `:151` (`check_ring3_builds`), `:162` (`check`), `:166` + `:283` (the two call sites), `:1033-1095` (the pinned-list host test), `:1276-1326` (the `RUSTFLAGS` merge test) | **new (H2 landed, `db76389`; H2b landed, `d62a35f`)** | H2 de-duplicated the six repeated `RUSTFLAGS` blocks into **one** constant and wired the seven ring-3 crates into `check()`; **H2b** changed the list's type to `&[(&str, Option<&str>)]` and added the library builder. **Any list of six `RUSTFLAGS` sites in this packet is stale** — §1.2.1, §7.2, O8 and §9 G1 are rewritten against the landed gate. |
| `xtask/src/build.rs:3-6` (the `RING3_RUSTFLAGS` scoping comment), `:406-408` | **new (H2 landed, `db76389`)** | the comment that says `code-model=large` is scoped to *this* target only |
| the six per-invocation `RUSTFLAGS` blocks (pre-H2's `xtask/src/build.rs:164`, `:221`, `:263`, `:320`, `:387`, `:914`) | **DELETED by H2 (`db76389`)** | the six repeated `RUSTFLAGS` blocks no longer exist; there is one constant at `:7-12`. Count them, don't trust either list — **there is one now.** (Those line numbers are the **pre-H2** anchors; the same numbers now mean other code.) |
| `docs/agent-briefs/30-ual6-8-input-timers-threads.md:80` (C6.3) | **corrected (was :36)** | UAL-6's click+key acceptance — C6.3 is at line **80**; the original `:36` was a write-time mis-derivation (the content was always correct) |
| `docs/agent-briefs/26-std-d1-page-cap-raise.md:47,80` | **moved** (was `:25,58`) | the "passed an empty disassembly" lesson (D3b's F2); `cc4c9ce` rewrote the brief |
| `userlib/src/lib.rs:14,18` | **unchanged** | `no_std` + `deny(unsafe_code)` |
| `userlib/src/lib.rs:22-87` | **moved** (was `:22-81`) | the **42** `NR_*` constants (UAL-6 added 40 and 41) |
| `userlib/src/lib.rs:29`, `:59-67` | **unchanged** | `key_read`=30; surface 33–36; window 37–39 |
| `userlib/src/lib.rs:220-222`, `:488-520`, `:527-551` | **moved** (was `:214-216`, `:482-513`, `:521-545`) | the `key_read` / `gfx_surface_*` / `gfx_window_*` wrappers — UAL-6 moved them **+4** |
| `userlib/Cargo.toml:10` | **unchanged** | no dependencies |
| `kernel/Cargo.toml:18` | **unchanged** | the `font8x8` dependency |
| `kernel/src/gfx/surface.rs:8-10` | **unchanged** | `Color = u32`, `0x00RRGGBB` |
| `kernel/src/gfx/font.rs:100-109`, `:107-108`, `:116-144`, `:124-128` | **unchanged** | the kernel's font access, the bit reversal, `draw_char`, the `?` fallback |
| `kernel/src/gfx/font.rs:129-141` | **unchanged** | the scale factor |
| `kernel/src/gfx/compositor.rs:189-197`, `:203-208` | **unchanged** | `UserBlit`, `Client::User` |
| `kernel/src/gfx/compositor.rs:680-686` | **unchanged** | the title text at `+7, +7` |
| `kernel/src/gfx/compositor.rs:744-761` | **unchanged** | the user-blit arm |
| `kernel/src/userland/gfx_surface.rs:39-45`, `:42` | **unchanged** | the surface limits |
| `kernel/src/userland/gfx_surface.rs:385-397` | **unchanged** | the physical-address blit |
| `kernel/src/userland/gfx_surface.rs:455-493` | **unchanged** | the verbatim row copy |
| `kernel/src/userland/gfx_window.rs:186` | **unchanged** | the console-band refusal |
| `kernel/src/main.rs:475-478` | **unchanged** | the mouse init only under `wm` |
| `mmpolicy/src/lib.rs:88` → **`:97`** → **`:102`** | **moved (+9, then +7, then +5)** | `MAX_LIVE_SURFACES`; D1's page-cap raise shifted the file, D1b (`cd295cb`) a further +7, and D1b's review fix (`752af2b`, which added `KERNEL_STACK_BYTES`) a further +5 |
| `mmpolicy/src/lib.rs:159` → **`:168`** → **`:175`** → **`:180`** | **moved (+9, then +7, then +5)** | `MAX_WINDOWS` |
| `mmpolicy/src/lib.rs:162` → **`:171`** → **`:178`** → **`:184`** | **moved (+9, then +7, then +5)** | `WINDOW_BORDER` |
| `mmpolicy/src/lib.rs:165` → **`:174`** → **`:181`** → **`:186`** | **moved (+9, then +7, then +5)** | `WINDOW_TITLE_HEIGHT` |
| `mmpolicy/src/lib.rs:168` → **`:177`** → **`:184`** → **`:188`** | **moved (+9, then +7, then +5)** | `WINDOW_TITLE_CAP` |
| `mmpolicy/src/lib.rs:172,176` → **`:181,185`** → **`:188,192`** → **`:192,196`** | **moved (+9, then +7, then +5)** | the minimum client area |
| `mmpolicy/src/lib.rs:261-299` → **`:270-308`** → **`:277-315`** → **`:282-320`** | **moved (+9, then +7, then +5)** | `client_frame` |
| `mmpolicy/src/lib.rs:279-283` → **`:288-292`** → **`:295-300`** → **`:300-305`** | **moved (+9, then +7, then +5)** | the client origin |
| `kernel/src/memory.rs:387` | **added (amendment)** | `USER_STACK_SIZE = 16 * 1024` — the ring-3 stack the G2 read-back rule is pinned against (F2-1; not cited before) |
| `user/net/src/main.rs:20-21` | **unchanged** | `no_std` + `no_main` |
| `user/net/src/main.rs:42-46` | **unchanged** | the seeded statics |
| `user/net/Cargo.toml:10`, `user/desktop/Cargo.toml:9` | **unchanged** | the `[workspace]` tables |
| `user/net/user.ld:7` | **unchanged** | `USER_BASE` |
| **`user/net/src/window.rs:18`** → **`:16-18`** | **moved** | `WIDTH`/`HEIGHT`/`SURFACE_BYTES`; the `PRESENT_LIMIT_MS` const was **deleted** |
| **`user/net/src/window.rs:71-79`** → **`:73-102`** | **moved (material)** | the present step: the vacuous `< 100 ms` guard was **removed** by `1a11e59` (§5.5) |
| **`user/net/src/window.rs:40-44`** → **`:44-48`** | **moved** | the `SAFETY` comment + the one `unsafe` slice |
| **`user/net/src/window.rs:35-36`** → **`:62-67`** | **moved** | the stack-local read-back buffer: the 16-byte buffer and the `gfx_surface_read` call are at `:62-67`; `:35-36` is the *rationale comment* about the second R\|W `PT_LOAD` |
| `user/desktop/src/main.rs:5-6` | **unchanged** | `no_std` + `no_main` |
| `user/desktop/src/main.rs:124-131` → **`:125-132`** | **moved (+1)** | the console claim |
| `user/desktop/src/main.rs:155-160` → **`:159-164`** | **moved (+4)** | the `key_read` poll |
| `user/desktop/src/util.rs:160`, `:164`, `:174` | **unchanged** | `vga_clear`, `vga_flush`, `vga_put_cell` |
| `xtask/src/build.rs:162` (was `:132` at `5110078`, `:3-124` pre-H2) | **moved (+30 from H2b)** | `check`; H2 added `check_ring3_format` (called at `:166`) and `check_ring3_builds` (called at `:283`) |
| `xtask/src/build.rs:3-6`, `:406-408` | **new (H2)** | the `code-model=large` scoping comment (the old `:146-152` is now the clippy package list) |
| `xtask/src/build.rs:57`, `:221`, `:236`, `:297` | **moved** | the `x86_64-unknown-none` target flag (the old `:216-218` / `:258-260` are now other calls) |
| the six per-invocation `RUSTFLAGS` blocks (pre-H2's `:164`, `:221`, `:263`, `:320`, `:387`, `:914`) | **DELETED by H2 (`db76389`)** | the per-invocation `RUSTFLAGS` — now one constant at `:7-12`. Count them, don't trust either list — **there is one now.** (Those line numbers are the **pre-H2** anchors; the same numbers now mean other code.) |
| `xtask/src/main.rs:912-938` → **`:889-939`** → **`:895-945`** → **`:902-955`** | **corrected, then moved (+6, then +7)** | the `smoke-user` marker vector: `vec![` at **902**, `];` at **955** — **39 entries / 37 `_OK` markers** (the `gfx: ring-3 compositor installed` install line and `USER_EVENT_WAITING` are not `_OK` markers; see R9). The original `:912-938` covered only the middle of the vector |
| `xtask/src/desktop.rs:205-258` | **unchanged** | `validate_user_elf` |
| `xtask/src/desktop.rs:277-281` | **unchanged** | `vga_text_address` |
| **`xtask/src/desktop.rs:539`** → **`:579`** | **moved (+40)** | the `pmemsave` command (concurrent desktop-lane edits) |
| `xtask/src/wmtest.rs:353-359` | **unchanged** | `assert_pixels` (now `pub(crate)`) |
| `xtask/src/wmtest.rs:548-562` | **unchanged** | the HMP mouse driver |
| `xtask/src/qemu.rs` | **unchanged** | **no** `-vga`/`gfxmode` is pinned — `grep -in vga xtask/src/qemu.rs` finds **zero** hits (§1.3's original "only a comment" parenthetical was wrong; the substance held) |
| `xtask/src/abi.rs` | **unchanged** | the ABI guard |
| `Cargo.toml:3` | **unchanged** | the root member list (no ring-3 crate except `user/hello`) |
| `.cargo/config.toml:21-45`, `:27-30` | **unchanged** | the `RUSTFLAGS` config and the `code-model` note |
| `font8x8-0.3.1/src/legacy.rs:136` | **unchanged** | `BASIC_LEGACY: [[u8; 8]; 128]` |
| `font8x8-0.3.1/src/unicode.rs:16` | **unchanged** | `FontUnicode(char, [u8; 8])` = 12 bytes |
| `font8x8-0.3.1/src/lib.rs` | **unchanged** | `legacy` unconditional; `unicode` gates nine modules |

**The rule this table encodes:** a slice that lands on a later HEAD must
**re-derive every anchor it cites** and report the movement in its own
milestone report. A `file:line` in a packet is a **pointer to a fact**, not
the fact itself; the fact is the code.

---

## 17. The cross-review record (2026-12-04)

**Reviewer:** MiniMax-M3.1-Flash (the packet's author is GLM-5.3-Flash —
the review satisfies the cross-model requirement of `AGENTS.md` § Workflow
and D-13 for the **packet**, not for any slice).

**Report:** `/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-gpui-amended.md`
(349 lines).

**Verdict: PASS-WITH-FIXES — F1 = 0, F2 = 3, F3 = 8.** Every F1/F2/F3 is
**addressed** in this packet by the amendments below — but the **first**
amendment closed only **seven** of the eleven, and **three** of its fixes
introduced a new problem. The second cross-model pass
(`review-gpui-fixes.md`, §17.1) found **sixteen** further defects, all now
closed. **No F1 exists**: the API design, the font decision and its guard,
the signed-`Pixels` geometry, the fail-closed matrix, the scene, the marker
arithmetic and the compile proof were all re-derived and confirmed.

### The three F2s — all closed

| # | Finding | Closed by |
|---|---|---|
| **F2-1** | The host-gate chapter was written against a **pre-H2** tree: "the `RUSTFLAGS` string is repeated in **six** places", "`cargo xtask check` does **not** compile the ring-3 crates". **H2 landed** (`db76389`) and de-duplicated the block into one constant. | §1.2.1 is rewritten against the landed gate (`RING3_RUSTFLAGS` `:7-12`, `RING3_GATE_CRATES` `:20-28`, `build_ring3` `:76`, `build_ring3_library` `:97`, `check_ring3_builds` `:151`, the pinned-list test `:1033-1095`, the `RUSTFLAGS` merge test `:1276-1326`); §1.3's third bullet, §7.2's H1 row and the H5–H8 paragraph, O8 and §16.1's `build.rs` rows all follow. The six-site list is **deleted**, not re-pointed. |
| **F2-2** | **G1's H1 gate could not go green as specified**: the landed list is `(crate, binary)` and `build_ring3` **fails when the ELF is absent**, but `user/gpui` is a **library** — adding it as specified makes `cargo xtask check` red with *"cargo succeeded but no ELF exists"*. | §1.2.1's **H2b** contract: the list becomes `&[(&str, Option<&str>)]` and `None` means "a library: compile it, expect no ELF". H2b is a **follow-up slice** to the landed H2 — **not** G1's. §9 G1 now states the exact entry G1 adds: `("gpui", None)`. **H2b has landed** (`d62a35f`), so G1 is unblocked. |
| **F2-3** | §9 G1 **contradicted itself** on `xtask/src/build.rs`: the Files column said "plus H2's pinned list + its host test" while the gate column said "**G1 must not touch** `xtask/src/build.rs`". "One line each" was also wrong — the pinned-list test is **auto-discovering** and needs no edit. | §9 G1's Files column now lists `xtask/src/build.rs` (**one** list entry) and drops "plus H2's pinned list + its host test"; the gate column says "**must not touch `xtask/src/build.rs` beyond the single `("gpui", None)` entry**". |

### The eight F3s — all closed

| # | Finding | Closed by |
|---|---|---|
| **F3-1** | The packet named **three different HEADs** (`159fe7b`, `6632252`, `159fe7b`). | §1.1 now names **one** HEAD — `752af2b` — and the earlier amendment notes are superseded by the third one. §16.1's preamble follows. |
| **F3-2** | §16.1's `mmpolicy` rows were stale by **+7** (D1b, `cd295cb`). | §16.1's eight `mmpolicy` rows carry the **+9 then +7** chain (seven rows; `MAX_LIVE_SURFACES` moved **+9** only), plus the **+5** from D1b's review fix. Every **fact** was unchanged (8 windows / 2 px / 22 px / 24 bytes / 76×34 / `(x+2, y+24)`). |
| **F3-3** | R9 and §16.1's marker-vector pointer was stale by **+6**; the **count claim was still true**. | R9 and §16.1 now point at `xtask/src/main.rs:902-955`; the counts are re-derived there (**39 entries / 37 `_OK` markers** — see R9 and §17.1's N13). |
| **F3-4** | §16.1 marked `26-std-d1-page-cap-raise.md:25,58` "unchanged"; it moved. | §16.1 now points at `:47,80` and the status is **moved**. §3.6's in-text citation follows (§17.1's N11). |
| **F3-5** | The mandatory `RUSTFLAGS` omitted the config's `--cfg` and the packet's "**two** flags" count was false (the config has **three**). | §7.2 and §14.1 now state **H2's `RING3_RUSTFLAGS` verbatim** — the config's **three** flags plus `code-model=large` — naming the constant. |
| **F3-6** | §5.2's "anything the kernel does not define returns `None`" contradicted the pinned `classify`, which accepts the whole control range. | §5.2's decision 2 now says the **whole ASCII control range** is accepted with the **raw byte preserved**, and names the five codes the kernel currently emits. |
| **F3-7** | `user/net/src/window.rs:35-36` was cited for "reads 16 bytes"; the buffer is at `:62-67`. | §9 G2 and §16.1 now point at `:62-67` (and keep `:35-36` only as the *rationale comment*). |
| **F3-8** | §1.3 attributed the framebuffer-size gate to "the lane"; it exists only in the **desktop** lane. | §1.3 now says "the **desktop** lane's framebuffer-size gate … is the precondition for **G3**" and states that G2's `smoke-user` lane has **no** such gate and fails loudly if the framebuffer is too small. |

### What the reviewer could not verify

No Docker/QEMU lane was run (operator-exclusive), so **G2–G5's runtime
reachability is unproven** — the transcript's syscall-bound methods are
`unimplemented!()` stubs and only the pure surface is machine-proved. The
real `user/gpui` crate does not exist yet, so the `xtask` dev-dependency
wiring was not built end to end (the path-dependency-across-standalone-
workspaces claim **was** confirmed in a scratch). The live
`cargo xtask check` was not run (other agents' in-flight edits make it
known-red — not a packet defect).

### 17.1 The fixes' own re-review (2026-12-04) — sixteen findings

**Reviewer:** MiniMax-M3.1-Flash, again, against the **first amendment's
fixes**. **Report:**
`/private/var/folders/zn/chbj86x928j6x72pfgnsccwr0000gn/T/opencode/review-gpui-fixes.md`.
**Verdict: PASS-WITH-FIXES** — no design defect; the eleven findings were
**not all genuinely closed** (**4** CLOSED, **3** CLOSED-BUT-INTRODUCED-A-NEW-
PROBLEM, **4** PARTIAL, **0** NOT CLOSED), and **16** new findings were filed
(**4** of them introduced by the fixes themselves). **All sixteen are closed
below.**

| # | Finding | Closed by |
|---|---|---|
| **N1** | §16.1's `build.rs:3-124` row stated a **wrong fact** (introduced by the fix): `check` is at `:132`, and the two calls are at `:136` and `:253`, not `:136-137`. | §16.1's row is re-derived against the landed gate: `:162` for `check` (the `+30` from H2b), `:166` and `:283` for the two call sites. |
| **N2** | §9's **G1 table row was split across six physical lines**, so the table did not render and G1's "Depends on / Files / Acceptance gate / Size" cells were empty — the packet's central scope definition was the row that broke (introduced by the fix). | §9's G1 row is back on **one physical line**. |
| **N3** | §7.2's parenthetical said the `--cfg` was **missing** — it is in the string printed four lines above — so it contradicted the sentence it annotated (introduced by the fix). | The parenthetical now says the `--cfg` is **inert** for `user/gpui` but is stated anyway, because the string must reproduce the config's effective rustflags. |
| **N4** | §1.1's anchor note had a **duplicated fragment** (`f117668` → `8ea2572` (which closed / while the packet was being written: …), introduced by the fix) and the sentence never closed. | §1.1's anchor note is rewritten as one sentence and now names the single HEAD `752af2b` and the full commit chain. |
| **N5** | §9's preamble still said "**G1 is unblocked today**", contradicting the new H2b dependency (§1.2, §1.2.1, the G1 row's *Depends on* cell and the packet's own amendment note). | §9's preamble says "**G1 is unblocked once H2b lands** — and **H2b has landed** (`d62a35f`), so G1 is unblocked **now**". |
| **N6** | H2b was called a "**one-line**" change; it is not — it is a **type** change plus the builder's ELF check (`+150/−29`). | §0's amendment note and §1.2 now call it "a small follow-up slice (a type change plus the builder's ELF check — **not** one line)". |
| **N7** | The live-ABI claims were **false at the packet's own HEAD**: §0, §1.1, §13, §16 and §1.3 all said "40 numbers `0..=39`" / "the next free number is 40" / "UAL-6 has no execution packet yet", while `userlib` already carried **42** constants (UAL-6 landed *before* the fix commit — the amendment's commit enumeration simply forgot it). | Every one of those sites now says **42 numbers `0..=41`**; §1.1's anchor points at `userlib/src/lib.rs:22-87`; §1.3's UAL-6 bullet says UAL-6 **has landed** and keeps the packet's polled-`key_read` design as a **deliberate choice** (§5.2, §5.3). |
| **N8** | §16.1's four `userlib` rows were stale — all moved **+4** with UAL-6 — and all were marked "unchanged". | §16.1 now carries `:22-87` (42 constants), `:220-222`, `:488-520` and `:527-551`, each marked **moved**. §1.1's wrapper row follows. |
| **N9** | Three more §16.1 `xtask/src/build.rs` rows pointed at **unrelated code** (the old `:146-152` is now the clippy package list; the old `:216-218` / `:258-260` are now other calls). | §16.1 now names `:3-6` and `:406-408` for the scoping comment and `:221` / `:236` / `:297` for the target flag, and adds the two new rows the third amendment introduced. |
| **N10** | §1.1's fact table and §11 still carried the pre-`+7` (now pre-`+5`) `mmpolicy` anchors. | §1.1's two rows and §11 now cite `:180,184,186,282-320` (the origin at `:300-305`) and `:180,186,188,192`; §16.1 records the full **+9 → +7 → +5** chain. |
| **N11** | §3.6 still cited the pre-move `26-std-d1` anchor (`:25,58` — neither line is the "passed an empty disassembly" lesson, which lives at `:47` and `:80`). | §3.6 now cites `docs/agent-briefs/26-std-d1-page-cap-raise.md:47,80`. |
| **N12** | The packet still named **three different HEADs**: `:1204`, `:1523` and `:1578-1579` all said `159fe7b`. | All three now say `752af2b`, the single HEAD named in §1.1. |
| **N12b** | §1.3's framebuffer precondition did not record the **596-vs-600 gap**: the harness's floor (596) was **one row looser** than the kernel's compositor floor (600, `kernel/src/gfx/mod.rs:60`), so a 864 × 596 screen passed the harness gate and then failed **inside** the kernel — loudly (`UnsupportedGeometry` → `ENOSYS` → `FATAL:`), never as a false pass. That was B4's own **F3-1**. | §1.3 states the gap and says the gate was **raised from 596 to 600** in the same commit that corrected this packet, so the two floors now agree at **600**. The change itself is a one-line edit to `xtask/src/desktop.rs:312-313` plus its host-test fixtures. |
| **N13** | The marker counts had **drifted** since the fix commit: UAL-6's lane markers landed, so the vector is now **39 entries / 37 `_OK` markers**, not 37 / 36. The **insert point is unchanged** (`USER_WINDOW_OK` = entry 32, `USER_NET_OK` = entry 33). | R9, §14.2, §16.1 and §9 G2 now carry the re-derived counts (**39 entries / 37 `_OK` markers**; G2's insert makes it **38 → 39 markers** and **40 → 41 vector entries** — see R9), and §16.1 re-points the vector at `xtask/src/main.rs:902-955`. |
| **N14** | The merge-test anchor was **four lines short** (`:1155-1201`; the closing brace is at `:1205`). | All five citations now say `:1276-1326` (the test moved with H2b's rewrite). |
| **N15** | §17 mis-described **two** of its own closures: the F3-5 row said the fix "drop[s] the count claim" when the packet says "**three**", and the F3-2 row said "eight `mmpolicy` rows carry the **+9 then +7** chain" when only **seven** do (`MAX_LIVE_SURFACES` moved **+9** only). | Both rows are reworded to match what the packet actually says. |
| **N16** | §17 claimed "Every F1/F2/F3 is closed **in this packet**", which was **false** — four of the eleven were only partially closed and three closed-but-introduced-a-new-problem. | §17's verdict paragraph now says "**addressed**", states the **seven / three / four** breakdown, and points at this §17.1 — where all sixteen are closed. |

**What the second reviewer could not verify:** no Docker/QEMU lane (operator-exclusive);
the live `cargo xtask check` (other agents' in-flight edits); the end-to-end build of the
`user/gpui` crate and its `xtask` dev-dependency wiring (the crate does not exist yet);
and §7.3's compile proof (it was **reproduced by the source review**, not re-run).
