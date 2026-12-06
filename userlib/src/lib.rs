//! Minimal `no_std` user-space syscall library — no libc, no dependencies
//! beyond `core`.
//!
//! Every call is a single `int 0x80` against the kernel's DPL3 IDT gate
//! (vector 128). SysV argument registers `rdi, rsi, rdx, r10, r8, r9` carry
//! up to six arguments; `rax` carries the number in and the i64 result out.
//! A negative result is an errno (see the `E*` constants).
//!
//! The kernel-side ABI and its pointer-validation rules live in
//! `docs/syscall-abi.md`. `user/hello/src/sys.rs` may inline the same raw
//! wrapper instead of depending on this crate — the numbers and errnos
//! below are the shared source of truth.

#![no_std]
// `forbid` cannot be scoped down, so we `deny` crate-wide and `allow` only
// inside `arch`, which holds the one `unsafe` asm wrapper (each use has a
// `// SAFETY:` comment). No other unsafe code exists in this crate.
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

/// ABI version for the kernel↔userland boundary (D-56, packet 48).
/// Must equal the kernel's `userland::ABI_VERSION` and `mmpolicy::ABI_VERSION`;
/// pinned by the `xtask` abi guard. Bumped only by a ratified D-15 amendment.
pub const ABI_VERSION: u32 = 1;

// --- Stable syscall numbers (mirror kernel/src/userland/syscall.rs) ------
pub const NR_WRITE: u64 = 0;
pub const NR_EXIT: u64 = 1;
pub const NR_YIELD: u64 = 2;
pub const NR_TIME: u64 = 3;
// Hito 3 — console + VGA service (mirrors kernel/src/userland/console.rs).
pub const NR_READ: u64 = 4;
/// `key_read() -> i64` — one raw key event (see [`key_read`]).
pub const NR_KEY_READ: u64 = 30;
pub const NR_VGA_DIMS: u64 = 5;
pub const NR_VGA_PUT_CELL: u64 = 6;
pub const NR_VGA_CLEAR: u64 = 7;
pub const NR_VGA_FLUSH: u64 = 8;
pub const NR_VGA_PEEK: u64 = 9;
// Hito 4 — filesystem service (mirrors kernel/src/userland/fs.rs).
pub const NR_OPEN: u64 = 10;
pub const NR_CLOSE: u64 = 11;
pub const NR_FS_READ: u64 = 12;
pub const NR_FS_WRITE: u64 = 13;
pub const NR_STAT: u64 = 14;
pub const NR_READDIR: u64 = 15;
// Hito 5 — network service (mirrors kernel/src/userland/net.rs).
pub const NR_DNS_RESOLVE: u64 = 16;
// Client-mode socket operations (numbers 17-20, unchanged)
pub const NR_SOCK_CONNECT: u64 = 17;
pub const NR_SOCK_SEND: u64 = 18;
pub const NR_SOCK_RECV: u64 = 19;
pub const NR_SOCK_CLOSE: u64 = 20;
pub const NR_TLS_UPGRADE: u64 = 21;
// Persistent bring-up log (mirrors kernel/src/userland/log.rs).
pub const NR_LOG_WRITE: u64 = 28;
pub const NR_LOG_READ: u64 = 29;
// ALLOC_P0 — anonymous, page-backed user allocations (mirrors
// kernel/src/userland/mm.rs). These deliberately small interfaces are not
// Linux mmap: the kernel chooses the address and mappings are always RW.
pub const NR_MMAP: u64 = 31;
pub const NR_MUNMAP: u64 = 32;
// UAL-4b — kernel-owned shared pixel surfaces (mirrors
// kernel/src/userland/gfx_surface.rs).
pub const NR_GFX_SURFACE_CREATE: u64 = 33;
pub const NR_GFX_SURFACE_MAP: u64 = 34;
pub const NR_GFX_SURFACE_READ: u64 = 35;
pub const NR_GFX_SURFACE_UNMAP: u64 = 36;
// UAL-5 — ring-3 windows over the native compositor (mirrors
// kernel/src/userland/gfx_window.rs).
pub const NR_GFX_WINDOW_CREATE: u64 = 37;
pub const NR_GFX_WINDOW_PRESENT: u64 = 38;
pub const NR_GFX_WINDOW_DESTROY: u64 = 39;
// UAL-6 — exclusive ring-3 keyboard/mouse events (mirrors
// kernel/src/userland/gfx_event.rs).
pub const NR_GFX_EVENT_READ: u64 = 40;
pub const NR_GFX_WAIT_EVENT: u64 = 41;
/// Fixed size of one ring-3 keyboard/mouse event record.
pub const EVENT_RECORD_LEN: usize = 16;
// Socket syscalls for server mode (ABI 67–72, renumbered to avoid spawn_path 61) — one handle per process.
/// `sock_bind(handle, ip, port) -> 0 | EAGAIN` (67).
pub const NR_SOCK_BIND: u64 = 67;
/// `sock_listen(handle, backlog) -> 0` (68).
pub const NR_SOCK_LISTEN: u64 = 68;
/// `sock_accept(handle) -> fd` (69).
pub const NR_SOCK_ACCEPT: u64 = 69;
/// `sock_send2(fd, buf, len) -> bytes` (70) — server-mode send.
pub const NR_SOCK_SEND2: u64 = 70;
/// `sock_recv2(fd, buf, len) -> bytes | EAGAIN` (71) — server-mode recv.
pub const NR_SOCK_RECV2: u64 = 71;
/// `sock_close2(fd) -> 0` (72) — server-mode close.
pub const NR_SOCK_CLOSE2: u64 = 72;
// Hito 6 — process creation and IPC (mirrors kernel/src/userland/spawn.rs
// and kernel/src/userland/ipc.rs).
/// `Spawn(path: *const u8, path_len: u64, argv: *const u8, argv_len: u64) -> pid`
pub const NR_SPAWN: u64 = 22;
/// `SpawnPath(path: *const u8, path_len: u64, argv: *const u8, argv_len: u64) -> pid`
pub const NR_SPAWN_PATH: u64 = 61;
/// `Waitpid(pid: u32, opts: u64) -> exit_code`
pub const NR_WAITPID: u64 = 23;
/// `Kill(pid: u32) -> i64` (`pid == 0` means self)
pub const NR_KILL: u64 = 24;
/// `IpcSend(handle: u64, buf: *const u8, len: u64) -> i64`
pub const NR_IPC_SEND: u64 = 25;
/// `IpcRecv(buf: *mut u8, len: u64) -> i64`
pub const NR_IPC_RECV: u64 = 26;
/// `IpcClose() -> i64`
pub const NR_IPC_CLOSE: u64 = 27;

