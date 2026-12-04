# Checklists

Use them as a checklist when reviewing or closing work. Check only what you have actually verified; explicitly discard what does not apply.

## General change (before proposing or merging)

- [ ] Solves the requested problem and nothing else (no unrelated changes mixed in).
- [ ] Compiles without warnings for all relevant targets.
- [ ] `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass.
- [ ] There are new or updated tests that would fail without the change; existing tests pass.
- [ ] If the kernel is touched: QEMU smoke test executed (output attached or described).
- [ ] Errors handled; no `unwrap`/`expect`/indexing on external data.
- [ ] Documentation and `docs/roadmap.md` updated; ADR if there is an important decision.
- [ ] Conventional Commits message explaining the why; atomic commit.
- [ ] No secrets, build artifacts, or images in the diff.

## `unsafe` review

- [ ] Is it indispensable? Is there a safe alternative or an audited crate?
- [ ] The block is as small as possible and lives in a bounded module/crate.
- [ ] Every block has `// SAFETY:` with the **concrete** preconditions and why they hold here.
- [ ] Every `unsafe fn`/`unsafe trait` documents `# Safety` (what the caller or implementer must guarantee).
- [ ] No aliasing risk (duplicate `&mut`), no misaligned, null, or dangling references.
- [ ] No reads of uninitialized memory; values valid for their type (bool, enum, references).
- [ ] MMIO accesses via `read_volatile`/`write_volatile` and pointers, not references.
- [ ] `repr(C)`/`repr(transparent)` where layout matters; `packed` fields handled with `&raw`/`read_unaligned`.
- [ ] `Send`/`Sync` implemented by hand only with a written justification of the invariant.
- [ ] `asm!` declares operands, *clobbers*, and options (`nomem`, `nostack`, `preserves_flags`) correctly.
- [ ] Tested with `miri` (if it is pure logic) and with a test exercising the boundaries.

## Concurrency and kernel

- [ ] For each piece of shared data: what protects it from other CPUs, IRQ handlers, and preemption?
- [ ] Locks taken with IRQs disabled if shared with a handler; lock ordering respected and documented.
- [ ] No sleeping, allocating, or excessive logging inside an IRQ handler.
- [ ] No spinlocks held when calling code that may sleep or reschedule.
- [ ] Atomic memory ordering justified; lock-free structures tested with `loom`.
- [ ] Resources released on all error paths (`Drop`/guards) and at process termination.
- [ ] Context switch preserves full state; guard pages intact.

## New syscall

- [ ] Documented contract: arguments, return values, errors, effects, resource limits.
- [ ] All user pointers go through `copy_*_user`; ranges use `checked_add`; arguments copied exactly once.
- [ ] Lengths and counters bounded (no user-controlled unbounded allocations).
- [ ] Permission/capability check before acting.
- [ ] Defined behavior on signals, cancellation, dying process, and exhausted resources.
- [ ] Leaks no kernel memory or pointers (output buffers initialized; registers cleared).
- [ ] Tests with valid **and hostile** inputs; included in the syscall fuzzer.
- [ ] Versioned ABI: syscall number assigned and recorded.

## New driver

- [ ] Device specification read; sections cited in comments.
- [ ] MMIO/ports wrapped with typed wrappers; all `unsafe` in a thin layer.
- [ ] Exclusive ownership of BARs/IRQs/DMA; `Drop` releases and disables the device.
- [ ] DMA with physical addresses, correct alignment and barriers; buffers not reused before completion.
- [ ] Minimal IRQ handler; correct EOI/ack; heavy work deferred.
- [ ] Error handling, timeouts, and device reset; no infinite busy-waits.
- [ ] Tested in QEMU with the emulated device and, if possible, in another environment.
- [ ] Device input (descriptors, lengths) treated as untrusted.

## Performance change

- [ ] Goal and metric defined; baseline saved (environment, command, results with spread).
- [ ] Profile identifying the real bottleneck.
- [ ] One measured change; before/after results in the same environment (not just QEMU TCG).
- [ ] Correctness tests stay green; no new `unsafe` without written justification.
- [ ] Benchmark added to the repo/CI to prevent regressions.
- [ ] Trade-offs (memory, latency, complexity) noted in the commit or ADR.

## OS milestone closure

- [ ] The milestone's "definition of done" is met and demonstrated with a command (`cargo xtask test`/`run`).
- [ ] The kernel boots cleanly from scratch with the image built by `xtask`.
- [ ] CI green, including the QEMU smoke test.
- [ ] No `TODO` without an issue; known debt noted in `docs/roadmap.md`.
- [ ] `docs/architecture.md` and ADRs up to date; milestone *tag* created.
- [ ] Next milestone planned with its definition of done.

## Before publishing a release

- [ ] `cargo deny check` and `cargo audit` clean (or exceptions documented).
- [ ] Fuzzers and stress tests run for a reasonable time with no open findings.
- [ ] `CHANGELOG.md` and version updated; dependency licenses reviewed.
- [ ] Build and run instructions verified on a clean machine.
- [ ] `SECURITY.md` with the contact channel for vulnerabilities.
