//! ALLOC_P0 mapping policy — the pure rules behind the kernel's bounded
//! anonymous user-mapping allocator.
//!
//! The kernel side of ALLOC_P0 (`kernel/src/userland/mm.rs`) owns the
//! hardware: page-table walks, frame allocation, TLB invalidation, and the
//! exact-frame readback. Everything *else* — how a request is rounded, how
//! many pages or VMAs a process may hold, which mapping a `munmap` names, and
//! where the next mapping may start — is policy. That policy lives here so it
//! is machine-checkable on the host: the kernel crate is never built for the
//! host (`x86_64-unknown-none` only), so policy that stays inside the kernel
//! can only be proven by booting QEMU.
//!
//! # Scope (ALLOC_P0, deliberately small)
//!
//! - One process owns a fixed-capacity array of at most [`MAX_LIVE_VMAS`]
//!   mappings, at most [`MAX_LIVE_PAGES`] live pages in total, and at most
//!   [`MAX_PAGES_PER_MAPPING`] pages in any one mapping.
//! - A mapping's virtual address is chosen by the kernel, always *above* the
//!   previous mapping: addresses are never reused, not even after `munmap`.
//! - `munmap` names one whole mapping: the exact base and the originally
//!   requested length. Partial unmaps, splitting, hints, file mappings, and
//!   `mprotect` do not exist here.
//! - The allocation window is bounded by [`MAX_WINDOW_SPAN`] above the
//!   loader's highest mapping, and never reaches into the stack.
//! - Shared surfaces are the deliberate exception to the anonymous size and
//!   page caps: their VMAs share the slot list, but a separate surface-page
//!   counter enforces [`MAX_SURFACE_PAGES_PER_PROCESS`] without changing
//!   `live_pages` or the anonymous high-water mark.
//! - The shared-surface **handle ABI** is policy too: this crate owns its tag,
//!   index mask, generation bound, and fallible encode/decode arithmetic. A
//!   valid handle is always a positive `i64`, and an exhausted generation can
//!   never wrap onto a live handle from an earlier slot lifetime.
//! - UAL-5's window ids, generation retirement, frame geometry, console-band
//!   partition and title fit rule are pure policy as well. The compositor owns
//!   the windows and pixels; this crate pins the arithmetic without requiring a
//!   kernel boot. Its signed syscall-argument canonicalisation and mapped-surface
//!   layout checks live here for the same reason.
//!
//! # Design notes
//!
//! - `#![no_std]`, `#![forbid(unsafe_code)]`, zero dependencies: this crate
//!   is linked into the kernel and must not pull `std` or an allocator into
//!   ring 0.
//! - Every error is a numbered [`Errno`] whose value is exactly the kernel's
//!   `EINVAL`/`EFAULT`/`ENOMEM`; the kernel asserts that correspondence at
//!   compile time, so the syscall ABI cannot drift from this crate.
//! - All arithmetic that could overflow is checked. A user-supplied length or
//!   address never wraps, never panics, and never reaches the page tables.
//!
//! # Example
//!
//! ```
//! use mmpolicy::{MappingRequest, VmaSet, PAGE_SIZE};
//!
//! let mut vmas = VmaSet::new(0x0000_0080_0000_0000, 0x0000_0080_0010_0000);
//! let request = MappingRequest::new(PAGE_SIZE + 1).unwrap();
//! // One requested byte over a page still costs two whole pages.
//! assert_eq!(request.mapped_len(), 2 * PAGE_SIZE);
//! assert_eq!(request.pages(), 2);
//!
//! let plan = vmas.plan(request).unwrap();
//! vmas.reserve(plan).unwrap();
//! assert_eq!(vmas.next(), 0x0000_0080_0000_0000 + 2 * PAGE_SIZE);
//! ```

#![no_std]
#![forbid(unsafe_code)]

/// Page size in bytes. Must match the kernel's `FRAME_SIZE`; the kernel
/// asserts that equality at compile time.
pub const PAGE_SIZE: u64 = 4096;

/// Bytes in one process's ring-0 stack. Must match the kernel's
/// `KERNEL_STACK_SIZE`; the kernel asserts that equality at compile time so
/// host-side call-chain budgets use the real denominator.
pub const KERNEL_STACK_BYTES: usize = 16 * 1024;

/// Maximum number of simultaneously live mappings (VMAs) per process.
///
/// D1's bound is four measured loader/stack VMAs, two surface VMAs, and four
/// times the eight-mapping peak of the D4-shaped `std` allocation probe.
pub const MAX_LIVE_VMAS: usize = 38;

/// Maximum number of pages in one mapping.
///
/// This is deliberately smaller than [`MAX_LIVE_PAGES`]: `munmap` holds one
/// `releases` entry per page of the mapping on the 16 KiB kernel stack, so
/// the cap is bounded by that measured frame (96 entries = 3,072 B stays
/// under the 30 % stack gate; 128 would not). The process's total live-page
/// budget is larger because the loader charges many small extents, not one
/// mapping. `MAX_MAPPING_BYTES` is derived from this value.
pub const MAX_PAGES_PER_MAPPING: usize = 96;

/// Maximum number of live pages across all of a process's non-surface mappings.
///
/// D1's original arithmetic assumed a 12-page loader for the whole boot image.
/// The measured ring-3 desktop ELF (430,792 B) disproves that: its three
/// `PT_LOAD` extents are 40 + 11 + 47 = 98 pages, plus the four-page user
/// stack, plus two eight-page chat/editor workload working sets = 118. The
/// budget is therefore 128 pages, the smallest that admits the measured image
/// with headroom. Surface frames use the independent budget below and never
/// change this count.
pub const MAX_LIVE_PAGES: usize = 128;

/// Maximum number of *requested* bytes in one anonymous mapping.
pub const MAX_MAPPING_BYTES: u64 = MAX_PAGES_PER_MAPPING as u64 * PAGE_SIZE;

/// Maximum number of live surfaces owned by one process. The kernel registry
/// enforces this at creation, including a surface that has not been mapped yet.
pub const MAX_LIVE_SURFACES: usize = 2;

/// Maximum pages in one surface. This is exactly 1280 × 800 × 4 bytes, the
/// largest accepted pixel surface, rounded to whole frames.
pub const MAX_SURFACE_PAGES_PER_MAPPING: usize = 1000;

/// Maximum surface pages mapped by one process. Unlike [`MAX_LIVE_PAGES`],
/// this budget is charged only by [`VmaSet::insert_surface`]. It is a
/// full-screen surface plus [`MENU_SURFACE_PAGES`], so that the desktop's shell
/// can show a menu over the program that covers its window.
pub const MAX_SURFACE_PAGES_PER_PROCESS: usize = MAX_SURFACE_PAGES_PER_MAPPING + MENU_SURFACE_PAGES;

/// What a process may map beside a full-screen surface: 512 KiB, for example
/// 256 × 512 pixels.
pub const MENU_SURFACE_PAGES: usize = 128;

/// Maximum mapped bytes in one surface.
pub const MAX_SURFACE_MAPPING_BYTES: u64 = MAX_SURFACE_PAGES_PER_MAPPING as u64 * PAGE_SIZE;

/// Maximum cumulative byte span of the no-reuse surface band.
///
/// This is a churn limit, not a live-page limit: 4,096 pages = 16 MiB admits
/// four full-screen (1,000-page) surface lifetimes with 96 pages remaining.
/// Unmapping releases live pages but never rewinds this span.
pub const MAX_SURFACE_SPAN_BYTES: u64 = 4096 * PAGE_SIZE;

/// ABI version for the kernel↔userland boundary (D-56, packet 48).
///
/// Bumped only by a ratified ledger amendment (D-15's block rule). The
/// syscall numbers themselves stay 0..=41; this version gates
/// **fetched** payloads whose userland ELF was built from a different
/// checkout than the running kernel. The staged path (one checkout)
/// is consistent by construction and is enforced by `xtask/src/abi.rs`.
///
/// Pinned equal in `kernel/src/userland/mod.rs`, `userlib/src/lib.rs`,
/// and `docs/syscall-abi.md` by the host `abi` guard.
pub const ABI_VERSION: u32 = 1;

pub mod apps;
pub mod cable;
pub mod installer;
pub mod latency;
pub mod rgb;
pub mod setup;
pub mod teardown;
pub mod theme;
pub mod urepo;
pub mod ustar;

/// The two-bit shared-surface handle tag in bits 30..=31.
///
/// Volume-fd and socket handles carry only one of those bits and therefore
/// fail this full-tag check. The reverse is not true: a surface handle carries
/// both bits, so fs/net rely on their bounded table lookups for rejection.
/// Bits 32..=63 store the generation; usable generations leave bit 63 clear.
pub const SURFACE_HANDLE_TAG: u64 = 0xC000_0000;

/// The slot-index field of a shared-surface handle, in bits 0..=29.
pub const SURFACE_HANDLE_INDEX_MASK: u64 = 0x3FFF_FFFF;

/// Last generation that can be published as a positive `i64` handle.
///
/// Retiring this generation advances the slot to `0x8000_0000`, which is
/// permanently unusable rather than wrapping into an earlier slot lifetime.
pub const MAX_SURFACE_HANDLE_GENERATION: u32 = 0x7FFF_FFFF;

/// Can this generation be published in a positive shared-surface handle?
pub const fn surface_handle_generation_is_usable(generation: u32) -> bool {
    generation <= MAX_SURFACE_HANDLE_GENERATION
}

/// Encode a shared-surface slot index and generation.
///
/// Values above either field's usable bound are refused. Every successful
/// encoding is positive, so user space can always distinguish it from errno.
pub const fn surface_handle_encode(index: usize, generation: u32) -> Option<i64> {
    if index > SURFACE_HANDLE_INDEX_MASK as usize
        || !surface_handle_generation_is_usable(generation)
    {
        return None;
    }
    Some((SURFACE_HANDLE_TAG | ((generation as u64) << 32) | index as u64) as i64)
}

/// Decode a positive, tagged shared-surface handle into `(index, generation)`.
///
/// Zero, negative values, missing tag bits, and generations above the usable
/// cap are malformed and return `None`; registry ownership and staleness are
/// deliberately checked by the kernel after this pure arithmetic succeeds.
pub const fn surface_handle_decode(handle: i64) -> Option<(usize, u32)> {
    if handle <= 0 {
        return None;
    }
    let raw = handle as u64;
    if raw & SURFACE_HANDLE_TAG != SURFACE_HANDLE_TAG {
        return None;
    }
    let generation = (raw >> 32) as u32;
    if !surface_handle_generation_is_usable(generation) {
        return None;
    }
    Some(((raw & SURFACE_HANDLE_INDEX_MASK) as usize, generation))
}

// --- UAL-5 window policy ----------------------------------------------------

/// Maximum number of compositor windows, including the two kernel clients.
pub const MAX_WINDOWS: usize = 8;

/// Width of the border on each side of a compositor window.
pub const WINDOW_BORDER: u32 = 2;

/// Border of a window with a `title_len`-byte title. A chromeless window (empty
/// title) has none, so a full-screen client reaches every edge of the panel.
pub const fn window_border(title_len: usize) -> u32 {
    if title_len == 0 { 0 } else { WINDOW_BORDER }
}

/// Height of a compositor window's title bar.
pub const WINDOW_TITLE_HEIGHT: u32 = 22;

/// Maximum number of bytes stored in a window title.
pub const WINDOW_TITLE_CAP: usize = 24;

/// Smallest user client area. With the border this is the compositor's
/// existing 80-pixel minimum outer-frame width.
pub const MIN_WINDOW_CLIENT_WIDTH: u64 = 76;

/// Smallest user client area. With the border and title bar this is the
/// compositor's existing 60-pixel minimum outer-frame height.
pub const MIN_WINDOW_CLIENT_HEIGHT: u64 = 34;

/// Smallest outer frame, width and height, of a window with a title of
/// `title_len` bytes: the smallest client and what is drawn around it. 80x60
/// with a title; without one there is nothing around the client.
pub const fn min_window_frame(title_len: usize) -> (u32, u32) {
    let border = 2 * window_border(title_len);
    let title = if title_len == 0 {
        0
    } else {
        WINDOW_TITLE_HEIGHT
    };
    (
        MIN_WINDOW_CLIENT_WIDTH as u32 + border,
        MIN_WINDOW_CLIENT_HEIGHT as u32 + border + title,
    )
}

/// Last generation that may be published in a window id.
///
/// The id reserves bits 0..=7 for the slot and stays below the `i64` sign bit,
/// so no valid id can be mistaken for a negative errno by the B2 syscall. One
/// value above this generation is the permanent exhaustion sentinel, so
/// retirement never has to wrap and the exhausted slot cannot reuse an old id.
pub const MAX_WINDOW_GENERATION: u64 = (i64::MAX as u64) >> 8;

/// Per-slot generation value after the last usable id has been retired.
pub const WINDOW_GENERATION_EXHAUSTED: u64 = MAX_WINDOW_GENERATION + 1;

/// Can this per-slot generation be published as a user window id?
///
/// Generation zero is reserved for the kernel clients' small ids 1 and 2.
pub const fn window_generation_is_usable(generation: u64) -> bool {
    generation >= 1 && generation <= MAX_WINDOW_GENERATION
}

/// Advance a generation after removing its window.
///
/// The transition saturates at [`WINDOW_GENERATION_EXHAUSTED`], not at an id
/// that could later become valid again. Every value at or above the sentinel
/// remains exhausted and unusable.
pub const fn retire_window_generation(generation: u64) -> u64 {
    let next = generation.saturating_add(1);
    if next > WINDOW_GENERATION_EXHAUSTED {
        WINDOW_GENERATION_EXHAUSTED
    } else {
        next
    }
}

/// Encode a compositor slot and generation as an opaque user window id.
///
/// Invalid fields return zero, which [`window_id_decode`] always rejects. This
/// keeps the required infallible signature without masking or truncating a bad
/// field into an id that aliases a live window. Valid user ids are at least
/// 256 and at most `i64::MAX`; the kernel clients' ids 1 and 2 are deliberately
/// outside this space.
pub const fn window_id_encode(slot: usize, generation: u64) -> u64 {
    if slot >= MAX_WINDOWS || !window_generation_is_usable(generation) {
        return 0;
    }
    (generation << 8) | slot as u64
}

/// Decode an opaque user window id into `(slot, generation)`.
///
/// Kernel-client ids, generation zero, out-of-range slots and exhausted
/// generations are malformed. Staleness and ownership are checked by the
/// compositor/window service after this pure arithmetic succeeds.
pub const fn window_id_decode(id: u64) -> Option<(usize, u64)> {
    let slot = (id & 0xFF) as usize;
    let generation = id >> 8;
    if slot >= MAX_WINDOWS || !window_generation_is_usable(generation) {
        return None;
    }
    Some((slot, generation))
}

/// A pure-policy rectangle, mirroring the compositor's signed-origin geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// The outer frame and exact client rectangle derived from a user surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientFrame {
    pub frame: WindowRect,
    pub client: WindowRect,
}

/// Derive a titled window's outer frame and client rect from its surface.
///
/// The outer frame adds two 2-pixel borders and the 22-pixel title bar. The
/// client starts at `(x + 2, y + 24)` and has exactly the surface's size: no
/// scaling, cropping or second size source is possible. Negative origins,
/// sub-minimum surfaces and arithmetic that cannot be represented by the
/// compositor's `i32`/`u32` geometry fail closed.
pub const fn client_frame(x: i32, y: i32, client_w: u64, client_h: u64) -> Option<ClientFrame> {
    client_frame_with_insets(x, y, client_w, client_h, WINDOW_BORDER, WINDOW_TITLE_HEIGHT)
}

/// Derive window geometry from the actual title contract.
///
/// An empty title explicitly requests a chromeless window: no title bar and no
/// border, so the client is the whole frame. A nonempty
/// title retains the 22-pixel title bar. The title length selects geometry only
/// after the normal printable-title validation; a blank string of spaces still
/// has a title bar.
pub const fn client_frame_for_title(
    x: i32,
    y: i32,
    client_w: u64,
    client_h: u64,
    title_len: usize,
) -> Option<ClientFrame> {
    let title_height = if title_len == 0 {
        0
    } else {
        WINDOW_TITLE_HEIGHT
    };
    client_frame_with_insets(
        x,
        y,
        client_w,
        client_h,
        window_border(title_len),
        title_height,
    )
}

const fn client_frame_with_insets(
    x: i32,
    y: i32,
    client_w: u64,
    client_h: u64,
    border: u32,
    title_height: u32,
) -> Option<ClientFrame> {
    if x < 0 || y < 0 || client_w < MIN_WINDOW_CLIENT_WIDTH || client_h < MIN_WINDOW_CLIENT_HEIGHT {
        return None;
    }
    let Some(frame_w) = client_w.checked_add(2 * border as u64) else {
        return None;
    };
    let Some(frame_h) = client_h.checked_add(2 * border as u64 + title_height as u64) else {
        return None;
    };
    if frame_w > u32::MAX as u64
        || frame_h > u32::MAX as u64
        || client_w > u32::MAX as u64
        || client_h > u32::MAX as u64
    {
        return None;
    }
    let Some(client_x) = x.checked_add(border as i32) else {
        return None;
    };
    let Some(client_y) = y.checked_add((border + title_height) as i32) else {
        return None;
    };
    Some(ClientFrame {
        frame: WindowRect {
            x,
            y,
            w: frame_w as u32,
            h: frame_h as u32,
        },
        client: WindowRect {
            x: client_x,
            y: client_y,
            w: client_w as u32,
            h: client_h as u32,
        },
    })
}

/// Does the complete outer frame fit inside the visible framebuffer?
///
/// Edge calculations use `i64`, so a hostile rectangle cannot wrap past the
/// right or bottom edge. Exact contact with either edge is valid.
pub const fn client_frame_fits(
    geometry: &ClientFrame,
    framebuffer_width: usize,
    framebuffer_height: usize,
) -> bool {
    let frame = geometry.frame;
    if frame.x < 0 || frame.y < 0 {
        return false;
    }
    let right = frame.x as i64 + frame.w as i64;
    let bottom = frame.y as i64 + frame.h as i64;
    right >= 0
        && bottom >= 0
        && (right as u64) <= framebuffer_width as u64
        && (bottom as u64) <= framebuffer_height as u64
}

/// The text mirror's integer glyph scale for this framebuffer geometry.
///
/// This is exactly `min(width / 640, height / 400)`, clamped to the mirror's
/// supported scale range of one through two.
pub fn text_scale(framebuffer_width: usize, framebuffer_height: usize) -> usize {
    (framebuffer_width / 640)
        .min(framebuffer_height / 400)
        .clamp(1, 2)
}

/// Pixel rows owned by the mirrored text console, counted from the panel's top.
///
/// The band is the half-open range `0..console_rows * 8 * scale`, clipped to
/// the visible screen height. An overflowing console geometry returns `None`:
/// callers must not substitute a wrapped band and guess which rows are safe.
pub fn console_band_rows(
    framebuffer_width: usize,
    framebuffer_height: usize,
    console_rows: usize,
) -> Option<usize> {
    let scale = text_scale(framebuffer_width, framebuffer_height);
    let text_rows = console_rows.checked_mul(8)?;
    let pixel_rows = text_rows.checked_mul(scale)?;
    Some(pixel_rows.min(framebuffer_height))
}

/// Is a window's complete outer frame below the mirrored console's band?
///
/// Console ownership is the half-open pixel-row range `0..band_rows`, so a
/// frame whose top is exactly `band_rows` is adjacent and safe; `band_rows - 1`
/// still intersects. A negative origin or unavailable band geometry fails
/// closed. Because the frame's height is unsigned and its top is non-negative,
/// proving its top edge below the band proves the whole frame below it without
/// performing fallible edge arithmetic.
pub const fn client_frame_avoids_console_band(
    geometry: &ClientFrame,
    band_rows: Option<usize>,
) -> bool {
    let Some(band_rows) = band_rows else {
        return false;
    };
    let top = geometry.frame.y;
    top >= 0 && (top as u64) >= band_rows as u64
}

/// Can a title of `title_len` bytes be drawn without leaving the title bar?
///
/// Text starts seven pixels inside the client-width title bar and each glyph
/// is eight pixels wide. The 24-byte storage cap and the visible-width cap
/// both apply. A zero-length title is valid.
pub const fn title_fits(title_len: usize, client_w: u64) -> bool {
    if title_len > WINDOW_TITLE_CAP || client_w < 7 {
        return false;
    }
    (title_len as u64) <= (client_w - 7) / 8
}

/// User titles are exactly printable ASCII, not control bytes or UTF-8 that
/// the built-in 8x8 font cannot represent faithfully.
pub fn title_is_printable_ascii(title: &[u8]) -> bool {
    title.iter().all(|byte| (0x20..=0x7E).contains(byte))
}

/// Decode an `i32` syscall argument from its canonical `u64` register encoding.
///
/// Userlib sign-extends an `i32` into the `u64` syscall register: the upper 32
/// bits must be all zero for a non-negative value and all one for a negative
/// value. Non-canonical upper bits are rejected rather than truncated, so a
/// hostile positive value cannot be wrapped into the accepted `i32` range.
pub fn decode_i32(argument: u64) -> Result<i32, Errno> {
    i32::try_from(argument as i64).map_err(|_| Errno::Invalid)
}

/// The validated dimensions of a mapped shared surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceInfo {
    pub width: u64,
    pub height: u64,
}

/// Validate surface layout arithmetic independently of the physical-frame proof.
///
/// A usable surface is mapped, has a nonzero bounded page count, stores exactly
/// `width * height * 4` bytes, and has exactly the pages needed for that byte
/// length. Every calculation is checked so hostile dimensions fail closed
/// instead of wrapping.
pub fn checked_surface_info(
    width: u64,
    height: u64,
    stored_pixel_len: u64,
    pages: usize,
    mapped: bool,
) -> Result<SurfaceInfo, Errno> {
    if !mapped || pages == 0 || pages > MAX_SURFACE_PAGES_PER_MAPPING {
        return Err(Errno::Invalid);
    }
    let pixel_len = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(Errno::Invalid)?;
    if pixel_len == 0 || pixel_len != stored_pixel_len {
        return Err(Errno::Invalid);
    }
    let required_pages = pixel_len
        .checked_add(PAGE_SIZE - 1)
        .map(|len| len / PAGE_SIZE)
        .and_then(|pages| usize::try_from(pages).ok())
        .ok_or(Errno::Invalid)?;
    if required_pages == 0 || pages != required_pages {
        return Err(Errno::Invalid);
    }
    Ok(SurfaceInfo { width, height })
}

/// Upper bound on the distance between the loader's highest mapping and the
/// end of the allocation window. Addresses are never reused, so the window is
/// a one-way high-water mark, not a free-space map.
///
/// D1's workload is 48 chat turns plus 48 editor saves. Each of those 96 cycles
/// is conservatively charged at the measured eight-page peak, and 4/3 headroom
/// yields 1024 pages = 4 MiB. The next mapping past that cumulative span fails.
pub const MAX_WINDOW_SPAN: u64 = 1024 * PAGE_SIZE;

/// Bytes of virtual address space covered by one 512-entry page table (2 MiB).
pub const PT_SPAN_BYTES: u64 = 512 * PAGE_SIZE;

/// Maximum PT frames intersected by a nonempty byte span in any alignment.
///
/// Place the first byte at a PT's final byte to maximise the count. The result
/// is exact for aligned and unaligned spans: one byte needs one PT, an exactly
/// 2 MiB span can need two, and an exactly 4 MiB span can need three. Overflow
/// returns `None` rather than wrapping into an apparently small inventory.
pub const fn max_pt_frames_for_span(span_bytes: u64) -> Option<usize> {
    if span_bytes == 0 {
        return Some(0);
    }
    let Some(worst_last) = (PT_SPAN_BYTES - 1).checked_add(span_bytes - 1) else {
        return None;
    };
    let frames = worst_last / PT_SPAN_BYTES + 1;
    if frames > usize::MAX as u64 {
        None
    } else {
        Some(frames as usize)
    }
}

/// Maximum distinct PT frames needed by two adjacent, nonempty spans.
///
/// The anonymous window and the surface band share this shape. Computing their
/// combined span accounts for the one boundary PT they can share instead of
/// adding both worst cases and charging that boundary twice.
pub const fn max_table_frames_for_adjacent_spans(
    first_span_bytes: u64,
    second_span_bytes: u64,
) -> Option<usize> {
    if first_span_bytes == 0 {
        return max_pt_frames_for_span(second_span_bytes);
    }
    if second_span_bytes == 0 {
        return max_pt_frames_for_span(first_span_bytes);
    }
    let Some(combined) = first_span_bytes.checked_add(second_span_bytes) else {
        return None;
    };
    max_pt_frames_for_span(combined)
}

/// Parent-frame inventory shared by the anonymous window and surface band.
///
/// The anonymous window spans at most [`MAX_WINDOW_SPAN`] and the surface band
/// spans at most [`MAX_SURFACE_SPAN_BYTES`]; the two are adjacent, so they share
/// one boundary PT. The whole user window is one GiB, so the loader already owns
/// the root, the PDPT and the PD, and only PT frames are new here. Parent frames
/// created here are cumulative and are never reclaimed by `munmap` or process
/// drain. At 4 MiB + 16 MiB, worst-case alignment needs 11 PT frames.
pub const MAX_TABLE_FRAMES_PER_PROCESS: usize =
    match max_table_frames_for_adjacent_spans(MAX_WINDOW_SPAN, MAX_SURFACE_SPAN_BYTES) {
        Some(frames) => frames,
        None => usize::MAX,
    };

/// Does the bounded parent-frame inventory admit these adjacent spans?
///
/// This is a host-testable model of the kernel array's fail-closed capacity
/// check. A surface span beyond the policy's cumulative bound is refused even
/// when alignment alone would still fit the array. A larger layout or
/// overflowing arithmetic is refused, never truncated.
pub const fn table_frame_inventory_admits(window_span_bytes: u64, surface_span_bytes: u64) -> bool {
    if surface_span_bytes > MAX_SURFACE_SPAN_BYTES {
        return false;
    }
    match max_table_frames_for_adjacent_spans(window_span_bytes, surface_span_bytes) {
        Some(required) => required <= MAX_TABLE_FRAMES_PER_PROCESS,
        None => false,
    }
}