// --- Hito 4: open flags and wire layouts ---------------------------------
/// Read-only access (the default).
pub const O_RDONLY: u64 = 0;
/// Write-only access.
pub const O_WRONLY: u64 = 1;
/// Read/write access.
pub const O_RDWR: u64 = 2;
/// Create the file when it does not exist.
pub const O_CREAT: u64 = 0x40;
/// Truncate an existing file on open.
pub const O_TRUNC: u64 = 0x200;
/// Start every write at end of file.
pub const O_APPEND: u64 = 0x400;

/// `Stat` record size: `size: u64 LE`, `kind: u8` (0 file / 1 dir),
/// `flags: u8`, six reserved bytes.
pub const STAT_LEN: usize = 16;
/// `Readdir` record size: `kind: u8`, `name_len: u8`, 62 name bytes.
pub const DIRENT_LEN: usize = 64;
/// Number of name bytes in one `Readdir` record.
pub const DIRENT_NAME: usize = DIRENT_LEN - 2;

// --- Errnos (mirror kernel/src/userland/syscall.rs) ----------------------
pub const EINVAL: i64 = -1;
pub const EFAULT: i64 = -2;
pub const ENOMEM: i64 = -12;
pub const EPERM: i64 = -13;
pub const ENOSYS: i64 = -38;
/// `SockRecv` had no data ready: call `yield_now` and retry (hito 5).
pub const EAGAIN: i64 = -11;
/// `Waitpid` found the named child still alive: poll again later — the
/// kernel never blocks, so call [`yield_now`] and retry. The value is
/// Linux's `EBUSY`, deliberately *not* the unified `EAGAIN` (`-11`, the
/// network's "no data ready"): the number is frozen because changing it
/// would silently change every live `Waitpid` caller (see
/// `kernel/src/userland/spawn.rs`, the only producer).
pub const EBUSY: i64 = -16;

/// Write `s` to stdout (fd 1). Returns the byte count, or a negative errno.
#[inline]
pub fn write_str(s: &str) -> i64 {
    write(1, s.as_bytes())
}

/// Write `bytes` to `fd` (1 = stdout, 2 = stderr). Returns the byte count,
/// or a negative errno. The kernel refuses non-UTF-8 payloads today.
#[inline]
pub fn write(fd: u64, bytes: &[u8]) -> i64 {
    write_raw(fd, bytes.as_ptr(), bytes.len())
}

/// Raw-address form of [`write`]. The pointer is passed as an integer and is
/// never dereferenced by userlib; the kernel validates the complete range and
/// returns an errno for a stale or unmapped address. This is useful for proving
/// fail-closed pointer handling without constructing an invalid Rust slice.
#[inline]
pub fn write_raw(fd: u64, buf: *const u8, len: usize) -> i64 {
    arch::syscall3(NR_WRITE, fd, buf as u64, len as u64)
}

/// Terminate the current process. The kernel hook never returns; if no
/// scheduler is installed, the kernel prints and halts.
#[inline]
pub fn exit(code: i32) -> ! {
    let _ = arch::syscall1(NR_EXIT, code as u64);
    // Defensive: a buggy kernel must not hand control back into user code
    // after an `exit`. Spin (never `hlt` — IF may be clear in user mode).
    loop {
        core::hint::spin_loop();
    }
}

/// Cooperative yield, returning `0`. If no peer is runnable, the kernel may
/// idle until the next PIT tick (≤10 ms) instead of returning immediately.
///
/// `yield` is a Rust keyword, so the canonical name is the raw identifier
/// `r#yield`; `yield_now` is a convenience alias.
#[inline]
pub fn r#yield() -> i64 {
    arch::syscall0(NR_YIELD)
}

