# Living roadmap

Updated: 2026-12-01

This is the cross-system work plan. The per-milestone implementation details remain in
`README.md`, `docs/userland.md`, `docs/installer.md`, `docs/hardware.md`, and the other
subsystem documents; this file owns sequencing, portability debt, and acceptance gates.

## Scope and priorities

1. **Finish and preserve the MacBook2,1 system.** Its reference target remains a Core2 Duo
   T7400 built for `x86_64-unknown-none` with the generic x86-64-v1 ISA baseline and the
   GRUB i386-pc/Multiboot2 boot chain.
2. **Keep every landed milestone reproducible.** A port must not weaken the existing
   fail-closed smoke tests or replace their expected devices with silent successes.
3. **Add portability in small vertical slices.** First another PC fixture, then UEFI
   x86-64, then AArch64. Do not rewrite the kernel around hypothetical hardware.
4. **Reuse portable protocol and application code.** The `no_std` wire/format crates,
   network protocols, editor, DOM/CSS, git, ssh, and syscall service semantics are assets,
   not part of the boot/architecture rewrite.
5. **Defer SMP.** Single-bootstrap-CPU operation on each supported machine is the
   portability goal. Starting secondary CPUs is a separate correctness project.

Linux application/binary compatibility is not part of this roadmap. It would require a
separate ABI plan and must not be mixed into the architecture ports.

## Target matrix

| Target | Role | State |
|---|---|---|
| MacBook2,1, Apple BIOS emulation, GRUB i386-pc | Reference hardware and primary deliverable | Active; existing target |
| QEMU `pc`/i440fx, SeaBIOS, 256 MiB, current device fixture | Existing regression environment | Active; existing smoke tests |
| QEMU `q35`, initially BIOS boot | First additional PC platform; exercises a different chipset and PCIe-era plumbing | Planned |
| UEFI x86-64, QEMU OVMF first, real hardware later | Second firmware/boot backend on the existing ISA | Planned |
| AArch64, QEMU `virt` first | Second ISA and architecture port; not application-feature parity initially | Planned |
| Multiple online CPUs on any target | Optional later capability | Deferred; see PORT-8 |

The UEFI prohibition in `AGENTS.md` applies to the **MacBook2,1 reference boot path**. It
does not prohibit an additional UEFI backend for machines that require it.

## Portability debt recorded at planning time

These are design constraints to remove or deliberately encapsulate, not claims that a new
port already works.

| Area | Current coupling | Why it matters on another machine |
|---|---|---|
| Entry and handoff | `kernel/src/entry.S` expects 32-bit protected-mode Multiboot2, paging off, a low MBI pointer, and a kernel linked at 2 MiB | Native UEFI and AArch64 cannot satisfy this entry contract unchanged |
| Boot information | Multiboot2 types reach main, memory, framebuffer, and user-module capture | Every new loader otherwise leaks another firmware API through the kernel |
| Physical/virtual memory | The trampoline identity-maps 4 GiB; frame allocation ignores RAM above it and MMIO is accessed through physical-address casts | High RAM and high BARs/framebuffers cannot be used; a larger flat RW map is not an acceptable fix |
| Heap | `kernel/src/heap.rs` requests one physically contiguous 16 MiB run | Fragmented firmware maps can unnecessarily prevent or shrink heap initialization |
| Boot-owned ranges | Modules are captured before frame initialization because their frames are not generally reserved | Every loader must reserve or capture all loader, module, boot-data, and firmware-owned ranges |
| DMA | Several paths assume low identity-mapped memory and x86 cache coherency; legacy devices also require 32-bit DMA addresses | CPU virtual, device/DMA, and MMIO addresses need distinct contracts; non-coherent architectures need cache maintenance |
| PCI | Config access uses CF8/CFC mechanism #1 and a bounded 64-function scan | PCIe ECAM, ACPI MCFG, larger topologies, and non-x86 hosts need another backend |
| IRQ/time | PIC 8259, PIT IRQ0 at 100 Hz, and CMOS RTC are initialized unconditionally | UEFI/AArch64 platforms may require APIC/HPET or GIC/generic timer and another clock source |
| Diagnostics | VGA `0xb8000`, COM1, and CMOS diagnostic writes are platform-specific | A headless or non-PC target needs explicit console and diagnostic capabilities, not unconditional port I/O |
| Framebuffer | VBE direct-RGB 32 bpp, low physical addresses, fixed geometry limits | UEFI GOP and newer firmware can provide high addresses, other channel layouts, and larger displays |
| Block layer | 512-byte sectors and `u32` LBAs cross ATA/AHCI/FAT/GPT boundaries | NVMe, 4Kn devices, and capacities above 2 TiB need contract changes, not just a driver |
| Installer | GPT layout and GRUB boot-image patching implement BIOS policy directly | UEFI needs an ESP and a different bootloader installation/commit sequence |
| User architecture | ELF64 `EM_X86_64`, GDT/TSS, `int 0x80`/`iretq`, and FXSAVE/FXRSTOR | UEFI x86-64 can keep the ABI; AArch64 needs new ELF, entry, context, and FP/SIMD handling |
| Concurrency | Heap and scheduler correctness assume one active CPU | Secondary CPUs must remain parked until the SMP milestone |
| Test orchestration | The existing QEMU fixture and ordered markers encode specific devices, slirp, and external proof services | Portability requires capability profiles and a minimal boot lane without deleting existing proofs |