/// Why a mapping request or an unmap request was refused.
///
/// The discriminants are the kernel's errno values, so the syscall ABI is
/// exactly what it was before this policy was extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum Errno {
    /// `EINVAL` (-1): the request itself is malformed (zero length, too
    /// long, unaligned address, or a `munmap` that does not name exactly one
    /// live mapping).
    Invalid = -1,
    /// `EFAULT` (-2): the request names something that cannot exist in this
    /// address space (a bad loader envelope, or bookkeeping that does not
    /// add up).
    Fault = -2,
    /// `ENOMEM` (-12): a bounded resource is exhausted (live pages, live
    /// VMAs, or the allocation window).
    NoMemory = -12,
}

impl Errno {
    /// The numeric errno returned to user space.
    pub const fn code(self) -> i64 {
        self as i64
    }
}

impl core::fmt::Display for Errno {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid argument",
            Self::Fault => "bad address",
            Self::NoMemory => "out of memory",
        })
    }
}

impl core::error::Error for Errno {}

/// Round a requested mapping length up to a page multiple and count pages.
///
/// The rules are the kernel's, unchanged:
///
/// - a zero length is `EINVAL`;
/// - a length above [`MAX_MAPPING_BYTES`] is `EINVAL` (the cap is checked
///   *before* rounding, so a length one byte over the cap is refused even
///   though it would round to the same number of pages);
/// - the length is rounded **up** to the next page multiple, so a
///   non-page-multiple request costs a whole extra page;
/// - the page count and the rounded length are computed with checked
///   arithmetic, so a `u64` overflow is `EINVAL` rather than a wrap.
///
/// The returned tuple is `(mapped_len, pages)`.
pub fn mapping_len(requested: u64) -> Result<(u64, usize), Errno> {
    if requested == 0 || requested > MAX_MAPPING_BYTES {
        return Err(Errno::Invalid);
    }
    let pages_u64 = requested.div_ceil(PAGE_SIZE);
    let pages = usize::try_from(pages_u64).map_err(|_| Errno::Invalid)?;
    let mapped_len = pages_u64.checked_mul(PAGE_SIZE).ok_or(Errno::Invalid)?;
    Ok((mapped_len, pages))
}

/// A validated `mmap` request: the requested length plus its rounded
/// mapping size and page count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappingRequest {
    requested_len: u64,
    mapped_len: u64,
    pages: usize,
}

impl MappingRequest {
    /// Validate a requested length and build the request.
    ///
    /// Fails with [`Errno::Invalid`] exactly like [`mapping_len`].
    pub fn new(requested_len: u64) -> Result<Self, Errno> {
        let (mapped_len, pages) = mapping_len(requested_len)?;
        Ok(Self {
            requested_len,
            mapped_len,
            pages,
        })
    }

    /// The length the caller asked for, in bytes.
    pub const fn requested_len(&self) -> u64 {
        self.requested_len
    }

    /// The page-rounded size of the mapping, in bytes.
    pub const fn mapped_len(&self) -> u64 {
        self.mapped_len
    }

    /// The number of pages the mapping consumes.
    pub const fn pages(&self) -> usize {
        self.pages
    }
}

/// A validated `munmap` request: the address plus the length the caller
/// originally requested for that mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnmapRequest {
    address: u64,
    requested_len: u64,
    mapped_len: u64,
    pages: usize,
}

impl UnmapRequest {
    /// Validate a `munmap(address, len)` request.
    ///
    /// The length is checked first (zero or over-long is [`Errno::Invalid`]),
    /// then the address must be page-aligned (`[`Errno::Invalid`]). The order
    /// matches the kernel's original pre-check order.
    pub fn new(address: u64, requested_len: u64) -> Result<Self, Errno> {
        let (mapped_len, pages) = mapping_len(requested_len)?;
        if !address.is_multiple_of(PAGE_SIZE) {
            return Err(Errno::Invalid);
        }
        Ok(Self {
            address,
            requested_len,
            mapped_len,
            pages,
        })
    }

    /// The address the caller named.
    pub const fn address(&self) -> u64 {
        self.address
    }

    /// The length the caller named. It must equal the length originally
    /// requested for the mapping — `munmap` never takes a partial length.
    pub const fn requested_len(&self) -> u64 {
        self.requested_len
    }

    /// The page-rounded size of the mapping being released.
    pub const fn mapped_len(&self) -> u64 {
        self.mapped_len
    }

    /// The number of pages the mapping being release occupies.
    pub const fn pages(&self) -> usize {
        self.pages
    }
}

/// The bounded window a process may allocate in.
///
/// `start` is the first address the allocator may hand out (the loader's
/// highest mapping) and `limit` is the last address it may reach. The window
/// only ever grows upward: virtual addresses are never reused in P0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappingWindow {
    start: u64,
    limit: u64,
}

impl MappingWindow {
    /// The first address the allocator may use.
    pub const fn start(&self) -> u64 {
        self.start
    }

    /// The last address the allocator may reach (exclusive).
    pub const fn limit(&self) -> u64 {
        self.limit
    }
}

/// Derive a process's allocation window from the loader's coarse envelope.
///
/// The validation is the kernel's, unchanged: the loader's `brk` range must
/// be page-aligned and inside the user window, the stack must sit above the
/// `brk` range and inside the user window, and the allocation window is the
/// smaller of "one [`MAX_WINDOW_SPAN`] above the `brk` range", the stack base,
/// and the end of the user window. A malformed envelope is [`Errno::Fault`]
/// (`EFAULT`), exactly as before.
pub fn mapping_window(
    user_base: u64,
    user_end: u64,
    brk_base: u64,
    brk_end: u64,
    stack_base: u64,
    stack_end: u64,
) -> Result<MappingWindow, Errno> {
    if brk_base < user_base
        || brk_end <= brk_base
        || !brk_base.is_multiple_of(PAGE_SIZE)
        || !brk_end.is_multiple_of(PAGE_SIZE)
        || stack_base < brk_end
        || stack_end <= stack_base
        || stack_end > user_end
    {
        return Err(Errno::Fault);
    }
    let span_end = brk_end.checked_add(MAX_WINDOW_SPAN).ok_or(Errno::Fault)?;
    let limit = span_end.min(stack_base).min(user_end);
    Ok(MappingWindow {
        start: brk_end,
        limit,
    })
}

/// Compute the exclusive end of a mapping inside a window.
///
/// The end is computed with checked arithmetic, and the whole range must lie
/// inside `[window_start, window_end]`. A range that starts below the window,
/// overflows `u64`, or ends past the limit is [`Errno::NoMemory`]
/// (`ENOMEM`), matching the kernel's original window check.
pub fn checked_mapping_end(
    start: u64,
    mapped_len: u64,
    window_start: u64,
    window_end: u64,
) -> Result<u64, Errno> {
    if start < window_start {
        return Err(Errno::NoMemory);
    }
    let end = start.checked_add(mapped_len).ok_or(Errno::NoMemory)?;
    if end > window_end {
        return Err(Errno::NoMemory);
    }
    Ok(end)
}

/// Do two half-open address ranges overlap?
///
/// `[a_start, a_end)` overlaps `[b_start, b_end)` when each range starts
/// before the other ends. Adjacent ranges (`a_end == b_start`) do **not**
/// overlap. No arithmetic is performed, so the predicate cannot overflow.
pub const fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start < b_end && b_start < a_end
}

/// Ownership of one live VMA.
///
/// Loader and stack VMAs describe mappings owned by the ELF loader's address
/// space teardown. Only anonymous VMAs belong to ALLOC_P0's frame drain.
/// Surface VMAs are views of registry-owned frames: teardown clears their PTEs
/// but never returns those frames to the anonymous allocator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    Loader,
    Stack,
    Anonymous,
    Surface,
}

/// One live mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    base: u64,
    requested_len: u64,
    mapped_len: u64,
    kind: RegionKind,
}

impl Region {
    /// The "no mapping here" slot value.
    pub const EMPTY: Self = Self {
        base: 0,
        requested_len: 0,
        mapped_len: 0,
        kind: RegionKind::Loader,
    };

    /// The base address of the mapping.
    pub const fn base(&self) -> u64 {
        self.base
    }

    /// The length originally requested for this mapping.
    pub const fn requested_len(&self) -> u64 {
        self.requested_len
    }

    /// The page-rounded size of this mapping.
    pub const fn mapped_len(&self) -> u64 {
        self.mapped_len
    }

    /// Is this slot occupied by a live mapping?
    pub const fn is_live(&self) -> bool {
        self.mapped_len != 0
    }

    /// Which subsystem owns this mapping's backing frames?
    pub const fn kind(&self) -> RegionKind {
        self.kind
    }

    /// Does this slot hold an ALLOC_P0 mapping that `munmap`/teardown may free?
    pub const fn is_anonymous(&self) -> bool {
        self.is_live() && matches!(self.kind, RegionKind::Anonymous)
    }

    /// Is this slot a view of a registry-owned shared surface?
    pub const fn is_surface(&self) -> bool {
        self.is_live() && matches!(self.kind, RegionKind::Surface)
    }
}

/// A planned mapping that has not been reserved yet.
///
/// A plan is the preflight half of [`VmaSet::reserve`]: the kernel uses it to
/// learn the address and size *before* touching the page tables, and reserves
/// it only after every page is committed and read back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappingPlan {
    request: MappingRequest,
    base: u64,
    end: u64,
    region_index: usize,
    previous_live_pages: usize,
    new_live_pages: usize,
}

impl MappingPlan {
    /// The base address the mapping would occupy.
    pub const fn base(&self) -> u64 {
        self.base
    }

    /// The exclusive end address of the mapping.
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// The page-rounded size of the mapping.
    pub const fn mapped_len(&self) -> u64 {
        self.request.mapped_len()
    }

    /// The number of pages the mapping occupies.
    pub const fn pages(&self) -> usize {
        self.request.pages()
    }

    /// The VMA slot the mapping would occupy.
    pub const fn region_index(&self) -> usize {
        self.region_index
    }

    /// The process's live-page count before the mapping is reserved.
    pub const fn previous_live_pages(&self) -> usize {
        self.previous_live_pages
    }

    /// The process's live-page count after the mapping is reserved.
    pub const fn new_live_pages(&self) -> usize {
        self.new_live_pages
    }
}

/// A planned release of one live mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleasePlan {
    request: UnmapRequest,
    region: Region,
    region_index: usize,
    new_live_pages: usize,
    end: u64,
}

impl ReleasePlan {
    /// The base address of the mapping to release.
    pub const fn address(&self) -> u64 {
        self.request.address()
    }

    /// The exclusive end address of the mapping to release.
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// The page-rounded size of the mapping to release.
    pub const fn mapped_len(&self) -> u64 {
        self.request.mapped_len()
    }

    /// The number of pages the mapping to release occupies.
    pub const fn pages(&self) -> usize {
        self.request.pages()
    }

    /// The VMA slot the mapping occupies.
    pub const fn region_index(&self) -> usize {
        self.region_index
    }

    /// The process's live-page count after the release.
    pub const fn new_live_pages(&self) -> usize {
        self.new_live_pages
    }
}

/// One popped mapping of a whole-set drain.
///
/// [`VmaSet::drain_next`] returns one live mapping per call, in slot order,
/// for a process-exit teardown: the kernel walks every page of
/// `base()..end()`, clears the page-table entries, and frees each backing
/// frame exactly once. The step is a snapshot — popping the mapping removes
/// it from the bookkeeping, so a resumed drain can never return it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainStep {
    base: u64,
    end: u64,
    pages: usize,
}

impl DrainStep {
    /// The first address of the mapping being drained.
    pub const fn base(&self) -> u64 {
        self.base
    }

    /// The exclusive end address of the mapping being drained.
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// The number of pages the mapping occupies.
    pub const fn pages(&self) -> usize {
        self.pages
    }
}

/// A process's fixed-capacity mapping bookkeeping.
///
/// The type owns everything the kernel used to keep in `ProcessMm`: the
/// high-water address, the live-page count, and the VMA array. It is a
/// fixed-capacity array — no allocation, no `Vec`, no `alloc` — so it is safe
/// to embed in the kernel's static state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmaSet {
    window_start: u64,
    next: u64,
    limit: u64,
    live_pages: usize,
    surface_pages: usize,
    /// Highest surface end ever inserted; initialised to the band's base.
    surface_next: u64,
    regions: [Region; MAX_LIVE_VMAS],
}

impl VmaSet {
    /// An empty set whose first mapping starts at `window_start` and whose
    /// window ends at `limit`.
    pub const fn new(window_start: u64, limit: u64) -> Self {
        Self {
            window_start,
            next: window_start,
            limit,
            live_pages: 0,
            surface_pages: 0,
            surface_next: limit,
            regions: [Region::EMPTY; MAX_LIVE_VMAS],
        }
    }

    /// The next address the allocator will hand out.
    pub const fn next(&self) -> u64 {
        self.next
    }

    /// The first address the allocator may use.
    pub const fn window_start(&self) -> u64 {
        self.window_start
    }

    /// The exclusive end of the allocation window.
    pub const fn limit(&self) -> u64 {
        self.limit
    }

    /// The number of live pages across all mappings.
    pub const fn live_pages(&self) -> usize {
        self.live_pages
    }

    /// The number of mapped surface pages, accounted separately from
    /// [`Self::live_pages`]. Created-but-unmapped surfaces live only in the
    /// kernel registry and therefore are not included here.
    pub const fn surface_pages(&self) -> usize {
        self.surface_pages
    }

    /// First unused address in the dedicated surface band.
    ///
    /// This is the policy's only surface-band cursor. It advances only after a
    /// successful insertion and never rewinds on release, so addresses cannot
    /// be reused and the cumulative span stays bounded.
    pub const fn surface_next(&self) -> u64 {
        self.surface_next
    }

    /// The live-page budget per process.
    pub const fn max_live_pages(&self) -> usize {
        MAX_LIVE_PAGES
    }

    /// The VMA slots, in slot order.
    pub const fn regions(&self) -> &[Region; MAX_LIVE_VMAS] {
        &self.regions
    }

    /// Does `start..end` fit wholly inside one live VMA?
    ///
    /// Empty/inverted ranges, overflowing or corrupt VMA ends, holes, and a
    /// range that straddles even two adjacent VMAs all fail closed. Containment
    /// is deliberately independent of the allocation high-water mark.
    pub fn contains(&self, start: u64, end: u64) -> bool {
        if end <= start {
            return false;
        }
        self.regions.iter().any(|region| {
            region.is_live()
                && start >= region.base
                && region
                    .base
                    .checked_add(region.mapped_len)
                    .is_some_and(|region_end| end <= region_end)
        })
    }

    /// Insert one loader- or stack-owned VMA into the unified list.
    ///
    /// Fixed mappings share the same [`MAX_LIVE_VMAS`]/[`MAX_LIVE_PAGES`]
    /// process budget. [`MAX_PAGES_PER_MAPPING`] does not apply: it bounds the
    /// per-page arrays of `mmap`/`munmap`, which never see a fixed mapping, and
    /// a program's adjacent segments form one extent. They must be page
    /// extents, may not overlap any live VMA or the future anonymous allocation
    /// window, and never advance the no-address-reuse high-water mark. Failure
    /// is atomic: no slot or counter changes unless every check has passed.
    pub fn insert_fixed(
        &mut self,
        base: u64,
        mapped_len: u64,
        kind: RegionKind,
    ) -> Result<Region, Errno> {
        if matches!(kind, RegionKind::Anonymous | RegionKind::Surface)
            || mapped_len == 0
            || !base.is_multiple_of(PAGE_SIZE)
            || !mapped_len.is_multiple_of(PAGE_SIZE)
        {
            return Err(Errno::Fault);
        }
        let pages = usize::try_from(mapped_len / PAGE_SIZE).map_err(|_| Errno::Fault)?;
        let end = base.checked_add(mapped_len).ok_or(Errno::Fault)?;
        if ranges_overlap(base, end, self.window_start, self.limit) {
            return Err(Errno::Fault);
        }
        for existing in self.regions.iter().filter(|region| region.is_live()) {
            let existing_end = existing
                .base
                .checked_add(existing.mapped_len)
                .ok_or(Errno::Fault)?;
            if ranges_overlap(base, end, existing.base, existing_end) {
                return Err(Errno::Fault);
            }
        }
        let new_live_pages = self.live_pages.checked_add(pages).ok_or(Errno::NoMemory)?;
        if new_live_pages > MAX_LIVE_PAGES {
            return Err(Errno::NoMemory);
        }
        let Some(slot) = self.regions.iter_mut().find(|region| !region.is_live()) else {
            return Err(Errno::NoMemory);
        };
        let region = Region {
            base,
            requested_len: mapped_len,
            mapped_len,
            kind,
        };
        *slot = region;
        self.live_pages = new_live_pages;
        Ok(region)
    }

    /// Insert one shared-surface view into the unified list.
    ///
    /// Surface extents are page-aligned, bounded by
    /// [`MAX_SURFACE_PAGES_PER_MAPPING`], and may not overlap either a live VMA
    /// or the anonymous allocation window. They consume one of the shared VMA
    /// slots but charge only the independent per-process surface-page budget:
    /// [`Self::live_pages`] and the anonymous high-water mark do not move.
    ///
    /// The base may not precede the surface band's high-water mark, and the new
    /// end may not exceed `limit + MAX_SURFACE_SPAN_BYTES`. The mark advances
    /// only after every check succeeds. Failure is atomic, including address,
    /// overlap, cumulative-span, live-budget and VMA-slot failures.
    pub fn insert_surface(&mut self, base: u64, mapped_len: u64) -> Result<Region, Errno> {
        if mapped_len == 0
            || mapped_len > MAX_SURFACE_MAPPING_BYTES
            || !base.is_multiple_of(PAGE_SIZE)
            || !mapped_len.is_multiple_of(PAGE_SIZE)
        {
            return Err(Errno::Fault);
        }
        let pages = usize::try_from(mapped_len / PAGE_SIZE).map_err(|_| Errno::Fault)?;
        let end = base.checked_add(mapped_len).ok_or(Errno::Fault)?;
        if base < self.surface_next {
            return Err(Errno::Fault);
        }
        let band_limit = self
            .limit
            .checked_add(MAX_SURFACE_SPAN_BYTES)
            .ok_or(Errno::NoMemory)?;
        if end > band_limit {
            return Err(Errno::NoMemory);
        }
        if ranges_overlap(base, end, self.window_start, self.limit) {
            return Err(Errno::Fault);
        }
        for existing in self.regions.iter().filter(|region| region.is_live()) {
            let existing_end = existing
                .base
                .checked_add(existing.mapped_len)
                .ok_or(Errno::Fault)?;
            if ranges_overlap(base, end, existing.base, existing_end) {
                return Err(Errno::Fault);
            }
        }
        let new_surface_pages = self
            .surface_pages
            .checked_add(pages)
            .ok_or(Errno::NoMemory)?;
        if new_surface_pages > MAX_SURFACE_PAGES_PER_PROCESS {
            return Err(Errno::NoMemory);
        }
        let Some(slot) = self.regions.iter_mut().find(|region| !region.is_live()) else {
            return Err(Errno::NoMemory);
        };
        let region = Region {
            base,
            requested_len: mapped_len,
            mapped_len,
            kind: RegionKind::Surface,
        };
        *slot = region;
        self.surface_pages = new_surface_pages;
        self.surface_next = end;
        Ok(region)
    }

    /// Release exactly one mapped surface view by base and mapped length.
    ///
    /// This removes only the VMA and its surface-page charge. The caller owns
    /// the backing frames and must clear the captured PTEs before freeing them.
    /// The surface-band high-water mark deliberately does not rewind: released
    /// addresses remain consumed. A wrong base/length is [`Errno::Invalid`];
    /// corrupt bookkeeping is [`Errno::Fault`]. Every refusal leaves the set
    /// unchanged.
    pub fn release_surface(&mut self, base: u64, mapped_len: u64) -> Result<Region, Errno> {
        let Some(index) = self.regions.iter().position(|region| {
            region.is_surface() && region.base == base && region.mapped_len == mapped_len
        }) else {
            return Err(Errno::Invalid);
        };
        let region = self.regions[index];
        if !region.mapped_len.is_multiple_of(PAGE_SIZE) {
            return Err(Errno::Fault);
        }
        let pages = usize::try_from(region.mapped_len / PAGE_SIZE).map_err(|_| Errno::Fault)?;
        region
            .base
            .checked_add(region.mapped_len)
            .ok_or(Errno::Fault)?;
        let new_surface_pages = self.surface_pages.checked_sub(pages).ok_or(Errno::Fault)?;
        self.regions[index] = Region::EMPTY;
        self.surface_pages = new_surface_pages;
        Ok(region)
    }

    /// Find the live mapping with this exact base and requested length.
    ///
    /// Returns the slot index and the mapping, or `None` when no live mapping
    /// matches. The match is exact on purpose: P0 has no address reuse, so
    /// two live mappings never share a base.
    pub fn find(&self, address: u64, requested_len: u64) -> Option<(usize, Region)> {
        self.regions
            .iter()
            .copied()
            .enumerate()
            .find(|(_, region)| {
                region.is_anonymous()
                    && region.base == address
                    && region.requested_len == requested_len
            })
    }

    /// Plan a mapping without changing any state.
    ///
    /// The checks are the kernel's, in the kernel's order: a free VMA slot
    /// must exist ([`Errno::NoMemory`]), the live-page budget must not be
    /// exceeded ([`Errno::NoMemory`]), and the mapping must fit inside the
    /// window ([`Errno::NoMemory`]). The planned address is always the
    /// current high-water mark, so it is never one that was used before.
    pub fn plan(&self, request: MappingRequest) -> Result<MappingPlan, Errno> {
        let Some(region_index) = self.regions.iter().position(|region| !region.is_live()) else {
            return Err(Errno::NoMemory);
        };
        let new_live_pages = self
            .live_pages
            .checked_add(request.pages())
            .ok_or(Errno::NoMemory)?;
        if new_live_pages > MAX_LIVE_PAGES {
            return Err(Errno::NoMemory);
        }
        let end = checked_mapping_end(
            self.next,
            request.mapped_len(),
            self.window_start,
            self.limit,
        )?;
        for existing in self.regions.iter().filter(|region| region.is_live()) {
            let existing_end = existing
                .base
                .checked_add(existing.mapped_len)
                .ok_or(Errno::Fault)?;
            if ranges_overlap(self.next, end, existing.base, existing_end) {
                return Err(Errno::Fault);
            }
        }
        Ok(MappingPlan {
            request,
            base: self.next,
            end,
            region_index,
            previous_live_pages: self.live_pages,
            new_live_pages,
        })
    }

    /// Reserve a planned mapping.
    ///
    /// The plan is re-checked against the current state, so a plan that does
    /// not belong to this set, or one that was made before the set changed,
    /// is refused with [`Errno::Fault`] instead of corrupting the
    /// bookkeeping. On success the VMA slot is filled, the live-page count
    /// grows, and the high-water mark advances to the end of the new
    /// mapping.
    pub fn reserve(&mut self, plan: MappingPlan) -> Result<Region, Errno> {
        if self.next != plan.base {
            return Err(Errno::Fault);
        }
        if self.live_pages != plan.previous_live_pages {
            return Err(Errno::Fault);
        }
        let new_live_pages = self
            .live_pages
            .checked_add(plan.request.pages())
            .ok_or(Errno::Fault)?;
        if new_live_pages != plan.new_live_pages || new_live_pages > MAX_LIVE_PAGES {
            return Err(Errno::Fault);
        }
        let expected_end = plan
            .base
            .checked_add(plan.request.mapped_len())
            .ok_or(Errno::Fault)?;
        if expected_end != plan.end || plan.base < self.window_start || plan.end > self.limit {
            return Err(Errno::Fault);
        }
        for existing in self.regions.iter().filter(|region| region.is_live()) {
            let existing_end = existing
                .base
                .checked_add(existing.mapped_len)
                .ok_or(Errno::Fault)?;
            if ranges_overlap(plan.base, plan.end, existing.base, existing_end) {
                return Err(Errno::Fault);
            }
        }
        let Some(slot) = self.regions.get_mut(plan.region_index) else {
            return Err(Errno::Fault);
        };
        if slot.is_live() {
            return Err(Errno::Fault);
        }
        let region = Region {
            base: plan.base,
            requested_len: plan.request.requested_len(),
            mapped_len: plan.request.mapped_len(),
            kind: RegionKind::Anonymous,
        };
        *slot = region;
        self.next = plan.end;
        self.live_pages = new_live_pages;
        Ok(region)
    }

    /// Plan the release of exactly one live mapping.
    ///
    /// The request must name a live mapping's exact base *and* its
    /// originally requested length. A duplicate `munmap`, a partial unmap,
    /// and a wrong-length `munmap` are all [`Errno::Invalid`] (`EINVAL`).
    /// Bookkeeping that does not add up is [`Errno::Fault`] (`EFAULT`).
    pub fn find_release(&self, request: UnmapRequest) -> Result<ReleasePlan, Errno> {
        let Some(region_index) = self.regions.iter().position(|region| {
            region.is_anonymous()
                && region.base == request.address()
                && region.requested_len == request.requested_len()
                && region.mapped_len == request.mapped_len()
        }) else {
            return Err(Errno::Invalid);
        };
        let new_live_pages = self
            .live_pages
            .checked_sub(request.pages())
            .ok_or(Errno::Fault)?;
        let end = request
            .address()
            .checked_add(request.mapped_len())
            .ok_or(Errno::Fault)?;
        Ok(ReleasePlan {
            request,
            region: self.regions[region_index],
            region_index,
            new_live_pages,
            end,
        })
    }