/// Alias for [`r#yield`].
#[inline]
pub fn yield_now() -> i64 {
    r#yield()
}

/// Milliseconds since boot, or a negative errno.
#[inline]
pub fn time() -> i64 {
    arch::syscall0(NR_TIME)
}

// --- Hito 3: console + VGA service ---------------------------------------

/// Read one line from the console into `buf`. Returns the byte count, `0`
/// when no complete line is waiting (non-blocking — `yield_now` and retry),
/// or a negative errno. `fd` must be `0` (stdin).
#[inline]
pub fn read(fd: u64, buf: &mut [u8]) -> i64 {
    arch::syscall3(NR_READ, fd, buf.as_mut_ptr() as u64, buf.len() as u64)
}

// --- Raw key events (full-screen editor input) ----------------------------

/// `key_read()` returns `0` when no key is waiting.
pub const KEY_NONE: i64 = 0;
/// ASCII control codes carried as themselves.
pub const KEY_ENTER: i64 = 0x0D;
pub const KEY_BACKSPACE: i64 = 0x08;
pub const KEY_TAB: i64 = 0x09;
pub const KEY_ESC: i64 = 0x1B;
pub const KEY_DELETE: i64 = 0x7F;
/// Extended keys start at `0x80` (Up) and follow the kernel's
/// `keyboard::Key` order: Up, Down, Left, Right, Home, End, PageUp,
/// PageDown.
pub const KEY_UP: i64 = 0x80;
pub const KEY_DOWN: i64 = 0x81;
pub const KEY_LEFT: i64 = 0x82;
pub const KEY_RIGHT: i64 = 0x83;
pub const KEY_HOME: i64 = 0x84;
pub const KEY_END: i64 = 0x85;
pub const KEY_PGUP: i64 = 0x86;
pub const KEY_PGDN: i64 = 0x87;

/// Poll one raw key event: `1..=0x7F` the ASCII byte, `0x80..=0x87` an
/// extended key, `KEY_NONE` (0) when nothing is waiting — call
/// [`yield_now`] and retry. No echo, no line discipline: the caller
/// owns the screen (an exclusive console owner by the VGA claim).
#[inline]
pub fn key_read() -> i64 {
    arch::syscall0(NR_KEY_READ)
}

/// Geometry of the kernel's VGA text console. `None` when the mirror is
/// off or the syscall failed. Encoded as `cols | rows << 16` on the wire.
#[inline]
pub fn console_dims() -> Option<(u16, u16)> {
    let packed = arch::syscall0(NR_VGA_DIMS);
    if packed < 0 {
        None
    } else {
        let packed = packed as u64;
        Some((packed as u16, (packed >> 16) as u16))
    }
}

/// Stage one raw text cell in the kernel's off-screen buffer. No hardware
/// write until [`vga_flush`]. `attr` is the VGA attribute byte
/// (`fg | bg << 4`). Returns `0` on success, a negative errno otherwise.
#[inline]
pub fn vga_put_cell(x: u16, y: u16, glyph: u8, attr: u8) -> i64 {
    arch::syscall4(
        NR_VGA_PUT_CELL,
        x as u64,
        y as u64,
        glyph as u64,
        attr as u64,
    )
}

/// Blank the kernel's staged cell buffer (no hardware write).
#[inline]
pub fn vga_clear() -> i64 {
    arch::syscall0(NR_VGA_CLEAR)
}

/// Diff the staged cells against `0xb8000` and write only what changed.
#[inline]
pub fn vga_flush() -> i64 {
    arch::syscall0(NR_VGA_FLUSH)
}

/// Read one raw cell back from the hardware text buffer, or `None` when
/// the mirror is off or the coordinates are out of range.
#[inline]
pub fn vga_peek(x: u16, y: u16) -> Option<(u8, u8)> {
    let packed = arch::syscall2(NR_VGA_PEEK, x as u64, y as u64);
    if packed < 0 {
        None
    } else {
        let packed = packed as u64;
        Some((packed as u8, (packed >> 8) as u8))
    }
}

// --- Persistent bring-up log ---------------------------------------------

/// Append a short ASCII line to the on-disk bring-up log. `0` on success,
/// negative errno when the log was not provisioned or the argument is
/// invalid. Payloads longer than 112 bytes are rejected, not truncated.
#[inline]
pub fn log_write(bytes: &[u8]) -> i64 {
    arch::syscall2(NR_LOG_WRITE, bytes.as_ptr() as u64, bytes.len() as u64)
}

/// Read one 512-byte log record by index. `0`/positive on success,
/// negative errno when unavailable. `buf` must be exactly 512 bytes.
#[inline]
pub fn log_read(seq: u32, buf: &mut [u8; 512]) -> i64 {
    arch::syscall3(NR_LOG_READ, seq as u64, buf.as_mut_ptr() as u64, 512)
}

// --- Hito 4: filesystem syscalls -----------------------------------------

