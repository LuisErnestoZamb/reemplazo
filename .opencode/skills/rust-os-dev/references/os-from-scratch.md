# Strategy for building an operating system from scratch

Contents: [Before writing code](#before-writing-code) · [Kernel models](#kernel-models) · [General strategy](#general-strategy) · [Repository structure](#repository-structure) · [Milestone roadmap](#milestone-roadmap) · [Real hardware](#from-qemu-to-real-hardware) · [Classic pitfalls](#classic-pitfalls) · [Resources](#reference-resources)

## Before writing code

Answer (with the user) and record the answers in `docs/adr/` or `docs/vision.md`. Changing these decisions later is the most expensive thing in the project.

1. **Goal:** learn, research an idea, or build something usable? Define the success criterion for version 0.1 (e.g. "boots in QEMU, runs a shell from an initrd and reads an FS").
2. **Non-goals:** what is explicitly out of scope (GUI, Linux compatibility, networking, multi-user...). Protect the scope.
3. **Target architecture(s)** and platform (QEMU `q35`/`virt` first). Design from the start with a separate `arch/`, even if you start with only one.
4. **Kernel model** (next section) and **user ABI** (partial POSIX, own capability-based API, Linux ABI compatibility).
5. **Security model:** users and permissions? *Capabilities*? Process isolation and from drivers?
6. **Languages:** Rust for almost everything; minimal assembly (`global_asm!`/`naked_asm!`) for exception entries, context switch, and boot. C only if you port a libc.
7. **License** of the project and compatibility with dependencies.

## Kernel models

| Model | Advantages | Drawbacks | For whom |
|---|---|---|---|
| **Monolithic** (drivers and FS in the kernel) | Simpler and faster (direct calls), less IPC | A driver fault crashes the system; large attack surface | Learning and first milestones; most projects |
| **Microkernel** (drivers/FS in user space) | Isolation, small verifiable kernel, service restart | IPC on the critical path (demanding design and performance) | Security/robustness as the priority (examples: seL4, Redox, Hubris) |
| **Hybrid/modular** | Balance, loadable modules | Internal ABI complexity | Systems that evolve |
| **Unikernel / *library OS*** | Minimal, single application, very fast | No multi-user, no internal isolation | Clouds, dedicated applications (example: Hermit) |
| **Intralinguistic single address space** | Isolation via the type system, cheap context switches | Research, depends on compiler correctness | Research (example: Theseus) |
| **Framekernel** | Small trusted `unsafe` core + services in safe Rust | Specific design | Linux-compatible kernels in Rust (example: Asterinas) |

**Default recommendation:** start monolithic but with **clean module boundaries** (traits for FS, block devices, networking) and a stable syscall layer. That way you can move a service to user space later without rewriting it. If you choose a microkernel, design the IPC (messages, *capabilities*, shared memory) in the first process milestone, not at the end.

## General strategy

- **Always bootable.** After every commit, `cargo xtask run` must boot and reach the milestone point. A kernel that does not boot cannot be debugged by bisection.
- **Vertical slices.** Every milestone delivers something observable (serial output, a QEMU test) and an automated test, not just code.
- **Diagnostics first.** Serial + logger + panic with context before memory, before interrupts. Without visibility, every bug is a black box.
- **Simple first, fast after measuring.** Bitmap before buddy, round-robin before priorities, one big lock before many, always documenting that it is temporary.
- **Pure logic in host-testable crates.** Allocators, parsers (ELF, FAT, tar), VFS, scheduler (policy), and data structures are developed with `cargo test` + `proptest` + `miri`; the kernel only integrates them.
- **Isolate the architecture.** Everything architecture-specific (registers, page tables, IRQ, context switch) lives in `arch/<name>/` behind traits/functions with a common interface.
- **One thing per milestone; do not move on without meeting the "definition of done"**: debt in a kernel compounds with interest (a pagination bug shows up three milestones later as random corruption).
- **Read the specification before implementing** each hardware mechanism; note the section in the code.
- **Big decisions → ADR**; **big risks → spike** before committing to a design.
- **Keep a living `docs/roadmap.md`:** status of each milestone, known debt, and next steps.

## Repository structure

```
myos/
├── Cargo.toml                 # workspace (resolver = "3")
├── rust-toolchain.toml
├── xtask/                     # build, image, run, test, debug, fmt/lint
├── kernel/
│   ├── .cargo/config.toml     # target + kernel flags
│   ├── linker.ld
│   └── src/
│       ├── main.rs            # entry point and initialization order
│       ├── arch/{x86_64,riscv64,aarch64}/   # boot, cpu, mmu, irq, context, syscall
│       ├── mm/                # pmm, vmm, heap, address_space
│       ├── sched/             # tasks, runqueues, wait queues, timers
│       ├── sync/              # IRQ-safe spinlock, mutex, per-cpu
│       ├── syscall/
│       ├── ipc/
│       ├── fs/                # vfs, tmpfs, initramfs, fat/ext2
│       ├── drivers/           # serial, pci, virtio, framebuffer, ...
│       └── net/
├── crates/                    # pure logic (no_std, host-testable)
│   ├── frame-alloc/  elf-loader/  vfs-core/  sched-policy/  ...
├── userland/                  # init, shell, utilities, own libc/runtime
├── docs/                      # architecture.md, roadmap.md, adr/, hardware.md
└── tests/                     # QEMU integration, test images, fuzz/
```

## Milestone roadmap

Every milestone has a **command-verifiable** "done" criterion. Technical detail for each subsystem in `kernel-subsystems.md`.

| Milestone | Deliverable | Done when... | Common pitfalls |
|---|---|---|---|
| **M0 · Hello, world** | Workspace, target, linker script, entry point, serial, `xtask run` | Prints a banner on serial and exits with code 0 (debug-exit); CI runs it | Wrong linker script/load address; no UART flush |
| **M1 · Diagnostics** | `log`, `panic_handler` with location and backtrace, assertions | An intentional `panic!` prints context and halts the CPU; a test checks it | Panic inside the panic handler; logs using the heap before it exists |
| **M2 · Physical memory** | Bootloader memory map, frame allocator (bitmap → buddy) | Alloc/free of N frames with no leaks or overlaps; proptest on host + QEMU test | Counting reserved/ACPI memory as free; frames of the kernel/bootloader itself |
| **M3 · Paging and heap** | Own tables, W^X, `map/unmap/translate`, `#[global_allocator]` | `Box` and `Vec` work; page fault caught on a guard page; kernel mapped with minimal permissions | NX/USER flags; forgetting `invlpg`/`sfence.vma`; heap that depends on itself |
| **M4 · Exceptions and IRQ** | IDT/vectors, double fault with own stack, interrupt controller, timer | Periodic tick; division by zero and page fault print diagnostics without triple fault | Forgotten EOI; PIC not disabled; insufficient stack in handlers |
| **M5 · Tasks and scheduler** | Kernel threads, context switch, preemptive round-robin, sleep/wake, mutex/semaphore/wait queue | 3 threads alternate with expected output; stress without deadlock (1 CPU) | *Lost wakeup*; context switch with IRQs misconfigured; freeing the stack in use |
| **M6 · User and syscalls** | Per-process address spaces, ELF loader, `write/exit/mmap/spawn`, pointer validation | `init` in userland prints and exits; a hostile program (kernel pointers, huge sizes) does not crash the kernel | Syscall entry without stack switch; not clearing registers on return; kernel pages visible to user |
| **M7 · VFS, initramfs, TTY, shell** | VFS layer, tmpfs, initramfs (tar/cpio), console/TTY, minimal shell | The shell lists and runs programs from the initrd | Paths with `..`/symlinks; inode reference counts |
| **M8 · Bus and storage** | ACPI/FDT, PCI(e), virtio-blk, real FS (FAT/ext2) | Write a file, restart the VM, and read it back | DMA with a virtual address; unsized BAR; hostile FS images (fuzz) |
| **M9 · SMP** | Secondary CPU bring-up, per-CPU, SMP locks, TLB shootdown, balancing | `-smp 4` stable under a minutes-long stress test | Initialization order; races in AP bring-up; incomplete shootdown |
| **M10 · Network, graphics, input** | virtio-net + `smoltcp`, framebuffer/virtio-gpu, keyboard/mouse | `ping` and a test TCP connection; graphical console | DMA buffers reused too early; window/queue tuning |
| **M11 · Compatibility and userland** | libc (relibc/mlibc or own), Rust runtime (`std` for your target) and software ports | A C program and a Rust `std` program build and run | Unstable ABI; subtle POSIX semantics (signals, `fork`, `mmap`) |
| **M12 · Hardening and real hardware** | Hardening, syscall and parser fuzzing, power management, boot on hardware | Long-duration fuzz/stress passes; boots on a real machine | ACPI/UEFI firmware quirks; timing; real cache and memory attributes |

For each milestone: create a branch or a series of small commits, write the test or acceptance scenario first, implement, verify with `xtask test`, update `docs/roadmap.md`, and record the debt.

## From QEMU to real hardware

1. Keep QEMU as the primary environment until M9–M10. Use KVM for timings; see `performance.md`.
2. Before real hardware: serial on a USB-UART adapter or debug console; without serial, an early failure is invisible.
3. First test on other hypervisors' VMs (VirtualBox/Hyper-V/VMware) and with different QEMU configurations (`-cpu`, `-smp`, `-m`) to expose assumptions.
4. Write the image to a **specific USB stick confirmed by the user**; the agent never picks a block device on its own.
5. Expect differences: ACPI tables with quirks, memory maps with holes, real cache and memory ordering, imprecise clocks, devices that require exact sequences.

## Classic pitfalls

- **Triple fault / reboot loop:** look at the last exception (`-d int -no-reboot`); typical causes: invalid stack, badly loaded IDT/GDT, missing IST stack for double fault, `#PF` inside the handler.
- **ABI stack alignment** (16 bytes on x86_64 before a `call`) and the *red zone*: the kernel must be compiled without the red zone (the x86_64 `*-unknown-none` targets already are).
- **SSE/FPU in the kernel** without saving its state, or without enabling it for user mode.
- **Canonical addresses** (x86_64) and mixing physical/virtual addresses (use newtypes).
- **Stale TLB entries** after changing mappings; on SMP this requires *shootdown*.
- **Races between IRQ and normal code** from locks taken without disabling interrupts.
- **Uninitialized memory and `static`s with initialization-order dependencies** (global initialization).
- **MMIO memory ordering** and wrong *write combining*/cache attributes for devices.
- **Trusting the firmware memory map** without excluding what the bootloader still uses (page tables, modules, framebuffer).
- **Kernel stack overflow** from large arrays or recursion; use stacks with *guard pages*.

## Reference resources

Use them to confirm details instead of remembering them:

- **Architecture manuals:** Intel SDM, AMD APM, Arm Architecture Reference Manual, RISC-V Unprivileged/Privileged ISA, SBI spec.
- **Firmware and buses:** UEFI and ACPI specs, PCI/PCIe, virtio spec (OASIS), Limine documentation (`PROTOCOL.md`).
- **Community:** OSDev Wiki (wiki.osdev.org), *Writing an OS in Rust* (os.phil-opp.com), rCore tutorial (RISC-V), xv6, *Operating Systems: Three Easy Pieces* (OSTEP), *The Rustonomicon*.
- **Rust reference projects:** Redox OS, Theseus, Tock (embedded), Hubris (Oxide), Asterinas, Hermit, and the `rust-osdev` crates (`x86_64`, `bootloader`, `uart_16550`, `acpi`, `uefi`), `virtio-drivers`, `smoltcp`, `fatfs`, `linked_list_allocator`/`talc`.
- **Usage tip:** read other people's code to learn the design, but rewrite and understand every `unsafe` line; respect licenses when copying.