    /// Release a planned mapping.
    ///
    /// The VMA slot is cleared and the live-page count shrinks. The
    /// high-water mark does **not** move: P0 never reuses a virtual address,
    /// so the freed range stays permanently unusable.
    pub fn release(&mut self, plan: ReleasePlan) -> Result<Region, Errno> {
        let new_live_pages = self
            .live_pages
            .checked_sub(plan.request.pages())
            .ok_or(Errno::Fault)?;
        if new_live_pages != plan.new_live_pages {
            return Err(Errno::Fault);
        }
        let Some(slot) = self.regions.get_mut(plan.region_index) else {
            return Err(Errno::Fault);
        };
        if *slot != plan.region {
            return Err(Errno::Fault);
        }
        let released = *slot;
        *slot = Region::EMPTY;
        self.live_pages = new_live_pages;
        Ok(released)
    }

    /// Pop the next anonymous mapping for a whole-set teardown (process exit).
    ///
    /// Anonymous mappings come out in slot order, one per call, and each is
    /// removed from the bookkeeping as it is returned. Loader, stack, and
    /// surface VMAs are skipped: loader frames belong to the loader teardown,
    /// while surface frames belong to their registry, not ALLOC_P0. The kernel
    /// releases surface views separately so it can clear PTEs without freeing
    /// registry-owned frames. Once `Ok(None)` is seen no anonymous mapping
    /// remains; fixed and surface VMAs stay accounted until the kernel discards
    /// the dead set. A mapping that was popped is never returned twice, and a
    /// drain that stops early can resume later. Like [`Self::release`], the
    /// high-water mark does not move.
    ///
    /// Bookkeeping that does not add up — a live mapping whose size is not a
    /// whole number of pages, an address that overflows, or a live mapping
    /// larger than the recorded live-page total — is [`Errno::Fault`]. The
    /// caller must then stop draining and discard the set instead of freeing
    /// frames from a state it cannot account for.
    pub fn drain_next(&mut self) -> Result<Option<DrainStep>, Errno> {
        let Some(index) = self.regions.iter().position(|region| region.is_anonymous()) else {
            return Ok(None);
        };
        let region = self.regions[index];
        if region.mapped_len == 0 || !region.mapped_len.is_multiple_of(PAGE_SIZE) {
            return Err(Errno::Fault);
        }
        let pages = usize::try_from(region.mapped_len / PAGE_SIZE).map_err(|_| Errno::Fault)?;
        let end = region
            .base
            .checked_add(region.mapped_len)
            .ok_or(Errno::Fault)?;
        let new_live_pages = self.live_pages.checked_sub(pages).ok_or(Errno::Fault)?;
        self.regions[index] = Region::EMPTY;
        self.live_pages = new_live_pages;
        Ok(Some(DrainStep {
            base: region.base,
            end,
            pages,
        }))
    }

    /// Corrupt one region and the total page count for hostile host tests.
    ///
    /// This is deliberately absent from the bare-metal kernel build. Keeping
    /// the fields private in every real configuration means only tests can
    /// manufacture bookkeeping that the public constructors would reject.
    #[doc(hidden)]
    #[cfg(not(target_os = "none"))]
    pub fn hostile_override_for_test(
        &mut self,
        region_index: usize,
        mapped_len: u64,
        live_pages: usize,
    ) {
        if let Some(region) = self.regions.get_mut(region_index) {
            region.mapped_len = mapped_len;
        }
        self.live_pages = live_pages;
    }
}

// --- Block cache policy ------------------------------------------------------

/// Sector size in bytes (the block layer's granularity).
pub const SECTOR_SIZE: u64 = 512;

/// Maximum cache capacity in bytes (4 MiB as per D-38).
pub const CACHE_CAPACITY_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum cache capacity in sectors (4 MiB / 512 B).
pub const CACHE_CAPACITY_SECTORS: u64 = CACHE_CAPACITY_BYTES / SECTOR_SIZE;

/// Maximum number of cache lines (sectors). For a fixed-capacity LRU, this
/// is simply the cache size divided by sector size.
///
/// **Memory budget note:** 4 MiB / 512 B = 8192 lines × 516 bytes/line ≈ 4.2 MiB.
/// The kernel heap has 16 MiB total; after boot chain allocations (frames for
/// AHCI DMA, kernel image, modules, etc.), ~4 MiB is available for the cache.
pub const CACHE_MAX_LINES: usize = CACHE_CAPACITY_SECTORS as usize;

/// A cache line: an LBA and its cached sector data.
///
/// The LBA (Logical Block Address) identifies which sector this line holds.
/// The data is exactly one sector (512 bytes).
/// Total size: 4 bytes (LBA) + 512 bytes (data) = 516 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLine {
    /// The LBA of the cached sector.
    pub lba: u32,
    /// The cached sector data. Always SIZE bytes.
    pub data: [u8; SECTOR_SIZE as usize],
}

impl CacheLine {
    /// Create a new empty cache line with the given LBA.
    pub const fn empty(lba: u32) -> Self {
        Self {
            lba,
            data: [0u8; SECTOR_SIZE as usize],
        }
    }

    /// Check if this line is valid (contains data). A line is valid if its
    /// LBA has not been explicitly invalidated (we use LBA 0xFFFFFFFF as the
    /// invalid marker, tracked via Option-like semantics).
    pub const fn is_valid(&self) -> bool {
        self.lba != u32::MAX
    }

    /// Invalidate this cache line by setting LBA to the invalid marker.
    pub fn invalidate(&mut self) {
        self.lba = u32::MAX;
    }

    /// Size of the data portion in bytes.
    pub const fn size() -> usize {
        SECTOR_SIZE as usize
    }
}

/// LRU block cache for read operations.
///
/// This is a simple fixed-capacity LRU cache that stores one sector per line.
/// It is designed to be host-testable (no alloc, no unsafe) as required by
/// the mmpolicy crate's constraints.
///
/// The cache is indexed by LBA (sector number). On a hit, the line is moved
/// to the "most recently used" position. On a miss or when the cache is full,
/// the least recently used line is evicted.
///
/// **Invariants:**
/// - Valid lines are tracked in insertion order (LRU order)
/// - Invalid lines (lba == u32::MAX) are skipped during eviction and queries
/// - The cache never exceeds CACHE_MAX_LINES total slots, but valid count may be less
///   due to invalidations
#[derive(Debug, Clone)]
pub struct BlockCache {
    /// Cache lines in LRU order (most recent at the end, least recent at the front).
    lines: [CacheLine; CACHE_MAX_LINES],
    /// Current number of lines in use (valid + invalid, total slots used).
    count: usize,
}

impl BlockCache {
    /// Create a new empty cache.
    pub const fn new() -> Self {
        Self {
            lines: [CacheLine::empty(u32::MAX); CACHE_MAX_LINES],
            count: 0,
        }
    }

    /// Check if the cache is empty (no valid entries).
    pub fn is_empty(&self) -> bool {
        0 == self.count_valid()
    }

    /// Count valid entries in the cache.
    fn count_valid(&self) -> usize {
        let mut count = 0;
        let mut i = 0;
        while i < self.count {
            if self.lines[i].is_valid() {
                count += 1;
            }
            i += 1;
        }
        count
    }

    /// Get the number of valid entries in the cache.
    pub fn len(&self) -> usize {
        self.count_valid()
    }

    /// Check if an LBA is cached and valid.
    pub fn contains(&self, lba: u32) -> bool {
        self.lines[..self.count]
            .iter()
            .any(|line| line.lba == lba && line.is_valid())
    }

    /// Check if there's a valid entry at the given LBA (read-only, no mutation).
    fn find_valid(&self, lba: u32) -> Option<usize> {
        self.lines[..self.count]
            .iter()
            .position(|line| line.lba == lba && line.is_valid())
    }

    /// Get a sector from the cache. Returns `Some(&data)` on hit, `None` on miss.
    ///
    /// On a hit, the line is moved to the most-recently-used position.
    pub fn get(&mut self, lba: u32) -> Option<&[u8; 512]> {
        let pos = self.find_valid(lba)?;
        // Move to MRU position: shift elements after pos left, then place at end
        if pos != self.count - 1 {
            let data = self.lines[pos].data;
            // Shift elements left (from pos to count-2)
            for i in pos..self.count - 1 {
                self.lines[i] = self.lines[i + 1];
            }
            // Place at end (MRU position)
            self.lines[self.count - 1] = CacheLine { lba, data };
        }
        Some(&self.lines[self.count - 1].data)
    }

    /// Insert or update a sector in the cache.
    ///
    /// If the LBA is already cached, updates the data and moves to MRU.
    /// If the cache is full, evicts the LRU line (first valid line from front).
    /// This is called by the write path to invalidate overlapping ranges.
    pub fn insert_or_update(&mut self, lba: u32, data: &[u8; 512]) {
        // Check if LBA is already present in valid range
        if let Some(pos) = self.find_valid(lba) {
            // Update existing entry, move to MRU by shifting
            if pos != self.count - 1 {
                // Shift elements left
                for i in pos..self.count - 1 {
                    self.lines[i] = self.lines[i + 1];
                }
                // Place at end (MRU position) with updated data
                self.lines[self.count - 1] = CacheLine { lba, data: *data };
            } else {
                // Already at MRU position, just update data
                self.lines[pos].data = *data;
            }
            return;
        }

        // New entry: check if already at capacity (all slots used)
        if self.count >= CACHE_MAX_LINES {
            // Find LRU valid entry (first valid one from front)
            let mut lru_pos = 0;
            while lru_pos < self.count && !self.lines[lru_pos].is_valid() {
                lru_pos += 1;
            }
            // If we found a valid entry to evict, shift everything left
            if lru_pos < self.count {
                // Shift all lines after lru_pos left by one
                for i in lru_pos..self.count - 1 {
                    self.lines[i] = self.lines[i + 1];
                }
            }
            // Insert at count-1 position (replacing the evicted one)
            self.lines[self.count - 1] = CacheLine { lba, data: *data };
        } else {
            // Insert at the end (MRU position)
            self.lines[self.count] = CacheLine { lba, data: *data };
            self.count += 1;
        }
    }

    /// Invalidate all cache lines that overlap with the given LBA range.
    ///
    /// This is called when a write occurs - the cache must never return stale
    /// data after a write. The range is [start_lba, start_lba + n_sectors).
    ///
    /// This operation is race-safe under the kernel's IF=0 syscall discipline
    /// because it completes atomically without blocking.
    pub fn invalidate_range(&mut self, start_lba: u32, n_sectors: u32) {
        let end_lba = start_lba.saturating_add(n_sectors);
        for line in &mut self.lines[..self.count] {
            if line.is_valid() && lba_range_overlaps(line.lba, 1, start_lba, end_lba) {
                line.invalidate();
            }
        }
    }

    /// Invalidate the entire cache.
    /// Called on device change or re-mount.
    pub fn invalidate_all(&mut self) {
        for line in &mut self.lines[..self.count] {
            line.invalidate();
        }
        self.count = 0;
    }
}

impl Default for BlockCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Check if a single-sector range at [lba, lba+1) overlaps with a multi-sector range.
const fn lba_range_overlaps(
    single_lba: u32,
    single_count: u32,
    range_start: u32,
    range_end: u32,
) -> bool {
    let single_end = single_lba.saturating_add(single_count);
    single_lba < range_end && range_start < single_end
}

/// Host-testable block cache with configurable capacity.
/// This is used for unit tests where the full-capacity array would overflow stack.
#[derive(Debug, Clone)]
pub struct TestBlockCache<const N: usize> {
    lines: [CacheLine; N],
    count: usize,
}

/// clippy `new_without_default`: pre-existing breakage in D-38's commit
/// `595c428` (it made `TestBlockCache::new` public without the
/// companion), fixed here because `cargo xtask check` gates on
/// `-D warnings`. The lint's own suggestion, identical semantics: an
/// empty cache of capacity N.
impl<const N: usize> Default for TestBlockCache<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TestBlockCache<N> {
    /// Create a new empty test cache.
    pub const fn new() -> Self {
        Self {
            lines: [CacheLine::empty(u32::MAX); N],
            count: 0,
        }
    }

    /// Check if the cache is empty (no valid entries).
    pub fn is_empty(&self) -> bool {
        self.count == 0 || self.len() == 0
    }

    /// Count valid entries.
    fn count_valid(&self) -> usize {
        let mut count = 0;
        let mut i = 0;
        while i < self.count {
            if self.lines[i].is_valid() {
                count += 1;
            }
            i += 1;
        }
        count
    }

    /// Get the number of valid entries in the cache.
    pub fn len(&self) -> usize {
        self.count_valid()
    }

    /// Check if there's a valid entry at the given LBA.
    fn find_valid(&self, lba: u32) -> Option<usize> {
        self.lines[..self.count]
            .iter()
            .position(|line| line.lba == lba && line.is_valid())
    }

    /// Check if an LBA is cached and valid.
    pub fn contains(&self, lba: u32) -> bool {
        self.find_valid(lba).is_some()
    }

    /// Get a sector from the cache. Returns `Some(&data)` on hit, `None` on miss.
    /// On a hit, the line is moved to the most-recently-used position.
    pub fn get(&mut self, lba: u32) -> Option<&[u8; 512]> {
        let pos = self.find_valid(lba)?;
        // Move to MRU position: shift elements after pos left, then place at end
        if pos != self.count - 1 {
            let data = self.lines[pos].data;
            // Shift elements left (from pos to count-2)
            for i in pos..self.count - 1 {
                self.lines[i] = self.lines[i + 1];
            }
            // Place at end (MRU position)
            self.lines[self.count - 1] = CacheLine { lba, data };
        }
        Some(&self.lines[self.count - 1].data)
    }

    /// Insert or update a sector in the cache.
    pub fn insert_or_update(&mut self, lba: u32, data: &[u8; 512]) {
        // Check if LBA is already present in valid range
        if let Some(pos) = self.find_valid(lba) {
            // Update existing entry, move to MRU by shifting
            if pos != self.count - 1 {
                // Shift elements left
                for i in pos..self.count - 1 {
                    self.lines[i] = self.lines[i + 1];
                }
                // Place at end (MRU position)
                self.lines[self.count - 1] = CacheLine { lba, data: *data };
            } else {
                // Already at MRU position, just update data
                self.lines[pos].data = *data;
            }
            return;
        }

        // New entry: check if already at capacity (all slots used)
        if self.count >= N {
            // Find LRU valid entry (first valid one from front)
            let mut lru_pos = 0;
            while lru_pos < self.count && !self.lines[lru_pos].is_valid() {
                lru_pos += 1;
            }
            // If we found a valid entry to evict, shift everything left
            if lru_pos < self.count {
                for i in lru_pos..self.count - 1 {
                    self.lines[i] = self.lines[i + 1];
                }
            }
            // Insert at count-1 position (replacing the evicted one)
            self.lines[self.count - 1] = CacheLine { lba, data: *data };
        } else {
            // Insert at the end (MRU position)
            self.lines[self.count] = CacheLine { lba, data: *data };
            self.count += 1;
        }
    }

    /// Invalidate all cache lines that overlap with the given LBA range.
    pub fn invalidate_range(&mut self, start_lba: u32, n_sectors: u32) {
        let end_lba = start_lba.saturating_add(n_sectors);
        for line in &mut self.lines[..self.count] {
            if line.is_valid() && lba_range_overlaps(line.lba, 1, start_lba, end_lba) {
                line.invalidate();
            }
        }
    }

    /// Invalidate the entire cache.
    pub fn invalidate_all(&mut self) {
        for line in &mut self.lines[..self.count] {
            line.invalidate();
        }
        self.count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use a small cache for host tests to avoid stack overflow
    const TEST_CAPACITY: usize = 3;
    type TestCache = TestBlockCache<TEST_CAPACITY>;

    #[test]
    fn cache_is_empty_after_creation() {
        let cache = TestCache::new();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn insert_and_hit() {
        let mut cache = TestCache::new();
        let data = [0xABu8; 512];
        cache.insert_or_update(0, &data);
        assert!(!cache.is_empty());
        assert_eq!(cache.len(), 1);
        assert!(cache.contains(0));
        assert_eq!(cache.get(0), Some(&data));
    }

    #[test]
    fn miss_returns_none() {
        let mut cache = TestCache::new();
        assert!(cache.get(0).is_none());
    }

    #[test]
    fn lru_eviction_order() {
        let mut cache = TestCache::new();

        let data0 = [0x00u8; 512];
        let data1 = [0x01u8; 512];
        let data2 = [0x02u8; 512];
        cache.insert_or_update(0, &data0); // L0
        cache.insert_or_update(1, &data1); // L1
        cache.insert_or_update(2, &data2); // L2 (MRU)

        assert_eq!(cache.len(), 3);

        // Insert a new entry - should evict L0 (LRU)
        let data3 = [0x03u8; 512];
        cache.insert_or_update(3, &data3);

        // L0 should be evicted
        assert!(cache.get(0).is_none());
        // Others should still be present (L1, L2, L3)
        assert!(cache.contains(1));
        assert!(cache.contains(2));
        assert!(cache.contains(3));
    }

    #[test]
    fn get_moves_to_mru() {
        let mut cache = TestCache::new();
        let data0 = [0x00u8; 512];
        let data1 = [0x01u8; 512];
        let data2 = [0x02u8; 512];

        cache.insert_or_update(0, &data0);
        cache.insert_or_update(1, &data1);
        cache.insert_or_update(2, &data2);

        // Get L0 - should move it to MRU (before L2)
        let _ = cache.get(0);

        // Now L1 should be LRU, L2 should still be MRU
        // Insert new entry - should evict L1
        let data3 = [0x03u8; 512];
        cache.insert_or_update(3, &data3);

        // L0 should still be present (was accessed, moved to MRU)
        assert!(cache.contains(0));
        // L1 should be evicted (was LRU and not accessed)
        assert!(cache.get(1).is_none());
    }

    #[test]
    fn update_existing_moves_to_mru() {
        let mut cache = TestCache::new();
        let data0 = [0x00u8; 512];
        let data1 = [0x01u8; 512];
        let data2 = [0x02u8; 512];

        cache.insert_or_update(0, &data0);
        cache.insert_or_update(1, &data1);
        cache.insert_or_update(2, &data2);

        // Update L0 with new data - should move to MRU
        let data0_updated = [0xFFu8; 512];
        cache.insert_or_update(0, &data0_updated);

        assert_eq!(cache.get(0), Some(&data0_updated));
        assert!(cache.contains(0));
        assert!(cache.contains(1));
        assert!(cache.contains(2));
    }

    #[test]
    fn invalidate_overlapping_range() {
        let mut cache = TestCache::new();
        let data0 = [0x00u8; 512];
        let data1 = [0x01u8; 512];
        let data2 = [0x02u8; 512];

        cache.insert_or_update(0, &data0); // LBA 0
        cache.insert_or_update(1, &data1); // LBA 1
        cache.insert_or_update(2, &data2); // LBA 2

        // Invalidate LBA 1 with write
        cache.invalidate_range(1, 1);

        assert!(cache.get(0).is_some());
        assert!(cache.get(1).is_none()); // Invalidated
        assert!(cache.get(2).is_some());
    }

    #[test]
    fn invalidate_range_covers_multiple_lines() {
        // Need capacity >= 10 to test invalidation properly
        const LARGE_CAPACITY: usize = 10;
        type LargeCache = TestBlockCache<LARGE_CAPACITY>;
        let mut cache = LargeCache::new();

        for i in 0..10u32 {
            let mut data = [0u8; 512];
            data[0] = i as u8;
            cache.insert_or_update(i, &data);
        }

        // Invalidate LBA 3-5 (write at 3, 3 sectors)
        cache.invalidate_range(3, 3);

        assert!(cache.get(0).is_some());
        assert!(cache.get(1).is_some());
        assert!(cache.get(2).is_some());
        assert!(cache.get(3).is_none()); // Invalidated
        assert!(cache.get(4).is_none()); // Invalidated
        assert!(cache.get(5).is_none()); // Invalidated
        assert!(cache.get(6).is_some());
        assert!(cache.get(7).is_some());
        assert!(cache.get(8).is_some());
        assert!(cache.get(9).is_some());

        // Count should reflect only valid entries
        assert_eq!(cache.len(), 7);
    }

    #[test]
    fn invalidate_all_clears_cache() {
        let mut cache = TestCache::new();
        for i in 0..5u32 {
            let data = [i as u8; 512];
            cache.insert_or_update(i, &data);
        }
        assert_eq!(cache.len(), 3); // At capacity (3), so only 3 valid entries (0,1,2 evict 3,4)

        cache.invalidate_all();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn lba_range_overlaps_detects_overlap() {
        // Single sector at LBA 5
        assert!(lba_range_overlaps(5, 1, 0, 10)); // Overlaps with [0,10)
        assert!(lba_range_overlaps(5, 1, 5, 6)); // Exact match
        assert!(lba_range_overlaps(5, 1, 3, 7)); // Partial overlap
        assert!(!lba_range_overlaps(5, 1, 10, 20)); // No overlap
        assert!(!lba_range_overlaps(5, 1, 6, 10)); // No overlap
    }
}

// --- Damage tracking for dirty rectangles ------------------------------------

/// Maximum number of dirty rectangles tracked simultaneously.
/// 8 is a practical bound: most frames have only a few regions of change
/// (cursor movement, window blits, band repaint), and the array is stack-allocated.
pub const MAX_DAMAGE_RECTS: usize = 8;

/// A pixel rectangle tracked for damage. All fields are pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DamageRect {
    /// Top-left corner X coordinate in pixels
    pub x: u32,
    /// Top-left corner Y coordinate in pixels
    pub y: u32,
    /// Width in pixels
    pub w: u32,
    /// Height in pixels
    pub h: u32,
}

impl DamageRect {
    /// Create a new damage rectangle.
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// Returns true if this rectangle is empty (zero width or height).
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Returns the area in pixels.
    pub const fn area(&self) -> u64 {
        (self.w as u64).saturating_mul(self.h as u64)
    }

    /// Returns true if `other` overlaps or is adjacent to this rectangle.
    pub fn overlaps_or_adjacent(&self, other: &Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        let self_right = self.x.saturating_add(self.w);
        let self_bottom = self.y.saturating_add(self.h);
        let other_right = other.x.saturating_add(other.w);
        let other_bottom = other.y.saturating_add(other.h);
        // Overlap or adjacency: max(left1, left2) <= min(right1, right2) - 1 for adjacency
        self.x < other_right
            && other.x < self_right
            && self.y < other_bottom
            && other.y < self_bottom
    }

    /// Merge `other` into `self`, producing the union rectangle.
    /// Returns false if either rectangle is empty.
    ///
    /// The four union edges are computed **before** any field is written. The
    /// previous form moved `self.x`/`self.y` first and then derived the right
    /// and bottom edges from the already-moved origin plus the *old* width, so
    /// merging a rect that lay left of or above `self` collapsed the result
    /// instead of growing it: `(100,100,12,18) ∪ (100,96,12,18)` became
    /// `(100,96,12,18)` and lost the first rect's bottom four rows. The
    /// compositor merges the erased and the new cursor rectangles on every
    /// pointer report (D-53), so on real hardware a small upward move never
    /// damaged — and therefore never flushed — the old pointer's tail rows:
    /// the pointer left a trail (D-54). Union must be order-independent; the
    /// tests below pin that.
    pub fn merge(&mut self, other: &Self) -> bool {
        if self.is_empty() {
            *self = *other;
            return !self.is_empty();
        }
        if other.is_empty() {
            return true;
        }
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = self
            .x
            .saturating_add(self.w)
            .max(other.x.saturating_add(other.w));
        let bottom = self
            .y
            .saturating_add(self.h)
            .max(other.y.saturating_add(other.h));
        *self = Self::new(
            left,
            top,
            right.saturating_sub(left),
            bottom.saturating_sub(top),
        );
        true
    }

    /// Check if this rectangle intersects the console band.
    /// The band is [0, band_rows).
    pub fn intersects_band(&self, band_rows: u32) -> bool {
        if self.is_empty() || self.y >= band_rows.saturating_add(self.h) {
            return false;
        }
        let band_bottom = band_rows;
        self.y < band_bottom && self.y.saturating_add(self.h) > 0
    }

    /// Clip this rectangle to be within the framebuffer bounds.
    /// Returns an empty rect if it's entirely outside.
    pub fn clip_to_bounds(&self, fb_width: u32, fb_height: u32) -> Self {
        if self.is_empty() || self.x >= fb_width || self.y >= fb_height {
            return Self::new(0, 0, 0, 0);
        }
        let clipped_x = self.x.min(fb_width - 1);
        let clipped_y = self.y.min(fb_height - 1);
        let clipped_w = (clipped_x + self.w).min(fb_width).saturating_sub(clipped_x);
        let clipped_h = (clipped_y + self.h)
            .min(fb_height)
            .saturating_sub(clipped_y);
        Self::new(clipped_x, clipped_y, clipped_w, clipped_h)
    }
}

/// Policy for damage tracking in the compositor.
///
/// This implements dirty-rectangle accumulation with merge/clamp/band-awareness.
/// The tracker accumulates damage regions and decides when to do a full flush
/// vs. a partial flush of dirty regions only.
#[derive(Debug, Clone)]
pub struct DamageTracker {
    /// Accumulated dirty rectangles
    rects: [DamageRect; MAX_DAMAGE_RECTS],
    /// Number of valid rectangles
    count: usize,
}

impl Default for DamageTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl DamageTracker {
    /// Create a new empty damage tracker.
    pub const fn new() -> Self {
        Self {
            rects: [DamageRect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            }; MAX_DAMAGE_RECTS],
            count: 0,
        }
    }

    /// Check if there is any accumulated damage.
    pub fn is_empty(&self) -> bool {
        self.count == 0 || self.rects[..self.count].iter().all(|r| r.is_empty())
    }

    /// Count of non-empty damage rectangles.
    pub fn len(&self) -> usize {
        self.rects[..self.count]
            .iter()
            .filter(|r| !r.is_empty())
            .count()
    }

    /// Returns true if we should do a full flush instead of partial.
    /// The threshold is 50% of screen area: cheaper than many small blits
    /// when damage covers half the screen or more.
    ///
    /// For a 1280x800 screen: full area = 1,024,000 px. Threshold = 512,000 px.
    pub fn should_full_flush(&self, fb_width: u32, fb_height: u32) -> bool {
        let total_area = (fb_width as u64).saturating_mul(fb_height as u64);
        let threshold = total_area / 2; // 50% threshold
        let total_damage = self.rects[..self.count]
            .iter()
            .map(|r| r.area())
            .sum::<u64>();
        // If damage exceeds threshold, full flush is cheaper
        total_damage > threshold
    }

    /// Add a damage rectangle. Rects are merged if they overlap or are adjacent.
    /// Returns true on success, false if the tracker is full.
    ///
    /// The rect is clipped to framebuffer bounds first.
    pub fn add(&mut self, rect: DamageRect, fb_width: u32, fb_height: u32) -> bool {
        let clipped = rect.clip_to_bounds(fb_width, fb_height);
        if clipped.is_empty() {
            return true; // Ignore empty damage
        }

        // Try to merge with existing rects
        for i in 0..self.count {
            if self.rects[i].overlaps_or_adjacent(&clipped) {
                self.rects[i].merge(&clipped);
                return true;
            }
        }

        // Need a new slot
        if self.count >= MAX_DAMAGE_RECTS {
            return false; // Full - caller should handle by either:
            // (a) doing a full flush, or
            // (b) dropping oldest rects, or
            // (c) using a larger MAX_DAMAGE_RECTS
        }

        self.rects[self.count] = clipped;
        self.count += 1;
        true
    }

    /// Reset the tracker (called after a flush).
    pub fn clear(&mut self) {
        self.count = 0;
        self.rects = [DamageRect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        }; MAX_DAMAGE_RECTS];
    }