/// Open a volume path. `path` must be absolute, ≤256 bytes and free of
/// `.`/`..`; the kernel returns an opaque fd (negative = errno).
#[inline]
pub fn fs_open(path: &[u8], flags: u64) -> i64 {
    arch::syscall3(NR_OPEN, path.as_ptr() as u64, path.len() as u64, flags)
}

/// Close an opaque volume fd. `0` on success, negative errno otherwise.
#[inline]
pub fn fs_close(fd: i64) -> i64 {
    arch::syscall1(NR_CLOSE, fd as u64)
}

/// Read from an opaque volume fd into `buf`. Byte count or negative errno.
#[inline]
pub fn fs_read(fd: i64, buf: &mut [u8]) -> i64 {
    arch::syscall3(
        NR_FS_READ,
        fd as u64,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    )
}

/// Write `buf` to an opaque volume fd. Byte count or negative errno.
#[inline]
pub fn fs_write(fd: i64, buf: &[u8]) -> i64 {
    arch::syscall3(
        NR_FS_WRITE,
        fd as u64,
        buf.as_ptr() as u64,
        buf.len() as u64,
    )
}

/// Fill `out` (≥[`STAT_LEN`] bytes) with the fd's stat record. Returns the
/// record length or a negative errno.
#[inline]
pub fn fs_stat(fd: i64, out: &mut [u8]) -> i64 {
    arch::syscall3(
        NR_STAT,
        fd as u64,
        out.as_mut_ptr() as u64,
        out.len() as u64,
    )
}

/// Fill `out` with whole [`DIRENT_LEN`] records for a directory fd.
/// Returns bytes written (a multiple of [`DIRENT_LEN`]) or an errno.
#[inline]
pub fn fs_readdir(fd: i64, out: &mut [u8]) -> i64 {
    arch::syscall3(
        NR_READDIR,
        fd as u64,
        out.as_mut_ptr() as u64,
        out.len() as u64,
    )
}

/// Decode the little-endian `size` field of a `Stat` record. `None` when
/// the record is short. No allocation, no panic.
#[inline]
pub fn stat_size(record: &[u8]) -> Option<u64> {
    if record.len() < STAT_LEN {
        return None;
    }
    let mut size = 0u64;
    for (i, b) in record[..8].iter().enumerate() {
        size |= (*b as u64) << (8 * i);
    }
    Some(size)
}

/// Decode one `Readdir` record's name into `out`; `None` for a malformed
/// record. The returned slice borrows `out`.
#[inline]
pub fn dirent_name<'a>(record: &[u8], out: &'a mut [u8; DIRENT_NAME]) -> Option<&'a [u8]> {
    if record.len() < DIRENT_LEN {
        return None;
    }
    let n = record[1] as usize;
    if n == 0 || n > DIRENT_NAME {
        return None;
    }
    out[..n].copy_from_slice(&record[2..2 + n]);
    Some(&out[..n])
}

// --- Hito 5: network syscalls ---------------------------------------------

/// Resolve `name` through the kernel-owned DNS socket. On success writes
/// four IPv4 octets into `out[..4]` and returns them packed **big-endian**
/// (`10.0.2.3` → `0x0a00_0203`); a negative value is an errno. Only IPv4
/// literals and hosts on the kernel's TLS/DNS whitelist are accepted —
/// the kernel never hands a resolver object to user space.
#[inline]
pub fn dns_resolve(name: &[u8], out: &mut [u8]) -> i64 {
    arch::syscall4(
        NR_DNS_RESOLVE,
        name.as_ptr() as u64,
        name.len() as u64,
        out.as_mut_ptr() as u64,
        out.len() as u64,
    )
}

/// Open a TCP connection to `ip` (exactly four octets) and `port`. Returns
/// an opaque handle (negative = errno); the kernel owns the socket and
/// polls it, the process only ever holds the handle.
#[inline]
pub fn sock_connect(ip: &[u8], port: u16) -> i64 {
    arch::syscall3(
        NR_SOCK_CONNECT,
        ip.as_ptr() as u64,
        ip.len() as u64,
        port as u64,
    )
}

/// Send up to `bytes.len()` bytes on an opaque socket handle.
#[inline]
pub fn sock_send(handle: i64, bytes: &[u8]) -> i64 {
    arch::syscall3(
        NR_SOCK_SEND,
        handle as u64,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    )
}

/// Receive bytes into `buf`. Returns the byte count, `0` on peer FIN or
/// [`EAGAIN`] when nothing is ready yet (then `yield_now` and retry), or a
/// negative errno.
#[inline]
pub fn sock_recv(handle: i64, buf: &mut [u8]) -> i64 {
    arch::syscall3(
        NR_SOCK_RECV,
        handle as u64,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    )
}

/// Close an opaque socket handle. `0` on success, negative errno otherwise.
#[inline]
pub fn sock_close(handle: i64) -> i64 {
    arch::syscall1(NR_SOCK_CLOSE, handle as u64)
}

