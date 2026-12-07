# Kernel window manager (`wm` boot mode)

Status: **implemented in `no_std` Rust; cross-target lint/build and pure host
unit tests only**. This document does not claim that the WM has booted in QEMU,
Bochs, or on the MacBook. Runtime validation belongs to the central QEMU owner;
the staging and test sequence is specified below.

The WM is a new kernel-owned proof mode. It does not replace the VGA/RAM text
console, its pixel mirror, the ring-3 `user/desktop`, the installer, or any
existing boot marker chain.

## GPUI compatibility

**This native compositor is not GPUI-compatible and does not implement a GPUI
API.** It does not depend on or re-export the `gpui` crate. It is only a
possible low-level backend foundation for future work.

Actual upstream [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui)
0.2.2 requires `std`, async/runtime services, text and platform services, and a
`gpui_platform` backend. Its Linux path targets Wayland or X11 and renders via
wgpu with Vulkan or OpenGL. wgpu's OpenGL backend requires OpenGL 3.3 or newer.
The MacBook2,1's GMA950 provides OpenGL 2.1 and no Vulkan, so upstream GPUI's
existing rendering backends cannot run on this target even before considering
the kernel's missing `std`, async, text, windowing/platform integration, and
`gpui_platform` implementation. Claiming otherwise or putting a GPUI-shaped
facade over this compositor would be dishonest.

Two realistic routes remain, neither implemented here:

1. **Actual GPUI on a modern GPU:** port GPUI to reemplazo only alongside the
   required `std`/async/text/platform services and a real custom
   `gpui_platform` backend, on hardware with Vulkan or OpenGL 3.3+ through a
   supported wgpu path. The native surfaces/compositor here can inform that
   backend design, but this is a substantial platform project, not a font or
   shim port, and it is not a goal for the GMA950.
2. **Actual GPUI hosted elsewhere:** run unmodified upstream GPUI applications
   on Debian/modern hardware and let reemplazo act as a display/client through
   an explicitly designed remote-display protocol. That keeps GPUI execution
   on a supported runtime/GPU; the protocol, server, input bridge, and security
   model would all need separate design and implementation.

If a GPUI-inspired API subset is ever proposed, it must be labeled **not
upstream-compatible** and must not be presented as able to run upstream GPUI
applications. This change deliberately stays with the bounded `no_std` native
stack rather than attempting a full GPUI port that the target cannot support.

## Layers and ownership

```text
Multiboot2 / GRUB i386-pc / VBE direct-RGB 32 bpp
                       |
                       v
       kernel/src/fb.rs (the existing validated driver)
       Fb -> Framebuffer + FramebufferInfo
       volatile checked pixel/row I/O, byte pitch
                       |
                       v
       kernel/src/gfx/surface.rs
       Surface<'a> over one static RAM back buffer
       Rect clipping, pixels, fills, outlines, H/V runs
                       |
                       v
       kernel/src/gfx/font.rs + psf.rs
       font8x8 built-in font / validated PSF v2
       opaque fg+bg glyphs, Scale::X1 / Scale::X2
                       |
                       v
 kernel/src/mouse.rs       kernel/src/keyboard.rs
 i8042 AUX packets         existing set-1 + USB HID keys
          \                    /
           v                  v
        kernel/src/gfx/input.rs
        Event::{Mouse, Key}; EventQueue (64 entries)
                       |
                       v
       kernel/src/gfx/compositor.rs
       Window[8], bottom-to-top order, focus, drag,
       terminal client, background, cursor drawn last
                       |
                       v
       kernel/src/gfx/wm.rs
       full-frame MMIO readback -> WM_OK -> bounded input loop
```

`fb.rs` remains the only VBE/framebuffer driver. `wm` does not set a mode, parse
a second framebuffer tag, use UEFI/Limine, or access an unvalidated physical
address.

## Key types

- `fb::FramebufferInfo { width, height, pitch, format }`: dimensions in pixels,
  pitch in **bytes**, and `PixelFormat::DirectRgb32` for the existing
  `0x00RRGGBB` little-endian-u32 convention.
- `fb::Framebuffer`: a bounded volatile view of the already validated `Fb`.
  `write_pixel`, `read_pixel`, `write_row`, and `read_row` check X/Y and clip
  row length. No MMIO reference or raw pointer escapes the driver.
- `gfx::surface::Surface<'a>`: a borrowed `&mut [u32]`, visible width/height,
  and stride in pixels. `Rect` uses signed origins and unsigned extents; all
  intersection arithmetic uses `i64` before conversion to indices.
- `gfx::psf::PsfFont<'a>`: a borrowed validated PSF v2 image. The accepted
  subset is 8 pixels wide, 1–32 rows, 128–512 glyphs, header 32–64 bytes
  (the PSF v2 base header is 32), one byte per glyph row, and known flags only.
  At least 128 glyphs guarantees direct ASCII slots 0–127. Truncated glyph data,
  bad magic/version, inconsistent glyph size, unsupported dimensions, and
  arithmetic overflow are refused. A trailing Unicode table is allowed but not
  walked; non-ASCII rendering substitutes `?`.
