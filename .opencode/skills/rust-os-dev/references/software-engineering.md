# Software engineering best practices

Contents: [Process](#process) · [Architecture](#architecture-and-design) · [Clean code](#clean-code) · [Git](#version-control) · [Review](#code-review) · [Testing](#testing) · [CI/CD](#cicd-and-reproducibility) · [Security](#security) · [Documentation](#documentation) · [Observability](#observability) · [Technical debt](#technical-debt) · [Dependencies](#dependencies-and-licenses)

## Process

- **Define "done" before starting.** Every task has an observable acceptance criterion ("the kernel prints X on serial and exits with code 0"), not an activity description.
- **Risks first.** If there is a big unknown (does UEFI boot work?, how much does this lock cost?), do a time-boxed *spike* and either discard it or integrate it. Do not build on an untested assumption.
- **Vertical increments.** Deliver a thin slice that goes through all the layers and works, then thicken it. A naive, integrated, tested allocator beats a brilliant isolated one.
- **Time-boxing.** If a task blows well past its estimate, stop and reassess (decompose? missing information?).
- **Decisions recorded.** Everything hard to reverse (architecture, ABI, on-disk format, concurrency model) goes into an ADR (template below).

```markdown
# ADR-NNNN: <short title>
- Status: proposed | accepted | superseded by ADR-XXXX
- Date: YYYY-MM-DD

## Context
What the problem is and what forces are at work (requirements, constraints).

## Decision
What is decided, in one or two clear sentences.

## Alternatives considered
Each with its pro and con.

## Consequences
Positive, negative, and debt that is assumed.
```

## Architecture and design

- **Separation of concerns.** Every module has a reason to change. Narrow interfaces, hidden details; dependencies point toward the stable core (domain), never from it toward the details (hardware, format, network).
- **Functional core, imperative shell.** The logic (allocation algorithms, scheduling, parsing, VFS) is written as pure, deterministic code, testable on the host. The effect (registers, MMIO, I/O) stays in a thin layer behind a `trait`. This is what makes it possible to test a kernel with `cargo test`.
- **Composition over inheritance.** In Rust: structs + small traits. One trait per capability, not a "god" trait.
- **SOLID, applied with judgment.** SRP and DIP (depend on traits) pay off a lot; do not create a trait per struct "just in case".
- **KISS, YAGNI.** Do not build extensibility nobody asked for. Rule of three: abstract when you see the third case, not the first.
- **Careful DRY.** Duplicating twice is cheaper than a wrong abstraction. Do unify duplicated *knowledge* (constants, formats, business rules).
- **Invariants at construction.** A constructed value must be valid (`new()` returning `Result`, ranged types). Then the rest of the code does not re-validate.
- **API design.** Small, hard to misuse, with names that state intent. Follow the *Rust API Guidelines* (naming, `From/Into/AsRef` conversions, `#[must_use]`, `Debug` on everything, typed errors).
- **Explicit boundaries.** Draw the trust boundaries (user ↔ kernel, kernel ↔ device, network ↔ host) and validate at each one.
- **Evolution.** Public interfaces (syscall ABI, on-disk formats, protocols) are versioned from the start; changing their semantics later is extremely expensive.

## Clean code

- **Names** that reveal intent and respect the domain (`frame_allocator`, not `mgr2`). A function that needs "and" in its name does two things.
- **Small functions** at a single abstraction level; few parameters (if more than four, group them in a named type).
- **No magic numbers.** Named constants, and for registers/bits, the specification's name plus the section reference.
- **Comments that explain why**, not what: constraints, invariants, spec references, pitfalls. Dead or commented-out code gets deleted (Git keeps it).
- **Explicit errors.** No silent failures; propagate with context.
- **Minimal global state.** If unavoidable (IRQ table, per-CPU), encapsulate it behind a locked API and document its initialization.
- **Boy scout rule and "tidy first".** Leave the code a bit better than you found it, but in commits separate from the functional change.

## Version control

- **Atomic, bisectable commits:** every commit compiles and passes tests. One logical change per commit.
- **Messages with [Conventional Commits](https://www.conventionalcommits.org):** `feat(mm): add buddy frame allocator`, `fix(irq): send EOI after spurious vector`, `perf(sched): per-cpu runqueue`, `refactor`, `test`, `docs`, `build`, `ci`. The body explains the *why*.
- **Short branches** (trunk-based): integrate often; use *feature flags* or cfg for incomplete work instead of long branches.
- **Small PRs** (ideally < 400 lines of actual diff). Description: context, what changes, how it was tested, risks.
- **Semantic versioning** for published crates, *tags* on OS milestones, and a maintained `CHANGELOG.md` (Keep a Changelog).
- No build artifacts, disk images, or secrets are committed; `.gitignore` from day one.

## Code review

Review in this order: (1) does it solve the right problem?, (2) is it correct (invariants, concurrency, errors, `unsafe`)?, (3) is it tested?, (4) is it readable and maintainable?, (5) are performance and security within budget?, (6) style (tools do that, not people). Comments distinguish *blocking* from *suggestion*. Concrete list in `checklists.md`.

## Testing

- **Pyramid:** many fast, deterministic unit tests on the host; fewer integration tests (QEMU); few end-to-end tests.
- **A bug = a regression test** that fails before the fix.
- **Property-based testing** (`proptest`) for algorithms with invariants (allocators, parsers, data structures). **Fuzzing** (`cargo-fuzz`) for anything that parses untrusted input.
- **Deterministic tests:** no real-time or execution-order dependence; fixed, recorded seeds.
- **Test doubles via traits** for hardware (a `FakeFrameSource`, a `MockDisk`).
- **Coverage as a signal, not a goal.** 100% without assertions is worth nothing; prioritize error branches and boundaries.
- Kernel details in `testing-debugging.md`.

## CI/CD and reproducibility

Minimal pipeline on every push/PR, in this order (fail fast):
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. Build all targets (host and bare-metal)
4. Host tests (`cargo test` or `cargo nextest`) and `cargo miri test` on the crates with `unsafe` in pure logic
5. Smoke/integration in headless QEMU with a *timeout*
6. `cargo deny check` and `cargo audit`
7. `cargo doc --no-deps` with `RUSTDOCFLAGS="-D warnings"`

Reproducibility: pinned `rust-toolchain.toml`, versioned `Cargo.lock`, documented QEMU/OVMF/Limine versions, images built by `xtask` and not by hand. Cache `target/` and the Cargo registry in CI.

## Security

- **Lightweight threat modeling** when designing each boundary: who controls this input?, what if it is hostile?, what asset is lost? (STRIDE as a guide).
- **Least privilege and defense in depth:** address-space isolation, W^X/NX, SMEP/SMAP (or PAN/PXN on ARM, SUM on RISC-V), guard pages, KASLR, validation at every boundary.
- **Memory safety by construction:** Rust eliminates entire classes of bugs, but not `unsafe`, logic, or concurrency; those remain your responsibility.
- **Hostile input:** lengths with `checked_add/mul`, single copy of arguments (avoids TOCTOU), resource limits (memory, descriptors, message size).
- **Supply chain:** `cargo deny` (licenses, sources, duplicates), `cargo audit` (RustSec), `cargo vet` in serious projects; pin versions and review changes when upgrading.
- **Secrets:** never in the repo or logs; constant-time secret comparisons; wipe keys from memory (`zeroize`).
- **Responsible disclosure:** `SECURITY.md` with a contact channel.

## Documentation

- `README`: what it is, why it exists, how to build and run in three commands.
- `docs/architecture.md`: subsystem and dependency map; `docs/adr/`: decisions; `docs/roadmap.md`: milestones and status.
- **rustdoc** on every public API, with examples that are *doctests*; `# Safety`, `# Panics`, `# Errors` sections where applicable.
- Document invariants and contracts next to the code; diagrams live in text (Mermaid/ASCII) so they can be versioned.
- Documentation is updated in the same PR as the change.

## Observability

- Logging with levels (`error/warn/info/debug/trace`) via the `log` crate (`no_std` compatible); each subsystem with its own *target*. In the kernel, the default sink is the serial port.
- Counters and statistics exposed (page faults, context switches, IRQs per vector) to detect anomalies and measure.
- `panic`s include location, relevant registers, and, if possible, a *backtrace* via frame pointers.
- Avoid logging on hot paths and inside IRQ handlers (or use a non-blocking ring buffer).

## Technical debt

- Mark the debt: `// TODO(#123): ...` with an associated *issue*; no issue, no TODO.
- Reserve regular time to pay it; refactor with tests green before and after.
- Record consciously accepted debt in the ADR ("global lock until M9").

## Dependencies and licenses

- Before adding a crate: is it maintained?, does it have concerning `unsafe`?, does it support `no_std` and `default-features = false`?, is its license compatible?, how much does it add to the tree (`cargo tree`)?
- Prefer small, focused crates; avoid heavy dependencies to solve 20 lines.
- Cargo features always additive; pin the MSRV if you publish crates.