/// Upgrade a connected plain handle to TLS for `host`. The kernel checks
/// `host` against the pinned-root whitelist before doing any handshake and
/// returns a **new** opaque handle (negative = errno).
#[inline]
pub fn tls_upgrade(handle: i64, host: &[u8]) -> i64 {
    arch::syscall3(
        NR_TLS_UPGRADE,
        handle as u64,
        host.as_ptr() as u64,
        host.len() as u64,
    )
}

// --- ALLOC_P0: anonymous user pages ---------------------------------------

/// Map `len` bytes of zeroed, anonymous, user-RW memory. The kernel rounds
/// the length up to whole pages and chooses a page-aligned address in the
/// current process's bounded allocation window. `len == 0` is invalid.
///
/// This is intentionally not a Linux-compatible `mmap`: there are no hints,
/// protection flags, file descriptors, or shared mappings yet.
#[inline]
pub fn mmap(len: usize) -> Result<core::ptr::NonNull<u8>, i64> {
    let ret = arch::syscall1(NR_MMAP, len as u64);
    if ret < 0 {
        return Err(ret);
    }
    core::ptr::NonNull::new(ret as *mut u8).ok_or(EFAULT)
}

/// Unmap one complete mapping returned by [`mmap`]. `len` must be the exact
/// requested length; partial unmapping, splitting, and arbitrary addresses
/// are rejected. Returns `0` on success or a negative errno.
#[inline]
pub fn munmap(ptr: core::ptr::NonNull<u8>, len: usize) -> i64 {
    arch::syscall2(NR_MUNMAP, ptr.as_ptr() as u64, len as u64)
}

// --- UAL-4b: shared pixel surfaces ----------------------------------------

/// Create a kernel-owned, zero-filled 32-bpp surface. The handle is opaque and
/// generation-checked; a negative result is [`EINVAL`] (bad dimensions),
/// [`ENOMEM`] (surface budget or frames exhausted), or [`EPERM`] (PID0).
#[inline]
pub fn gfx_surface_create(width: u64, height: u64) -> i64 {
    arch::syscall2(NR_GFX_SURFACE_CREATE, width, height)
}

/// Map a created surface into a kernel-chosen, page-aligned user VA. Ring 3
/// writes pixels at that address with ordinary stores. A negative result is an
/// errno; a stale handle or an already mapped surface is [`EINVAL`].
#[inline]
pub fn gfx_surface_map(handle: i64) -> i64 {
    arch::syscall1(NR_GFX_SURFACE_MAP, handle as u64)
}

/// Sample up to 64 KiB from a surface's physical frames into `buf`. `offset`
/// is relative to the first pixel, not the page-rounded mapping. Returns the
/// byte count or a negative errno.
#[inline]
pub fn gfx_surface_read(handle: i64, offset: u64, buf: &mut [u8]) -> i64 {
    arch::syscall4(
        NR_GFX_SURFACE_READ,
        handle as u64,
        offset,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    )
}

/// Release a surface whether or not it was mapped. A mapped surface's handle
/// and VA are both retired; a never-mapped surface's handle and frames are
/// retired without a VA to clear. Later use of a stale handle is [`EINVAL`].
/// Returns `0` on success or a negative errno.
#[inline]
pub fn gfx_surface_unmap(handle: i64) -> i64 {
    arch::syscall1(NR_GFX_SURFACE_UNMAP, handle as u64)
}

// --- UAL-5: ring-3 compositor windows --------------------------------------

/// Register a mapped shared surface as a window without presenting it. The
/// client rectangle is exactly the surface's size. Returns a positive opaque,
/// generation-checked window id or a negative errno.
#[inline]
pub fn gfx_window_create(surface: i64, x: i32, y: i32, title: &[u8]) -> i64 {
    arch::syscall5(
        NR_GFX_WINDOW_CREATE,
        surface as u64,
        x as u64,
        y as u64,
        title.as_ptr() as u64,
        title.len() as u64,
    )
}

/// Render and synchronously flush the complete scene for a live owned window.
/// Returns `0` on success or a negative errno; a stale surface leaves the
/// window registered so it can still be destroyed.
#[inline]
pub fn gfx_window_present(window: i64) -> i64 {
    arch::syscall1(NR_GFX_WINDOW_PRESENT, window as u64)
}

/// Remove a live owned window, retire its id generation, and re-present the
/// remaining scene. Returns `0` on success or a negative errno.
#[inline]
pub fn gfx_window_destroy(window: i64) -> i64 {
    arch::syscall1(NR_GFX_WINDOW_DESTROY, window as u64)
}

// --- UAL-6: ring-3 input events --------------------------------------------

/// Decoded form of the kernel's fixed 16-byte event record. `a` and `b` are
/// signed so mouse deltas keep their sign; a key uses only `a`. `c` carries
/// the mouse button bitmask (left 1, right 2, middle 4), or zero for a key.
/// The two reserved wire bytes at offsets 2–3 are checked and not retained.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventRecord {
    pub kind: u8,
    pub flags: u8,
    pub a: i32,
    pub b: i32,
    pub c: u32,
}

const _: () = assert!(core::mem::size_of::<EventRecord>() == EVENT_RECORD_LEN);