- `mouse::MouseEvent`: one actual complete three-byte report, containing signed
  relative `dx`/screen-down `dy`, left/right/middle state, and an overflow bit.
  Overflow suppresses both deltas but retains real button state.
- `gfx::input::Event`: `Key(keyboard::Key)` or `Mouse(MouseEvent)`. The FIFO
  holds 64 events and refuses new events when full; it never overwrites an
  unseen transition.
- `gfx::compositor::Window`: inline bounded title, outer `Rect`, and a `Client`.
  The terminal client owns 14 rows × 56 columns of real editable text. Window
  slots are stable; a separate eight-entry order array controls Z order.
- `gfx::compositor::Compositor`: owns the `Framebuffer` and unique
  `Surface<'static>`, windows, order/focus/drag state, absolute cursor, button
  state, and dirty flag.

## Memory and loop budgets

| Resource | Bound |
| --- | ---: |
| RAM back buffer | 1280 × 800 × 4 = **4,096,000 bytes**, one BSS allocation |
| Back-buffer ownership | one successful acquisition per boot |
| WM-visible geometry | 800×600 through 1280×800 (other FB modes keep existing text mirror only) |
| Windows | 8 |
| Window title | 24 ASCII bytes |
| Unified input FIFO | 64 events |
| Complete mouse-packet FIFO | 16 reports |
| AUX bytes drained per poll | 12 |
| Every i8042 wait | 100,000 polls |
| Text draw call | 128 codepoints |
| Initial readback | exactly visible width × height pixels |
| Interactive loop | 60,000 ms idle, 24,000 outer polls maximum, or real Escape |
| Frame rate cap | one full flush per 33 ms when dirty |

The back buffer is not heap allocated. Its BSS extent is included in the
linker-defined kernel range reserved from the frame allocator. A
`BACK_BUFFER_TAKEN` atomic grants unique ownership before a mutable slice is
made. The mouse state uses `static mut` only under the single-core polled
contract: IRQ12 is masked, no ISR accesses it, and keyboard/mouse forwarding
runs on the same call stack. These are the same reasons the existing keyboard
decoder has one consumer.

## PS/2 AUX behavior

Initialization enables AUX (`0xA8`), reads/modifies/writes the controller
configuration without changing keyboard translation/enable bits, leaves IRQ12
disabled, then sends mouse `SET_DEFAULTS (0xF6)` and `ENABLE_REPORTING (0xF4)`.
Every ACK wait is bounded. No controller reset command is sent.

The packet decoder requires bit 3 in the first byte to recover sync, sign
extends the 9-bit X/Y values, reverses wire Y for screen coordinates, and
suppresses motion on X/Y overflow. A release in an overflow packet can still
end a drag. No pointer movement or button event is synthesized.

The keyboard's existing PS/2 poll now forwards a byte explicitly tagged AUX to
this decoder instead of dropping it. `mouse::poll` never consumes a non-AUX
byte. Before `mouse::init`, forwarding retains the old discard behavior, so
ordinary shell/desktop input is unchanged. USB HID **keyboards** still use the
existing path. USB HID pointer support is a separate later task; consequently
the MacBook's Apple USB trackpad is not yet a WM pointing device.

## Composition and presentation

Each dirty frame is completely rebuilt in RAM:

1. background and horizontal runs;
2. a small non-blank PSF `?` at 2× scale (exercises that parser/renderer path);
3. windows in bottom-to-top order, with borders, title bars, clients, and
   focused-title color;
4. the black/white software cursor, **last**.

Window titles draw through the scalable antialiased path (`AaFont` over the
compiled-in DejaVu Sans Latin-1 subset in `gfx/font.rs`; the 8×8 bitmap is the
loud `TITLE_FONT_FAIL` fallback) while terminal and note-client text stay on the
8×8 path whose exact glyph pixels `wmtest` reads. The title run starts
`theme::TITLE_TEXT_INSET` (8 px) into the bar, its line box is centered by
`theme::title_baseline`, and its ink stays below the bar's top three rows.
`wmtest`'s focus-color probes therefore sample the bar **background** (never
glyph ink), rows 0 and 8 included, and `xtask`'s visual pin re-runs the same
host-side rasterization to keep every probed title pixel ink-free.

The complete RAM frame is then flushed row by row. `Surface` excludes its
stride padding and `Framebuffer::write_row` applies the hardware byte pitch.
Rebuilding the whole scene overwrites every previous cursor pixel, so there is
no cursor ghost. Left click focuses/raises and title-bar drag moves a window;
right/middle click also focus/raise. Terminal characters come only from real
keyboard decoding. There is no close button, resize, or minimization.