## Milestones

Each subsection names its intended acceptance command. Commands marked **planned** do not
exist yet; implementing the command and its automated assertions is part of the milestone.
Existing commands are regression gates, not claims that they were run while writing this
plan.

### PORT-0 — Platform profiles and production/test separation

**Deliverable**

- Define explicit machine profiles describing firmware, architecture, expected console,
  boot protocol, devices, and which proofs are required.
- Separate the minimal production boot from QEMU-only milestone orchestration. GitHub,
  slirp, chat mocks, and installer fixtures must be requirements of the profiles that use
  them, not universal properties of every boot.
- Keep the existing smoke profiles fail-closed. Missing expected hardware still fails;
  hardware outside a profile is simply not probed by that profile.
- Record the baseline commands and known environment requirements before refactoring.

**Done when**

- The same kernel can perform a minimal local boot without external network/mock services,
  while all pre-existing smoke profiles retain their current assertions and marker order.
- A profile with a deliberately missing required device fails; an absent device excluded
  from another profile does not fabricate a success marker.

**Acceptance**

```sh
cargo xtask check
cargo xtask smoke
cargo xtask smoke-install
cargo xtask smoke-ssh
cargo xtask smoke-user
cargo xtask desktoptest
cargo xtask smoke-production
```

**Implementation state (2026-12-01): implemented and runtime-verified in QEMU; real MacBook validation remains pending.**

- `kernel/src/platform.rs` defines the concrete x86-64-v1, BIOS/GRUB i386-pc/Multiboot2
  profile matrix for the existing i440fx reemplazo, installer, SSH, user, desktop, shell,
  and WM lanes, plus `local-production`. It records console, expected-device, and external
  proof requirements without adding a second firmware/architecture or a dynamic HAL.
- An exact `production` Multiboot2 module flag now selects the local-only kernel path. It
  skips installer source/target probes and every SSH, outbound-network, user, and
  mock-dependent application boot proof, then reuses `shell::run_bare`. The existing shell
  API still requires an e1000 or sky2 NIC; no IP address is assigned and no DHCP request,
  DNS query, or outbound connection is issued. Missing NIC remains fatal followed by the
  existing delayed reboot path, and the 10-minute return-to-Debian watchdog is retained. The
  boot reports which optional services were skipped. All pre-existing branches retain their
  gates and marker order when `production` is absent.