impl EventRecord {
    /// Decode one complete little-endian record. Returns `None` for a short
    /// slice, nonzero reserved bytes, an unknown kind, malformed flags, an
    /// invalid key code/payload, or unknown mouse button bits. No input length
    /// or field can cause an out-of-bounds read.
    pub fn from_bytes(bytes: &[u8]) -> Option<EventRecord> {
        if bytes.len() < EVENT_RECORD_LEN || bytes[2] != 0 || bytes[3] != 0 {
            return None;
        }
        let kind = bytes[0];
        let flags = bytes[1];
        let a = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let b = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let c = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let valid = match kind {
            1 => flags == 0 && (1..=0x87).contains(&a) && b == 0 && c == 0,
            2 => flags & !0x03 == 0 && c & !0x07 == 0,
            _ => false,
        };
        valid.then_some(EventRecord {
            kind,
            flags,
            a,
            b,
            c,
        })
    }
}

/// Poll one 16-byte keyboard/mouse event record without waiting. Returns 16,
/// `0` when no event is ready, or a negative errno. The first ring-3 input
/// consumer owns the console's input token exclusively.
#[inline]
pub fn gfx_event_read(buf: &mut [u8]) -> i64 {
    gfx_event_read_raw(buf.as_mut_ptr(), buf.len())
}

/// Raw-address form of [`gfx_event_read`]. The pointer is passed as an integer
/// and is never dereferenced here; the kernel validates exactly the 16 bytes it
/// writes. This permits fail-closed proofs without constructing an invalid
/// Rust slice.
#[inline]
pub fn gfx_event_read_raw(buf: *mut u8, len: usize) -> i64 {
    arch::syscall2(NR_GFX_EVENT_READ, buf as u64, len as u64)
}

/// Wait up to `timeout_ms` for one 16-byte event record. Returns 16, `0` on
/// timeout, or a negative errno. Zero means poll once without waiting; values
/// above 60,000 ms are `EINVAL`. The kernel halts between 10 ms PIT polls.
#[inline]
pub fn gfx_wait_event(buf: &mut [u8], timeout_ms: u64) -> i64 {
    gfx_wait_event_raw(buf.as_mut_ptr(), buf.len(), timeout_ms)
}

/// Raw-address form of [`gfx_wait_event`], with the same no-invalid-slice
/// guarantee as [`gfx_event_read_raw`].
#[inline]
pub fn gfx_wait_event_raw(buf: *mut u8, len: usize, timeout_ms: u64) -> i64 {
    arch::syscall3(NR_GFX_WAIT_EVENT, buf as u64, len as u64, timeout_ms)
}

// --- Hito 6: processes and IPC (kernel spawn.rs / ipc.rs) -----------------

/// `WNOHANG` flag for [`waitpid`]: answer `0` instead of [`EBUSY`] while
/// nothing is reapable yet.
pub const WNOHANG: u64 = 1;

/// Hard cap per IPC inbox, in bytes (kernel `ipc::IPC_CAP`; four KiB are
/// statically allocated per live process). `ipc_send`/`ipc_recv` lengths
/// above this are refused with [`EINVAL`].
pub const IPC_CAP: usize = 4 * 1024;

/// Tag that makes an IPC target unmistakably an IPC handle (console fds
/// start at 0, volume fds at `0x4000_0000`; same constant as kernel
/// `ipc::IPC_TAG`).
pub const IPC_TAG: u64 = 0x5000_0000;

/// Number of low PID bits that carry the slot index (the kernel's
/// `process::PID_SLOT_BITS`). The generation lives in the upper 24 bits and is
/// deliberately **not** part of an IPC handle.
pub const PID_SLOT_BITS: u32 = 8;

/// Opaque IPC handle for `pid` (kernel `ipc::handle`). The user only ever
/// passes this value back; it is not a table index, and no user code can
/// construct an inbox address from it.
///
/// The handle carries the **slot only** — `IPC_TAG | (pid & 0xff)` — exactly
/// like the kernel's `ipc::handle`, which decodes `handle - IPC_TAG` as a slot
/// index in `1..MAX_PROCS`. The generation bits of a recycled PID must never
/// reach the handle: the kernel would read them as a huge slot index and
/// refuse every send with `EPERM`. This was a real defect — the tab shell's
/// first app landed on the slot its boot self-test had just recycled, so
/// every shell→app key forward failed with `EPERM` while the app→shell
/// direction (the shell is slot 1, generation 0) worked.
#[inline]
pub fn ipc_handle(pid: u32) -> u64 {
    IPC_TAG | u64::from(pid & ((1 << PID_SLOT_BITS) - 1))
}