    /// Get the total area of all damage rectangles.
    pub fn total_area(&self) -> u64 {
        self.rects[..self.count].iter().map(|r| r.area()).sum()
    }

    /// Iterate over all damage rectangles.
    pub fn iter(&self) -> impl Iterator<Item = &DamageRect> {
        self.rects[..self.count].iter()
    }
}

/// Check if a damage rect needs special handling for band-interaction.
/// A rect that intersects the band must not span across the band boundary
/// because the top band is painted by the text mirror and the bottom
/// by the compositor.
///
/// Returns the rect split at the band boundary if needed, or the original
/// rect if it's entirely within one side.
pub fn split_at_band(rect: &DamageRect, band_rows: u32) -> Option<(DamageRect, DamageRect)> {
    if rect.is_empty() {
        return None;
    }
    let rect_bottom = rect.y.saturating_add(rect.h);
    if rect.y < band_rows && rect_bottom > band_rows {
        // Split at band boundary
        let top = DamageRect::new(rect.x, rect.y, rect.w, band_rows.saturating_sub(rect.y));
        let bottom = DamageRect::new(
            rect.x,
            band_rows,
            rect.w,
            rect_bottom.saturating_sub(band_rows),
        );
        Some((top, bottom))
    } else {
        None
    }
}

// --- Yield-park policy (F1.5 §2 increment 1, D-38 widened, D-49) ------------

/// Should a second yield **in the same PIT tick** park instead of handing the
/// CPU to a runnable peer?
///
/// The measured D-49 defect is two poll loops (the shell and the Demo app)
/// ping-ponging at full speed. `sys_yield` already parks a *lone* poller
/// (`next == frame`); this policy extends the idle window to a yield that has
/// a runnable peer but is the **second** yield of the tick. The first yield
/// still hands off (so no peer is starved); a repeat inside the same tick
/// parks one `sti; hlt; cli` step, and IRQ0 (100 Hz) ends it. Result: at most
/// one context-switch round per tick per process, never a busy loop.
///
/// Fail-closed rules (packet §4):
/// - `now_tick == 0` is "the PIT is not armed": never park on a frozen clock.
/// - `last_tick > now_tick` is a backwards tick (a wrap or a lost update):
///   never treat it as "same tick".
/// - Only an exact same-tick repeat parks. Everything else yields normally.
pub const fn should_park_yield(last_tick: u64, now_tick: u64) -> bool {
    now_tick != 0 && last_tick == now_tick
}

/// Should this yield hand control to the scheduler?
///
/// The coalescing decision is the **complement** of the park policy: a
/// same-tick repeat yield must not hand off, so the park it takes is on the
/// caller's own, unswitched context. Handing off first and parking after
/// would leave the peer's CR3, `current_pid` and FPU installed while the
/// caller's kernel RSP is still live — the layer-A F1 identity violation.
pub const fn yield_should_switch(last_tick: u64, now_tick: u64) -> bool {
    !should_park_yield(last_tick, now_tick)
}

/// May this yield park? `switched` means the scheduler performed the
/// hardware half of a switch for this yield (`sched::resume_context` installed
/// the peer's CR3/`current_pid`/FPU) and has not yet swapped `rsp`/`iretq`.
///
/// **Never on a switched context.** The park would spend up to one tick in a
/// half-switched context, on the caller's kernel stack while `current_pid`
/// names the peer, and would delay the peer's start by up to a tick
/// (layer-A F1). A park is legal only when the scheduler returned the
/// caller's own frame.
pub const fn may_park_yield(switched: bool) -> bool {
    !switched
}

// --- Combined-mode service pump policy (packet 46, §8 F3) -------------------

/// Whether one bounded services step is due in this PIT tick.
///
/// This is the cadence gate for the tabshell combined-mode pump (packet 46
/// §2 increment 3): at most **one** stack poll per PIT tick, on the shell's
/// own yield. The packet pins the exact predicate — `now != 0 && last != now`
/// — so the tick-gate vectors below are written against those two clauses,
/// not against a re-derived rule (the critic's F3).
///
/// Fail-closed rules:
/// - `now_tick == 0` is "the PIT is not armed": a frozen clock never fires.
/// - `last_tick == now_tick` is "already pumped this tick": never twice.
/// - Any other pair is a new observation and fires **once**; `last` is then
///   updated to `now`, so even a wrapped/backwards tick cannot make the pump
///   fire repeatedly inside one tick. The raw boolean complement of
///   [`should_park_yield`] would fire on a frozen clock; this does not, which
///   is exactly why the two clauses are written out.
pub const fn service_due(last_tick: u64, now_tick: u64) -> bool {
    now_tick != 0 && last_tick != now_tick
}

// --- Listener half-open policy (D-58) ---------------------------------------

/// How long a service listener may sit in the half-open state (SYN received,
/// handshake not completed) before its pump must release the connection.
///
/// smoltcp only aborts a socket on a timer when one is configured, and the
/// netlog listener deliberately configures **no** idle timeout (a quiet
/// established client must live between log lines). That leaves one
/// unbounded state: an abandoned handshake keeps the listener's 4-tuple
/// pinned, so every later SYN from a new endpoint matches no socket and the
/// service is deaf for the rest of the boot. Ten seconds is far above any
/// legitimate LAN handshake (the initial RTO is 1 s) and covers several
/// SYN-ACK retransmissions before the connection is declared dead.
pub const HALF_OPEN_DEADLINE_MS: u64 = 10_000;

/// The bound must exceed TCP's 1 s initial RTO, or a normal LAN handshake
/// could be cut; checked at compile time so the constant cannot drift.
const _: () = assert!(HALF_OPEN_DEADLINE_MS >= 1_000);

/// Has a half-open listener's deadline expired? `deadline_ms == 0` means
/// "no half-open observed", so a zeroed field never fires — the same
/// frozen-clock fail-closed rule as [`service_due`].
pub const fn half_open_expired(deadline_ms: u64, now_ms: u64) -> bool {
    deadline_ms != 0 && now_ms >= deadline_ms
}

// --- PPM screenshot encoding (packet 46 §2 increment 1) ---------------------

/// Largest supported dump width in pixels. The validated framebuffer is
/// bounded by [`crate::fb`]'s 2048-pixel ceiling
/// (`kernel/src/fb.rs::MAX_WIDTH`); the row helper is width-agnostic, the
/// caller's row buffer is not.
pub const PPM_MAX_WIDTH: usize = 2048;

/// Encode the binary P6 header `P6\n<width> <height>\n255\n` into `out`.
///
/// Returns the header length, or `None` when the geometry is unusable
/// (a zero dimension or a width above [`PPM_MAX_WIDTH`]) or `out` is too
/// small. A short buffer is **refused**, never silently truncated: a
/// truncated header would make the client's parser read pixels as a width.
pub fn ppm_header(width: usize, height: usize, out: &mut [u8]) -> Option<usize> {
    if width == 0 || height == 0 || width > PPM_MAX_WIDTH {
        return None;
    }
    let mut len = 0usize;
    for byte in b"P6\n" {
        *out.get_mut(len)? = *byte;
        len += 1;
    }
    len = put_decimal(out, len, width)?;
    *out.get_mut(len)? = b' ';
    len += 1;
    len = put_decimal(out, len, height)?;
    for byte in b"\n255\n" {
        *out.get_mut(len)? = *byte;
        len += 1;
    }
    Some(len)
}

/// Decimal text for `value`, high digit first, into `out[len..]`.
/// `None` only when `out` cannot hold the digits.
fn put_decimal(out: &mut [u8], mut len: usize, mut value: usize) -> Option<usize> {
    let mut digits = [0u8; 20];
    let mut count = 0usize;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for index in (0..count).rev() {
        *out.get_mut(len)? = digits[index];
        len += 1;
    }
    Some(len)
}

/// Encode one framebuffer row: each `0x00RRGGBB` pixel becomes the three
/// bytes `R, G, B` P6 requires (3 bytes per pixel, not the 4-byte
/// framebuffer element). Returns the bytes written, or `None` when `out`
/// cannot hold `pixels.len() * 3` — refused whole, never partially.
pub fn ppm_row(pixels: &[u32], out: &mut [u8]) -> Option<usize> {
    let needed = pixels.len().checked_mul(3)?;
    if out.len() < needed {
        return None;
    }
    let (chunks, _rest) = out.as_chunks_mut::<3>();
    for (pixel, chunk) in pixels.iter().zip(chunks.iter_mut()) {
        chunk[0] = ((pixel >> 16) & 0xFF) as u8;
        chunk[1] = ((pixel >> 8) & 0xFF) as u8;
        chunk[2] = (pixel & 0xFF) as u8;
    }
    Some(needed)
}

// --- USB stalled-frame policy (layer-A F2) ----------------------------------

/// Distinct controller frames (each ≈ 1 ms on the UHCI 1 kHz frame timer) a
/// transfer may stay untouched before the pipe is declared dead.
pub const STALLED_FRAME_LIMIT: u32 = 64;

/// "No frame observed yet" sentinel: FRNUM is 11 bits, so no real value.
pub const STALLED_FRAME_NONE: u16 = u16::MAX;

/// One **cadence-independent** stall step over the controller's frame number.
///
/// The counter increments at most once per observed frame value, so a burst
/// of polls inside one 1 ms frame can never reach the limit — the layer-A F2
/// defect, where a public non-blocking `gfx_event_read` busy-poller latched
/// the USB keyboard/pointer dead for the rest of the boot. A healthy
/// controller changes the frame number every 1 ms; the caller resets the step
/// on completion, on NAK progress, and on NAK entry.
pub const fn stalled_frame_step(count: u32, counted_frame: u16, frame: u16) -> (u32, u16, bool) {
    if frame == counted_frame {
        (count, frame, false)
    } else {
        let next = count.saturating_add(1);
        (next, frame, next >= STALLED_FRAME_LIMIT)
    }
}

// --- Fault-resume policy (tab-shell packet §7-F1, D-47) ---------------------

/// Which frame a CPL3 fault must resume.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FaultResume {
    /// Resume the next `Ready` process with a full context switch: a spawned
    /// child's fault hands control back to the process tree (the shell).
    Ready,
    /// PID0's idle frame — the `load::idle_resume` 5 s reboot path.
    Idle,
}

/// The fault-resume decision, pure and host-testable (D-12: kernel-side policy
/// that must be host-testable lives here).
///
/// A **spawned child's** fault resumes the process tree, but only when a
/// `Ready` candidate actually exists. A faulting process with **no parent**
/// (the shell, or the boot proof) keeps the PID0 idle-frame last resort
/// **even when an unrelated `Ready` app exists**: resuming that app would
/// leave a live UI with no shell and no diagnostics — the packet's §4.1
/// orphan. The `(false, true) -> Idle` row is the invariant; a resume scan
/// that ignored `has_parent` would make it `Ready`.
pub const fn fault_resume(has_parent: bool, has_ready_candidate: bool) -> FaultResume {
    if has_parent && has_ready_candidate {
        FaultResume::Ready
    } else {
        FaultResume::Idle
    }
}

// --- Idle accounting + the periodic boot-ring report (D-53) ----------------

/// Cadence of the on-screen `idle:`/`net:` report, in milliseconds.
///
/// The report exists so the operator's photograph proves the idle fix without
/// any network. One line every five seconds keeps the mirrored console's
/// 50-row band from scrolling the boot markers off the panel (12 lines/min).
pub const IDLE_REPORT_PERIOD_MS: u64 = 5_000;

/// Rolling idle percentage from **parked-tick** and observed-tick counts.
///
/// The kernel's only preemptible wakeup is IRQ0 (100 Hz), so one `sti; hlt;
/// cli` park spends at most one tick: `parked / ticks` is the fraction of PIT
/// ticks the CPU slept through. Fail-closed rules:
/// - `ticks == 0` is "no window yet": report 0, never a division by zero and
///   never a fabricated 100 %.
/// - `parked >= ticks` clamps to 100: a park can be woken by an interrupt that
///   is not IRQ0 in a future PIC configuration, so the ratio is never > 100.
///
/// `parked` must be the **per-tick parked latch** count, never a park-call
/// count: a busy-spinning loop that never parks reports 0, and a loop that
/// parks once per tick reports 100. Counting park *calls* made neither
/// distinction (D-54's honesty gap — the operator's `idle: 100%` with the fan
/// at full could not tell a park from a spin).
pub const fn idle_percent(parked: u64, ticks: u64) -> u8 {
    if ticks == 0 {
        return 0;
    }
    let percent = parked.saturating_mul(100) / ticks;
    if percent > 100 { 100 } else { percent as u8 }
}

/// The honest window arithmetic: `(parked_ticks, total_ticks)` deltas since
/// the previous report, in percent.
///
/// Saturating subtraction makes a wrapped or re-read counter a 0 % window
/// rather than an enormous ratio (fail-closed: never fabricate idle).
pub const fn idle_window(
    previous_parked_ticks: u64,
    parked_ticks: u64,
    previous_total_ticks: u64,
    total_ticks: u64,
) -> u8 {
    idle_percent(
        parked_ticks.saturating_sub(previous_parked_ticks),
        total_ticks.saturating_sub(previous_total_ticks),
    )
}

/// The smallest framebuffer row the pointer may occupy.
///
/// The mirrored text console owns rows `0..band_rows`, and both
/// `flush_full` and `flush_dirty` deliberately skip them so a compositor
/// flush can never clobber the boot markers the operator photographs. A
/// pointer drawn inside that band would be restored in the shadow surface but
/// never flushed — it would smear or vanish at the top of the panel. Clamping
/// the pointer to `band_rows` (or 0 when no band exists) keeps every drawn
/// pointer pixel inside a row the flush writes.
pub const fn cursor_min_y(band_rows: Option<usize>) -> i32 {
    match band_rows {
        Some(rows) => rows as i32,
        None => 0,
    }
}

/// Clamp the pointer's row into `[band_rows, framebuffer_height)`, the only
/// rows the compositor both owns and flushes.
///
/// `band_rows` is already bounded by the framebuffer height
/// ([`console_band_rows`]), but a caller-supplied value may not be: the bounds
/// are ordered here so `clamp` can never panic on `min > max` (a full-panel
/// band pins the pointer to the last row instead).
pub fn clamp_cursor_y(y: i32, band_rows: Option<usize>, framebuffer_height: u32) -> i32 {
    let last = framebuffer_height.saturating_sub(1) as i32;
    let min = cursor_min_y(band_rows).min(last);
    y.clamp(min, last)
}

/// Clamp the pointer's column into `[0, framebuffer_width)`.
pub fn clamp_cursor_x(x: i32, framebuffer_width: u32) -> i32 {
    x.clamp(0, framebuffer_width.saturating_sub(1) as i32)
}

/// Is the periodic report due at `now_ms`? `last_ms` is the previous report.
///
/// - `period_ms == 0` would fire on every pass: refused (never a hot loop).
/// - `now_ms == 0` is "the clock is not armed yet": never report on a frozen
///   clock, whose `last + period` test could otherwise latch true forever.
/// - A backwards `now_ms` (a lost update) never fires; the caller keeps its
///   `last_ms`, so the next forward observation reports normally.
pub const fn report_due(last_ms: u64, now_ms: u64, period_ms: u64) -> bool {
    period_ms != 0 && now_ms != 0 && now_ms >= last_ms.saturating_add(period_ms)
}

// --- The fixed status bar (D-54) -------------------------------------------

/// DHCP outcome shown by the status bar: the lazy attempt is armed and no
/// answer has arrived yet.
pub const DHCP_PENDING: u8 = 0;
/// DHCP outcome: a lease was accepted; the address is meaningful.
pub const DHCP_OK: u8 = 1;
/// DHCP outcome: the attempt's deadline passed without a lease.
pub const DHCP_TIMEOUT: u8 = 2;

/// Status-bar redraw cadence in PIT ticks (100 Hz → one redraw every five
/// seconds, the same window the idle percentage averages over).
pub const STATUS_BAR_PERIOD_TICKS: u64 = 500;

/// Is the status-bar redraw due at `now_tick`? Units are PIT ticks; the
/// rules are [`report_due`]'s: zero now (the PIT is not armed) never draws,
/// and a backwards tick never fires.
pub const fn status_bar_due(last_tick: u64, now_tick: u64) -> bool {
    report_due(last_tick, now_tick, STATUS_BAR_PERIOD_TICKS)
}

/// Fixed-capacity writer for the status-bar row: writes what fits and drops
/// the rest. The bar is ONE screen row, so truncation is the only
/// alternative to wrapping into a scroll.
struct BarWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl core::fmt::Write for BarWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let room = self.buf.len().saturating_sub(self.len);
        let n = s.len().min(room);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// One status-bar snapshot: the values the kernel sampled for this redraw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusBar {
    /// The parked-tick window, 0..=100.
    pub idle_percent: u8,
    /// Driver-boundary frame counters.
    pub tx: u64,
    pub rx: u64,
    pub err: u64,
    /// One of [`DHCP_PENDING`], [`DHCP_OK`], [`DHCP_TIMEOUT`].
    pub dhcp: u8,
    /// The sshd listener is armed.
    pub sshd_up: bool,
    /// CPU temperature in C, `None` when the DTS gave no valid reading.
    pub temp_c: Option<u8>,
    /// Fan tachometer RPM, `None` when the Apple SMC did not answer.
    pub fan_rpm: Option<u16>,
}

impl StatusBar {
    /// Compose the fixed bar into `out`, returning the written length
    /// (never more than `out.len()`; a longer line is truncated, never
    /// wrapped):
    ///
    /// `idle: NN%  net: tx=T rx=R err=E  dhcp: pending|OK|TIMEOUT  sshd: up  temp: NC fan: Nrpm`
    ///
    /// The double spaces are field separators the lane parser relies on.
    /// Every input is a snapshot value, so the function is pure and
    /// host-testable; the kernel draws the row and mirrors it to serial.
    pub fn render(&self, out: &mut [u8]) -> usize {
        use core::fmt::Write as _;
        let mut writer = BarWriter { buf: out, len: 0 };
        let Self {
            idle_percent,
            tx,
            rx,
            err,
            dhcp,
            sshd_up,
            temp_c,
            fan_rpm,
        } = *self;
        let _ = write!(
            writer,
            "idle: {idle_percent}%  net: tx={tx} rx={rx} err={err}  dhcp: "
        );
        match dhcp {
            DHCP_OK => {
                let _ = write!(writer, "OK");
            }
            DHCP_TIMEOUT => {
                let _ = write!(writer, "TIMEOUT");
            }
            // Pending, and any unknown state, reads as pending: the bar never
            // claims a lease it does not have.
            _ => {
                let _ = write!(writer, "pending");
            }
        }
        let _ = write!(writer, "  sshd: {}", if sshd_up { "up" } else { "down" });
        // Thermal telemetry last: the row truncates at the console width, so
        // the boot-critical fields keep their columns on a narrow console.
        match temp_c {
            Some(temp) => {
                let _ = write!(writer, "  temp: {temp}C");
            }
            None => {
                let _ = write!(writer, "  temp: --");
            }
        }
        match fan_rpm {
            Some(rpm) => {
                let _ = write!(writer, " fan: {rpm}rpm");
            }
            None => {
                let _ = write!(writer, " fan: --");
            }
        }
        writer.len
    }
}

// --- CPU power and thermal policy (the fan fix) ---------------------------

/// `IA32_PERF_CTL`'s FID (bus ratio) field, bits 15:8. The SDM defines only
/// the 16-bit target-state value (bits 15:0) and leaves its layout
/// model-specific; this FID-over-VID split is the Merom one — coreboot's
/// Core 2 SpeedStep code programs `busratio << 8 | vid` — and it is the
/// split this machine's observed boot pair decodes under (`0x0B25` = FID 11,
/// VID 0x25).
pub const fn perf_ctl_fid(perf_ctl: u64) -> u8 {
    ((perf_ctl >> 8) & 0xFF) as u8
}

/// The same `IA32_PERF_CTL` value with the FID clamped to `fid`, keeping the
/// VID (bits 7:0) the firmware programmed and every higher bit untouched.
///
/// This is a **frequency** clamp, never a voltage guess: without ACPI `_PSS`
/// the lowest P-state's VID is unknown, so the voltage the current state
/// needs is kept and only the multiplier drops.
pub const fn perf_ctl_low(perf_ctl: u64, fid: u8) -> u64 {
    (perf_ctl & !0xFF00) | ((fid as u64) << 8)
}

/// `IA32_PERF_CTL`'s VID (voltage id) field, bits 7:0 — the VID half of the
/// Merom-model split of the 16-bit target-state value (see
/// [`perf_ctl_fid`]; coreboot's Core 2 SpeedStep code programs
/// `busratio << 8 | vid`, and the observed boot pair `0x0B25` decodes as
/// FID 11 / VID 0x25). Reported verbatim in the readback-failure evidence so
/// the next hardware cycle can show exactly which (FID, VID) pair the CPU
/// was asked for.
pub const fn perf_ctl_vid(perf_ctl: u64) -> u8 {
    (perf_ctl & 0xFF) as u8
}

/// The VID the CPU pairs with `low_fid`, from `IA32_PERF_STATUS` on Core 2:
/// bits 63:48 hold its lowest (FID, VID) state and bits 47:32 its highest. The
/// layout is not in the SDM, so it is believed only when the highest state is
/// no slower than the one the firmware booted in and the lowest really is
/// `low_fid` at no more voltage than either. The MacBook2,1 reads `0613_0d2b_0600_0d2b`.
pub const fn perf_status_low_vid(status: u64, boot_ctl: u64, low_fid: u8) -> Option<u8> {
    let (lowest, highest) = (status >> 48, (status >> 32) & 0xFFFF);
    let vid = perf_ctl_vid(lowest);
    if perf_ctl_fid(highest) >= perf_ctl_fid(boot_ctl)
        && fid_is_sane(perf_ctl_fid(highest))
        && vid <= perf_ctl_vid(boot_ctl)
        && perf_ctl_fid(lowest) == low_fid
        && vid != 0
        && vid <= perf_ctl_vid(highest)
    {
        Some(vid)
    } else {
        None
    }
}

/// The `mwait` hint for the deepest state in CPUID leaf 5's EDX (four bits per
/// C-state: its number of sub-states). Capped at C4, the deepest one Debian's
/// idle driver uses on the MacBook2,1; the hint is `(C-state - 1) << 4 | sub`.
pub const fn deepest_mwait_hint(leaf5_edx: u32) -> u32 {
    let mut state = 4;
    while state > 1 {
        let sub_states = (leaf5_edx >> (state * 4)) & 0xF;
        if sub_states > 0 {
            let sub = if sub_states > 1 { 1 } else { 0 };
            return (state - 1) << 4 | sub;
        }
        state -= 1;
    }
    0
}

/// The modeled bits of `IA32_PERF_CTL`: the 16-bit target-state value (the
/// Merom FID 15:8 / VID 7:0 split) plus bit 32 (IDA). Bits 31:16 and 63:33
/// are SDM-reserved, so a readback comparison must not require them to echo:
/// a CPU that sanitizes its reserved bits (or leaves stale garbage there)
/// must not turn a correct retreat into a false negative. [`perf_ctl_pair`]
/// writes exactly this mask.
pub const PERF_CTL_MODELED_BITS: u64 = 0x1_0000_FFFF;

/// `GenuineIntel`, exactly as CPUID.0 leaf 0 returns it (SDM Vol.2A): the
/// register triple is EBX="Genu" `0x756E6547`, **EDX**="ineI" `0x49656E69`,
/// **ECX**="ntel" `0x6C65746E`. The order matters: the kernel used to compare
/// the ECX/EDX halves swapped and declared every real Intel CPU "not Intel"
/// (issue #26 — the `pstate: not an Intel CPU` line on a Merom).
pub const fn genuine_intel(ebx: u32, edx: u32, ecx: u32) -> bool {
    ebx == 0x756E_6547 && edx == 0x4965_6E69 && ecx == 0x6C65_746E
}

/// CPUs whose EIST the governor may drive. At v1 this is exactly the
/// MacBook2,1's Merom (family 6 model 15): `IA32_PERF_CTL`/`IA32_PERF_STATUS`
/// semantics are documented for it, and the ratio->MHz math below is the
/// T7400's. Any other family/model keeps the governor off with an honest
/// message instead of assuming another SKU's ratios.
pub const fn eist_supported(family: u8, model: u8) -> bool {
    family == 6 && model == 15
}

