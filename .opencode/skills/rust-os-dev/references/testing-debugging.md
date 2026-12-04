# Testing and debugging a kernel

Contents: [Layered strategy](#layered-strategy) · [Host tests](#1-pure-logic-tests-on-the-host) · [QEMU tests](#2-integration-tests-in-qemu) · [QEMU commands](#qemu-commands) · [Debugging](#debugging) · [Symptom → cause](#symptom--probable-cause) · [Fuzzing and stress](#fuzzing-and-stress) · [CI](#ci)

## Layered strategy

| Layer | What it tests | Where it runs | Speed |
|---|---|---|---|
| 1. Unit / property | Algorithms and structures (allocators, parsers, VFS, scheduler policy) | `cargo test` on the host, `proptest`, `miri`, `loom` | Seconds |
| 2. Kernel integration | Subsystems on emulated hardware (paging, IRQ, syscalls) | Headless QEMU, one test binary per scenario | Seconds–minutes |
| 3. End-to-end | Full boot, userland, FS, network | QEMU with a full image and assertions on serial output | Minutes |
| 4. Fuzzing and stress | Hostile input, races, long duration | `cargo-fuzz`, QEMU `-smp N`, long-running loops | Hours |
| 5. Real hardware | Firmware quirks and timing | Machine with a serial console | Manual |

Rule of thumb: if something can be tested at layer 1, **do not** test it only in QEMU. For that, the logic lives in `no_std` crates with no hardware dependencies.

## 1. Pure-logic tests on the host

- `cargo test -p <crate>` over the `crates/*` crates. Crate structure: `#![cfg_attr(not(test), no_std)]` so tests can use `std`.
- **Test doubles via trait:** a `FakeMemory`/`MockDisk` implements the same trait as the hardware.
- **Properties with `proptest`:** random operation sequences against a simple model (e.g. the allocator vs a `BTreeSet`). Save regression seeds.
- **`cargo miri test`** catches UB in logic with `unsafe` (aliasing, out-of-bounds, uninitialized). Miri does not run hardware or assembly: test it on the pure crates.
- **`loom`** to explore interleavings in small concurrent structures.
- **Benchmarks** for these crates with `criterion`/`divan` (see `performance.md`).

## 2. Integration tests in QEMU

**Result mechanism:** the test must terminate on its own and communicate success/failure via QEMU's exit code.

- **x86_64:** `isa-debug-exit` device: `-device isa-debug-exit,iobase=0xf4,iosize=0x04`. Writing the value `v` to port `0xf4` makes QEMU exit with code `(v << 1) | 1`; define `0x10` (→ 33) as success and `0x11` (→ 35) as failure, and have `xtask` translate those codes.
- **RISC-V `virt`:** `sifive_test` device (MMIO, typ. `0x100000`): write `0x5555` = success; `0x3333 | (code << 16)` = failure with a code.
- **ARM64 / RISC-V:** alternative with **semihosting** (`-semihosting`) and the `SYS_EXIT` call.
- Always: `-display none -serial stdio -no-reboot` and a *timeout* in `xtask` (a hung test must not block CI).

**Kernel test harness:** `custom_test_frameworks` is unstable. Stable alternatives: one binary per scenario with `harness = false` and a custom runner, or a macro that registers test functions in a linker section and a `run_tests()` that iterates them, printing `test name ... ok` on serial. Each test prints its name before running (so a hang is attributable).

**End-to-end tests:** `xtask test` boots the image, captures serial to a file, and searches for expected strings (with a *timeout*): `"[init] ready"`, `"test result: ok"`. For expected panics, verify the message and the exit code.

**Scenarios to cover in the kernel:**
- Controlled exceptions (division by zero, `#PF` on a guard page, `ud2`) → the handler prints and the system does not reboot.
- PMM/VMM: alloc/map/unmap/translate; W^X permissions; leak-free deallocation (free-frame count before/after).
- Heap: `Box`/`Vec` grow and are freed; mixed-size allocation stress.
- Scheduler: N threads with atomic counters; sleep/wake; no lost wakeups.
- Syscalls: valid and **hostile** arguments (null, kernel, unaligned pointers, `usize::MAX` sizes, overflows).
- Drivers: against emulated devices (virtio-blk with a known image → read/write/verify).

## QEMU commands

x86_64 with UEFI (the OVMF path depends on the distro; verify where it is installed):

```bash
qemu-system-x86_64 \
  -machine q35 -m 512M -smp 2 \
  -cpu qemu64                       `# with KVM: -accel kvm -cpu host` \
  -drive if=pflash,format=raw,unit=0,readonly=on,file=/usr/share/OVMF/OVMF_CODE.fd \
  -drive format=raw,file=target/disk.img \
  -serial stdio -display none \
  -no-reboot -no-shutdown \
  -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
  -d int,cpu_reset,guest_errors -D target/qemu.log
```

Debugging with GDB: add `-s -S` (GDB stub on `localhost:1234` and CPU stopped at start).

RISC-V:

```bash
qemu-system-riscv64 -machine virt -cpu rv64 -smp 2 -m 256M -nographic \
  -bios default -kernel target/riscv64gc-unknown-none-elf/debug/kernel
```

ARM64:

```bash
qemu-system-aarch64 -machine virt -cpu cortex-a72 -m 512M -nographic \
  -kernel target/aarch64-unknown-none/debug/kernel
```

Useful flags: `-d int` (log every exception/interrupt), `-d cpu_reset` (cause of reset), `-d guest_errors`, `-d mmu` (on some architectures), `-icount shift=auto` (more deterministic execution), `-trace`.

## Debugging

**GDB**
```bash
rust-gdb target/x86_64-unknown-none/debug/kernel \
  -ex "target remote :1234" -ex "hbreak kernel_main" -ex "continue"
```
- Use `hbreak` (hardware breakpoints) in early boot; software breakpoints do not work before memory is mapped.
- `info registers`, `x/16gx $rsp`, `bt` (if frame pointers exist), `layout split`. With `add-symbol-file` if you load modules/userland.
- Keep symbols in the debug build (`debug = true`) and disable ASLR/KASLR while debugging.

**QEMU monitor** (`Ctrl-A C` with `-serial mon:stdio`, or `-monitor`): `info registers`, `info mem`/`info tlb`, `info mtree` (machine memory map), `xp /8x 0xADDRESS` (read physical memory), `info pic`/`info lapic`.

**Techniques**
- **Serial first:** an early `println!` is worth ten theories. Add traces with timestamps and CPU.
- **Reduce until it reproduces:** bisect with Git (every commit boots) and reduce the scenario (one thread, `-smp 1`, no drivers).
- **Paint the memory:** fill freed memory with a pattern (`0xDEADBEEF…`) in debug mode to catch use-after-free; *redzones* in the allocator; leak counter.
- **Guard pages** under every stack and between regions; that way overflows fail cleanly.
- **Invariant assertions** at each subsystem's entry points (lock held, IRQs disabled, correct CPU).
- **Lightweight lockdep** and a *watchdog* to locate deadlocks.
- **Backtraces:** with frame pointers, convert addresses with `addr2line -e kernel -f -C 0x...`.
- **`-no-reboot`** to freeze the VM at the failure and inspect it instead of watching a reboot loop.

## Symptom → probable cause

| Symptom | Likely causes | First step |
|---|---|---|
| Reboot loop / triple fault | Invalid stack, badly loaded IDT/GDT/TSS, `#DF` without IST, `#PF` inside the handler | `-d int,cpu_reset -no-reboot`; look at the last exception and its `RIP`/`CR2` |
| Hang after enabling interrupts | Forgotten EOI, unexpected IRQ without a handler, interrupt storm, misconfigured timer | Per-vector counters; mask sources one at a time |
| `#PF` at a weird address | Missing mapping or wrong flags (NX/USER/RW), stale TLB, physical pointer used as virtual | `translate()` on that address; `info mem`/`info tlb` |
| Random corruption | Stack overflow, aliasing/UB, DMA to the wrong address, race, use-after-free | Guard pages, pattern in freed memory, `miri` on the pure logic |
| Works in debug, fails in release | UB, missing `volatile`/barriers, `static` with initialization order, tighter stack | Build release with `debug = true` and compare; review `unsafe` |
| Works in QEMU, fails on hardware | Timing, ACPI/UEFI quirks, cache attributes, misaligned accesses, memory map with holes | Serial console, firmware table logs, reduce assumptions |
| Occasional deadlock | Lock ordering, spinlock with IRQs enabled, sleeping with a lock held | Lightweight lockdep, backtrace of all CPUs on the watchdog |
| Serial output garbled or duplicated | Logger lock, UART buffer written without waiting, handler that prints | Put the logger behind an IRQ-safe lock and wait for THR empty |

## Fuzzing and stress

- **`cargo-fuzz`** (libFuzzer) for host parsers: ELF, FAT/ext, tar/cpio, ACPI/FDT, network packets. Save the corpus and findings as regression tests.
- **Syscall fuzzing:** a generator of random sequences (valid and hostile) run inside QEMU with a user process; the kernel must not panic or leak pointers.
- **Stress:** many threads allocating/freeing/mapping with `-smp 4`, minutes or hours; watch resource counters (free frames, open descriptors) to detect leaks.
- **Determinism:** fixed, recorded seed; `-icount` to reproduce races.

## CI

Skeleton in GitHub Actions (adapt action names and versions to the current ones):

```yaml
name: ci
on: [push, pull_request]
jobs:
  build-test:
    runs-on: ubuntu-latest
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@v4          # use the current version
      - name: Toolchain (reads rust-toolchain.toml)
        run: rustup show
      - uses: Swatinem/rust-cache@v2
      - name: System dependencies
        run: sudo apt-get update && sudo apt-get install -y qemu-system-x86 ovmf xorriso
      - run: cargo fmt --all -- --check
      - run: cargo clippy --workspace --all-targets -- -D warnings
      - run: cargo test -p frame-alloc -p vfs-core    # pure host crates
      - run: cargo +nightly miri test -p frame-alloc  # requires nightly + miri
      - run: cargo xtask test                         # headless QEMU with timeout
      - run: cargo deny check
```

- Images and firmware (Limine, OVMF) pinned by version and downloaded by `xtask` with *checksums*.
- Upload `qemu.log` and the serial output as artifacts when a test fails.
- Keep the pipeline fast (< 10 min) and separate long jobs (fuzz, stress) into nightly runs.