/// Spawn a child process from the kernel's one registered user executable.
///
/// The kernel only accepts the image staged for this boot (the smoke volume
/// carries `/GIT.ELF`, kernel `spawn::GIT_IMAGE`); any other path is a
/// lookup failure, never a silent fallback. `argv` is a flat, NUL-separated
/// and NUL-terminated blob: at most 160 bytes and at most four arguments
/// (kernel `MAX_ARGC`) are representable. The kernel writes `argc`, the
/// first two argv pointers, the spawning pid and the strings into the
/// child's own bottom stack page (`spawn::ARGV_BASE`); a process that was
/// loaded but never spawned reads `argc == 0` there.
///
/// The child starts `Ready` but nothing runs until this process calls
/// [`yield_now`] — there is no implicit context switch inside a syscall.
///
/// Returns the child pid, or a negative errno: [`EINVAL`] (empty/over-long
/// path, unknown image, malformed argv blob, no staged executable, malformed
/// ELF), [`EPERM`] (the bounded child table is full — a live child is never
/// overwritten — or the scheduler refused the spawn), [`EFAULT`] (unmapped
/// pointer, or the argv block could not be written).
#[inline]
pub fn spawn(path: &[u8], argv: &[u8]) -> i64 {
    arch::syscall4(
        NR_SPAWN,
        path.as_ptr() as u64,
        path.len() as u64,
        argv.as_ptr() as u64,
        argv.len() as u64,
    )
}

/// Poll one child's waitable status — a bounded poll, never a block.
///
/// `pid == 0` reaps any terminated child of this process (lowest live pid
/// wins); a specific `pid` must name a child of this process. The table is
/// indexed by slot, so a stale pid can never alias another parent's child.
/// Returns the child's exit code on the one successful reap (each exited
/// child can be reaped exactly once), [`EBUSY`] while the child is still
/// alive (call [`yield_now`] and retry), `0` when [`WNOHANG`] is set and
/// nothing is reapable, and [`EINVAL`] for an unknown or already-reaped
/// pid.
///
/// Note the kernel's actual contract: `WNOHANG`'s "nothing to reap" answer
/// is also `0`, indistinguishable from a genuine exit code `0` — a caller
/// that must tell the two apart cannot use [`WNOHANG`].
#[inline]
pub fn waitpid(pid: u32, opts: u64) -> i64 {
    arch::syscall2(NR_WAITPID, u64::from(pid), opts)
}

/// Terminate a live child (`pid`), or the caller itself (`pid == 0`, or any
/// `pid` equal to the caller's own). `Kill(0)` deliberately does **not**
/// take the boot-proof exit path: a short-lived child hands control back to
/// its parent with one [`yield_now`] instead of ending the smoke. Returns
/// `0` on success, [`EPERM`] otherwise — PID0 (the ring-0 idle context) is
/// never killable, and a process that is not a live child of the caller is
/// refused. Every termination releases the victim's owned resources before
/// publishing its waitable status.
#[inline]
pub fn kill(pid: u32) -> i64 {
    arch::syscall1(NR_KILL, u64::from(pid))
}

/// Send up to [`IPC_CAP`] bytes into the target's inbox. Returns the byte
/// count on success; a full inbox is refused with [`EPERM`], never
/// truncated, and a forged/invalid handle (anything below [`IPC_TAG`]) is
/// also [`EPERM`]. A length above [`IPC_CAP`] is [`EINVAL`]; an unmapped
/// buffer is [`EFAULT`]. The first message opens the target's inbox, so a
/// child can report before its parent has ever called [`ipc_recv`].
#[inline]
pub fn ipc_send(target: u64, bytes: &[u8]) -> i64 {
    arch::syscall3(
        NR_IPC_SEND,
        target,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    )
}

/// Drain up to `buf.len()` bytes from the caller's own inbox into `buf`.
/// Returns the byte count, `0` when the inbox is empty (poll — the kernel
/// never blocks a receiver; unread bytes stay queued), or a negative
/// errno: [`EINVAL`] when `buf.len()` exceeds [`IPC_CAP`], [`EFAULT`] for
/// an unmapped buffer, and [`EPERM`] for PID0, which never owns an inbox.
#[inline]
pub fn ipc_recv(buf: &mut [u8]) -> i64 {
    arch::syscall2(NR_IPC_RECV, buf.as_mut_ptr() as u64, buf.len() as u64)
}

/// Close and drain the caller's own inbox (`0` on success). The kernel owns
/// the channel's open flag: a later [`ipc_send`] to this process's handle
/// opens it again as a fresh, empty inbox, and termination drains it in any
/// case ([`EPERM`] for PID0, which never owns one).
#[inline]
pub fn ipc_close() -> i64 {
    arch::syscall0(NR_IPC_CLOSE)
}

/// The one piece of unsafe in this crate: the raw `int 0x80` wrappers.
mod arch {
    #![allow(unsafe_code)]

    /// Invoke a syscall with no arguments.
    #[inline(always)]
    pub fn syscall0(nr: u64) -> i64 {
        // SAFETY: `int 0x80` is the ABI's entry gate; no memory is passed.
        unsafe { raw(nr, 0, 0, 0, 0, 0, 0) }
    }

    /// Invoke a syscall with one argument.
    #[inline(always)]
    pub fn syscall1(nr: u64, a1: u64) -> i64 {
        // SAFETY: a1 is an integer/small scalar; it is the caller's job to
        // pass valid values for the chosen syscall number.
        unsafe { raw(nr, a1, 0, 0, 0, 0, 0) }
    }