/// Merom's lowest bus ratio: FID 6 = 1.0 GHz at the 166 MHz FSB (Debian's
/// measured idle state on this machine, issue #10 evidence).
pub const PSTATE_FID_MIN: u8 = 6;
/// Upper bound for an *observed* ratio: no Merom SKU exceeds 14 (T7600), so
/// anything above this is a garbage MSR read (a zeroed/emulated register),
/// never a real multiplier. Treated as "EIST cannot be trusted", not clamped.
pub const PSTATE_FID_SANE_MAX: u8 = 20;

/// Whether a ratio read from an MSR is a plausible Merom multiplier.
pub const fn fid_is_sane(fid: u8) -> bool {
    fid >= PSTATE_FID_MIN && fid <= PSTATE_FID_SANE_MAX
}

/// Merom bus-clock base: 166 2/3 MHz (FSB 667 MT/s), as MHz from a bus ratio,
/// in exact integer form `fid * 500 / 3` — 6 -> 1000 MHz, 13 -> 2166 MHz
/// (the T7400's max). Truncating, never rounding up: the bar must not claim a
/// clock the part cannot reach.
pub const fn eist_mhz(fid: u8) -> u32 {
    (fid as u32) * 500 / 3
}

/// `IA32_PERF_STATUS`'s current ratio, bits 15:8 — the FID half of the
/// Merom-model split of the 16-bit current-state value (see
/// [`perf_ctl_fid`]: the SDM leaves bits 15:0's layout model-specific;
/// coreboot's Core 2 code and this machine's observed `0x0B25` boot pair
/// both decode FID above VID).
pub const fn perf_status_fid(status: u64) -> u8 {
    ((status >> 8) & 0xFF) as u8
}

/// `IA32_PERF_STATUS`'s current voltage ID, bits 7:0 — the VID half of the
/// Merom-model split, the same field position `IA32_PERF_CTL` takes its VID
/// from (see [`perf_ctl_fid`]). A transition only counts as applied when
/// STATUS reports back BOTH the requested FID and the requested VID: a
/// candidate that reaches the ratio at the wrong voltage is not the
/// requested state.
pub const fn perf_status_vid(status: u64) -> u8 {
    (status & 0xFF) as u8
}

/// `IA32_MISC_ENABLE` bit 16 — the Enhanced Intel SpeedStep gate (SDM Vol.4:
/// `0 = disabled, 1 = enabled`).
pub const MISC_ENABLE_EIST_BIT: u64 = 1 << 16;

/// The post-enable EIST gate: after the kernel writes `IA32_MISC_ENABLE` with
/// the EIST bit set, the readback must still carry bit 16.
///
/// Fail-closed: a readback without the bit means the CPU kept EIST disabled —
/// every later P-state transition would be silently ignored while the log
/// claimed EIST was on. The caller must latch EIST (and the governor) off
/// and stop; it must never continue past a gate that did not close.
pub const fn eist_gate_closed(misc_readback: u64) -> bool {
    misc_readback & MISC_ENABLE_EIST_BIT != 0
}

/// `IA32_PLATFORM_INFO`'s maximum non-turbo ratio, bits 15:8 (SDM Vol.4).
pub const fn platform_info_max_fid(platform_info: u64) -> u8 {
    ((platform_info >> 8) & 0xFF) as u8
}

/// Where the reported maximum ratio came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PstateMaxSource {
    /// `IA32_PLATFORM_INFO` bits 15:8, and it agrees with the boot ratio.
    PlatformInfo,
    /// `IA32_PLATFORM_INFO` was unreadable or read 0/garbage; the firmware's
    /// boot ratio (what `IA32_PERF_CTL` held at boot) is the conservative
    /// stand-in — the caller says so out loud.
    BootRatio,
    /// `IA32_PLATFORM_INFO` disagrees with the boot ratio; the boot ratio wins
    /// because it is the state the firmware actually programmed.
    BootRatioMismatch,
}

/// The maximum ratio to report, with its provenance.
///
/// Fail-closed: a `0xCE` read that is zeroed or outside [`fid_is_sane`] is not
/// turned into a fabricated maximum (QEMU and a faulty read both land there),
/// and a disagreement with the boot ratio is resolved toward the ratio the
/// firmware programmed.
pub const fn pstate_max_fid(platform_info: Option<u64>, boot_fid: u8) -> (u8, PstateMaxSource) {
    let Some(info) = platform_info else {
        return (boot_fid, PstateMaxSource::BootRatio);
    };
    let ce = platform_info_max_fid(info);
    if !fid_is_sane(ce) {
        return (boot_fid, PstateMaxSource::BootRatio);
    }
    if ce == boot_fid {
        (ce, PstateMaxSource::PlatformInfo)
    } else {
        (boot_fid, PstateMaxSource::BootRatioMismatch)
    }
}

/// Clamp a requested ratio into `[lo, hi]`, in that order-tolerant form: the
/// governor never asks for a ratio outside the platform's known window.
pub const fn clamp_fid(fid: u8, lo: u8, hi: u8) -> u8 {
    if fid < lo {
        lo
    } else if fid > hi {
        hi
    } else {
        fid
    }
}

/// Idle-tick decay budget: how many consecutive parked (idle) PIT ticks the
/// mini-governor waits before dropping from the firmware's max P-state back to
/// the low P-state. 100 ticks = 1 s at 100 Hz — long enough to cover a user
/// input burst or a network response round trip, short enough to settle the
/// Core2 at the low multiplier (FID 6, ~1.0 GHz, Debian-verified idle) during
/// real idle instead of restoring to 2.16 GHz on every PIT wake.
pub const GOVERNOR_DECAY_TICKS: u16 = 100;

/// The mini-governor's decision for one PIT-tick sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GovernorAction {
    /// Keep the current P-state (no MSR write).
    Hold,
    /// Raise to the firmware's boot (max) P-state and reset the decay budget.
    Raise,
    /// Drop to the low P-state (the decay budget just reached zero).
    Lower,
}

/// Advance the P-state decay counter by one PIT tick.
///
/// - `busy` (the CPU was not parked during this tick — real work, e.g. a
///   user-input event or a network packet burst kept it awake): reset the
///   budget and request [`GovernorAction::Raise`] so the work runs at the
///   firmware's max multiplier.
/// - idle (the tick woke a parked CPU): count down; request
///   [`GovernorAction::Lower`] only on the transition to zero so the MSR is
///   written once, not on every idle tick.
///
/// Returns `(new_remaining, action)`. Pure, saturating, no overflow.
pub const fn governor_decay(remaining: u16, busy: bool) -> (u16, GovernorAction) {
    if busy {
        return (GOVERNOR_DECAY_TICKS, GovernorAction::Raise);
    }
    if remaining == 0 {
        return (0, GovernorAction::Hold);
    }
    let next = remaining - 1;
    if next == 0 {
        (0, GovernorAction::Lower)
    } else {
        (next, GovernorAction::Hold)
    }
}

/// The MSR seam the bounded P-state transition decides over.
///
/// The kernel wires its #GP-guarded accessors (`pstate::read_msr`/
/// `pstate::write_msr`) to this; host tests wire a scripted table, so the
/// write -> readback -> restore sequencing is machine-checkable without a
/// boot. `None` (read) and `false` (write) mean the CPU faulted (#GP).
pub trait PstateMsr {
    /// Read one MSR, or `None` on #GP.
    fn read(&mut self, msr: u32) -> Option<u64>;
    /// Write one MSR; `false` on #GP.
    fn write(&mut self, msr: u32, value: u64) -> bool;
}

/// What one bounded P-state transition did, carrying the raw evidence a
/// failure leaves behind (issue #26: the next hardware cycle must be able to
/// show *what the CPU reported*, not only that it did not report the target).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PstateTransition {
    /// `IA32_PERF_STATUS` reported the requested ratio back.
    Applied,
    /// The target write faulted (#GP) before anything was written. The
    /// fail-safe restore write was still attempted, exactly as the kernel's
    /// fail-safe latch has always done.
    WriteFaulted { restored: bool },
    /// The readback read of `IA32_PERF_STATUS` faulted (#GP).
    ReadbackFaulted { restored: bool },
    /// The CPU never reported the requested ratio within the readback budget.
    /// The fields are the raw failure evidence for the operator line.
    Timeout {
        /// The last `IA32_PERF_STATUS` the poll actually read.
        status: u64,
        /// `IA32_PERF_CTL` re-read after the timeout: did the write land?
        /// `None` when even this evidence read faulted.
        ctl: Option<u64>,
        /// The requested FID (bits 15:8 of the target).
        fid: u8,
        /// The requested VID (bits 7:0 of the target).
        vid: u8,
        /// Whether the boot P-state was written back **and verified** on the
        /// way out (CTL echoes the pair and STATUS reports it back within a
        /// bounded poll; see [`pstate_restore`]). `false` also covers an
        /// insane boot FID and
        /// every unverifiable retreat — the caller must treat those as an
        /// unknown state, never as "restored".
        restored: bool,
    },
}

/// The fixed wiring of one bounded transition: which MSRs to drive and how
/// long the readback may run. Plain data (a value the caller may hand to
/// several attempts in a row — the sweep does exactly that), hence `Copy`.
#[derive(Clone, Copy)]
pub struct PstateTransitionIo {
    /// The target register (`IA32_PERF_CTL` in the kernel, 0x199).
    pub ctl_msr: u32,
    /// The readback register (`IA32_PERF_STATUS` in the kernel, 0x198).
    pub status_msr: u32,
    /// Wall-clock readback budget in monotonic-tick units — the caller
    /// supplies the same tick counter its interrupts advance. A Merom FID/VID
    /// transition through the voltage regulator takes ~1 ms (issue #26), so
    /// the kernel passes 2 PIT ticks (10-20 ms at 100 Hz, phase-dependent).
    pub budget_ticks: u64,
    /// Iteration cap for call sites where the tick counter cannot advance
    /// (an IRQ handler runs with IF masked, so no IRQ0 lands). One iteration
    /// is one guarded MSR read, priced by the issue #26 evidence at ~50-150
    /// ns, so the kernel passes 200_000 (~10-30 ms).
    pub poll_cap: u32,
}

/// One bounded P-state transition: write the target `IA32_PERF_CTL`, poll
/// `IA32_PERF_STATUS` until it reports the target's complete (FID, VID) pair
/// back, and on any failure retreat to the boot value through the verified
/// fail-safe restore (the fan protocol's clamp -> write -> readback -> latch
/// shape). The readback runs against two independent bounds
/// ([`PstateTransitionIo`]) and the first one to trip ends it.
///
/// Pure over the injected MSR accessors and tick source: no globals, no I/O,
/// host-testable. The restore is verified, not assumed: `IA32_PERF_CTL` must
/// echo the written boot pair (modeled fields) and `IA32_PERF_STATUS` must
/// report the complete FID+VID pair back **within a bounded poll** — the
/// retreat is asynchronous, so one sample cannot prove it
/// ([`pstate_restore`]); an unverifiable retreat is reported as
/// `restored: false`, never as success.
pub fn pstate_transition<M: PstateMsr, T: FnMut() -> u64>(
    msr: &mut M,
    target: u64,
    boot_ctl: u64,
    io: PstateTransitionIo,
    ticks: &mut T,
) -> PstateTransition {
    let requested_fid = perf_ctl_fid(target);
    let requested_vid = perf_ctl_vid(target);
    if !msr.write(io.ctl_msr, target) {
        return PstateTransition::WriteFaulted {
            restored: pstate_restore(msr, &io, boot_ctl, ticks),
        };
    }
    let deadline = ticks().saturating_add(io.budget_ticks);
    let mut polls: u32 = 0;
    loop {
        let Some(status) = msr.read(io.status_msr) else {
            return PstateTransition::ReadbackFaulted {
                restored: pstate_restore(msr, &io, boot_ctl, ticks),
            };
        };
        // Both halves of the requested pair must report back: a status that
        // reached the requested FID at the wrong voltage (or vice versa) is
        // NOT the requested state and must keep polling — and time out if it
        // never arrives.
        if perf_status_fid(status) == requested_fid && perf_status_vid(status) == requested_vid {
            return PstateTransition::Applied;
        }
        polls += 1;
        if polls >= io.poll_cap || ticks() >= deadline {
            // The evidence reads come BEFORE the restore write: they must
            // show the state the transition failed in, not the retreated one.
            let ctl = msr.read(io.ctl_msr);
            let restored = pstate_restore(msr, &io, boot_ctl, ticks);
            return PstateTransition::Timeout {
                status,
                ctl,
                fid: requested_fid,
                vid: requested_vid,
                restored,
            };
        }
        core::hint::spin_loop();
    }
}