- `xtask/src/production.rs` contains a dedicated minimal production ISO/GRUB config and a
  `smoke-production` implementation. Its QEMU lane has the expected e1000 and USB keyboard
  but uses `-nic none`, attaches no disks, and starts no chat/push/payload mocks. It requires
  ordered local boot markers, the production profile report, `SHELL_OK`, and an exact typed
  shell-echo response, while rejecting external-service and test-only proof output.
- Verified without a host kernel build: three standalone pure-profile tests passed. At the
  PORT-0 implementation checkpoint, direct kernel clippy/build passed with the repository
  x86-64/static/serial-curve25519 RUSTFLAGS. The temporary xtask integration also passed its
  checks and all three focused production-harness tests.
- Final integration is complete: `xtask/src/main.rs` declares `mod production;` and dispatches
  `"smoke-production" => production::smoke_production(&root)`. The final current tree passed
  `cargo xtask check` and `cargo xtask smoke-production`: the dedicated ISO booted through the
  ordered local markers, `SHELL_OK`, and the exact typed `PRODUCTION_SHELL_OK` response with no
  slirp, disks, mocks, or external proof output. `smoke-user` also passed.
- A deliberately missing required device and real MacBook boot/watchdog behavior remain the
  only runtime gates. Do not treat the QEMU production pass as physical-hardware validation.

### PORT-1 — Neutral boot information and x86-64 architecture boundary

**Deliverable**

- Introduce a kernel-owned, validated `BootInfo`: memory map, kernel image, boot modules,
  framebuffer description, firmware discovery pointers, and console capabilities.
- Keep Multiboot2 parsing in one adapter. Main, memory, framebuffer, installer payloads,
  and user modules consume `BootInfo`, not Multiboot2 tags.
- Isolate x86-64 entry, paging, exception, context, and syscall assembly behind an
  architecture boundary without changing their current behavior.
- Use distinct physical, virtual, and user address types at new boundaries.
- Reserve or capture every boot-owned range before frames can be allocated.

**Done when**

- A hostile-boot-information host suite rejects overlapping, overflowing, unaligned, and
  unaccounted reserved ranges.
- The BIOS/Multiboot2 path produces the same boot behavior with no Multiboot2 types in the
  generic consumers.

**Acceptance**

```sh
cargo xtask check
cargo xtask smoke
cargo xtask smoke-install
cargo xtask smoke-user
```

### PORT-2 — Real mapping and DMA contracts; noncontiguous heap

**Deliverable**

- Replace the global `physical == virtual` assumption with explicit physical-to-virtual
  mapping/translation APIs and independently mapped MMIO.
- Give MMIO appropriate memory attributes and bounded mappings; do not merely enlarge the
  writable identity map.
- Back the kernel heap with mapped pages so a contiguous 16 MiB physical run is no longer
  required.
- Distinguish CPU virtual addresses from device/DMA addresses. Retain a bounded DMA32 zone
  only for devices that require it and allow high RAM/MMIO where the device supports it.
- Encode cache-coherency and MMIO/DMA ordering operations behind architecture APIs; an x86
  `fence` is not the ARM non-coherent-DMA solution.

**Done when**

- Allocation/mapping tests cover fragmented maps, RAM above 4 GiB, high MMIO, DMA32-only
  devices, unmapping, and ownership cleanup on every error path.
- The current low-memory devices still work without regressions.

**Acceptance**

```sh
cargo xtask check
cargo xtask smoke
cargo xtask smoke-install
cargo xtask smoke-user
cargo xtask smoke-memory  # planned: fragmented/high RAM and high-MMIO fixtures
```

### PORT-3 — PCI, interrupt, timer, clock, and console backends

**Deliverable**

- Split PCI config access from pure decoding: retain mechanism #1 for legacy PC and add
  ECAM/ACPI MCFG when required. Remove the fixed 64-function visibility ceiling.
- Abstract interrupt and time services. Keep PIC/PIT/CMOS as the legacy backend; add APIC,
  HPET or another justified timer, and firmware/platform clock discovery only with the
  target that needs them.
