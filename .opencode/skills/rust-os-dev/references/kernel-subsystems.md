# Kernel subsystems: design, invariants, and pitfalls

Contents: [Conventions](#conventions) · [1 Boot](#1-boot-and-initialization-order) · [2 Output and panic](#2-output-logging-and-panic) · [3 Memory](#3-memory) · [4 Interrupts](#4-exceptions-interrupts-and-time) · [5 Synchronization and SMP](#5-synchronization-and-smp) · [6 Tasks](#6-tasks-and-scheduler) · [7 User and syscalls](#7-user-mode-and-syscalls) · [8 IPC](#8-ipc) · [9 Drivers](#9-drivers-and-device-model) · [10 Filesystems](#10-filesystems) · [11 Network](#11-network) · [12 Hardening](#12-hardening)

## Conventions

- The hardware data on this page is a **map to orient yourself, not the source of truth**. Before writing code that depends on a register, a bit, or a layout, confirm it in the corresponding manual or specification and cite the section in a comment.
- For each subsystem: minimal correct implementation → tests → measurement → optimization.
- Separate **policy** (what to do: scheduling algorithm, allocation strategy) from **mechanism** (how: context switch, page tables). Policy goes in pure crates testable on the host.

## 1. Boot and initialization order

- A modern bootloader (Limine, direct UEFI, `bootloader`) hands the kernel: CPU in 64-bit mode, paging enabled, a direct mapping of RAM (HHDM in Limine), memory map, framebuffer, RSDP/DTB, modules (initrd), and optionally CPU information. In Limine these are requested via static *requests*; consult its `PROTOCOL.md` and the supported base revision.
- **Recommended order:** serial/log → panic handler → memory map → PMM → own paging (the kernel stops depending on the bootloader's tables) → heap → exception/IRQ tables → timers → scheduler → ACPI/FDT and PCI → drivers → FS mounting → `init`. Document this order; dependencies between initializations are the source of most boot bugs.
- While there is no heap, use static structures or a boot-time *bump allocator* with a known ceiling.
- The kernel is linked into the upper half of the address space (on x86_64 typically `0xFFFFFFFF80000000` with the `kernel` code model); the lower half is for user space.

**Approximate per-architecture data**

| | x86_64 (QEMU q35 + UEFI) | riscv64 (QEMU virt) | aarch64 (QEMU virt) |
|---|---|---|---|
| Entry | UEFI/Limine bootloader | OpenSBI in M-mode → kernel in S-mode (typical load at `0x80200000`; `a0` = hartid, `a1` = pointer to the DTB) | Firmware (UEFI/edk2) or direct load in EL1; DTB provided |
| Early console | UART 16550 at port `0x3F8` | NS16550 MMIO (typ. `0x10000000`) | PL011 MMIO (typ. `0x09000000`) |
| Discovery | ACPI (RSDP → XSDT → MADT, MCFG, HPET) | Device Tree | Device Tree or ACPI |
| Test exit | `isa-debug-exit` (port `0xf4`) | `sifive_test` device (typ. `0x100000`) | semihosting |

The `virt` addresses come from the DTB: **read them from the DTB** instead of hardcoding them.

## 2. Output, logging, and panic

- **First driver:** polled UART (`uart_16550` on x86_64). Do not depend on interrupts or a heap.
- `log` as the facade; sinks: serial (always), framebuffer (later). Protect the sink with an IRQ-safe lock; in the panic handler, "force" the lock (or use a lock-free path) to avoid deadlock.
- **`panic_handler`:** print message + location + CPU + relevant registers + backtrace (with `-C force-frame-pointers=yes` you can walk the `rbp`/`fp` chain), then stop all CPUs (IPI stop on SMP) and, in tests, exit with an error code via the exit device.
- Guard against *panic in panic* (atomic flag) to avoid loops.
- Kernel assertions (`kassert!`) active in development; `debug_assert!` for expensive checks.

## 3. Memory

### 3.1 Physical memory (PMM)
- Part of the memory map; **only** the regions marked usable. Do not mark as free: the kernel itself and modules, bootloader tables while in use, framebuffer, ACPI reclaimable until it has been read, nor low memory (<1 MiB) if you need it for the AP trampoline.
- Start with a **bitmap** (simple, easy to verify); evolve to a **buddy allocator** (2ⁿ-order contiguous allocations, buddy merging) and per-CPU *caches* to reduce contention.
- Per-frame metadata (reference count for copy-on-write and shared mappings) in a table indexed by frame number.
- Typed API: `alloc_frame() -> Option<Frame>`, `alloc_contiguous(order)`, `free(frame)`. `Frame` values are not `Copy` to prevent double free (or use a guard with `Drop`).
- Host tests with `proptest`: after random alloc/free sequences, no overlaps, the total is conserved, and merging works.

### 3.2 Paging (VMM)
- x86_64: 4 levels (PML4→PDPT→PD→PT), 4 KiB/2 MiB/1 GiB pages; bits P, R/W, U/S, PWT/PCD, A, D, PS, G, NX (requires `EFER.NXE`). RISC-V: Sv39/Sv48 (`satp`). ARM64: `TTBR0_EL1` (user) and `TTBR1_EL1` (kernel) with `MAIR_EL1`/`TCR_EL1`.
- **Direct map (HHDM)** of all physical RAM in the kernel so physical→virtual translation needs no recursive tricks.
- **W^X:** no page is both writable and executable; kernel sections with exact permissions (`.text` RX, `.rodata` R, `.data/.bss` RW+NX). Guard pages unmapped under every kernel stack.
- API: `map(virt, frame, flags)`, `unmap`, `translate`, `protect`; `unmap` and permission changes **invalidate the TLB** (`invlpg`/`sfence.vma`/`tlbi`) and, on SMP, on the other CPUs that may hold the entry (IPI shootdown).
- Kernel page tables **shared** between processes (the upper half points to the same top-level tables); the lower half is per process.
- Page faults (`#PF`): distinguish by cause (error code + `CR2`): access to a valid VMA without a page (demand paging), write to a COW page, stack growth, or violation → signal/process termination. A `#PF` in the kernel outside the `copy_*_user` paths is a bug: panic with context.

### 3.3 Kernel heap
- `#[global_allocator]` on top of the PMM/VMM. First version: `linked_list_allocator` or `talc`; later, **slab** for fixed-size objects and `GlobalAlloc` per size class.
- The allocator must be IRQ-safe (IRQ-safe lock) and is **not invoked from IRQ handlers** unless designed for it; in practice, pre-reserve buffers.
- Paths that can fail on memory use `try_reserve` and return `ENOMEM`. Define an OOM policy (return an error, kill the biggest process...).

### 3.4 User address spaces
- `AddressSpace` = page tables + a set of VMAs (`BTreeMap` keyed by start address) with permissions and backing (anonymous, file, shared).
- `mmap`/`munmap`/`mprotect`/`brk`, demand paging (map on first access), copy-on-write for `fork`, ASLR for stack/heap/mmap.
- `Drop` for `AddressSpace` frees frames and tables, checking reference counts.

## 4. Exceptions, interrupts, and time

**x86_64**
- GDT with kernel and user segments and a **TSS** (RSP0 for stack switch when entering from ring 3; **IST** entries for dedicated stacks on double fault, NMI, and machine check, avoiding the triple fault on stack overflow).
- If you use `syscall/sysret`, GDT order matters: `syscall` loads CS from `STAR[47:32]` and SS = that +8; `sysret` (64-bit) loads CS = `STAR[63:48]`+16 and SS = `STAR[63:48]`+8, so the order must be: kernel code, kernel data, user data, user code.
- 256-entry IDT; exceptions 0–31 (`#DF` = 8, `#GP` = 13, `#PF` = 14 with `CR2`); some push an error code (8, 10–14, 17, 21, 29, 30). Interrupt entries in `naked`/asm that save the full state into a well-defined `TrapFrame`.
- **Controller:** disable the legacy 8259 PIC (remap it and mask everything) and use **Local APIC + I/O APIC** (x2APIC if available). **EOI** at the end of every IRQ (forgetting it "freezes" that source).
- **Time:** APIC timer (calibrated with HPET/PIT/TSC/CPUID 0x15), TSC-deadline mode if supported, invariant TSC for a monotonic clock, HPET as backup, RTC for wall-clock time.
- Spurious vectors: ignore them without EOI as appropriate for the type.

**RISC-V:** `stvec` (trap vector), `sscratch` for stack switch, `scause` decides exception/IRQ, PLIC for external IRQs, timer via SBI (`sbi_set_timer`) or the Sstc extension, `ecall` for syscalls.
**ARM64:** `VBAR_EL1` (table of 16 vectors of 0x80 bytes aligned to 2 KiB), GICv2/GICv3 (distributor, redistributor/CPU interface), *generic timer*, `svc` for syscalls, `dsb`/`isb` barriers.

**Handler rules:** short; no memory allocation or sleeping locks; heavy work deferred to a queue/task (*top half/bottom half*); save and restore all state; respect IRQ state on return.

## 5. Synchronization and SMP

- Primitives: IRQ-safe `SpinLock` (saves/restores interrupt state in the guard), `Mutex` that blocks the task (wait queue), `RwLock`, semaphore, `Once`, atomic counters, `CondVar`/wait queues.
- **Per-CPU data:** x86_64 with `GS` base (`swapgs` on ring 3 entry/exit via `KernelGSBase`), RISC-V with `tp`, ARM64 with `TPIDR_EL1`. Avoid locks for per-CPU local state (runqueues, caches).
- **AP bring-up:** ask the bootloader for the CPU list (Limine MP) or use ACPI MADT + the INIT-SIPI-SIPI sequence with a trampoline in low memory; on ARM, PSCI `CPU_ON`; on RISC-V, SBI HSM. Each AP needs its own stack, GDT/TSS (x86), IDT, and per-CPU state.
- **TLB shootdown:** IPI to the CPUs running that address space and wait for confirmation.
- **Concurrency debugging:** lightweight *lockdep* (records lock order and warns on inversions), *watchdog* timer, `-smp N` with `-icount` to reproduce races.

## 6. Tasks and scheduler

- Model: `Process` (address space, descriptor table, credentials) and `Thread/Task` (kernel stack, context, state, priority). States: `Ready`, `Running`, `Blocked(reason)`, `Zombie(code)`.
- **Context switch:** save only the *callee-saved* registers, the stack pointer, and, if the process changes, the page-table base; the trap entry saves the rest. Write it as a minimal, reviewed `naked`/`global_asm!` function.
- **Policy (separate from mechanism):** round-robin with time slice → priorities/MLFQ → fair scheduling by virtual time. Per-CPU runqueues with load balancing/work stealing.
- **Preemption:** the timer sets `need_resched`; the switch happens at a safe point (interrupt return, no spinlocks held).
- **Blocking and waking:** *wait queues*. Avoid *lost wakeups*: mark the task as blocked **before** checking the condition and re-check after enqueuing, all under the queue's lock.
- **Lifecycle:** a task does not free its own stack while using it (another frees it, e.g. the *reaper*); `Zombie` processes are collected with `wait`; `Arc<Task>` with `Weak` to avoid cycles.
- **Idle task** per CPU with `hlt`/`wfi`; timers (timer wheel or *min-heap*) for `sleep` and timeouts.
- Kernel stacks of 16–32 KiB with a guard page.

## 7. User mode and syscalls

- **Entry:** x86_64 `syscall` (configure `EFER.SCE`, `LSTAR`, `STAR`, `SFMASK`; the instruction **does not switch stacks**: your entry must do it and use `swapgs`); RISC-V `ecall`; ARM64 `svc`. Syscall number and arguments in registers per a documented ABI.
- **Safe return:** on x86_64, before `sysretq` check that the return address is canonical (otherwise use `iretq`) to avoid the non-canonical RIP privilege-fault class; clear registers that could leak kernel data.
- **Pointer validation:** `copy_from_user`/`copy_to_user` check that the range is in user space (no overflow: `checked_add`), that permissions are right, and handle page faults without panicking (exception table with *fixup* or prefault). Enable SMEP/SMAP (or PAN/SUM) and open access windows only in those functions.
- **Copy arguments exactly once** (copy into the kernel before validating) to avoid TOCTOU.
- **ABI design:** small and stable; results with a uniform error convention; ABI version; operations on *handles/descriptors*, not kernel pointers. Every new syscall: contract, resource limits, signal/cancellation behavior, and hostile tests (see `checklists.md`).
- **ELF loader:** parse with a robust crate/parser validating all offsets/sizes (hostile input); map `PT_LOAD` with exact permissions, build the initial stack (argv/envp/auxv), and jump to ring 3.
- Minimal first syscalls: `write` (to the console) and `exit`; then `spawn/exec`, `mmap`, `read/open/close`, `wait`, `sleep`, `yield`.

## 8. IPC

- **Monolithic:** pipes, local sockets, shared memory, signals/events, futex.
- **Microkernel:** synchronous message passing (L4-style) with *endpoints* and **capabilities** (unforgeable references to objects with rights), plus shared memory for large data. Small messages in registers; large ones via shared pages (*zero-copy*).
- Define from the start: size limits, what happens if the receiver dies, cancellation/timeouts, and how to avoid priority inversion.

## 9. Drivers and device model

- **Model:** bus → device → driver, with `probe`/`remove`, exclusive ownership of resources (BARs, IRQs, DMA), and a *drop* that releases them.
- **Driver order:** UART → framebuffer/console → keyboard (PS/2 or virtio-input) → **PCI/PCIe** (enumeration via MCFG ECAM; legacy via ports `0xCF8/0xCFC`; BAR sizing; capabilities; MSI/MSI-X; enable *bus mastering*) → **virtio** (blk, net, gpu, input) → AHCI/NVMe → USB (xHCI) → real NICs.
- **virtio:** start here because QEMU emulates it well and the spec is clear; use the `virtio-drivers` crate as a reference or implement it from the spec (modern PCI transport, *virtqueues*, feature negotiation).
- **DMA:** contiguous, aligned buffers, physical addresses (or IOMMU), barriers before notifying the device, no buffer reuse before completion; consider *bounce buffers*.
- **Typed MMIO:** one wrapper per register block with volatile access; bits via `bitflags`/`tock-registers`. All `unsafe` in that layer.
- Discovery: ACPI (`acpi` crate; the AML interpreter is complex: consider `uacpi`/ACPICA or avoid AML at first) or Device Tree (`fdt`).
- Driver IRQs: minimal *top half* (acknowledge, copy/note, enqueue) and *bottom half* in a task.

## 10. Filesystems

- **VFS layer** with traits (`Filesystem`, `Inode`, `File`) or equivalent structures: path resolution, mount table, per-process descriptor table, permissions.
- **Order:** `tmpfs`/ramfs → **initramfs** (USTAR tar or cpio) → FAT32 (crate `fatfs` to start) → read-only ext2/ext4 → own system (log-structured/CoW) if needed.
- **Page/block cache** with a replacement policy and write-back with defined `sync`/`fsync`.
- **Crash consistency:** journaling or CoW; documented write ordering; `fsck`.
- **Paths:** normalization, `..`, symlinks (depth limit), over-long components.
- FS images are **hostile input**: fuzzing and strict metadata validation.

## 11. Network

- TCP/IP stack in `no_std`: **`smoltcp`** over a driver (virtio-net first). Own or BSD-style socket API; DHCP and DNS once TCP/UDP is stable.
- Network buffers with clear ownership (DMA rings, `Arc`/pools), *zero-copy* to the user where possible, queue limits for backpressure.
- Packets are hostile input: validate lengths and fields at every layer; fuzz the parser.

## 12. Hardening

- **Isolation:** separate address spaces; kernel not mapped into user space except when strictly needed (consider KPTI on CPUs affected by Meltdown).
- **CPU protections:** NX, W^X, SMEP/SMAP (x86), PAN/PXN (ARM), SUM (RISC-V), UMIP, guard pages, KASLR.
- **Data:** zero memory when freeing/allocating user pages to avoid leaking information; avoid leaking kernel pointers to unprivileged users (logs, `/proc`-like).
- **Constant-time comparisons**; `zeroize` for keys.
- **Resource limits** per process (memory, descriptors, threads, message size) so they cannot exhaust the system.
- **Continuous fuzzing** of syscalls, parsers (ELF, FAT/ext, ACPI/FDT, network), and the loader.
- Privilege model: users/*capabilities*; the least-privilege principle also applies to drivers (in a microkernel, processes get no more MMIO/IRQ access than their own).