/// The fail-safe retreat to the boot P-state, **verified**.
///
/// The old version only checked that the `wrmsr` did not #GP — "restored"
/// meant "the write was accepted", with no readback at all, and a comment
/// claimed that verifying the retreat "would be circular". That was wrong:
/// reading back the retreat target is exactly how a fail-safe restore is
/// proven, and it is the same bar every forward transition must clear.
///
/// The rules, in order:
///
/// 1. An insane boot FID is **never written** — it would be a fabricated
///    P-state, and it could not be verified against STATUS either. The
///    restore honestly reports `false` without touching the register; the
///    caller must treat that as an unknown state, never as "restored".
/// 2. The write must land (no #GP).
/// 3. `IA32_PERF_CTL` must echo the written pair in its **modeled** fields
///    (low 16 bits + bit 32, [`PERF_CTL_MODELED_BITS`]): the target-state
///    value is 16 bits wide and a CPU that sanitizes its reserved bits (or
///    leaves stale garbage there) must not turn a correct retreat into a
///    false negative. This echo is secondary evidence only — a register
///    that silently drops the write is not the boot state.
/// 4. `IA32_PERF_STATUS` must report the complete FID+VID pair back — and
///    because `IA32_PERF_STATUS` "is updated dynamically" (SDM Vol.3B
///    §16.1.1), the state after the restore write is **not instantaneous**:
///    the readback POLLS until the pair reports back, inside the same two
///    independent bounds as a forward transition ([`PstateTransitionIo`]:
///    tick deadline + poll cap). One sample could not distinguish a retreat
///    converging one read later from a stuck one, and would report an
///    eventually-successful retreat as unverified.
///
/// Any #GP on the readbacks, any non-matching field, or a poll that never
/// reports the boot pair within the bounds is an unverifiable retreat:
/// `false` — fail-closed semantics unchanged, only bounded convergence
/// instead of a single sample.
fn pstate_restore<M: PstateMsr, T: FnMut() -> u64>(
    msr: &mut M,
    io: &PstateTransitionIo,
    boot_ctl: u64,
    ticks: &mut T,
) -> bool {
    if !fid_is_sane(perf_ctl_fid(boot_ctl)) {
        return false;
    }
    if !msr.write(io.ctl_msr, boot_ctl) {
        return false;
    }
    // Secondary evidence: the CTL echo, compared on the modeled fields only
    // (see [`PERF_CTL_MODELED_BITS`]) — never full 64-bit equality. The
    // decisive check is the STATUS pair below.
    let Some(ctl) = msr.read(io.ctl_msr) else {
        return false;
    };
    if ctl & PERF_CTL_MODELED_BITS != boot_ctl & PERF_CTL_MODELED_BITS {
        return false;
    }
    // The STATUS readback polls, bounded twice exactly like a forward
    // transition's readback: a fresh tick deadline and the same poll cap.
    let boot_fid = perf_ctl_fid(boot_ctl);
    let boot_vid = perf_ctl_vid(boot_ctl);
    let deadline = ticks().saturating_add(io.budget_ticks);
    let mut polls: u32 = 0;
    loop {
        let Some(status) = msr.read(io.status_msr) else {
            return false;
        };
        // Both halves of the boot pair must report back, as in every forward
        // transition: a status at the boot ratio at the wrong voltage is not
        // the boot state.
        if perf_status_fid(status) == boot_fid && perf_status_vid(status) == boot_vid {
            return true;
        }
        polls += 1;
        if polls >= io.poll_cap || ticks() >= deadline {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// The sweep's target shape: `IA32_PERF_CTL` with the FID (bits 15:8) and the
/// VID (bits 7:0) replaced — and, above the target field, **only bit 32 (IDA)
/// preserved**. Per the SDM, bits 31:16 and 63:33 are reserved; the old shape
/// carried every higher bit through unchanged (and a test pinned an all-ones
/// reserved field), which would write reserved bits of unknown meaning back
/// into the register. They are cleared here, never preserved. With the boot
/// VID this is exactly [`perf_ctl_low`] for a well-formed boot register.
pub const fn perf_ctl_pair(perf_ctl: u64, fid: u8, vid: u8) -> u64 {
    (perf_ctl & 0x1_0000_0000) | ((fid as u64) << 8) | vid as u64
}

/// Maximum candidates one [`pstate_vid_sweep`] call will attempt. The
/// documented candidate set (the boot VID plus ±2 steps) fits with room to
/// spare; a longer caller list is truncated and reported, never silently
/// attempted past the bound.
pub const PSTATE_VID_SWEEP_CAP: usize = 5;

/// What one diagnostic VID sweep did, carrying the per-candidate evidence
/// the caller prints (issue #26: the next hardware cycle must show *which*
/// candidate failed, not only that the ratio was refused).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PstateSweepReport {
    /// One attempt per candidate, in candidate order: `(requested vid,
    /// outcome)`. Entries at or above [`PstateSweepReport::attempts_len`]
    /// are fillers and carry no evidence.
    pub attempts: [(u8, PstateTransition); PSTATE_VID_SWEEP_CAP],
    /// How many entries of [`PstateSweepReport::attempts`] are evidence.
    pub attempts_len: usize,
    /// The caller passed more candidates than [`PSTATE_VID_SWEEP_CAP`]; the
    /// tail was **not** attempted (and the verdict only covers what ran).
    /// Set before any attempt runs, so it is already `true` when an early
    /// candidate accepts an over-cap list — the flag never depends on how
    /// far the loop got.
    pub truncated: bool,
    /// The VID whose transition latched (`Applied`), ending the sweep early.
    /// `None` when every attempted candidate was refused (or none ran).
    pub applied_vid: Option<u8>,
    /// Whether the sweep's final boot restore was written back **and
    /// verified** (CTL echo + STATUS reports the complete pair within a
    /// bounded poll; see [`pstate_restore`]) — attempted after every sweep,
    /// accepted or not,
    /// so the firmware's P-state is the last word. `false` also covers an
    /// insane boot FID (never written) and every unverifiable retreat.
    pub restored: bool,
}

/// One diagnostic VID sweep: attempt the same FID through a small,
/// documented set of candidate VIDs — one bounded [`pstate_transition`]
/// each — and leave the firmware's boot P-state as the last word.
///
/// The 2026-12-17 real-hardware evidence (MacBook2,1 T7400, kernel b079dd1):
/// the write of fid 6 / boot vid 0x25 lands in `IA32_PERF_CTL` (the
/// readback shows it verbatim, no #GP) yet `IA32_PERF_STATUS` stays at the
/// boot fid for the whole bounded poll — the CPU refuses the transition
/// silently. A refused *write* is indistinguishable from a refused
/// `(FID, VID)` *pair*, so the sweep brackets the neighbourhood: the boot
/// VID is the known-failing baseline and ±2 VID steps ask whether ANY
/// voltage makes the ratio acceptable.
///
/// Every attempt runs inside the caller's existing bounds (`io`), and every
/// failed attempt already restored the boot value inside
/// [`pstate_transition`]. After the loop — accepted or not — one final boot
/// restore is issued and **verified** ([`pstate_restore`]). An accepted
/// candidate is **reported, never adopted here**: whether the verified pair
/// becomes the governor's low state is the caller's decision (this crate
/// owns the evidence, not the power policy). The same fail-safe rules as the
/// transition itself apply to the final restore: an insane boot FID is never
/// written, and a retreat that cannot be verified is reported `false`, never
/// claimed as restored.
pub fn pstate_vid_sweep<M: PstateMsr, T: FnMut() -> u64>(
    msr: &mut M,
    boot_ctl: u64,
    fid: u8,
    vids: &[u8],
    io: PstateTransitionIo,
    ticks: &mut T,
) -> PstateSweepReport {
    let mut report = PstateSweepReport {
        // Fillers: entries at or above `attempts_len` are never read.
        attempts: [(0, PstateTransition::Applied); PSTATE_VID_SWEEP_CAP],
        attempts_len: 0,
        // Set BEFORE any attempt: an over-cap list is truncated no matter
        // how early a candidate accepts (finding: an early acceptance used
        // to leave the flag false on an over-cap list).
        truncated: vids.len() > PSTATE_VID_SWEEP_CAP,
        applied_vid: None,
        restored: false,
    };
    for &vid in vids {
        if report.attempts_len == PSTATE_VID_SWEEP_CAP {
            break;
        }
        let target = perf_ctl_pair(boot_ctl, fid, vid);
        let outcome = pstate_transition(msr, target, boot_ctl, io, ticks);
        let applied = matches!(outcome, PstateTransition::Applied);
        report.attempts[report.attempts_len] = (vid, outcome);
        report.attempts_len += 1;
        if applied {
            report.applied_vid = Some(vid);
            break;
        }
    }
    // The sweep's last word is the firmware's boot P-state: one explicit
    // restore after the loop, accepted or not — verified exactly like the
    // transition's internal restore (never write an insane boot value, and
    // never claim a retreat that did not read back).
    report.restored = pstate_restore(msr, &io, boot_ctl, ticks);
    report
}

/// Sanity range for an `IA32_TEMPERATURE_TARGET` TCC activation value (C).
/// Values outside this range are treated as invalid/absent (a zero/garbage
/// MSR read must not fabricate a temperature).
pub const fn tjmax_valid(target_c: u8) -> bool {
    target_c >= 40 && target_c <= 125
}

/// Merom's (Core 2 Duo, 65 nm, family 6 model 15) documented TCC activation
/// temperature (TjMax), in C. Intel's digital thermal sensor readout is the
/// number of degrees below TjMax; the Linux `coretemp` driver uses 100 C for
/// this generation when `IA32_TEMPERATURE_TARGET` (MSR 0x1A2) is absent or
/// reads zero/invalid. Source: Intel SDM Vol.3B §14.5.2 / Linux
/// `drivers/hwmon/coretemp.c` (core2 TjMax table).
pub const MEROM_TJMAX_C: u8 = 100;

/// Absolute CPU temperature from the DTS readout (`IA32_THERM_STATUS` bits
/// 22:16: degrees below TCC activation) and the TCC target.
///
/// `None` when no target is known (or the target is invalid) -- the readout
/// alone is a *relative* offset, not a temperature, and reporting
/// `100 - readout` without knowing 100 would be inventing the target -- or
/// when the readout exceeds it (a sensor value that cannot be a temperature
/// is refused, not clamped).
pub const fn dts_celsius(readout: u8, target_c: Option<u8>) -> Option<u8> {
    match target_c {
        Some(target) if tjmax_valid(target) && readout <= target => Some(target - readout),
        _ => None,
    }
}

/// The Apple SMC's fan tachometer register (`F0Ac`, "ui16"/fpe2-style) is a
/// 16-bit big-endian value in 4-RPM units, so RPM = raw >> 2. This matches
/// the Linux `applesmc` driver (`drivers/hwmon/applesmc.c`, fan speed read:
/// `speed = (buffer[0] << 8 | buffer[1]) >> 2`) and Debian's `fan1_input`
/// (RPM direct) on the target MacBook2,1 (1,799 RPM observed at idle).
pub const fn smc_fan_rpm(raw: u16) -> u16 {
    raw >> 2
}

// --- Apple SMC fan control (Issue #10) --------------------------------------
//
// Sources — no key here is remembered: Linux v6.6
// `drivers/hwmon/applesmc.c` (pinned raw URL
// https://raw.githubusercontent.com/torvalds/linux/v6.6/drivers/hwmon/applesmc.c,
// SHA-256 `2fc482268abf122cceb7762663b4994d416c873c41ceeb98e1381936dbb1963c`;
// line numbers below refer to that exact file).

/// Fan-0 keys of the `fan_speed_fmt[]` table (applesmc.c:76-82): `F%dTg` is
/// annotated "target speed (manual: rw)" — an **RPM** value, not a PWM duty.
pub const FAN0_TARGET_KEY: [u8; 4] = *b"F0Tg";
/// `F%dMn` — minimum speed (rw).
pub const FAN0_MIN_KEY: [u8; 4] = *b"F0Mn";
/// `F%dMx` — maximum speed.
pub const FAN0_MAX_KEY: [u8; 4] = *b"F0Mx";
/// `FANS_MANUAL` (applesmc.c:74): a ui16 bitmask — bit *n* set means fan *n*
/// is in manual mode. Without this bit the SMC's own control loop overrides
/// any `F0Tg` target, which is why setting the target alone does nothing.
pub const FANS_MANUAL_KEY: [u8; 4] = *b"FS! ";

/// A typed fan key whose 2-byte value is an **RPM** tachometer reading
/// (4-RPM units): the only keys the [`smc_fan_rpm`] (`>> 2`) decode may be
/// applied to.
///
/// The constructor is private, so only the known speed keys
/// (`F0Tg`/`F0Mn`/`F0Mx`/`F0Ac`/`F0Sf`) can ever enter the RPM decode —
/// the `FS! ` bitmask (a [`RawKey`]) cannot be wrapped into this type. That makes
/// issue #31's wrong decode (routing `FANS_MANUAL` through `smc_fan_rpm`,
/// which destroyed bit 0 and fabricated a phantom from bit 2) a **compile
/// error** at the probe call sites, not a silent read-path regression.
#[derive(Clone, Copy)]
pub struct RpmKey([u8; 4]);

impl RpmKey {
    /// `F0Tg` — the fan-0 target speed (manual: rw).
    pub const FAN0_TARGET: Self = Self(FAN0_TARGET_KEY);
    /// `F0Mn` — the fan-0 minimum speed (rw).
    pub const FAN0_MIN: Self = Self(FAN0_MIN_KEY);
    /// `F0Mx` — the fan-0 maximum speed (rw).
    pub const FAN0_MAX: Self = Self(FAN0_MAX_KEY);
    /// `F0Ac` — the fan-0 actual speed.
    pub const FAN0_ACTUAL: Self = Self(*b"F0Ac");
    /// `F0Sf` — the fan-0 safe speed (not present on every model).
    pub const FAN0_SAFE: Self = Self(*b"F0Sf");

    /// The 4-byte key bytes for the SMC port accessors.
    #[must_use]
    pub const fn key(self) -> [u8; 4] {
        self.0
    }
}

/// A typed fan key whose 2-byte value is **already bits** and must be read
/// raw — never through the RPM decode (issue #31; see [`RpmKey`]).
#[derive(Clone, Copy)]
pub struct RawKey([u8; 4]);

impl RawKey {
    /// `FS! ` — the one-bit-per-fan manual-mode bitmask (applesmc.c:74).
    pub const FANS_MANUAL: Self = Self(FANS_MANUAL_KEY);

    /// The 4-byte key bytes for the SMC port accessors.
    #[must_use]
    pub const fn key(self) -> [u8; 4] {
        self.0
    }
}

/// The fan speed field is 14 bits of RPM in 4-RPM units; the Linux store
/// path rejects `speed >= 0x4000` before encoding (applesmc.c,
/// `applesmc_store_fan_speed`: `if (… || speed >= 0x4000) return -EINVAL;`).
pub const SMC_FAN_MAX_RPM: u16 = 0x3FFF;

/// RPM → the 2-byte big-endian SMC fan-register value (4-RPM units),
/// exactly the Linux store encoding `buffer[0] = (speed >> 6) & 0xff;
/// buffer[1] = (speed << 2) & 0xff;`. `None` above the 14-bit bound (the
/// applesmc `-EINVAL` case) — a caller must never write a truncated value.
pub const fn smc_fan_raw_bytes(rpm: u16) -> Option<[u8; 2]> {
    if rpm > SMC_FAN_MAX_RPM {
        None
    } else {
        // rpm <= 0x3FFF ⇒ rpm << 2 <= 0xFFFC: no overflow.
        let raw = rpm << 2;
        Some([(raw >> 8) as u8, (raw & 0xFF) as u8])
    }
}

/// Clamp a target RPM into the SMC's own `[F0Mn, F0Mx]` range read from the
/// chip. A zero or degenerate range means "unknown": fall back to the 14-bit
/// bound alone, like Linux (it writes any ≤0x3FFF value and lets the SMC
/// enforce its own range) — never an invented clamp.
pub const fn fan_clamp(rpm: u16, min: u16, max: u16) -> u16 {
    if min == 0 || max <= min {
        if rpm > SMC_FAN_MAX_RPM {
            return SMC_FAN_MAX_RPM;
        }
        return rpm;
    }
    if rpm < min {
        min
    } else if rpm > max {
        max
    } else {
        rpm
    }
}

/// Set bit `fan` of the `FS! ` manual-mode bitmask — the read-modify-write
/// of `applesmc_store_fan_manual` (read ui16, `val | (0x01 << fan)`, write
/// back). `fan` must be < 16 (one bit per fan; the MacBook2,1 has one).
pub const fn fan_manual_bit_set(current: u16, fan: u16) -> u16 {
    current | (1 << fan)
}

/// Clear bit `fan`, returning the SMC's fans to its automatic controller —
/// the documented way out of manual mode (the fail-safe path also runs this
/// on any control-write error).
pub const fn fan_manual_bit_clear(current: u16, fan: u16) -> u16 {
    current & !(1 << fan)
}

/// True when bit `fan` of the `FS! ` bitmask is set (fan *n* is manual).
pub const fn fan_manual_enabled(current: u16, fan: u16) -> bool {
    (current >> fan) & 1 == 1
}

/// True unless `new` is provably no lower than both the current target and
/// the actual speed. An unreadable speed counts as lowering: a write that
/// might reduce cooling needs a valid temperature (issue #31).
pub const fn fan_target_lowers(target: Option<u16>, actual: Option<u16>, new: u16) -> bool {
    match (target, actual) {
        (Some(target), Some(actual)) => new < target || new < actual,
        _ => true,
    }
}

/// Whether a new manual target may be written. A valid CPU temperature always
/// permits it. Without one, only a fan that is already manual may move, and
/// only upwards: leaving automatic mode disables the SMC's own curve, which
/// reduces cooling whatever the target is (issue #31).
pub const fn fan_target_permitted(
    temperature_known: bool,
    already_manual: bool,
    target: Option<u16>,
    actual: Option<u16>,
    new: u16,
) -> bool {
    temperature_known || (already_manual && !fan_target_lowers(target, actual, new))
}

/// Whether the `FS! ` readback proves fan 0 is back in automatic mode. An
/// unreadable word proves nothing.
pub const fn fan_auto_verified(readback: Option<u16>) -> bool {
    match readback {
        Some(bits) => !fan_manual_enabled(bits, 0),
        None => false,
    }
}

/// `TC0D` — the SMC's CPU die temperature.
pub const SMC_CPU_TEMP_KEY: [u8; 4] = *b"TC0D";

/// The MacBook2,1's SMC temperature keys (`sp78`), from the applesmc sensor
/// set for this model (LKML, R. Oktarianto, 2007-11-28).
pub const MACBOOK2_TEMP_KEYS: [[u8; 4]; 10] = [
    *b"TB0T",
    SMC_CPU_TEMP_KEY,
    *b"TC0P",
    *b"TM0P",
    *b"TN0P",
    *b"TN1P",
    *b"TTF0",
    *b"Th0H",
    *b"Th0S",
    *b"Th1H",
];

/// Decode an `sp78` SMC temperature (signed big-endian, 8 fractional bits),
/// truncated to whole degrees C.
///
/// Only 1..=110 C is a reading. Anything else is a sentinel (`0x8000` is the
/// no-battery value) or a dead sensor (all zeros) and must not count as
/// "cool".
pub const fn smc_sp78_celsius(raw: [u8; 2]) -> Option<u8> {
    let raw = i16::from_be_bytes(raw);
    if raw < 0 {
        return None;
    }
    let celsius = raw >> 8;
    if celsius < 1 || celsius > 110 {
        None
    } else {
        Some(celsius as u8)
    }
}

// --- CPU identity (the P-state detection verdict, Issue #10) ----------------

/// CPUID leaf-0 vendor decode: "GenuineIntel" = EBX "Genu", EDX "ineI",
/// ECX "ntel" (SDM Vol.2A, CPUID leaf 0). Pure so the constants are
/// host-pinned; the kernel's inline asm only feeds these three registers.
pub const fn cpu_vendor_is_intel(ebx: u32, edx: u32, ecx: u32) -> bool {
    ebx == 0x756E_6547 && edx == 0x4965_6E69 && ecx == 0x6C65_746E
}

/// The pointer's rectangle clipped to the framebuffer, or `None` when it lies
/// entirely outside.
///
/// The compositor saves and restores the scene under the cursor, and damages
/// exactly that rectangle; clipping here is what keeps a cursor at the right
/// or bottom edge from indexing past the surface (the `put_pixel` clip is the
/// second line of defence, never the first).
pub fn clipped_cursor_rect(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    fb_width: u32,
    fb_height: u32,
) -> Option<(u32, u32, u32, u32)> {
    if w == 0 || h == 0 || x < 0 || y < 0 {
        return None;
    }
    let (x, y) = (x as u32, y as u32);
    if x >= fb_width || y >= fb_height {
        return None;
    }
    let clipped_w = w.min(fb_width - x);
    let clipped_h = h.min(fb_height - y);
    if clipped_w == 0 || clipped_h == 0 {
        return None;
    }
    Some((x, y, clipped_w, clipped_h))
}

#[cfg(test)]
mod damage_tests {
    use super::*;

    /// Every pixel of `rect` must lie inside `union`.
    fn covers(union: DamageRect, rect: DamageRect) -> bool {
        union.x <= rect.x
            && union.y <= rect.y
            && union.x + union.w >= rect.x + rect.w
            && union.y + union.h >= rect.y + rect.h
    }

    fn rect(x: u32, y: u32, w: u32, h: u32) -> DamageRect {
        DamageRect::new(x, y, w, h)
    }

    /// D-54, the cursor trail: merging the erased and the new pointer rects
    /// must always cover **both**. The old form moved the origin before
    /// deriving the right/bottom edges, so an upward (or leftward) merge
    /// shrank instead of grew and left the old pointer's tail rows undamaged
    /// (never flushed). This vector is the exact silicon failure.
    #[test]
    fn merge_covers_both_rectangles_when_the_other_is_above_or_left() {
        let old = rect(100, 100, 12, 18);
        let up = rect(104, 96, 12, 18);
        let mut merged = old;
        assert!(merged.merge(&up));
        assert!(covers(merged, old), "{merged:?} must cover the old rect");
        assert!(covers(merged, up), "{merged:?} must cover the new rect");
        assert!(
            merged.y + merged.h >= 118,
            "the old pointer's bottom rows (100..118) must stay damaged: {merged:?}"
        );

        let left = rect(94, 100, 12, 18);
        let mut merged = old;
        assert!(merged.merge(&left));
        assert!(covers(merged, old), "{merged:?} must cover the old rect");
        assert!(covers(merged, left), "{merged:?} must cover the new rect");
    }

    /// Union is order-independent and idempotent for a grid of overlapping,
    /// adjacent and disjoint pairs — the property the trail fix relies on.
    #[test]
    fn merge_is_the_order_independent_union() {
        let cases = [
            (rect(10, 10, 12, 18), rect(14, 12, 12, 18)),
            (rect(10, 10, 12, 18), rect(2, 4, 12, 18)),
            (rect(0, 0, 12, 18), rect(11, 17, 12, 18)),
            (rect(0, 0, 1, 1), rect(0, 0, 1, 1)),
            (rect(500, 400, 12, 18), rect(0, 0, 3, 3)),
        ];
        for (a, b) in cases {
            let mut ab = a;
            ab.merge(&b);
            let mut ba = b;
            ba.merge(&a);
            assert_eq!(ab, ba, "merge is not commutative for {a:?} / {b:?}");
            assert!(covers(ab, a) && covers(ab, b), "{ab:?} lost a rect");
            let mut aa = a;
            aa.merge(&a);
            assert_eq!(aa, a, "merge must be idempotent");
        }
    }

    /// The tracker merges a chain of small pointer steps and the accumulated
    /// rect still covers **every** step. At 200 Hz the tracker sees one merge
    /// per report, so one bad merge is a persistent trail.
    #[test]
    fn a_chain_of_small_steps_keeps_every_step_damaged() {
        let mut tracker = DamageTracker::new();
        let (w, h) = (1280, 800);
        let mut steps = [DamageRect::new(0, 0, 0, 0); 8];
        // A small upward-left drag: every rect overlaps its predecessor.
        for (step, slot) in steps.iter_mut().enumerate() {
            let step_rect = rect(600 - step as u32 * 3, 500 - step as u32 * 4, 12, 18);
            *slot = step_rect;
            assert!(
                tracker.add(step_rect, w, h),
                "a cursor-sized rect must never fill the tracker"
            );
        }
        let union = tracker
            .iter()
            .copied()
            .fold(rect(0, 0, 0, 0), |mut acc, r| {
                if acc.is_empty() {
                    r
                } else {
                    acc.merge(&r);
                    acc
                }
            });
        for step_rect in steps {
            assert!(covers(union, step_rect), "{union:?} lost {step_rect:?}");
        }
    }
}

#[cfg(test)]
mod idle_and_cursor_tests {
    use super::*;

    /// The percentage is exact, refuses a zero window, and never exceeds 100.
    #[test]
    fn idle_percent_is_exact_and_bounded() {
        assert_eq!(idle_percent(0, 0), 0, "no window is not an idle CPU");
        assert_eq!(idle_percent(0, 100), 0);
        assert_eq!(idle_percent(94, 100), 94);
        assert_eq!(idle_percent(100, 100), 100);
        assert_eq!(idle_percent(99, 100), 99);
        // A park ratio above one (a foreign wakeup) clamps instead of wrapping.
        assert_eq!(idle_percent(150, 100), 100);
        assert_eq!(idle_percent(u64::MAX, 1), 100);
    }

    /// The report fires once per period, never on a frozen clock, never with a
    /// zero period, and never on a backwards timestamp.
    #[test]
    fn report_due_is_rate_limited() {
        assert!(!report_due(0, 0, IDLE_REPORT_PERIOD_MS), "frozen clock");
        assert!(!report_due(0, 4_999, IDLE_REPORT_PERIOD_MS));
        assert!(report_due(0, 5_000, IDLE_REPORT_PERIOD_MS));
        assert!(!report_due(5_000, 9_999, IDLE_REPORT_PERIOD_MS));
        assert!(report_due(5_000, 10_000, IDLE_REPORT_PERIOD_MS));
        assert!(!report_due(10_000, 3, IDLE_REPORT_PERIOD_MS), "backwards");
        assert!(!report_due(0, 100_000, 0), "a zero period is refused");
    }

    /// D-54: the honest meter counts **ticks the CPU spent parked**, so a
    /// busy-spin window (no park, however many times the loop "yields or
    /// polls") reads low and a parked window reads high. The old input — park
    /// *calls* — could not tell the two apart.
    #[test]
    fn the_honest_meter_separates_a_busy_spin_from_a_park() {
        // A parked shell: every tick of the window began with the latch set.
        assert_eq!(idle_window(0, 500, 0, 500), 100);
        // A busy-spinning loop: the latch is never set, so no parked tick.
        assert_eq!(idle_window(0, 0, 0, 500), 0);
        // Half the window parked.
        assert_eq!(idle_window(1_000, 1_250, 10_000, 10_500), 50);
        // A wrapped/re-read counter is a 0 % window, never a huge ratio.
        assert_eq!(idle_window(10, 5, 100, 50), 0);
        assert_eq!(idle_window(0, 1, 0, 0), 0, "no window is not idle");
    }

    /// The pointer never enters the mirrored console band: those rows are
    /// owned by the text mirror and skipped by both flushes, so a pointer
    /// there could never be erased on screen (D-54's other half).
    #[test]
    fn cursor_clamps_below_the_console_band() {
        assert_eq!(cursor_min_y(Some(400)), 400);
        assert_eq!(cursor_min_y(None), 0);
        assert_eq!(clamp_cursor_y(100, Some(400), 800), 400);
        assert_eq!(clamp_cursor_y(600, Some(400), 800), 600);
        assert_eq!(clamp_cursor_y(900, Some(400), 800), 799);
        assert_eq!(clamp_cursor_y(-5, Some(400), 800), 400);
        assert_eq!(clamp_cursor_y(-5, None, 800), 0);
        // A full-panel band pins to the last row instead of panicking on
        // `min > max`.
        assert_eq!(clamp_cursor_y(10, Some(800), 800), 799);
        assert_eq!(clamp_cursor_x(-3, 1280), 0);
        assert_eq!(clamp_cursor_x(1279, 1280), 1279);
        assert_eq!(clamp_cursor_x(5000, 1280), 1279);
    }

    /// The clipped rect is the cursor's own span, shrunk at the two screen
    /// edges and refused when entirely outside.
    #[test]
    fn cursor_rect_clips_at_the_edges() {
        // Fully inside: unchanged.
        assert_eq!(
            clipped_cursor_rect(10, 20, 12, 18, 1280, 800),
            Some((10, 20, 12, 18))
        );
        // Right edge: 1280 - 1276 = 4 columns survive.
        assert_eq!(
            clipped_cursor_rect(1276, 100, 12, 18, 1280, 800),
            Some((1276, 100, 4, 18))
        );
        // Bottom edge: 800 - 790 = 10 rows survive.
        assert_eq!(
            clipped_cursor_rect(100, 790, 12, 18, 1280, 800),
            Some((100, 790, 12, 10))
        );
        // Entirely outside (or a negative origin) is refused, never clamped to
        // a fabricated edge pixel.
        assert_eq!(clipped_cursor_rect(1280, 0, 12, 18, 1280, 800), None);
        assert_eq!(clipped_cursor_rect(0, 800, 12, 18, 1280, 800), None);
        assert_eq!(clipped_cursor_rect(-1, 0, 12, 18, 1280, 800), None);
        assert_eq!(clipped_cursor_rect(0, 0, 0, 18, 1280, 800), None);
    }
}

#[cfg(test)]
mod power_thermal_tests {
    use super::*;

    /// The P-state clamp lowers only the FID: the VID the firmware chose and
    /// every higher bit survive, so the same voltage is never guessed down.
    #[test]
    fn the_pstate_clamp_keeps_the_firmware_vid() {
        assert_eq!(perf_ctl_fid(0x0A0A), 10);
        assert_eq!(perf_ctl_fid(0x060C), 6, "FID is bits 15:8");
        assert_eq!(perf_ctl_low(0x0A0A, 6), 0x060A);
        assert_eq!(perf_ctl_low(0xFFFF_0A0A, 6), 0xFFFF_060A);
        assert_eq!(
            perf_ctl_low(0x060A, 6),
            0x060A,
            "an already-low value is stable"
        );
        // The clamp never raises the multiplier of a lower value.
        assert_eq!(perf_ctl_fid(perf_ctl_low(0x0505, 6)), 6);
        // The VID field (bits 7:0): the real issue #26 boot pair was
        // FID 11, VID 0x25, and the low request kept that VID verbatim.
        assert_eq!(perf_ctl_vid(0x0B25), 0x25);
        assert_eq!(perf_ctl_vid(perf_ctl_low(0x0B25, 6)), 0x25);
    }

    /// Issue #26: the vendor triple is `EBX="Genu", EDX="ineI", ECX="ntel"`.
    /// The swapped halves must NOT pass — that swap is exactly the bug that
    /// printed `not an Intel CPU` on a Merom.
    #[test]
    fn genuine_intel_needs_the_architectural_register_order() {
        assert!(genuine_intel(0x756E_6547, 0x4965_6E69, 0x6C65_746E));
        // The old, wrong comparison (EDX/ECX swapped) is rejected.
        assert!(!genuine_intel(0x756E_6547, 0x6C65_746E, 0x4965_6E69));
        // Any non-Intel vendor ("AuthenticAMD") is rejected.
        assert!(!genuine_intel(0x6874_7541, 0x444D_4163, 0x6974_6E65));
    }

    /// The governor is admitted for Merom only; the message for any other CPU
    /// must say "unsupported", never "not an Intel CPU".
    #[test]
    fn eist_is_admitted_for_merom_only() {
        assert!(
            eist_supported(6, 15),
            "family 6 model 15 is the T7400 Merom"
        );
        assert!(!eist_supported(6, 14), "family 6 model 14 is not Merom");
        assert!(!eist_supported(15, 15), "the display family is 6, not 0xF");
        assert!(!eist_supported(6, 0));
    }

    /// Ratio -> MHz is the T7400's bus clock: 6 -> 1000, 13 -> 2166. Never a
    /// rounded-up clock the part cannot reach.
    #[test]
    fn eist_ratio_maps_to_the_t7400_bus_clock() {
        assert_eq!(eist_mhz(6), 1000);
        assert_eq!(eist_mhz(7), 1166);
        assert_eq!(eist_mhz(12), 2000);
        assert_eq!(eist_mhz(13), 2166);
        assert_eq!(eist_mhz(0), 0);
    }

    /// A ratio outside the Merom window is garbage, not a multiplier to clamp
    /// (a zeroed MSR must disable EIST, not request FID 0).
    #[test]
    fn fid_sanity_rejects_zeroed_and_out_of_model_ratios() {
        assert!(!fid_is_sane(0));
        assert!(!fid_is_sane(5));
        assert!(fid_is_sane(6));
        assert!(fid_is_sane(13));
        assert!(fid_is_sane(PSTATE_FID_SANE_MAX));
        assert!(!fid_is_sane(PSTATE_FID_SANE_MAX + 1));
        // Bits 15:8 of both status registers are the ratio field.
        assert_eq!(perf_status_fid(0x0D00), 13);
        assert_eq!(perf_status_fid(0x0600), 6);
        assert_eq!(platform_info_max_fid(0x0D00), 13);
        assert_eq!(platform_info_max_fid(0), 0);
    }

    /// The maximum ratio is reported from 0xCE only when it is sane and agrees
    /// with the boot ratio; otherwise the firmware's boot ratio stands in and
    /// the caller says where it came from (fail-closed, no invented max).
    #[test]
    fn pstate_max_ratio_is_fail_closed_and_attributed() {
        // The T7400: 0xCE bits 15:8 = 13, boot ratio 13.
        assert_eq!(
            pstate_max_fid(Some(0x0D00), 13),
            (13, PstateMaxSource::PlatformInfo)
        );
        // Unreadable (#GP) -> the boot ratio, flagged.
        assert_eq!(pstate_max_fid(None, 13), (13, PstateMaxSource::BootRatio));
        // A zeroed/garbage register is not a maximum.
        assert_eq!(
            pstate_max_fid(Some(0), 13),
            (13, PstateMaxSource::BootRatio)
        );
        assert_eq!(
            pstate_max_fid(Some(0xFF00), 13),
            (13, PstateMaxSource::BootRatio)
        );
        // A disagreement resolves to what the firmware programmed.
        assert_eq!(
            pstate_max_fid(Some(0x0B00), 13),
            (13, PstateMaxSource::BootRatioMismatch)
        );
        // The real Merom capture (issue #26, comment 7724235757): 0xCE
        // reported max ratio 6 while the firmware had booted at 11. The boot
        // ratio wins and the source says so.
        assert_eq!(
            pstate_max_fid(Some(0x0600), 11),
            (11, PstateMaxSource::BootRatioMismatch)
        );
    }

    // --- the bounded transition over a scripted MSR table (no alloc) --------

    /// The two register ids the transition tests use (the kernel's real MSR
    /// numbers, so the scripted table reads like the hardware it models).
    const TEST_CTL: u32 = 0x199;
    const TEST_STATUS: u32 = 0x198;

    /// A scripted MSR pair for [`pstate_transition`]'s tests. Status reads
    /// play `status_script` in order and then stick on the last value (a
    /// non-matching last value therefore drives a timeout); a fault flag
    /// turns either register's reads into #GP; every accepted write is
    /// recorded in order so the tests can assert the restore sequencing.
    struct ScriptMsr {
        status_script: [Option<u64>; 4],
        status_len: usize,
        status_cursor: usize,
        status_gp: bool,
        ctl_gp: bool,
        ctl_value: u64,
        /// Reserved-bit garbage (bits 31:16 / 63:33) the CPU leaves in the
        /// CTL echo after every accepted write: only the modeled fields (low
        /// 16 + bit 32) are contractually echoed, so the restore's compare
        /// must tolerate this and still verify.
        ctl_reserved: u64,
        writes: [(u32, u64); 4],
        write_count: usize,
        write_gp: bool,
        /// Successful `IA32_PERF_STATUS` reads so far (any consumer).
        status_reads: usize,
    }

    impl ScriptMsr {
        /// A status script of up to four reads (the last one sticks).
        fn new(status_script: &[Option<u64>]) -> Self {
            let mut script = [None; 4];
            script[..status_script.len()].copy_from_slice(status_script);
            Self {
                status_script: script,
                status_len: status_script.len(),
                status_cursor: 0,
                status_gp: false,
                ctl_gp: false,
                ctl_value: 0,
                ctl_reserved: 0,
                writes: [(0, 0); 4],
                write_count: 0,
                write_gp: false,
                status_reads: 0,
            }
        }

        /// The writes accepted so far, in order.
        fn wrote(&self) -> &[(u32, u64)] {
            &self.writes[..self.write_count]
        }
    }

    /// The transition wiring the tests drive: the kernel's real MSR numbers
    /// and the per-test budget.
    fn io(budget_ticks: u64, poll_cap: u32) -> PstateTransitionIo {
        PstateTransitionIo {
            ctl_msr: TEST_CTL,
            status_msr: TEST_STATUS,
            budget_ticks,
            poll_cap,
        }
    }

    impl PstateMsr for ScriptMsr {
        fn read(&mut self, msr: u32) -> Option<u64> {
            if msr == TEST_CTL {
                return if self.ctl_gp {
                    None
                } else {
                    Some(self.ctl_value)
                };
            }
            assert_eq!(msr, TEST_STATUS, "the transition reads only these MSRs");
            if self.status_gp || self.status_len == 0 {
                return None;
            }
            self.status_reads += 1;
            let value = self.status_script[self.status_cursor.min(self.status_len - 1)];
            if self.status_cursor + 1 < self.status_len {
                self.status_cursor += 1;
            }
            value
        }

        fn write(&mut self, msr: u32, value: u64) -> bool {
            if self.write_gp {
                return false;
            }
            assert!(self.write_count < self.writes.len(), "write log overflow");
            self.writes[self.write_count] = (msr, value);
            self.write_count += 1;
            // The real machine's documented behaviour (issue #26): PERF_CTL
            // echoes the last written value, so every accepted write updates
            // the CTL readback the verified restore compares against.
            // Reserved bits are NOT part of that contract: the echo carries
            // `ctl_reserved` there (a CPU that sanitizes reserved bits, or
            // leaves stale garbage), while the modeled fields (low 16 +
            // bit 32) carry through.
            self.ctl_value = (value & PERF_CTL_MODELED_BITS) | self.ctl_reserved;
            true
        }
    }

    /// (a) The success path: the first readback that reports the requested
    /// **pair** (FID and VID both) is `Applied`, and no restore write is
    /// issued.
    #[test]
    fn pstate_transition_applies_when_the_ratio_reports_back() {
        let mut msr = ScriptMsr::new(&[Some(0x0B00), Some(0x0625)]);
        let mut frozen = || 0u64;
        // The real issue #26 pair: boot FID 11 / VID 0x25, the low request
        // keeps that VID and asks for FID 6. The applied readback reports
        // BOTH halves back.
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, 100), &mut frozen);
        assert_eq!(outcome, PstateTransition::Applied);
        assert_eq!(
            msr.wrote(),
            [(TEST_CTL, 0x0625)],
            "only the target write: a success never restores"
        );
    }

    /// A status that reaches the requested FID at the WRONG VID is not the
    /// requested state: the poll keeps running and the transition times out
    /// (and the boot value is restored, verified against the boot pair).
    #[test]
    fn pstate_transition_requires_both_fid_and_vid_to_match() {
        // Poll reads: boot state, then FID 6 at VID 0x23 (FID matches, VID
        // does not) — never the requested 0x25 VID. The script tail reports
        // the boot pair again, which is what the verified restore reads.
        let mut msr = ScriptMsr::new(&[Some(0x0B25), Some(0x0623), Some(0x0623), Some(0x0B25)]);
        msr.ctl_value = 0x0625; // the write landed
        let mut frozen = || 0u64;
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, 3), &mut frozen);
        assert_eq!(
            outcome,
            PstateTransition::Timeout {
                status: 0x0623,
                ctl: Some(0x0625),
                fid: 6,
                vid: 0x25,
                restored: true,
            },
            "a FID-only match must not count as applied"
        );
        assert_eq!(
            msr.wrote(),
            [(TEST_CTL, 0x0625), (TEST_CTL, 0x0B25)],
            "the timeout restores the boot pair"
        );
    }

    /// (b) The timeout path: the boot value is written back (and verified:
    /// CTL echoes it, STATUS reports the boot pair) and the raw evidence
    /// (last PERF_STATUS, re-read PERF_CTL, the requested pair) rides the
    /// outcome. This is the real-hardware shape from the issue #26 capture:
    /// the write lands (the CTL re-read shows it) but the ratio never
    /// reports back.
    #[test]
    fn pstate_transition_timeout_restores_boot_and_reports_raw_evidence() {
        let mut msr = ScriptMsr::new(&[Some(0x0B00), Some(0x0B25)]); // never FID 6
        msr.ctl_value = 0x0625; // the write landed
        let mut frozen = || 0u64; // a frozen tick counter: the poll cap ends it
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, 3), &mut frozen);
        assert_eq!(
            outcome,
            PstateTransition::Timeout {
                status: 0x0B25,
                ctl: Some(0x0625),
                fid: 6,
                vid: 0x25,
                restored: true,
            }
        );
        assert_eq!(
            msr.wrote(),
            [(TEST_CTL, 0x0625), (TEST_CTL, 0x0B25)],
            "target first, boot value back second"
        );
    }

    /// The tick budget ends the readback on its own when the counter
    /// advances (the poll cap is then not the bound that fires).
    #[test]
    fn pstate_transition_timeout_also_fires_on_the_tick_budget() {
        let mut msr = ScriptMsr::new(&[Some(0x0B00), Some(0x0B25)]);
        let mut counted = 0u64;
        let mut advancing = || {
            counted += 1;
            counted
        };
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, u32::MAX), &mut advancing);
        assert!(matches!(outcome, PstateTransition::Timeout { .. }));
        assert_eq!(msr.wrote().len(), 2, "the boot value was restored");
    }

    /// (c) A #GP during the readback is the fail-safe path: the boot value is
    /// still written back (the restore is attempted even though the readback
    /// read faulted) — but the restore's own verification reads STATUS, which
    /// #GPs on this machine too, so the retreat **cannot be verified** and
    /// the outcome honestly reports `restored: false`. An unverified retreat
    /// is an unknown state, never claimed as restored.
    #[test]
    fn pstate_transition_gp_on_read_fails_safe_but_cannot_verify_the_restore() {
        let mut msr = ScriptMsr::new(&[Some(0x0B00)]);
        msr.status_gp = true;
        let mut frozen = || 0u64;
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(10, 100), &mut frozen);
        assert_eq!(
            outcome,
            PstateTransition::ReadbackFaulted { restored: false }
        );
        assert_eq!(
            msr.wrote(),
            [(TEST_CTL, 0x0625), (TEST_CTL, 0x0B25)],
            "the restore write is still attempted"
        );
    }

    /// A retreat whose STATUS never reports the boot pair back is an
    /// unverifiable restore: the write landed, the CTL echoes it, but the
    /// fail-safe reports `false` — the caller must treat the state as
    /// unknown, never as "restored". The restore POLLS for the pair (the
    /// retreat is asynchronous), so a sticky mismatch burns the full poll
    /// budget before it reports `false`.
    #[test]
    fn pstate_transition_a_retreat_that_cannot_be_verified_reports_false() {
        // The status sticks at the refused state (FID 11, VID 0x00): after
        // the restore write it still does not report the boot pair
        // (FID 11, VID 0x25) — the VID half never matches.
        let mut msr = ScriptMsr::new(&[Some(0x0B00)]);
        msr.ctl_value = 0x0625; // the write landed
        let mut frozen = || 0u64;
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, 3), &mut frozen);
        assert_eq!(
            outcome,
            PstateTransition::Timeout {
                status: 0x0B00,
                ctl: Some(0x0625),
                fid: 6,
                vid: 0x25,
                restored: false,
            },
            "an unverified retreat is reported false, never claimed restored"
        );
        assert_eq!(
            msr.wrote(),
            [(TEST_CTL, 0x0625), (TEST_CTL, 0x0B25)],
            "the restore write itself still happened"
        );
        assert!(
            msr.status_reads >= 6,
            "the restore polled STATUS to its bound (3 forward + 3 restore reads), it did not sample once"
        );
    }

    /// A #GP on the target write leaves the CPU untouched; the boot restore
    /// is still attempted (the fail-safe's shape has always done this). On a
    /// CPU that faults `wrmsr` to the register, the restore write faults too,
    /// and the outcome honestly reports the restore as failed.
    #[test]
    fn pstate_transition_gp_on_write_still_attempts_the_boot_restore() {
        let mut msr = ScriptMsr::new(&[]);
        msr.write_gp = true;
        let mut frozen = || 0u64;
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(10, 100), &mut frozen);
        assert_eq!(outcome, PstateTransition::WriteFaulted { restored: false });
        assert_eq!(
            msr.wrote(),
            [],
            "a faulted write is never recorded as accepted"
        );
    }

    /// A boot value whose FID is not a sane Merom ratio is never written back
    /// (it would be a fabricated P-state); the outcome reports the restore as
    /// failed so the kernel can say so out loud.
    #[test]
    fn pstate_transition_never_restores_an_insane_boot_value() {
        let mut msr = ScriptMsr::new(&[Some(0x0B00)]);
        msr.ctl_value = 0x0625; // the write landed
        let mut frozen = || 0u64;
        let outcome = pstate_transition(
            &mut msr,
            0x0625,
            0, // a zeroed/emulated boot register: ratio 0
            io(2, 3),
            &mut frozen,
        );
        assert_eq!(
            outcome,
            PstateTransition::Timeout {
                status: 0x0B00,
                ctl: Some(0x0625),
                fid: 6,
                vid: 0x25,
                restored: false,
            }
        );
        assert_eq!(msr.wrote(), [(TEST_CTL, 0x0625)], "no restore write at all");
    }

    /// HIGH-2 (cross-review round 2 on 3971d0d): `IA32_PERF_STATUS` "is
    /// updated dynamically" (SDM Vol.3B §16.1.1), so the state after the
    /// restore write is NOT instantaneous. Here STATUS still reports the
    /// refused state's VID for one read AFTER the boot restore write and
    /// only then reports the boot pair: the restore must POLL to convergence
    /// within the same two bounds a forward transition gets (tick deadline +
    /// poll cap), not sample once. The single-sample restore reported this
    /// eventual success as `restored: false` — a false negative that latched
    /// the governor off an honest machine and left the state "unknown".
    #[test]
    fn pstate_transition_restore_polls_until_the_boot_pair_converges() {
        // Forward poll: the boot state twice (never the target 0x0625, so
        // the poll cap of 2 ends it), then the restore's STATUS poll sees
        // the stale VID once and the boot pair on its second read.
        let mut msr = ScriptMsr::new(&[
            Some(0x0B25), // forward read 1: boot state, not the target
            Some(0x0B25), // forward read 2: still not the target -> timeout
            Some(0x0B00), // restore poll 1: the retreat has not latched yet
            Some(0x0B25), // restore poll 2: converged - the boot pair reports
        ]);
        msr.ctl_value = 0x0625; // the target write landed
        let mut frozen = || 0u64;
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, 2), &mut frozen);
        assert_eq!(
            outcome,
            PstateTransition::Timeout {
                status: 0x0B25,
                ctl: Some(0x0625),
                fid: 6,
                vid: 0x25,
                restored: true,
            },
            "a retreat that converges within the bounds IS verified"
        );
        assert_eq!(
            msr.wrote(),
            [(TEST_CTL, 0x0625), (TEST_CTL, 0x0B25)],
            "target first, boot value back second"
        );
        assert!(
            msr.status_reads >= 4,
            "the restore polled STATUS more than once (2 forward + 2 restore reads)"
        );
    }

    /// The restore's STATUS poll honors the TICK bound too (the second
    /// independent bound): with the poll cap effectively unlimited and the
    /// tick counter advancing, a STATUS that never reports the boot pair
    /// makes the restore give up `false` when its deadline passes — never an
    /// unbounded wait, never a single sample.
    #[test]
    fn pstate_transition_restore_poll_honors_the_tick_deadline() {
        let mut msr = ScriptMsr::new(&[Some(0x0B00)]); // the VID half never matches
        msr.ctl_value = 0x0625; // the write landed
        let mut counted = 0u64;
        let mut advancing = || {
            counted += 1;
            counted
        };
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, u32::MAX), &mut advancing);
        assert!(
            matches!(
                outcome,
                PstateTransition::Timeout {
                    restored: false,
                    ..
                }
            ),
            "a STATUS that never reports the boot pair is an unverifiable retreat, bounded by the tick deadline"
        );
        assert_eq!(
            msr.wrote().len(),
            2,
            "the boot value was still written back"
        );
    }

    /// LOW-1 (cross-review round 2 on 3971d0d): the CTL echo must compare
    /// the MODELED fields (low 16 bits + bit 32), never full 64-bit
    /// equality — the target-state value is 16 bits wide and bit 32 is IDA;
    /// bits 31:16 and 63:33 are reserved, and a CPU that sanitizes them (or
    /// leaves stale garbage there) must not turn a correct retreat into a
    /// false negative. STATUS remains the decisive check.
    #[test]
    fn pstate_transition_restore_accepts_a_ctl_echo_with_reserved_bit_garbage() {
        // The target write lands, the CTL echo carries garbage in reserved
        // bits 19:16 (0xF) — exactly the shape the full-64-bit compare used
        // to false-negative — and STATUS reports the boot pair back.
        let mut msr = ScriptMsr::new(&[Some(0x0B25)]);
        msr.ctl_reserved = 0x000F_0000;
        let mut frozen = || 0u64;
        let outcome = pstate_transition(&mut msr, 0x0625, 0x0B25, io(2, 3), &mut frozen);
        assert_eq!(
            outcome,
            PstateTransition::Timeout {
                status: 0x0B25,
                // The evidence read shows the raw echo, garbage included.
                ctl: Some(0x000F_0625),
                fid: 6,
                vid: 0x25,
                restored: true,
            },
            "a CTL with garbage in reserved bits but the correct low 16 (+ bit 32) does NOT fail the restore"
        );
        assert_eq!(
            msr.wrote(),
            [(TEST_CTL, 0x0625), (TEST_CTL, 0x0B25)],
            "target first, boot value back second"
        );
    }

    /// A scripted MSR pair for [`pstate_vid_sweep`]'s tests. PERF_STATUS
    /// reports the boot state until a PERF_CTL write whose (FID, VID) matches
    /// `accept_vid` lands (then it reports `accepted_status`); PERF_CTL
    /// echoes the last written value — the real machine's documented
    /// behaviour, "the write lands, the ratio never reports back". Every
    /// accepted write is recorded in order so the tests can assert the
    /// restore sequencing across the whole sweep (one restore per failed
    /// attempt, plus the sweep's final one).
    struct SweepMsr {
        /// PERF_STATUS while the target is refused: the boot state.
        boot_status: u64,
        /// PERF_STATUS once the accepted candidate's write lands.
        accepted_status: u64,
        /// The VID the CPU accepts (`None` = everything is refused).
        accept_vid: Option<u8>,
        /// PERF_CTL echo of the last written value.
        ctl: u64,
        writes: [(u32, u64); 24],
        write_count: usize,
    }

    impl SweepMsr {
        /// A machine that boots at `boot_ctl` and refuses every fid-6
        /// candidate (the 2026-12-17 real-hardware shape).
        fn refusing(boot_ctl: u64) -> Self {
            Self {
                boot_status: perf_ctl_pair(
                    boot_ctl,
                    perf_ctl_fid(boot_ctl),
                    perf_ctl_vid(boot_ctl),
                ),
                accepted_status: 0,
                accept_vid: None,
                ctl: boot_ctl,
                writes: [(0, 0); 24],
                write_count: 0,
            }
        }
    }

    impl PstateMsr for SweepMsr {
        fn read(&mut self, msr: u32) -> Option<u64> {
            if msr == TEST_CTL {
                return Some(self.ctl);
            }
            assert_eq!(msr, TEST_STATUS, "the sweep reads only these MSRs");
            let latched =
                matches!(self.accept_vid, Some(vid) if self.ctl == perf_ctl_pair(0, 6, vid));
            Some(if latched {
                self.accepted_status
            } else {
                self.boot_status
            })
        }

        fn write(&mut self, msr: u32, value: u64) -> bool {
            assert_eq!(msr, TEST_CTL, "the sweep writes only PERF_CTL");
            assert!(self.write_count < self.writes.len(), "write log overflow");
            self.writes[self.write_count] = (msr, value);
            self.write_count += 1;
            self.ctl = value;
            true
        }
    }

    /// The sweep's target shape: FID and VID replaced together, and above
    /// the target field **only bit 32 (IDA) preserved** — bits 31:16 and
    /// 63:33 are SDM-reserved and are cleared, never carried through (the
    /// old shape preserved every higher bit and a test pinned an all-ones
    /// reserved field). With the boot VID this is exactly the value
    /// [`perf_ctl_low`] produces for a well-formed boot register (the
    /// frequency-only clamp).
    #[test]
    fn perf_ctl_pair_replaces_the_low_16_bits_and_preserves_only_bit_32() {
        // The documented 2026-12-17 baseline pair and its ±2-step neighbours.
        assert_eq!(perf_ctl_pair(0x0B25, 6, 0x25), 0x0625);
        assert_eq!(perf_ctl_pair(0x0B25, 6, 0x23), 0x0623);
        assert_eq!(perf_ctl_pair(0x0B25, 6, 0x27), 0x0627);
        assert_eq!(perf_ctl_pair(0x0B25, 6, 0x22), 0x0622);
        assert_eq!(perf_ctl_pair(0x0B25, 6, 0x28), 0x0628);
        // Bit 32 (IDA) survives the replacement.
        assert_eq!(perf_ctl_pair(0x1_0000_0B25, 6, 0x22), 0x1_0000_0622);
        // Reserved bits 31:16 are cleared, never preserved.
        assert_eq!(
            perf_ctl_pair(0x000F_0B25, 6, 0x22),
            0x0622,
            "reserved bits 31:16 are cleared"
        );
        // An all-ones register keeps exactly bit 32 and the new pair.
        assert_eq!(
            perf_ctl_pair(0xFFFF_FFFF_FFFF_0B25, 6, 0x28),
            0x1_0000_0628,
            "only bit 32 survives; reserved bits 63:33 are cleared"
        );
        // With the boot VID the pair is the frequency-only clamp.
        for fid in [6u8, 11, 13] {
            assert_eq!(perf_ctl_pair(0x0B25, fid, 0x25), perf_ctl_low(0x0B25, fid));
        }
    }

    /// The post-enable EIST gate is fail-closed: a `IA32_MISC_ENABLE`
    /// readback that lost bit 16 (or faulted to zero) does not close the
    /// gate, whatever else the register carries.
    #[test]
    fn a_misc_enable_readback_that_lost_the_eist_bit_does_not_close_the_gate() {
        assert!(eist_gate_closed(MISC_ENABLE_EIST_BIT));
        assert!(
            eist_gate_closed(0x0008_0000_0001_0000),
            "bit 16 set among other bits"
        );
        assert!(!eist_gate_closed(0), "a zeroed readback is an open gate");
        assert!(
            !eist_gate_closed(0x1005),
            "TM1 and other bits set do not close the EIST gate"
        );
        assert!(
            !eist_gate_closed(0x1_0000_0000_1005),
            "high reserved bits set do not close the EIST gate"
        );
    }

    /// The sweep's refuse-everything shape over the exact documented
    /// candidate set: every candidate is one bounded transition that times
    /// out with the write landed, the boot value is written back after EVERY
    /// failed attempt, and one final restore ends the sweep with the
    /// firmware's state as the last word.
    #[test]
    fn vid_sweep_refuses_every_candidate_restoring_after_each_and_at_the_end() {
        let mut msr = SweepMsr::refusing(0x0B25);
        let vids = [0x25u8, 0x23, 0x27, 0x22, 0x28];
        let mut frozen = || 0u64;
        let report = pstate_vid_sweep(&mut msr, 0x0B25, 6, &vids, io(2, 3), &mut frozen);
        assert_eq!(report.attempts_len, 5, "every candidate was attempted");
        assert_eq!(report.applied_vid, None, "nothing latched");
        assert!(report.restored, "the final restore landed");
        assert!(!report.truncated);
        for (i, &(vid, outcome)) in report.attempts[..report.attempts_len].iter().enumerate() {
            let target = perf_ctl_pair(0x0B25, 6, vid);
            assert_eq!(
                outcome,
                PstateTransition::Timeout {
                    status: 0x0B25,
                    ctl: Some(target),
                    fid: 6,
                    vid,
                    restored: true,
                },
                "candidate {i} (vid {vid:#x}) carries its own raw evidence"
            );
        }
        // 5 targets + 5 per-attempt restores + 1 final restore, in order.
        assert_eq!(msr.write_count, 11);
        for (i, &vid) in vids.iter().enumerate() {
            assert_eq!(msr.writes[2 * i], (TEST_CTL, perf_ctl_pair(0x0B25, 6, vid)));
            assert_eq!(
                msr.writes[2 * i + 1],
                (TEST_CTL, 0x0B25),
                "the boot value is back before candidate {} is tried",
                i + 1
            );
        }
        assert_eq!(
            msr.writes[10],
            (TEST_CTL, 0x0B25),
            "the sweep's final restore is the last write"
        );
    }

    /// An accepted candidate terminates the sweep early — candidates after
    /// it are never attempted — and the final restore still hands the boot
    /// P-state back: the sweep REPORTS the verified pair, it does not hold
    /// it (adoption is the caller's decision).
    #[test]
    fn vid_sweep_stops_at_the_accepting_candidate_and_still_restores_boot() {
        let mut msr = SweepMsr::refusing(0x0B25);
        // The third candidate (0x27) is the one the CPU accepts.
        msr.accept_vid = Some(0x27);
        msr.accepted_status = 0x0627;
        let vids = [0x25u8, 0x23, 0x27, 0x22, 0x28];
        let mut frozen = || 0u64;
        let report = pstate_vid_sweep(&mut msr, 0x0B25, 6, &vids, io(2, 3), &mut frozen);
        assert_eq!(report.applied_vid, Some(0x27));
        assert_eq!(report.attempts_len, 3, "candidates 4 and 5 never ran");
        assert_eq!(report.attempts[2], (0x27, PstateTransition::Applied));
        assert!(report.restored, "the final restore landed");
        assert!(!report.truncated);
        // 2 failed candidates (target + restore each), the accepted target,
        // then the sweep's final restore — nothing else.
        assert_eq!(msr.write_count, 6);
        assert_eq!(msr.writes[0], (TEST_CTL, 0x0625));
        assert_eq!(msr.writes[1], (TEST_CTL, 0x0B25));
        assert_eq!(msr.writes[2], (TEST_CTL, 0x0623));
        assert_eq!(msr.writes[3], (TEST_CTL, 0x0B25));
        assert_eq!(msr.writes[4], (TEST_CTL, 0x0627));
        assert_eq!(
            msr.writes[5],
            (TEST_CTL, 0x0B25),
            "the accepted pair is reported, not held"
        );
    }

    /// An over-cap candidate list is truncated honestly: the cap bounds the
    /// attempts, the flag says the verdict is partial, and the final restore
    /// still lands.
    #[test]
    fn vid_sweep_refuses_to_attempt_beyond_the_cap() {
        let mut msr = SweepMsr::refusing(0x0B25);
        let vids = [0x25u8, 0x23, 0x27, 0x22, 0x28, 0x21, 0x29];
        let mut frozen = || 0u64;
        let report = pstate_vid_sweep(&mut msr, 0x0B25, 6, &vids, io(2, 3), &mut frozen);
        assert_eq!(report.attempts_len, PSTATE_VID_SWEEP_CAP);
        assert!(report.truncated, "the tail is reported, never silent");
        assert_eq!(report.applied_vid, None);
        assert!(report.restored);
        assert_eq!(msr.write_count, 11, "the cap bounds the writes too");
    }

    /// An EARLY acceptance on an over-cap list must still report the
    /// truncation: the flag is set from the list length before any attempt
    /// runs, so the verdict can never pass an over-cap list off as complete
    /// just because the loop exited early.
    #[test]
    fn vid_sweep_reports_truncated_when_an_early_candidate_accepts_an_over_cap_list() {
        let mut msr = SweepMsr::refusing(0x0B25);
        // The FIRST candidate accepts — the loop exits immediately, but the
        // list is over-cap.
        msr.accept_vid = Some(0x25);
        msr.accepted_status = 0x0625;
        let vids = [0x25u8, 0x23, 0x27, 0x22, 0x28, 0x21];
        let mut frozen = || 0u64;
        let report = pstate_vid_sweep(&mut msr, 0x0B25, 6, &vids, io(2, 3), &mut frozen);
        assert_eq!(report.applied_vid, Some(0x25));
        assert_eq!(report.attempts_len, 1, "the sweep stops at the acceptance");
        assert!(
            report.truncated,
            "an over-cap list is truncated even when a candidate accepted early"
        );
        assert!(report.restored, "the final restore still lands");
        // 1 target + 1 final restore, nothing else.
        assert_eq!(msr.write_count, 2);
    }

    /// Accepting the FIFTH candidate (exactly at the cap) is not a
    /// truncation: the whole documented list ran to its end.
    #[test]
    fn vid_sweep_accepting_the_fifth_candidate_is_not_truncated() {
        let mut msr = SweepMsr::refusing(0x0B25);
        // The fifth candidate (0x28) is the one the CPU accepts.
        msr.accept_vid = Some(0x28);
        msr.accepted_status = 0x0628;
        let vids = [0x25u8, 0x23, 0x27, 0x22, 0x28];
        let mut frozen = || 0u64;
        let report = pstate_vid_sweep(&mut msr, 0x0B25, 6, &vids, io(2, 3), &mut frozen);
        assert_eq!(report.applied_vid, Some(0x28));
        assert_eq!(report.attempts_len, 5);
        assert!(!report.truncated, "the cap admits the whole list");
        assert!(report.restored);
        // 4 failed candidates (target + restore each) + the accepted target
        // + the final restore.
        assert_eq!(msr.write_count, 10);
    }

    /// The clamp holds a request inside `[lo, hi]` in both directions.
    #[test]
    fn the_ratio_clamp_is_bounded_both_ways() {
        assert_eq!(clamp_fid(13, 6, 13), 13);
        assert_eq!(clamp_fid(6, 6, 13), 6);
        assert_eq!(clamp_fid(3, 6, 13), 6);
        assert_eq!(clamp_fid(30, 6, 13), 13);
        assert_eq!(clamp_fid(9, 6, 13), 9);
    }

    /// The DTS readout is relative to TCC activation: without a target there
    /// is no absolute temperature to report, and an impossible readout is
    /// refused rather than wrapped.
    #[test]
    fn dts_needs_the_target_and_refuses_an_impossible_readout() {
        assert_eq!(dts_celsius(42, Some(100)), Some(58));
        assert_eq!(dts_celsius(0, Some(100)), Some(100));
        assert_eq!(dts_celsius(100, Some(100)), Some(0));
        assert_eq!(
            dts_celsius(42, None),
            None,
            "the readout alone is not a temperature"
        );
        assert_eq!(dts_celsius(120, Some(100)), None, "above TCC is not 236 C");
        assert_eq!(dts_celsius(42, Some(0)), None, "a zero target is unusable");
    }

    /// The SMC fan register is in 4-RPM units (raw >> 2 = RPM), matching the
    /// Linux applesmc driver and Debian's fan1_input on the target MacBook2,1.
    #[test]
    fn the_smc_fan_register_is_quarter_rpm() {
        // Debian idle reference on this MacBook2,1: fan1_input = 1799 RPM.
        assert_eq!(smc_fan_rpm(1799 << 2), 1799);
        assert_eq!(smc_fan_rpm(1793 << 2), 1793);
        assert_eq!(smc_fan_rpm(0), 0);
        // Max raw value saturates naturally (no invented scaling).
        assert_eq!(smc_fan_rpm(0xFFFF), 0x3FFF);
        // A raw that would represent 6188 RPM (the hot observed value).
        assert_eq!(smc_fan_rpm(6188 << 2), 6188);
    }

    /// The mini-governor: busy ticks raise and reset the decay budget; parked
    /// (idle) ticks count down and lower exactly once on the zero transition.
    #[test]
    fn governor_decays_on_idle_ticks_and_raises_on_busy() {
        // A busy tick (real work: input / net burst) raises and resets.
        assert_eq!(
            governor_decay(0, true),
            (GOVERNOR_DECAY_TICKS, GovernorAction::Raise)
        );
        assert_eq!(
            governor_decay(7, true),
            (GOVERNOR_DECAY_TICKS, GovernorAction::Raise)
        );
        // Idle ticks count down but hold until the transition to zero.
        assert_eq!(governor_decay(3, false), (2, GovernorAction::Hold));
        assert_eq!(governor_decay(2, false), (1, GovernorAction::Hold));
        // The single lowering write happens exactly on the zero transition.
        assert_eq!(governor_decay(1, false), (0, GovernorAction::Lower));
        // Once low, idle ticks hold (no repeated MSR writes).
        assert_eq!(governor_decay(0, false), (0, GovernorAction::Hold));
        // A full window of idle ticks ends at low after exactly N ticks.
        let mut remaining = GOVERNOR_DECAY_TICKS;
        for _ in 0..(GOVERNOR_DECAY_TICKS - 1) {
            let (next, action) = governor_decay(remaining, false);
            assert_eq!(action, GovernorAction::Hold);
            remaining = next;
        }
        assert_eq!(governor_decay(remaining, false), (0, GovernorAction::Lower));
    }

    /// TjMax validity: zero/garbage targets are rejected (so a bad 0x1A2 read
    /// falls back to the Merom default rather than fabricating a temperature).
    #[test]
    fn tjmax_validity_rejects_zero_and_garbage() {
        assert!(!tjmax_valid(0));
        assert!(!tjmax_valid(39));
        assert!(tjmax_valid(40));
        assert!(tjmax_valid(100));
        assert!(tjmax_valid(125));
        assert!(!tjmax_valid(126));
        assert_eq!(MEROM_TJMAX_C, 100);
        // A zero target is unusable even if the readout would "fit".
        assert_eq!(dts_celsius(0, Some(0)), None);
    }

    fn bar(dhcp: u8, sshd_up: bool, temp_c: Option<u8>, fan_rpm: Option<u16>) -> StatusBar {
        StatusBar {
            idle_percent: 94,
            tx: 12,
            rx: 3,
            err: 0,
            dhcp,
            sshd_up,
            temp_c,
            fan_rpm,
        }
    }

    fn assert_bar(bar: StatusBar, expected: &str) {
        let mut out = [0u8; 160];
        let len = bar.render(&mut out);
        assert_eq!(core::str::from_utf8(&out[..len]).unwrap(), expected);
    }

    /// The shipped shape, thermal fields included, exactly as the lane
    /// parser expects it.
    #[test]
    fn the_bar_carries_the_thermal_fields() {
        assert_bar(
            bar(DHCP_OK, true, Some(58), Some(1793)),
            "idle: 94%  net: tx=12 rx=3 err=0  dhcp: OK  sshd: up  temp: 58C fan: 1793rpm",
        );
        assert_bar(
            bar(DHCP_TIMEOUT, false, Some(100), Some(6200)),
            "idle: 94%  net: tx=12 rx=3 err=0  dhcp: TIMEOUT  sshd: down  temp: 100C fan: 6200rpm",
        );
    }

    /// An absent thermal source renders a placeholder, never a fabricated 0.
    #[test]
    fn the_bar_shows_placeholders_when_thermal_sources_are_absent() {
        assert_bar(
            bar(DHCP_PENDING, false, None, None),
            "idle: 94%  net: tx=12 rx=3 err=0  dhcp: pending  sshd: down  temp: -- fan: --",
        );
        assert_bar(
            bar(DHCP_OK, true, Some(58), None),
            "idle: 94%  net: tx=12 rx=3 err=0  dhcp: OK  sshd: up  temp: 58C fan: --",
        );
    }

    /// The bar is ONE row: every capacity truncates, never wraps or panics.
    #[test]
    fn the_bar_truncates_instead_of_wrapping() {
        let bar = bar(DHCP_OK, true, Some(58), Some(1793));
        let mut out = [0u8; 160];
        for cap in 0..=out.len() {
            let len = bar.render(&mut out[..cap]);
            assert!(len <= cap, "cap {cap} wrote {len}");
        }
    }
}