- Make early VGA, UART, and CMOS diagnostic writes capabilities of the selected platform.
- Parse only the ACPI tables required by an implemented backend, with hostile-input tests
  and spec citations; do not add a broad ACPI interpreter as a portability prerequisite.

**Done when**

- Legacy PC still uses the existing backend and q35 can discover its required devices and
  time/interrupt sources through the new interfaces.
- Missing or malformed firmware tables fail with a diagnostic rather than hanging or
  silently selecting an unverified configuration.

**Acceptance**

```sh
cargo xtask check
cargo xtask smoke
cargo xtask smoke-q35  # planned
```

### PORT-4 — Device-neutral framebuffer, block, and installer contracts

**Deliverable**

- Preserve the RAM-backed cell/framebuffer APIs while supporting framebuffer physical
  addresses above 4 GiB, RGB/BGR/channel masks, strides, and justified geometry limits.
- Move block LBAs to 64 bits and make logical block size explicit. Adapt ATA/AHCI/FAT/GPT
  incrementally; do not advertise 4Kn or >2 TiB support until reads, writes, partition
  parsing, and reinstall read-back all prove it.
- Separate storage/filesystem policy from boot-policy backends: existing BIOS `bios_grub`
  installation remains one backend, while UEFI receives an ESP-based backend later.
- Keep raw-disk logging and fixed installer regions opt-in and independently checked
  against free space on every target layout.

**Done when**

- Host tests exercise 64-bit LBA and block-size arithmetic at overflow boundaries.
- Existing 512-byte BIOS installation remains byte-exact and bootable; unsupported block
  geometries fail closed instead of being truncated.

**Acceptance**

```sh
cargo xtask check
cargo xtask smoke-install
cargo xtask desktoptest
```

### PORT-5 — QEMU q35 as the second PC platform

**Deliverable**

- Add a q35 boot profile, initially retaining BIOS/GRUB where that is supported by the
  implemented chain.
- Exercise the new PCI, mapping, console, and device backends with high RAM and high-BAR
  fixtures instead of assuming q35 compatibility from a successful compile.
- Keep the original i440fx fixture as a permanent regression lane.

**Done when**

- q35 reaches a local shell and runs memory, interrupt/timer, framebuffer, userland, and
  selected block read/write proofs without the external GitHub/mock dependency.
- The original `pc` smoke chain still passes unchanged.

**Acceptance**

```sh
cargo xtask smoke-q35  # planned
cargo xtask smoke
cargo xtask smoke-install
```

### PORT-6 — UEFI x86-64 port

**Deliverable**

- First run a small boot spike and record an ADR: either prove an EFI GRUB handoff that
  exactly satisfies the supported kernel entry, or implement a native 64-bit UEFI loader
  and normalize its output into `BootInfo`. Do not assume EFI Multiboot2 behavior.
- Add OVMF-based build/run support, UEFI memory-map ownership, and GOP framebuffer setup.
- Preserve the existing x86-64 user ABI and generic services.
- Add a UEFI installer backend with a FAT32 ESP, explicit bootloader files, a defined boot
  entry, and a crash-safe commit sequence. Leave the BIOS installer intact.
- Validate real UEFI hardware only after OVMF and installed-disk reboot tests pass.

**Done when**

- OVMF boots to the local shell without legacy VGA/VBE assumptions, runs the base userland
  proof, and boots the installed UEFI disk without the ISO attached.
- The MacBook BIOS ISO and installed-disk proofs remain unchanged and green.

**Acceptance**

```sh
cargo xtask smoke-uefi         # planned
cargo xtask smoke-install-uefi # planned
cargo xtask smoke
cargo xtask smoke-install
cargo xtask smoke-user
```

### PORT-7 — AArch64 architecture port

**Deliverable**

- Add `aarch64-unknown-none` as an additional target and QEMU `virt` as the first machine;
  do not weaken the x86-64-v1 flags shared by the MacBook build.
- Implement the minimal architecture path: loader/handoff, UART diagnostics, memory map,
  MAIR/TCR/TTBR and page permissions, exceptions, GIC, architectural generic timer, and
  boot-CPU parking rules.