Double buffering makes the *RAM scene* complete before presentation; it does
**not** make scanout atomic. With no VBE vertical-retrace wait, a display can
scan out part old frame and part new frame (tearing). A full 4 MiB-class copy
per dirty frame spends memory bandwidth but is simple and bounds every write.
Dirty rectangles exist (D-44): a scene present still marks full damage, while
**pointer motion alone takes the cursor-only path** — `present_cursor` saves
the scene under the 12×18 software cursor, restores it at the old position,
draws the cursor at the new one and flushes only those rows (D-53: a pointer
report at the trackpad's ~200 Hz used to re-render and full-flush ~8 MiB, which
kept the CPU out of its F1.5 park and ran the fan at full). It degrades to a
full present whenever anything else is pending, so a scene change is never
dropped. The remaining damage work is per-window blit rectangles (old∪new
dragged-window rects, newly exposed occluded regions). A second visible buffer
or swap chain would cost another ~4 MiB and still needs real vsync support to
eliminate tearing; neither is implemented.

## Exact current boot behavior

A Multiboot2 module whose **entire command line is `wm`** selects the mode. Its
payload bytes are ignored. The kernel initializes the existing keyboard and the
AUX mouse, disables only text-cell **pixel** mirroring, and constructs two
overlapping windows (an information client and a focused terminal client).
Independent RAM checkpoints first require the active/inactive title colors,
terminal-on-top overlap color, non-blank PSF glyph, background, and final cursor
pixel; a blank scene or reversed initial Z order cannot pass. `WM_OK` is then
printed only after the full visible hardware frame has been read back and every
pixel matches the RAM frame. Missing/unsupported framebuffer geometry,
back-buffer ownership failure, scene/flush failure, or any mismatch produces no
`WM_OK`.

After a real Escape, the idle deadline, or the poll budget, `gfx::wm::boot_proof`
returns to `kernel_main`. With a NIC, main enters the existing bare shell using
slirp's static address; the shell re-enables the text mirror and performs its
normal keyboard initialization. Without a NIC, main follows its existing halt
path. A proof failure also returns rather than parking inside the WM.

Without a `wm` module there is no mouse initialization, no back-buffer
acquisition, no WM marker, and no change to the normal network/application/
shell marker sequence. `reemplazo`, `reemplazo-desktop`, `demo`, and `shell`
remain separate modes. Combining unrelated mode flags is not a supported test
configuration.

## The Fase-1 tab shell: shell↔app protocol and key map

A Multiboot2 module whose **entire command line is `tabshell`** selects the
Fase-1 ring-3 tab shell (`user/tabshell`, D-40/D-44/D-48; lane
`cargo xtask tabshell`). This section is the durable contract the packet that
built it will not carry.

**Zones.** The shell owns the bar (`(0, 400, 1024×60)` outer frame, the one
rectangle valid on both the QEMU and the MacBook console bands) and the Home
tab; an app owns everything inside its content frame (`(0, 460, 1024×308)`).
Exactly **one content window exists at any moment** — never two, never a
floating window, no drag, no z-order dependence. Transitions are ordered
`hide → hidden-ack → show → shown-ack`; a 2 s ack timeout closes that tab with
`TABSHELL_TAB_WEDGED` instead of leaving an overlap.

**Lifecycle.** Open = `Spawn("/GIT.ELF", argv)` (the one image `Spawn`
resolves today) and a tab exists only after the child's `S` ack; close =
`Kill` followed by `waitpid` reaping code 0. A death with a nonzero code is a
crash: it closes **only** that tab, focuses its neighbour (or Home), and prints
`TABSHELL_SHELL_ALIVE`. The app list is the roles compiled into the staged
image (`app`, `crash`), a role is a singleton, and the hard cap is two app tabs
(the shell's bar + Home surfaces plus one per app fill the registry's four).

**Wire format (IPC 25/26, no dedicated focus syscall — D-48).** One-byte
opcodes; `E` and `k` carry one payload byte (≤ 2 bytes per message). The
inbox is a byte stream, so both sides parse incrementally and never mistake a
payload byte for an opcode.

| Direction | Message | Meaning |
|---|---|---|
| shell → app | `s` | show: create the window if hidden, present, ack `S` |
| shell → app | `h` | hide: destroy the window (keep the surface), ack `H` |
| shell → app | `k` + byte | a forwarded printable key |
| app → shell | `S` / `H` | the show / hide ack |
| app → shell | `E` + errno (i8) | startup refused before any window: `TABSHELL_OPEN_FAILED <errno>`, no tab, child exits 0 |
| app → shell | `k` + byte | the key was received (echo) → `TABSHELL_KEY_ROUTED <hh>` |

`TABSHELL_KEY_ROUTED` prints the byte in **lowercase hex** (`x` = `78`).

**Key map (keyboard-first, v1).** The shell is the only console reader; an app
that called `key_read` would be `EPERM`.

| Key | Home focused | App focused |
|---|---|---|
| Up / Down | move the launcher selection | — |
| Enter | open the selected app | — |
| Left / Right | previous / next tab | previous / next tab |
| Esc | — | focus Home (selector reset to row 0) |
| Delete | — | close the focused tab (`Kill`) |
| printable | ignored | forwarded as `k` + byte |

Mouse/AUX input is not read in v1 and the pointer does not move.