// --- F0 netinstall target selection (packet 51) ---------------------------

/// Netinstall target selection (F0): pick exactly one wipe-marked target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetinstallTargetPick {
    /// Exactly one marked target at this index.
    One(usize),
    /// No marked target.
    None,
    /// More than one marked target (count).
    Ambiguous(usize),
}

/// Select the netinstall target from a slice where `true` means the disk
/// carries the `reemplazo-target-v1` wipe marker. Fail-closed: 0 => None,
/// >1 => Ambiguous (never guess).
pub fn pick_netinstall_target(is_target: &[bool]) -> NetinstallTargetPick {
    let mut found: Option<usize> = None;
    let mut count: usize = 0;
    let mut i: usize = 0;
    while i < is_target.len() {
        if is_target[i] {
            count += 1;
            if found.is_none() {
                found = Some(i);
            }
        }
        i += 1;
    }
    match (count, found) {
        (1, Some(idx)) => NetinstallTargetPick::One(idx),
        (0, _) => NetinstallTargetPick::None,
        (n, _) => NetinstallTargetPick::Ambiguous(n),
    }
}

#[cfg(test)]
mod hwauto_tests {
    use super::*;

    /// The pump fires once per tick, never on a frozen clock, never twice in
    /// one tick, and never on a tick that did not change. The `now == 0` row
    /// is the precision F3 asks for: the raw complement of
    /// `should_park_yield` would fire there, a service pump must not.
    #[test]
    fn service_due_matches_the_pump_predicate() {
        assert!(service_due(0, 1));
        assert!(service_due(41, 42));
        assert!(!service_due(0, 0), "a frozen PIT must not pump");
        assert!(!service_due(42, 42), "one pump per tick, not per yield");
        // The packet's exact predicate is `last != now`; a wrapped/backwards
        // tick is one new observation (the caller then stores `now`, so it
        // cannot repeat inside the tick).
        assert!(service_due(7, 5));
        assert!(!service_due(u64::MAX, u64::MAX));
        // Both functions share the same-tick rule; they disagree only at
        // `now == 0`, by design.
        for (last, now) in [(0u64, 0u64), (0, 1), (3, 3), (3, 4), (9, 2)] {
            if now != 0 {
                assert_eq!(service_due(last, now), !should_park_yield(last, now));
            }
        }
    }