- Add Device Tree/ECAM discovery and only the devices needed by the proof. Specify DMA
  cache maintenance and device-memory barriers from the Arm documentation.
- Add AArch64 user ELF loading, EL0 entry, SVC/ERET, context frames, FP/SIMD state, user
  startup/linker assembly, and `userlib` transport while preserving syscall numbers and
  service semantics where practical.
- Recompile user programs for AArch64. Do not promise the full desktop, all drivers, or
  real ARM-board support in the first proof.

**Done when**

- QEMU `virt` demonstrates boot, physical/frame allocation, heap, exceptions/timer, a
  bounded block or RAM-backed storage proof, and one EL0 user program with hostile pointer
  rejection.
- All x86-64 targets and tests remain green.

**Acceptance**

```sh
cargo xtask smoke-arm64 # planned
cargo xtask check
cargo xtask smoke
cargo xtask smoke-install
cargo xtask smoke-user
```

### PORT-8 — SMP, independent and deferred

**Prerequisites**

- At least the x86-64 single-BSP port is stable, and the architecture/platform boundaries
  are no longer changing to accommodate a second firmware or ISA.

**Deliverable when scheduled**

- AP discovery/startup, per-CPU state, GDT/TSS or architecture equivalents, local interrupt
  controllers and IPIs, SMP-safe allocator/scheduler/network/static state, and TLB
  shootdowns.
- An explicit lock order and stress/deadlock tests. Remove single-core `Sync` and IF=0
  correctness assumptions rather than hiding them behind new abstractions.

**Done when**

- A multi-CPU stress run survives scheduler, memory, network, and disk load without lost
  wakeups, stale TLB entries, deadlocks, or cross-CPU state corruption.

**Acceptance**

```sh
cargo xtask smoke-smp # planned only when PORT-8 starts
```

## Dependency order

```text
PORT-0 → PORT-1 → PORT-2 → PORT-3 → PORT-5 → PORT-6 → PORT-7
                         ↘ PORT-4 ↗
PORT-8 is scheduled independently after the single-BSP architecture work is stable.
```

PORT-3 and PORT-4 may be developed in separate small slices, but neither should land as a
single large refactor. Each backend must be introduced beside a real consumer and an
executable test; no speculative abstraction-only milestone.

## Rules for every portability change

- Keep changes conventional-commit sized: refactor, backend addition, and functional port
  are separate commits.
- Run `cargo xtask check` and every existing smoke affected by the touched layer before a
  commit. Add the new target's smoke to the gate once it exists.
- Never replace a working marker with an unconditional print. New markers must be asserted
  from observable behavior and read back from the guest or installed disk where possible.
- Keep parser/allocator/policy logic in host-testable `no_std` crates where practical;
  include malformed firmware tables, truncated structures, overflow, and resource caps.
- Document every new `unsafe` block with concrete `SAFETY` preconditions and every hardware
  layout/sequence with its specification section.
- Never use `target-cpu=native` or host feature detection. Target features are selected per
  target, and the MacBook build never raises its x86-64-v1 baseline.
- Update this file's state and debt table when a milestone lands. Record unresolved bugs
  with reproduction and severity rather than silently moving them to a later milestone.

## What remains

| Workstream | State | Next observable result |
|---|---|---|
| MacBook2,1 product deliverables | In progress; details in the subsystem docs | Preserve and complete the existing real-hardware, installer, userland, and desktop milestones |
| Portability design | PORT-0 implemented and cross-built; central dispatch and runtime gates pending | Wire and run `smoke-production`, then re-run the unchanged legacy smoke lanes |
| Second PC platform | Not started | q35 reaches a local shell through PORT-5 |
| UEFI x86-64 | Not started | OVMF shell, then installed ESP-only disk reboot |
| AArch64 | Not started | QEMU `virt` boot-to-user proof through PORT-7 |
| SMP | Deferred | Scheduled only after single-BSP portability stabilizes |
