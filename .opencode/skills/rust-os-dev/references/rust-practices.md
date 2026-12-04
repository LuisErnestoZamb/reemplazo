# Rust best practices (applied to systems)

Contents: [Project and toolchain](#project-and-toolchain) · [Types](#type-driven-design) · [Ownership](#ownership-and-borrowing) · [Errors](#error-handling) · [Traits](#traits-and-generics) · [unsafe](#unsafe) · [Concurrency](#concurrency) · [no_std](#no_std-and-bare-metal) · [Cargo](#cargo-and-profiles) · [Compilation](#build-times) · [Checklist](#quick-checklist)

## Project and toolchain

`rust-toolchain.toml` at the root, so everyone (and CI) uses the same:

```toml
[toolchain]
channel = "stable"   # or a pinned "nightly-AAAA-MM-DD" if you need unstable features
components = ["rustfmt", "clippy", "rust-src", "llvm-tools"]
targets = ["x86_64-unknown-none"]
```

- Use the current edition (2024 or later). Its defaults harden useful things: `unsafe_op_in_unsafe_fn` warns, references to `static mut` are denied, and `extern`/`no_mangle` require `unsafe(...)`.
- Prefer the *built-in* targets `x86_64-unknown-none`, `aarch64-unknown-none`, and `riscv64gc-unknown-none-elf` (they come with `core` precompiled and the right kernel configuration). A custom JSON target + `-Zbuild-std` only if you need flags the built-ins do not offer; that ties you to *nightly*.
- Recommended workspace structure: **pure logic** crates (`no_std`, no `unsafe`, host-testable) separate from the **kernel** crate (hardware, `unsafe`) and `xtask`.

Shared lints in the root `Cargo.toml` (each crate inherits with `[lints] workspace = true`):

```toml
[workspace]
resolver = "3"
members = ["kernel", "crates/*", "xtask"]

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_debug_implementations = "warn"

[workspace.lints.clippy]
undocumented_unsafe_blocks = "deny"
missing_safety_doc = "deny"
pedantic = { level = "warn", priority = -1 }
unwrap_used = "warn"
indexing_slicing = "warn"
cast_possible_truncation = "warn"
```

In pure-logic crates add `#![forbid(unsafe_code)]`. Tune the `pedantic` lints that get in the way, but with a justified `allow`, not blindly.

Careful with `build.target` in a global `.cargo/config.toml`: it forces the bare-metal target onto host tests too. Put the target configuration in `kernel/.cargo/config.toml` or pass it explicitly from `xtask` with `--target`.

## Type-driven design

- **Newtypes** for everything that can be confused: `PhysAddr(u64)`, `VirtAddr(u64)`, `Pid(u32)`, `Irq(u8)`. With `#[repr(transparent)]` if they cross an ABI boundary.
- **Enums instead of boolean flags** and of "state + optional fields": `enum TaskState { Ready, Running { cpu: CpuId }, Blocked(WaitReason), Zombie(ExitCode) }`.
- **Typestate** when the order of operations matters and violating it is a serious bug (`Device<Uninit>` → `Device<Ready>`).
- **Exhaustive `match` without `_`** for internal enums: adding a variant causes a compile error at every point that must decide.
- **Constructors that validate** (`TryFrom`, `new() -> Result`); private fields maintain the invariant.
- **`bitflags`** for registers and permissions; `NonZeroU32`/`NonNull<T>` to exploit *niche optimization* and express "never zero/null".
- `#[must_use]` on types and functions whose result must not be ignored (`Result` already has it). `#[non_exhaustive]` on public enums/structs that will evolve.
- `#[repr(C)]` for any struct whose layout matters (hardware, ABI, on-disk format); never trust Rust's default layout.

## Ownership and borrowing

- Pass references (`&T`, `&mut T`, `&[T]`, `&str`) instead of ownership when you do not need to own; accept `impl AsRef<[T]>`/`impl Into<X>` only when it genuinely improves the call site.
- Do not use `.clone()` to silence the *borrow checker*: it usually indicates a design problem (data structure, borrow scope). Restructure first: split the struct into separately borrowable fields, use indexes/*handles* instead of entangled references, reduce the borrow scope.
- Interior mutability (`Cell`, `RefCell`, `Mutex`) only where the model requires it, documenting the invariant.
- `Arc`/`Rc` for real shared ownership; in graphs (tasks, VMAs, inodes) think about who the owner is and use `Weak` to break cycles.
- `Cow` and `Box<[T]>`/`Box<str>` when they avoid copies or spare capacity.

## Error handling

- Fallible functions return `Result<T, E>`; `Option` only for legitimate absence.
- Libraries: own error types (`enum KernelError`) with `thiserror` (`default-features = false` for `no_std` in the current version) or a manual `Display`/`Error` implementation. Applications/`xtask`: `anyhow` with context.
- `panic!`/`unwrap`/`expect` are for **bugs** (broken invariants), never for external input. `expect("invariant: <why it cannot fail>")` when it really is impossible.
- In the kernel, define a closed set of error codes that maps stably to the syscall ABI (errno style).
- Allocations that can fail on critical paths: `Vec::try_reserve`, `try_*`, and return `ENOMEM` instead of aborting.
- Keep context when propagating (which operation, which resource) so a log line is enough to diagnose.

## Traits and generics

- **Static dispatch by default** (`impl Trait`, generics). `dyn Trait` when you need heterogeneity, to reduce code size, or to break runtime dependencies (drivers, filesystems).
- A **HAL via traits** (`trait Console`, `trait BlockDevice`, `trait FrameSource`) lets you substitute hardware with doubles in host tests.
- *Sealed traits* to prevent external implementations when the trait is part of an internal contract.
- Avoid over-generic APIs: every generic parameter is monomorphization (compile time and binary size) and complexity in error messages.
- `Send`/`Sync` are contracts, not labels: never implement them with `unsafe impl` without a written justification of the invariant (for example, "protected by lock X").
- `async` in the kernel only if the design justifies it (drivers with many wait states); requires its own executor and care with `Waker` and interrupts.
- Macros: declarative first and in moderation; procedural macros slow compilation and hide control flow.

## `unsafe`

**Mental model.** `unsafe` does not disable the compiler: it promises that you have checked what it cannot. A correct `unsafe` block can be wrapped in a *safe* API unconditionally; if it cannot, the function must be an `unsafe fn` and document its contract.

**Canonical pattern:**

```rust
/// Reads the device status register.
///
/// # Safety
/// `base` must be the virtual address of the device's MMIO region,
/// mapped as non-cacheable and valid for the whole call.
unsafe fn read_status(base: *const u32) -> u32 {
    // SAFETY: by the function's contract, `base` points to valid, aligned MMIO.
    unsafe { core::ptr::read_volatile(base.add(STATUS_OFFSET / 4)) }
}

pub struct Uart { base: NonNull<u32> }

impl Uart {
    /// # Safety
    /// `base` must point to a UART's MMIO region and be for the exclusive use of this `Uart`.
    pub unsafe fn new(base: NonNull<u32>) -> Self { Self { base } }

    pub fn status(&self) -> u32 {
        // SAFETY: `new` requires `base` to be valid and exclusive; `&self` prevents concurrent mutable access.
        unsafe { read_status(self.base.as_ptr()) }
    }
}
```

**Rules:**
- Minimize the surface: minimal `unsafe` blocks, an own module with the safe API around them. Ideally the memory-safety review is limited to a few files.
- One `unsafe` = one explained invariant. If you cannot write the `SAFETY`, you do not know it is correct.
- Prefer audited crates to homemade `transmute`: `zerocopy`/`bytemuck` for byte reinterpretation, `volatile`/`tock-registers` for registers, `bitflags`, `x86_64`, `uart_16550`, `spin`/`lock_api`.
- `MaybeUninit<T>` for uninitialized memory; never `mem::uninitialized`/`zeroed` for types that do not allow the all-zeros pattern.

**Classic sources of undefined behavior (UB)** — review them in every `unsafe`:
- Two `&mut` (or `&mut` and `&`) to the same data alive at the same time (aliasing violation), even "just for an instant".
- Misaligned, null, dangling references or references to `repr(packed)` fields (use `&raw const`/`addr_of!` and `read_unaligned`).
- Invalid values: a `bool` ≠ 0/1, an `enum` with a nonexistent discriminant, null references, out-of-range `char`.
- Data unsynchronized across threads/CPUs/handlers (data race).
- Reading uninitialized memory; out-of-bounds read/write; use after free.
- References to MMIO: they generate "spurious" reads and reorderings; use pointers with `read_volatile`/`write_volatile`.
- Extending lifetimes with `transmute` or raw pointers beyond what the owner guarantees.
- Assembly code (`asm!`) that breaks what it declares (clobbers, `nomem`, `preserves_flags`, `nostack`): declare accurately.

**Tools:** `cargo miri test` (catches much UB in pure logic), `loom` (explores interleavings), `cargo careful`, `cargo-fuzz`, and specific human review of each `unsafe`.

**Global state:** no `static mut`. Alternatives: `static FOO: Mutex<T>`, `spin::Once`/`spin::Lazy` for shared one-time initialization (`core::cell::OnceCell` is not `Sync`), atomics for counters/flags, or per-CPU structures. If you need deferred initialization, document the boot order that guarantees it.

## Concurrency

- Understand the kernel's concurrency scopes: **another CPU**, **an IRQ handler on the same CPU**, **scheduler preemption**. Each shared data structure must be protected against whichever apply.
- **Spinlock with IRQs:** if a lock can be taken from a handler, normal code must disable interrupts while holding it (otherwise, deadlock on the same CPU). Implement an IRQ-safe `SpinLock` over `lock_api` and save/restore IRQ state in the *guard*.
- **Lock ordering** documented (e.g. `scheduler → task → mm`). Never take two locks of the same level without an ordering rule (e.g. by address).
- **Never sleep with a spinlock**, never call code that may sleep or reallocate with IRQ locks held.
- **Atomics:** `Relaxed` for independent statistical counters; `Acquire`/`Release` to publish/consume data through a flag or a lock; `SeqCst` by default when in doubt, and relaxed only with a written reason. Test non-trivial cases with `loom`.
- **Lock-free structures** (SPSC/MPSC queues, per-CPU counters, RCU) only when measurement shows contention; watch out for ABA and memory reclamation.
- Keep critical sections **short**; move heavy work out (copying data, allocating, logging).

## `no_std` and bare-metal

- Layers: `core` (always) → `alloc` (when a heap exists) → `std` (never in the kernel). Reusable crates declare `#![no_std]` and enable `std`/`alloc` through additive *features*.
- Your own `#[panic_handler]` that writes to the serial port with location and halts the CPU (`hlt`/`wfi` loop). Use `panic = "abort"`; with that, `eh_personality` is unnecessary.
- `#[global_allocator]` only after having PMM + paging; before that, use static structures or a boot-time *bump allocator*.
- If the linker asks for `memcpy`/`memset`/`memcmp`: enable `compiler-builtins-mem` in `build-std-features` or provide your own implementations (careful: the optimizer can turn your copy loop into a recursive call to `memcpy`; mark it with the right technique or implement it with `asm!`/`rep movsb`).
- Avoid floating point and SIMD in the kernel unless you save/restore their state; the x86_64 `*-unknown-none` targets already compile without SSE (soft-float) for that reason.
- Fixed-size `static`s for boot structures; `heapless`/`arrayvec` for collections without a heap.
- Naked functions (`#[unsafe(naked)]` + `naked_asm!`, stable in recent versions) or `global_asm!` for interrupt/syscall entry and context switch: they are small and under strict review.
- The kernel stack is small and fixed: no large on-stack arrays, no unbounded recursion, no `Box::new([0; N])` that builds on the stack first.

## Cargo and profiles

```toml
[profile.dev]
panic = "abort"
opt-level = 1          # opt-level 0 is usually too slow/bulky for a kernel

[profile.release]
opt-level = 3          # "s"/"z" if size matters
lto = "fat"
codegen-units = 1
panic = "abort"
debug = "line-tables-only"   # useful symbols at no runtime cost
```

- `Cargo.lock` versioned in binaries and in the OS workspace.
- **Additive** features (enabling one must never break); `default-features = false` on kernel dependencies.
- `cargo tree -d` to detect duplicates; `cargo udeps`/`cargo machete` for unused dependencies; `cargo deny` for policy.
- For performance analysis and backtraces: `-C force-frame-pointers=yes`.

## Build times

- Split into small crates (incremental compilation and parallelism work per crate).
- `cargo check` in the inner loop; `cargo build --timings` to find bottlenecks; `cargo llvm-lines` to see excessive monomorphization.
- Fast linker (`lld`/`mold`) and `sccache` in CI.

## Quick checklist

- [ ] Any `unwrap`/index/unchecked arithmetic on untrusted data?
- [ ] Does every `unsafe` have a `SAFETY` and is the surface minimal?
- [ ] Distinct types for physical/virtual/user addresses?
- [ ] Errors with context and mapped to the ABI?
- [ ] Lock order respected and no sleeping with spinlocks?
- [ ] No `static mut`, no references to MMIO or `packed` fields?
- [ ] `clippy -D warnings`, `fmt`, tests, and `miri` green?