    /// Invoke a syscall with two integer arguments.
    #[inline(always)]
    pub fn syscall2(nr: u64, a1: u64, a2: u64) -> i64 {
        // SAFETY: both arguments are integers, not Rust references. Each
        // kernel handler validates their meaning (VGA coordinates, or a
        // previously registered mapping address and length) before use.
        unsafe { raw(nr, a1, a2, 0, 0, 0, 0) }
    }

    /// Invoke a syscall with three arguments (write's ABI).
    #[inline(always)]
    pub fn syscall3(nr: u64, a1: u64, a2: u64, a3: u64) -> i64 {
        // SAFETY: a2/a3 are a user buffer pointer and length; the kernel
        // validates them with copy_from_user before any dereference. The
        // slice borrow in `write` keeps the buffer alive for the call.
        unsafe { raw(nr, a1, a2, a3, 0, 0, 0) }
    }

    /// Invoke a syscall with four arguments (VGA cells, DNS, spawn, surface read).
    #[inline(always)]
    pub fn syscall4(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> i64 {
        // SAFETY: arguments are integers or raw user-buffer addresses; the
        // selected kernel handler validates their meaning and every pointer.
        // The fourth argument is r10, never rcx (which int 0x80 clobbers).
        unsafe { raw(nr, a1, a2, a3, a4, 0, 0) }
    }

    /// Invoke a syscall with five arguments (window create's ABI).
    #[inline(always)]
    pub fn syscall5(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
        // SAFETY: arguments are integers or raw user-buffer addresses; the
        // selected kernel handler validates their meaning and every pointer.
        // The fourth/fifth arguments are r10/r8, never rcx (which int 0x80
        // clobbers).
        unsafe { raw(nr, a1, a2, a3, a4, a5, 0) }
    }

    /// Raw gate. `rax` = number in / i64 result out; args in SysV registers.
    ///
    /// # Safety
    /// The caller must use a valid syscall number and arguments; the kernel
    /// validates every user pointer and never trusts the buffer contents.
    #[inline(always)]
    unsafe fn raw(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> i64 {
        let ret: i64;
        // SAFETY: `int 0x80` transfers control to the kernel's DPL3 gate;
        // `rax`/`rdi`/`rsi`/`rdx`/`r10`/`r8`/`r9` are the documented ABI
        // registers. No `nomem`: the kernel may read the pointed-to user
        // buffer. `nostack`: the instruction itself does not touch our stack
        // (the CPU switches to the kernel stack for the CPL3→0 transition).
        unsafe {
            core::arch::asm!(
                "int 0x80",
                inlateout("rax") nr as i64 => ret,
                in("rdi") a1,
                in("rsi") a2,
                in("rdx") a3,
                in("r10") a4,
                in("r8") a5,
                in("r9") a6,
                options(nostack),
            );
        }
        ret
    }
}

#[cfg(test)]
mod tests {
    use super::{EVENT_RECORD_LEN, EventRecord};

    fn record(kind: u8, flags: u8, a: i32, b: i32, c: u32) -> [u8; EVENT_RECORD_LEN] {
        let mut bytes = [0u8; EVENT_RECORD_LEN];
        bytes[0] = kind;
        bytes[1] = flags;
        bytes[4..8].copy_from_slice(&a.to_le_bytes());
        bytes[8..12].copy_from_slice(&b.to_le_bytes());
        bytes[12..16].copy_from_slice(&c.to_le_bytes());
        bytes
    }

    #[test]
    fn event_record_decodes_key_and_signed_mouse_fields() {
        let key = EventRecord::from_bytes(&record(1, 0, 0x80, 0, 0));
        assert_eq!(
            key,
            Some(EventRecord {
                kind: 1,
                flags: 0,
                a: 0x80,
                b: 0,
                c: 0,
            })
        );
        let mouse = EventRecord::from_bytes(&record(2, 3, -7, 11, 5));
        assert_eq!(
            mouse,
            Some(EventRecord {
                kind: 2,
                flags: 3,
                a: -7,
                b: 11,
                c: 5,
            })
        );
    }

    #[test]
    fn event_record_refuses_truncation_and_malformed_fields() {
        assert_eq!(EventRecord::from_bytes(&[0; EVENT_RECORD_LEN - 1]), None);
        assert_eq!(EventRecord::from_bytes(&record(0, 0, 0, 0, 0)), None);
        assert_eq!(EventRecord::from_bytes(&record(1, 1, 0x61, 0, 0)), None);
        assert_eq!(EventRecord::from_bytes(&record(1, 0, 0, 0, 0)), None);
        assert_eq!(EventRecord::from_bytes(&record(1, 0, 0x88, 0, 0)), None);
        assert_eq!(EventRecord::from_bytes(&record(1, 0, 0x61, 1, 0)), None);
        assert_eq!(EventRecord::from_bytes(&record(2, 4, 0, 0, 0)), None);
        assert_eq!(EventRecord::from_bytes(&record(2, 0, 0, 0, 8)), None);
        let mut reserved = record(1, 0, 0x61, 0, 0);
        reserved[2] = 1;
        assert_eq!(EventRecord::from_bytes(&reserved), None);
    }
}
