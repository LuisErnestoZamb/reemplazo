# Performance: method, levers, and tools

Contents: [Method](#method) · [Order of levers](#order-of-levers) · [Memory and cache](#memory-and-cache) · [CPU](#cpu-and-compiler) · [Concurrency](#concurrency-and-contention) · [I/O and kernel](#io-and-kernel) · [Compilation](#compile-flags) · [Tools](#tools) · [Measurement errors](#frequent-measurement-mistakes) · [Report](#report-template)

## Method

Optimizing is an experiment, not an intuition:

1. **Define the goal** with a metric and a threshold: p99 latency < X µs, throughput > Y MB/s, boot < Z ms, memory < W MiB. Without a goal you do not know when to stop.
2. **Establish a reproducible baseline** (same hardware, same data, same `release` build). Save it.
3. **Profile** to find where the time actually goes. 90% of the cost is usually in 5% of the code, almost never where you assume.
4. **Form a hypothesis**, change **one single thing**, measure again.
5. **Keep or discard** based on the numbers, not on elegance. Document the result.
6. **Prevent regression:** turn the benchmark into a CI test with a threshold or trend tracking.

Concepts that prevent reasoning errors:
- **Amdahl's law:** speeding up at most 10% of total time gives a 10% improvement. Attack the big part.
- **Little's law:** average concurrency = throughput × average latency. Use it to size queues, pools, and device queue depths.
- **Latency ≠ throughput:** they are often bought with one another (batching raises throughput and latency). Decide which one rules.
- **Percentiles, not means:** report p50/p95/p99/max and the spread. A mean hides the tail.

## Order of levers

From highest to lowest return; do not move to the next without exhausting the previous:

1. **Algorithm and data structures** (O(n²) → O(n log n), `BTreeMap` vs `HashMap` vs sorted `Vec`, indexes instead of searches).
2. **Avoid work:** cache, defer (lazy), batch, hoist loop invariants, do not copy.
3. **Memory:** locality, fewer allocations, compact structures.
4. **Concurrency and parallelism:** less contention before more threads.
5. **Compiler and flags:** LTO, PGO, `target-cpu`.
6. **Micro-optimization:** SIMD, assembly, `unsafe` without bounds checks — only with a profile that justifies it and tests that protect it.

## Memory and cache

Memory, not the CPU, is usually the bottleneck: a cache miss to DRAM costs hundreds of cycles.

- **Locality:** traverse contiguous data in order. `Vec<T>`/slices almost always beat linked lists and `Box` trees.
- **SoA vs AoS:** if a loop only touches one field of many elements, *Structure of Arrays* uses the cache better and helps auto-vectorization.
- **Type sizes:** review `size_of`/`align_of`, padding, and large `enum`s (`-Zprint-type-sizes` on nightly). Order fields from largest to smallest alignment or let Rust reorder them (`repr(Rust)`); use `repr(C)` only when the layout must be fixed.
- **False sharing:** data written by different CPUs must not share a cache line (64 B on x86_64 and most ARM; some are 128 B): `#[repr(align(64))]` or `crossbeam_utils::CachePadded`.
- **Fewer allocations:** `Vec::with_capacity`, reuse buffers (`clear()` instead of creating), `SmallVec`/`ArrayVec`/`heapless` for small collections, `Box<[T]>` instead of `Vec<T>` if it does not grow.
- **Arenas and *handles*:** store objects in a `Vec` and refer to them with `u32` indexes: better locality, half the size of a 64-bit pointer, and it sidesteps *borrow checker* conflicts in graphs.
- **Specialized allocators:** *bump/arena* for short, uniform lifetimes, *slab/pool* for fixed-size objects (tasks, inodes, network buffers). In the kernel they avoid fragmentation and the cost of the general allocator.
- **Huge pages** (2 MiB/1 GiB) for kernel direct maps and large heaps: fewer TLB entries and fewer *page walks*.
- **Alignment for DMA and MMIO** where the device requires it; for hot paths, align to the cache line.

## CPU and compiler

- **Branch prediction:** keep branches predictable; separate the frequent path from the rare one (`#[cold]` on error paths, `core::hint::cold_path()` where available), avoid branches in inner loops if they can be hoisted.
- **Inlining:** `#[inline]` on small functions that cross crates (without LTO they do not inline unless the attribute is present). `#[inline(always)]` only with evidence; it bloats code and can hurt the instruction cache.
- **Monomorphization:** too many generics inflate the binary; move the non-generic body to an inner function.
- **Bounds checks:** use iterators (`iter()`, `zip`, `chunks_exact`) instead of indexes; a prior assertion (`assert!(buf.len() >= 16)`) helps remove later checks. Verify with `cargo asm` before resorting to `get_unchecked`, which requires written proof that the index is valid.
- **Arithmetic:** in *release* overflow wraps silently; be explicit (`wrapping_*`, `checked_*`, `saturating_*`). Division and modulus are expensive; with powers of two use shifts/masks.
- **Auto-vectorization:** simple loops over slices with no dependencies between iterations. Check the resulting assembly; `core::arch` (intrinsics) or `std::simd` (unstable) only if the compiler cannot do it. In the kernel, SIMD use implies saving state (`xsave`).
- **Exploit the hardware:** instructions like `popcnt`, `bmi2`, AES/SHA with runtime detection when the binary is generic.
- **std data structures** with appropriate parameters: `HashMap` with a fast hasher (`ahash`/`rustc-hash`) if there is no collision-DoS risk; on untrusted input, keep the hasher DoS-resistant.

## Concurrency and contention

- **Reduce contention before adding parallelism:** more threads on a hot lock makes it worse. Techniques: per-CPU data, lock *sharding*, update *batching*, mostly read-only structures (RCU/epoch).
- **Measure contention:** time waiting for locks, CAS failure rate, cache-line bouncing (`perf c2c`).
- **Spin vs sleep:** spin for very short sections; if the wait can be long, block on a *wait queue*. Use `core::hint::spin_loop()` (`pause`) in busy-wait loops with exponential backoff.
- **Lock-free queues** (ring SPSC/MPSC) between known producer and consumer are usually the best starting point; avoid general *lock-free* unless needed (ABA, memory reclamation, memory ordering).
- **Affinity and NUMA:** keep data near the CPU that uses it; avoid unnecessary migrations of hot tasks.

## I/O and kernel

- **Fewer transitions:** batch syscalls (vectored read/write, `io_uring`-style submission/completion rings), avoid copies (shared memory, *zero-copy*, `mmap`).
- **Interrupts:** moderation/coalescing, or *polling* under high load (like NAPI); minimal *top half* and deferred work to a queue/task.
- **DMA and *scatter-gather*** instead of copying; device queues (virtio, NVMe) with sufficient depth (Little's law) and batched notifications.
- **TLB:** *shootdowns* are expensive (IPIs): batch invalidations, use PCID/ASID, huge pages, and avoid hot remapping.
- **Context switch:** save only the necessary state (callee-saved registers + stack + CR3/TTBR if the address space changes); FPU/SIMD state only when the task uses it; per-CPU runqueues.
- **Scheduler:** wake latency and fairness are trade-offs; measure *wakeup latency* and queue time under realistic load before changing policies.
- **Page cache and *readahead*** if there is an FS; write-back with bounded *flush*; measure hit rates.
- **Tickless and idle:** `hlt`/`wfi`/`mwait` in the idle task; on-demand timers instead of a fixed tick once the design matures.
- **Boot:** boot time is profiled the same way: mark milestones with TSC and optimize the sequential parts (parallel driver initialization, defer what is not needed for the first task).

## Compile flags

- *Release* with `lto = "fat"`, `codegen-units = 1`, `panic = "abort"` (see `rust-practices.md`). Compare `opt-level = 3` with `"s"`: sometimes smaller code is faster thanks to the instruction cache.
- **PGO** (`cargo-pgo`) and **BOLT** for stable applications and hot paths; they need representative profiles.
- `-C target-cpu=native` only for binaries that run on the same machine they were built on; to distribute, pin a level (`x86-64-v2/v3`) or use runtime detection.
- `debug = "line-tables-only"` and `-C force-frame-pointers=yes` for useful profiles at negligible cost.

## Tools

| Goal | Tool |
|---|---|
| Statistical microbenchmarks | `criterion`, `divan` |
| Deterministic CI benchmarks (instructions/cache) | `iai-callgrind` (requires Valgrind) |
| Comparing commands/binaries | `hyperfine` |
| Where the time goes (CPU) | `perf`, `cargo flamegraph`, `samply` |
| Cache misses, branches | `perf stat`, `valgrind --tool=cachegrind`/`callgrind` |
| Contention and *false sharing* | `perf c2c`, `perf lock` |
| Memory allocations | `dhat`, `heaptrack`, counters in your allocator |
| Binary size / generics | `cargo bloat`, `cargo llvm-lines` |
| Resulting assembly | `cargo asm` / `cargo show-asm`, Compiler Explorer |
| Time in the kernel | cycle counter (`rdtsc`/`rdtscp` with `lfence`, `CNTVCT_EL0`, `rdcycle`), PMU, trace points into a ring buffer |

In your own kernel: calibrate the TSC (invariant) against a known clock, serialize reads, repeat hundreds of times, and report the distribution. Emulate in QEMU with **KVM** (`-accel kvm -cpu host`) or real hardware for timings; with **TCG** (pure emulation) the timings do not represent a real CPU (they are only useful for counting instructions with `-icount`, approximately).

## Frequent measurement mistakes

- Measuring a `debug` build.
- The optimizer eliminating the measured code (use `std::hint::black_box`/`criterion::black_box`).
- A single run; no warm-up (caches, TLB, prediction); no repetitions or spread.
- Test data of unrealistic size or distribution (fits in L1 but would not in production).
- Changing several things at once; not saving the baseline.
- System noise: frequency governor, turbo, other loads, thread migration. Pin the CPU, `performance` governor, isolate cores when it matters.
- A microbenchmark that does not represent the real load; validate with a system benchmark.
- Optimizing without profiling and "just in case".

## Report template

```markdown
### Goal
Metric and threshold (e.g. `read()` p99 < 20 µs with 4 threads).
### Baseline
Environment (CPU, KVM/hardware, build), command, result with spread.
### Finding
Profile / evidence of where the cost is.
### Change
What is changed and why it should help.
### Result
Before → after (mean, p99, spread), same environment and command.
### Risks and trade-offs
Added complexity, memory, latency vs throughput, new `unsafe`, tests protecting it.
```