    /// The half-open listener bound: a zeroed deadline never fires (the
    /// field's "none observed" value), the deadline itself is inclusive at
    /// its instant, and a backwards clock never makes it fire. Without this
    /// bound an abandoned SYN-ACK holds the netlog listener's 4-tuple for
    /// the rest of the boot: smoltcp only aborts a socket on a configured
    /// timer, and the netlog deliberately has none (quiet established
    /// clients must live).
    #[test]
    fn the_half_open_listener_expires_instead_of_wedging() {
        assert!(
            !half_open_expired(0, 0),
            "no half-open observed: never fire"
        );
        assert!(
            !half_open_expired(0, u64::MAX),
            "a zeroed field never fires"
        );
        assert!(!half_open_expired(10_000, 9_999), "before the deadline");
        assert!(half_open_expired(10_000, 10_000), "at the deadline");
        assert!(half_open_expired(10_000, 10_001), "after the deadline");
    }

    /// The header bytes are exact at both framebuffer sizes this kernel
    /// boots: QEMU's 1024×768 and the MacBook's 1280×800.
    #[test]
    fn ppm_header_is_exact_p6() {
        let mut out = [0u8; 64];
        let n = ppm_header(1024, 768, &mut out).expect("1024x768 header");
        assert_eq!(&out[..n], b"P6\n1024 768\n255\n");
        let n = ppm_header(1280, 800, &mut out).expect("1280x800 header");
        assert_eq!(&out[..n], b"P6\n1280 800\n255\n");
        // No leading zeros, no spaces around the separator.
        let n = ppm_header(7, 9, &mut out).expect("small header");
        assert_eq!(&out[..n], b"P6\n7 9\n255\n");
    }

    /// Unusable geometry is refused, and a short buffer is refused whole —
    /// a truncated header is never returned with a positive length.
    #[test]
    fn ppm_header_refuses_zero_oversize_and_short() {
        let mut out = [0u8; 64];
        assert!(ppm_header(0, 768, &mut out).is_none());
        assert!(ppm_header(1024, 0, &mut out).is_none());
        assert!(ppm_header(PPM_MAX_WIDTH + 1, 1, &mut out).is_none());
        let mut tiny = [0u8; 8];
        assert!(ppm_header(1024, 768, &mut tiny).is_none());
    }

    /// `0x00123456` → `12 34 56`: the framebuffer's native 0x00RRGGBB
    /// element becomes the P6 triple, three bytes per pixel.
    #[test]
    fn ppm_row_packs_rgb_in_order() {
        let mut out = [0u8; 9];
        let pixels = [0x0012_3456u32, 0x00FF_FF00, 0x0000_00FF];
        let n = ppm_row(&pixels, &mut out).expect("row fits");
        assert_eq!(n, 9);
        assert_eq!(
            &out[..n],
            &[0x12, 0x34, 0x56, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0xFF]
        );
        // The high byte is alpha/padding, never emitted.
        let mut out = [0u8; 3];
        assert_eq!(ppm_row(&[0xAB12_3456], &mut out), Some(3));
        assert_eq!(out, [0x12, 0x34, 0x56]);
    }

    /// A row buffer that cannot hold `pixels.len() * 3` is refused, not
    /// partially written.
    #[test]
    fn ppm_row_refuses_a_short_output() {
        let pixels = [0x0011_2233u32; 4];
        let mut out = [0u8; 11];
        assert!(ppm_row(&pixels, &mut out).is_none());
        let mut exact = [0u8; 12];
        assert_eq!(ppm_row(&pixels, &mut exact), Some(12));
        let mut empty = [0u8; 0];
        assert!(ppm_row(&pixels[..1], &mut empty).is_none());
    }
}

#[cfg(test)]
mod netinstall_target_tests {
    use super::{NetinstallTargetPick, pick_netinstall_target};

    #[test]
    fn pick_netinstall_target_none_when_empty_or_unmarked() {
        assert_eq!(pick_netinstall_target(&[]), NetinstallTargetPick::None);
        assert_eq!(
            pick_netinstall_target(&[false, false, false]),
            NetinstallTargetPick::None
        );
    }

    #[test]
    fn pick_netinstall_target_one_when_exactly_one_marked() {
        assert_eq!(
            pick_netinstall_target(&[true]),
            NetinstallTargetPick::One(0)
        );
        assert_eq!(
            pick_netinstall_target(&[false, true, false]),
            NetinstallTargetPick::One(1)
        );
        assert_eq!(
            pick_netinstall_target(&[false, false, true]),
            NetinstallTargetPick::One(2)
        );
    }

    #[test]
    fn pick_netinstall_target_ambiguous_when_more_than_one_marked() {
        assert_eq!(
            pick_netinstall_target(&[true, true]),
            NetinstallTargetPick::Ambiguous(2)
        );
        assert_eq!(
            pick_netinstall_target(&[true, false, true]),
            NetinstallTargetPick::Ambiguous(2)
        );
        assert_eq!(
            pick_netinstall_target(&[true, true, true]),
            NetinstallTargetPick::Ambiguous(3)
        );
    }
}

#[cfg(test)]
mod fan_policy_tests {
    use super::*;

    /// `F0Tg`/`F0Ac` encoding: RPM in 4-RPM units, big-endian, 14-bit bound —
    /// the exact inverse of [`smc_fan_rpm`] and the Linux store encoding.
    #[test]
    fn smc_fan_encoding_round_trips_and_respects_the_14_bit_bound() {
        // 1 RPM is not representable (4-RPM units): raw 4 = 1 RPM.
        assert_eq!(smc_fan_raw_bytes(0), Some([0x00, 0x00]));
        assert_eq!(smc_fan_raw_bytes(1), Some([0x00, 0x04]));
        assert_eq!(smc_fan_raw_bytes(1793), Some([0x1C, 0x04])); // Debian idle
        assert_eq!(smc_fan_raw_bytes(6200), Some([0x60, 0xE0])); // 6200*4 = 0x60E0
        assert_eq!(smc_fan_raw_bytes(SMC_FAN_MAX_RPM), Some([0xFF, 0xFC]));
        // 0x4000 is the Linux -EINVAL case: refuse, never truncate.
        assert_eq!(smc_fan_raw_bytes(0x4000), None);
        assert_eq!(smc_fan_raw_bytes(u16::MAX), None);
        // Round-trip: decode(encode(rpm)) == rpm for every valid value.
        for rpm in [0u16, 4, 1000, 3139, 6200, 1000 * 4 + 3, SMC_FAN_MAX_RPM] {
            let raw = smc_fan_raw_bytes(rpm).unwrap();
            let be = u16::from_be_bytes(raw);
            assert_eq!(smc_fan_rpm(be), rpm, "rpm {rpm}");
        }
    }

    /// The clamp falls back to the 14-bit bound when the SMC range is
    /// unknown/degenerate, and clamps inside it when known.
    #[test]
    fn fan_clamp_uses_the_smc_range_or_the_bound() {
        // Unknown range (F0Mn/F0Mx not read): 14-bit bound only.
        assert_eq!(fan_clamp(6200, 0, 0), 6200);
        assert_eq!(fan_clamp(u16::MAX, 0, 0), SMC_FAN_MAX_RPM);
        // Degenerate range: never invent a clamp.
        assert_eq!(fan_clamp(5000, 3000, 2000), 5000);
        assert_eq!(fan_clamp(u16::MAX, 3000, 2000), SMC_FAN_MAX_RPM);
        // Known range: clamped in, values inside untouched.
        assert_eq!(fan_clamp(500, 1000, 6200), 1000);
        assert_eq!(fan_clamp(9000, 1000, 6200), 6200);
        assert_eq!(fan_clamp(3139, 1000, 6200), 3139);
    }

    /// The `FS! ` manual-mode bitmask: set/clear/query one fan's bit while
    /// preserving the others (the applesmc_store_fan_manual RMW contract).
    #[test]
    fn fan_manual_bitmask_is_a_preserving_rmw() {
        // A typical `FS! ` value with unrelated bits set (other fans/modes).
        let current: u16 = 0b1010_0000_0000_0010;
        let manual = fan_manual_bit_set(current, 0);
        assert_eq!(manual, current | 1);
        assert!(fan_manual_enabled(manual, 0));
        // Clearing restores the exact prior value — the fail-safe path's
        // "restore automatic control" must not disturb other bits.
        assert_eq!(fan_manual_bit_clear(manual, 0), current);
        assert!(!fan_manual_enabled(fan_manual_bit_clear(manual, 0), 0));
        // Bit 1 (a hypothetical second fan) is untouched by fan-0 writes.
        assert!(fan_manual_enabled(fan_manual_bit_set(current, 0), 1));
    }

    /// Issue #31: `FS! ` is a bitmask, **not** a 4-RPM tachometer value.
    /// Routing the raw word through the RPM decode (`smc_fan_rpm`, i.e.
    /// the two-bit right shift) destroys fan 0's manual-mode bit — bit 0
    /// shifts out to 0, so a manual fan reads as "auto" — and lifts bit 2
    /// into a phantom fan-0 manual bit. The status probe must read `FS! `
    /// raw and apply [`fan_manual_enabled`] to the unshifted word; this
    /// pins both halves of the wrong-decode failure so the shift can
    /// never creep back.
    ///
    /// The call site itself is pinned **at compile time** (this test only
    /// pins the arithmetic): the status probe's RPM path takes [`RpmKey`],
    /// whose constructor is private, so `FANS_MANUAL` (a [`RawKey`])
    /// cannot be passed to it — see
    /// [`rpm_and_raw_key_handles_wrap_their_own_key_family`].
    #[test]
    fn fs_manual_bit_does_not_survive_the_rpm_decode() {
        // The correct decode: raw bit 0 set = fan 0 manual; bit 2 set is
        // NOT fan 0 (it is fan 2 / reserved, per the ui16 one-bit-per-fan
        // layout of FANS_MANUAL, applesmc.c:74).
        assert!(fan_manual_enabled(0x0001, 0));
        assert!(!fan_manual_enabled(0x0004, 0));
        // The wrong decode (what the status probe used to do): applying
        // `fan_manual_enabled` to the RPM-decoded word. A manual fan
        // (0x0001) reads as "auto" because 0x0001 >> 2 == 0 ...
        assert_eq!(smc_fan_rpm(0x0001), 0);
        assert!(!fan_manual_enabled(smc_fan_rpm(0x0001), 0));
        // ... and a non-manual word (0x0004) reads as manual because
        // 0x0004 >> 2 == 1 — a phantom bit lifted out of the RPM units.
        assert_eq!(smc_fan_rpm(0x0004), 1);
        assert!(fan_manual_enabled(smc_fan_rpm(0x0004), 0));
    }

    /// `sp78` against the MacBook2,1 register dump; sentinels and
    /// implausible values are never temperatures.
    #[test]
    fn sp78_decodes_the_macbook2_dump_and_refuses_sentinels() {
        assert_eq!(smc_sp78_celsius([0x3E, 0x00]), Some(62));
        assert_eq!(smc_sp78_celsius([0x3A, 0x00]), Some(58));
        assert_eq!(smc_sp78_celsius([0x33, 0x80]), Some(51), "51.5 truncates");
        assert_eq!(smc_sp78_celsius([0x37, 0x20]), Some(55));
        assert_eq!(smc_sp78_celsius([0x00, 0x00]), None, "dead sensor");
        assert_eq!(smc_sp78_celsius([0x01, 0x00]), Some(1));
        assert_eq!(smc_sp78_celsius([0x6E, 0x00]), Some(110));
        assert_eq!(smc_sp78_celsius([0x6F, 0x00]), None);
        assert_eq!(smc_sp78_celsius([0x7F, 0xFF]), None);
        assert_eq!(smc_sp78_celsius([0x80, 0x00]), None);
        assert_eq!(smc_sp78_celsius([0xFF, 0x00]), None);
    }

    /// Lowering is judged against both the target and the actual speed, and
    /// an unreadable speed is never assumed safe.
    #[test]
    fn fan_lowering_is_fail_closed_on_unknown_speeds() {
        assert!(!fan_target_lowers(Some(3000), Some(3000), 3000));
        assert!(!fan_target_lowers(Some(2000), Some(3000), 4000));
        assert!(fan_target_lowers(Some(6200), Some(3000), 4000));
        assert!(fan_target_lowers(Some(2000), Some(6200), 4000));
        assert!(fan_target_lowers(None, Some(3000), 6200));
        assert!(fan_target_lowers(Some(3000), None, 6200));
    }

    /// Without a temperature the fan may only be raised, and only when it is
    /// already manual.
    #[test]
    fn a_blind_target_never_reduces_cooling() {
        let speeds = (Some(3000), Some(3000));
        assert!(fan_target_permitted(true, false, speeds.0, speeds.1, 1800));
        assert!(fan_target_permitted(true, false, None, None, 1800));
        assert!(fan_target_permitted(false, true, speeds.0, speeds.1, 4000));
        assert!(!fan_target_permitted(false, true, speeds.0, speeds.1, 2000));
        assert!(!fan_target_permitted(false, true, None, speeds.1, 6200));
        assert!(
            !fan_target_permitted(false, false, speeds.0, speeds.1, 6200),
            "leaving the SMC's curve needs a temperature"
        );
    }

    /// Only a readable word with bit 0 clear proves automatic mode.
    #[test]
    fn automatic_mode_needs_a_clear_readback() {
        assert!(fan_auto_verified(Some(0x0000)));
        assert!(fan_auto_verified(Some(0x0002)));
        assert!(!fan_auto_verified(Some(0x0001)));
        assert!(!fan_auto_verified(None));
    }

    /// The SMC fan keys are exactly the applesmc.c bytes.
    #[test]
    fn fan_keys_match_the_linux_driver() {
        assert_eq!(FAN0_TARGET_KEY, *b"F0Tg");
        assert_eq!(FAN0_MIN_KEY, *b"F0Mn");
        assert_eq!(FAN0_MAX_KEY, *b"F0Mx");
        assert_eq!(FANS_MANUAL_KEY, *b"FS! "); // trailing space is part of the key
    }

    /// The typed key handles wrap exactly their own key family: the RPM
    /// decode may only ever see the tachometer keys, the raw path only the
    /// bitmask. Together with the private constructors (which keep the
    /// `FS! ` bytes out of [`RpmKey`] outside this crate) this is the
    /// issue #31 compile-time pin: routing `FANS_MANUAL` through the RPM
    /// decode cannot recompile, whatever the arithmetic test proves.
    #[test]
    fn rpm_and_raw_key_handles_wrap_their_own_key_family() {
        assert_eq!(RpmKey::FAN0_TARGET.key(), FAN0_TARGET_KEY);
        assert_eq!(RpmKey::FAN0_MIN.key(), FAN0_MIN_KEY);
        assert_eq!(RpmKey::FAN0_MAX.key(), FAN0_MAX_KEY);
        assert_eq!(RawKey::FANS_MANUAL.key(), FANS_MANUAL_KEY);
    }

    /// The CPUID vendor constants: GenuineIntel accepted, AuthenticAMD
    /// (QEMU's default CPU family) rejected — the decode the P-state
    /// governor's gate leans on.
    #[test]
    fn cpu_vendor_decode_pins_genuineintel() {
        assert!(cpu_vendor_is_intel(0x756E_6547, 0x4965_6E69, 0x6C65_746E));
        // "AuthenticAMD": EBX "Auth", EDX "ntic", ECX "AMD ".
        assert!(!cpu_vendor_is_intel(0x6874_7541, 0x6369_746E, 0x204D_4441));
        // Any single-byte corruption is rejected.
        assert!(!cpu_vendor_is_intel(0x756E_6548, 0x4965_6E69, 0x6C65_746E));
    }

    /// The exact bytes the kernel writes to `F0Tg` for the documented
    /// operator targets: clamp-then-encode, with the SMC range known and
    /// unknown, and the decode of the writeback echo the kernel verifies.
    #[test]
    fn fan_target_sequence_produces_the_written_bytes() {
        // The 2026-12-08 observation (3139 rpm at idle) as a target, with
        // the SMC range unreadable (the 14-bit bound applies).
        let clamped = fan_clamp(3139, 0, 0);
        assert_eq!(smc_fan_raw_bytes(clamped), Some([0x31, 0x0C])); // 3139*4 = 0x310C
        // A below-minimum target is clamped into the SMC's own range.
        let clamped = fan_clamp(500, 1000, 6200);
        assert_eq!(smc_fan_raw_bytes(clamped), Some([0x0F, 0xA0])); // 1000*4
        // The echo comparison: decode(F0Tg echo) == the requested RPM.
        let echo = u16::from_be_bytes(smc_fan_raw_bytes(clamped).unwrap());
        assert_eq!(smc_fan_rpm(echo), 1000);
        // An over-bound target never reaches the encoder unclamped: the
        // clamp absorbs it to the 14-bit bound, which encodes exactly.
        let clamped = fan_clamp(u16::MAX, 0, 0);
        assert_eq!(clamped, SMC_FAN_MAX_RPM);
        assert_eq!(
            smc_fan_raw_bytes(clamped),
            Some([0xFF, 0xFC]),
            "the encoder's None branch is unreachable through the clamp"
        );
    }

    /// The compositor and the geometry have to agree on the smallest window: a
    /// menu with one program is 240x44 and has no title.
    #[test]
    fn the_smallest_frame_is_the_one_of_the_smallest_client() {
        assert_eq!(min_window_frame(1), (80, 60));
        assert_eq!(min_window_frame(0), (76, 34));
        for title_len in [0, 1, WINDOW_TITLE_CAP] {
            let (w, h) = (MIN_WINDOW_CLIENT_WIDTH, MIN_WINDOW_CLIENT_HEIGHT);
            let smallest = client_frame_for_title(0, 0, w, h, title_len).unwrap();
            let frame = (smallest.frame.w, smallest.frame.h);
            assert_eq!(frame, min_window_frame(title_len));
            assert!(client_frame_for_title(0, 0, w - 1, h, title_len).is_none());
            assert!(client_frame_for_title(0, 0, w, h - 1, title_len).is_none());
        }
        let menu = client_frame_for_title(18, 42, 240, 44, 0).unwrap();
        assert!(menu.frame.h >= min_window_frame(0).1);
    }

    #[test]
    fn a_chromeless_client_covers_the_whole_panel() {
        let full = client_frame_for_title(0, 0, 1280, 800, 0).unwrap();
        assert_eq!(full.client, full.frame);
        assert_eq!((full.client.w, full.client.h), (1280, 800));
        assert!(client_frame_fits(&full, 1280, 800));
        let titled = client_frame_for_title(0, 0, 1280, 800, 1).unwrap();
        assert!(!client_frame_fits(&titled, 1280, 800));
    }

    #[test]
    fn the_lowest_voltage_comes_from_the_cpu_only_when_it_adds_up() {
        // Read on the MacBook2,1.
        let status = 0x0613_0d2b_0600_0d2b;
        assert_eq!(perf_status_low_vid(status, 0x0d2b, 6), Some(0x13));
        // The firmware does not always boot in the highest state.
        assert_eq!(perf_status_low_vid(status, 0x0b25, 6), Some(0x13));
        assert_eq!(perf_status_low_vid(status, 0x0e2b, 6), None);
        assert_eq!(perf_status_low_vid(status, 0x0d12, 6), None);
        assert_eq!(perf_status_low_vid(status, 0x0d2b, 7), None);
        assert_eq!(perf_status_low_vid(0x0600_0d2b_0600_0d2b, 0x0d2b, 6), None);
        assert_eq!(perf_status_low_vid(0x0630_0d2b_0600_0d2b, 0x0d2b, 6), None);
        assert_eq!(perf_status_low_vid(0, 0, 6), None);
    }

    #[test]
    fn the_deepest_mwait_hint_stops_at_c4() {
        assert_eq!(deepest_mwait_hint(0x0002_2220), 0x31);
        assert_eq!(deepest_mwait_hint(0x0112_2220), 0x31);
        assert_eq!(deepest_mwait_hint(0x0001_2220), 0x30);
        assert_eq!(deepest_mwait_hint(0x0000_0120), 0x10);
        assert_eq!(deepest_mwait_hint(0), 0);
    }
}
