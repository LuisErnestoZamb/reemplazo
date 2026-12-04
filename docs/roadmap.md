# Living roadmap

Updated: 2026-12-02

This is the cross-system work plan. The per-milestone implementation details remain in
`README.md`, `docs/userland.md`, `docs/installer.md`, `docs/hardware.md`, and the other
subsystem documents; this file owns sequencing, portability debt, and acceptance gates.

**Execution packets:** the work is also cut into stages with self-contained briefs in
`docs/agent-briefs/` — see `docs/agent-briefs/README.md` for the stage map,
`docs/agent-briefs/00-current-state.md` for the ledger of what landed and what is in
flight, and `docs/agent-briefs/91-decisions-ledger.md` for the decisions that are already
settled. This file remains the authority on sequencing and acceptance gates; a brief that
disagrees with it is stale.

## Scope and priorities

1. **Finish and preserve the MacBook2,1 system.** Its reference target remains a Core2 Duo
   T7400 built for `x86_64-unknown-none` with the generic x86-64-v1 ISA baseline and the
   GRUB i386-pc/Multiboot2 boot chain.
2. **Keep every landed milestone reproducible.** A port must not weaken the existing
   fail-closed smoke tests or replace their expected devices with silent successes.
3. **Add portability in small vertical slices.** First another PC fixture, then UEFI
   x86-64, then AArch64. Do not rewrite the kernel around hypothetical hardware.
4. **Reuse portable protocol and application code.** The `no_std` wire/format crates,
   network protocols, editor, git, ssh, and syscall service semantics are assets, not part
   of the boot/architecture rewrite.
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
| Boot information | One adapter (`kernel/src/bootinfo/multiboot2.rs`) owns Multiboot2 parsing; main, memory, framebuffer and the module captures consume the neutral `BootInfo`. Firmware-discovery pointers are still loader-specific | Every new loader otherwise leaks another firmware API through the kernel |
| Physical/virtual memory | The trampoline identity-maps 4 GiB; frame allocation ignores RAM above it and MMIO is accessed through physical-address casts | High RAM and high BARs/framebuffers cannot be used; a larger flat RW map is not an acceptable fix |
| Heap | `kernel/src/heap.rs` requests one physically contiguous 16 MiB run | Fragmented firmware maps can unnecessarily prevent or shrink heap initialization |
| Boot-owned ranges | The loader structure, kernel image and every boot module are validated (disjoint, covered by the memory map) and reserved by `memory::init`; the early captures remain the first guarantee | Every loader must reserve or capture all loader, module, boot-data, and firmware-owned ranges |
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

**Implementation state (2026-12-01): first vertical slice implemented (host-tested and cross-built); the runtime gates below are still open.**

- `kernel/src/bootinfo.rs` owns the neutral contract: a validated memory map, the kernel
  image (physical frames to reserve *and* the kernel virtual range it is linked at),
  classified boot modules with validated ranges, a framebuffer description, the console
  capabilities of the firmware path, and the loader's provenance (bounded name plus the
  loader's own structure range). Address vocabulary is explicit — `PhysAddr`, `VirtAddr`
  and `UserAddr` are distinct newtypes, and ranges are half-open `PhysRange`/`VirtRange`
  values, not raw pairs.
- `kernel/src/bootinfo/multiboot2.rs` is the **only** module that names `multiboot2`
  types. It keeps the previous pointer range pre-checks (`mbi::check_addr`/`check_range`)
  and the crate's tag-walk load unchanged, then validates the memory map, the loader
  structure, the kernel image and every module range with the new `mbi` helpers before
  building `BootInfo`. A malformed *recognized* module still fails the boot; malformed
  unnamed modules stay ignored, as before.
- Main, the frame allocator, the framebuffer driver, the installer payload capture and
  the user-module capture consume `BootInfo` only — no Multiboot2 type crosses the
  boundary. The installer module lost its now-unused loader import; nothing else outside
  this slice changed.
- Every boot-owned range (loader structure, kernel image, each boot module) is reserved
  by `memory::init` **before the first frame can be handed out**, and `memory::selftest`
  re-checks every reservation. The early captures (installer payloads, sshd config, user
  ELF) still run before `memory::init`, in the same order, with the same failure modes.
- Framebuffer validation is unchanged inside `fb::init`: direct-RGB 32 bpp only, the same
  geometry caps, base/pitch alignment, identity-map bounds, and the same MMIO eligibility
  rule ("usable RAM or a boot-owned range" — no address-range heuristic). It now reads the
  neutral description instead of a loader tag.
- Host suite: `mbi` gained `validate_memory_map`, `check_accounted`, `check_disjoint`,
  `check_bounds` and `checked_end`, with adversarial tests for overlapping areas, address
  overflow, reversed/empty ranges and unaccounted boot-owned ranges, plus a pinning test
  that representative SeaBIOS/QEMU and MacBook2,1-style E820 tables account for the real
  GRUB placements (kernel image, MBI, installer modules). `cargo test -p mbi` passes
  (21 unit tests + 11 parser tests).
- Verified in this slice: `cargo test -p mbi`, plus a direct
  `cargo clippy -p kernel --release --target x86_64-unknown-none -- -D warnings` and
  `cargo build -p kernel --release --target x86_64-unknown-none` with the repository
  RUSTFLAGS (x86-64 baseline, static relocations, serial curve25519 backend).
- **Cross-model review (GLM-5.3-Flash reviewing the MiniMax-authored slice):** the slice's
  core claims hold; the review fixed one broken gate (`FramebufferKind::Unparsable` was
  never constructed → dead-code lint failed clippy `-D warnings`; now annotated as the
  fail-closed arm for future loader adapters), hardened `PhysRange::len` against a reversed
  range with `saturating_sub`, and corrected two comments that misstated the pre-slice
  framebuffer behavior. One documented behavior change is intentional and contract-mandated:
  a *parsed* framebuffer tag with an unknown type byte now keeps the RAM text path and
  prints `VGA_OK` (the old `sync_vga` disabled VGA for that case); an *unparsable* tag
  still disables VGA and prints no marker — the distinction is pinned by
  `unknown_framebuffer_type_still_has_a_parsed_tag` in `mbi`. The review also verified, from
  GRUB 2.12's actual sources, that the new coverage rule cannot refuse a legitimate
  MacBook2,1 boot (GRUB writes the mmap/boot-loader-name/module tags unconditionally on the
  i386-pc path, copies every non-zero-length E820 entry, and allocates the kernel image,
  modules and MBI only from memory it knows is available), so the strictness stays.
- **Runtime gates still open (not run in this slice):** `cargo xtask check`,
  `cargo xtask smoke`, `cargo xtask smoke-install` and `cargo xtask smoke-user` must show
  the marker chains unchanged (`BOOT_OK → … → MEM_OK → ALLOC_OK → … → FB_OK`), prove that
  the additional module reservations do not starve the 16 MiB heap carve, and prove that
  the installed-system boot (no modules at all) still reaches `SHELL_OK`. The `wm`,
  `production`, `desktop` and `shell` lanes must keep their current gating.
- **Still outside this slice:** the x86-64 architecture boundary (entry, paging,
  exceptions, context, syscall assembly) and the firmware-discovery pointers remain
  PORT-1 work; no PORT-2 mapping/DMA contract, no UEFI, q35 or AArch64 was started.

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

## Userland and GUI track (UAL)

This track runs alongside the portability milestones and owns the path from today's
text-mode ring-3 world to a real GUI application. The sequencing below reflects measured
constraints, not aspirations: the ring-3 memory budget and the `userptr` envelope model are
the binding constraints, not the syscall count. Per the hardware facts in `docs/wm.md`
(GMA950 is GL 2.1 with no Vulkan; upstream `wgpu` requires GL 3.3+), **upstream GPUI cannot
run on the GMA950** — the target is a GPUI-*shaped* API over the native compositor, which
is kept and extended, never replaced.

| # | Milestone | State | Acceptance gate |
|---|---|---|---|
| UAL-0 | **ABI truth**: mirror syscalls 22–27 into `userlib` (currently duplicated privately in `user/git`), resolve the `EAGAIN` `-16` vs `-11` divergence without changing any caller's meaning, and list every live syscall in `docs/syscall-abi.md` | implemented — `user/git` now uses the `userlib` mirror, the `-16`/`-11` divergence is resolved by naming (`EBUSY` vs `EAGAIN`, the `-16` value frozen), and `docs/syscall-abi.md` is rewritten against the live dispatch code (now **40** numbers, `0..=39`, after UAL-4b's `gfx_surface_*` 33–36 and UAL-5's B2 `gfx_window_*` 37–39); the gates are green on the current tree (`cargo xtask check`, `smoke-user`, `smoke-git` all exit 0); **the three-way representation is now machine-guarded** (`73c0c19`): `xtask/src/abi.rs` fails closed when the kernel dispatch, the `userlib` mirror and the docs table disagree on any number or name. The guard was hardened twice after review findings (`ad137e3`): it now sees a declaration through a block comment or a same-line attribute, and it compares the prose summary's stated **minimum** against the table's smallest number. **Cross-model review landed (MiniMax-M3.1-Flash): PASS-WITH-FIXES** — no F1; the remediation did close the operator's two holes and the reviewer's 39-case battery confirmed it (raw strings, char literals vs lifetimes, nested `]` inside attribute strings, multi-line block comments, non-canonical forms, the additive simulations and the regression proofs all behave correctly, and every refusal is a **panic**, never a warning). The position F2 was **fixed** (`7031802`) and the operator's replay **accepted the closure**: the guard now finds the `const` token on both sides of the line and uses the `NR_` + `:` discriminator, so a *use* such as `&raw const NR_READ` stays ignored while the declaration is seen. **Cross-model review round 2 landed (GLM-5.3-Flash): PASS-WITH-FIXES, no F1** — 66 independent attack cases; the position hole is closed and there are **zero false positives** on the real tree (37 canonical kernel declarations + 37 `userlib` ones). **Three latent fail-open shapes were found**, each independently reproduced by the operator on a fresh build of `HEAD`: a declaration whose **name and colon are split across lines** (`pub const NR_FOO` ⏎ `: u64 = 37;`) is invisible; a **homoglyph** `NR_` name (Cyrillic `О`) is invisible; and the title's range check **silently disappears** on a spelling variant (`numbers: 0–36` → exit 0). They were **not live today**, but they were **mandatory before the `std` port adds nineteen numbers** — stage **A6** **landed** (`4cad03a`, author Kimi K3.1 Pro; `xtask/src/abi.rs` only): **F2-a** a name/colon-split declaration now enters a dedicated lookahead state (the canonical continuation is accepted as a declaration; a malformed or absent continuation **panics**; the trailing-`const` behaviour is unchanged and the cross-line context is tracked so a split `&raw` / `const NR_READ` / `;` — a raw-pointer qualifier, i.e. a *use* — is still not a declaration head); **F2-b** the identifier scanner walks `char_indices` and accepts non-ASCII identifier characters on UTF-8 boundaries, so a homoglyph or combining-mark name reaches the ASCII-only canonical parser and **panics**, while a Unicode suffix (`consté`) no longer bounds a standalone `const`; **F3** once the title contains `numbers`, an unparseable range **panics** instead of returning `None`. The author's 29/29 empirical cases matched (7 fail-closed cases at 101, 22 legitimate shapes at 0), and the host gates are green (`cargo xtask check`, `cargo test -p xtask`, both clippy runs, `fmt --check`). **The cross-review by GLM-5.3-Flash landed: PASS** — no F1, no F2. The reviewer re-established the parent's baseline (each of the three shapes is **green on the parent**, so the latency was real), proved each closure **red (101) for the intended reason** (the name/colon split panics in the canonical join at `abi.rs:532`; the homoglyph reaches the ASCII-only canonical parser and panics at `abi.rs:537`; an unparseable title range panics at `abi.rs:675`), ran a ~60-shape false-positive battery with **zero false positives**, confirmed the guard **fails closed** when an input is missing (doc / userland / userlib missing or empty → 101 each), and confirmed that the **legitimate growth to 37** passes — the exact scenario the next slice performs. **A6 is verified.** Three residual observations, none blocking: **R1** §10's live `Numbers` row is still unguarded and goes stale when the 19-number slice lands (**B2 must update it**); **R2** `repo_root()` is compile-time anchored (not fail-open — cargo always rebuilds); **R3** `static NR_*` and non-`NR_`-prefixed names are invisible by contract | `cargo xtask check` + `smoke-user` + `smoke-git` green; the guard's three tests are part of `cargo xtask check`; the live surface is now 40 numbers, `0..=39` (UAL-4b's `gfx_surface_*` 33–36 and UAL-5's B2's `gfx_window_*` 37–39), and every future number must land in all three representations in the same change; **A6's three latent shapes are closed and green**; **A6 is verified** (GLM-5.3-Flash, PASS) (`docs/agent-briefs/13-abi-guard-cross-review.md`, `docs/agent-briefs/16-abi-guard-latent-shapes.md`) |
| UAL-1 | **ALLOC_P0 runtime**: kernel anonymous user mappings (syscalls 31/32) + host-tested `mmpolicy` + the `user/stdhello` ring-3 proof, staged and executed by a dedicated lane | implemented and machine-verified (cross-reviewed now): kernel mappings + host-tested policy (43 tests + 1 doc-test in the current tree; 37 + 1 as the review recorded it on the reviewed tree); the ring-3 lane is green (`stdhello-test`, two identical boots, `ALLOC_P0_OK probes=17 errno=exact`) and `cargo xtask smoke` is green at 27/27 markers | the new lane passes twice; `cargo xtask smoke` unchanged; `mmpolicy` in the `check` clippy/test lists |
| UAL-2 | **Allocator teardown**: free mmap frames/tables when a process exits (today they are outside every inventory and leak monotonically), reset `ProcessMm` on slot reset, and derive the allocation window from PCB bounds rather than the mutable `userptr` global | implemented and machine-verified (cross-reviewed now) — PASS-WITH-FIXES, no F1 blocker, no F2 major defect, and three F3 findings: two OPEN and deliberate (pre-existing debt outside the slice) and one CLOSED by UAL-4a (see "UAL-2 — allocator teardown: implementation state and cross-model review" below); `smoke-user` and `smoke-git` are green on the current tree | `smoke-user` + `smoke-git` green; frame accounting asserted in the lane |
| UAL-3 | **Real `std` groundwork**: pinned nightly + `rust-src`, custom target, `build-std=core,alloc` proven, the exact `build-std=std` failure recorded as the PAL work list | toolchain done (`nightly-2026-11-20`, ELF + ISA scan verified, 11 recorded `std` errors); the port plan is written and independently anchor-checked (`docs/std-port-plan.md`: the 11 errors verbatim, the PAL inventory, 19 **proposed** syscall numbers 37–55 in the plan's table (renumbered after UAL-4b landed the live 33–36; moved to **40–58** when UAL-5's B2 took 37–39, in B2's commit, and then to **42–60** when UAL-6 took 40–41 — both moves are recorded, and the **+2** is settled by decision **D-15**, which publishes one canonical table for the whole reserved block **40–60**), the memory budget, the S0–S4 stages, ranked risks with falsifiers); the binding constraint is now **measured**: the current core-only ring-3 ELF charges 5 loader pages + 4 stack pages of the 64-page budget, while a trivial host `std` program maps 76 pages of text+data — the loader charge alone crosses the cap; **S0 shipped** (`c794430`): a reproducible patched-`rust-src` substrate, the `target_has_threads` probe resolved (`"singlethread": true`, not `max-threads`), and the diagnostics changed 11 → 4 with no new diagnostic. **Cross-model review landed (MiniMax-M3.1-Flash): PASS-WITH-FIXES** — the substrate is real, reproducible, idempotent and fail-closed, and the 11 → 4 result was independently reproduced (2×2: 11 / 8 / 7 / 4); one **F2** (the committed README and plan contradicted the committed target JSON) and five F3 were found — **all six are now closed**: the F2 in `3724277` (README field table + plan §5.4 resolved + R6 marked resolved + R5's gate recorded in the UAL-8 row), and the five F3 with the hardened scripts (the repository-root guard now runs **before** any `rm -rf`, so a failure can never destroy a pre-seeded tree; the cargo commit is pinned next to the rustc one, because the source-selection contract is cargo's; the physical destination is asserted inside the physical repository, closing the intermediate-symlink hole; the probe anchors on the JSON's opening brace instead of a renameable key and fails closed if a variant differs by more than its own field, and now also asserts the whole cfg set minus `target_has_threads` is unchanged; `PATCHING.md` records upstream's broader `singlethread` caveat together with this toolchain's measurement that the optimisation half does not materialise). The `std` build still reports exactly **4** diagnostics and no new one (exit 101), the preparer is still idempotent (identical tree hash on two consecutive runs), and all three failure modes were reproduced and closed (non-git scratch: the marker survives; symlinked `target`: refused; post-copy failure: no leftover tree). **The A2 fixes' cross-review landed (GLM-5.3-Flash — Kimi was degraded twice, and a failed Kimi attempt is retried, never silently replaced by an unreviewed change): PASS-WITH-FIXES, no F1 and no F2.** The reviewer independently reproduced every claim — the preparer's idempotence (identical aggregate content hash over two runs), the exactly-4 diagnostics, the cargo pin enforced *before* any copy, the opening-brace anchor failing closed on a BOM'd JSON, the repo-root guard preceding the `rm -rf` (a pre-seeded marker survives a refusal) — and **verified the `singlethread` codegen claim as written**: an atomic probe compiled against both target variants is **byte-identical** (10 instructions, 3 `lock` prefixes in both). Four **F3** remain: the **probe** (not just the preparer) still deletes external content through an intermediate symlink, so the physical-destination fix is only *partially* closed; the preparer's `mkdir -p` runs *before* the physical check, so a refusal still creates a directory outside the repository (the "untouched" claim is overstated); the plan quoted a sentence the F2 fix had deleted, citing a now-wrong line; and a stale line-number citation to the UAL-8 roadmap row (added by the very commit that wrote it). The two documentation findings are **closed by the operator** — the citations now name the *row* instead of the line, because the roadmap grows; the two script findings **landed in `18bbaf9`** (author Kimi K3.1 Pro): the *probe* now resolves the physical destination and refuses **before** its `rm -rf`, and the preparer resolves the nearest existing ancestor and asserts it is inside the physical repository **before** its `mkdir -p` — the operator reproduced both (the reviewer's deep canary survives; the external directory stays **completely empty**; three legitimate invocations — a path with a space, a relative invocation from another cwd, and a symlinked repo path — still exit 0). The **GLM-5.3-Flash re-review landed: PASS** — no F1, no F2; **A2 is verified**. Also recorded: the probe hard-fails once S2 removes `singlethread` (deliberate, fail-loud, by design). **The S1 ladder is moving** — **D2 landed** (`60c175b`, author Kimi K3.1 Pro): the upstream `sys/io/error/reemplazo` backend (the `target_os = "reemplazo"` arm plus the four-function surface `errno` / `is_interrupted` / `decode_error_kind` / `format_error`, with the repository's live errno ABI as the table), and the gate is the **diagnostic count**: **4 → 1**, with the sole survivor the TLS-key import. The operator reproduced it from the repository's own script and the repository's own patch in an isolated copy (the preparer exits **0**, the build exits **101** with exactly **one** primary diagnostic). **D2's cross-review landed (GLM-5.3-Flash): PASS** — no F1, no F2: both diagnostic lists reproduced verbatim, the four-function surface matches upstream's `unix.rs` (and the unix-cfg'd errno re-exports provably cannot activate on this target — `rustc --print cfg` shows no `target_family` at all), the errno table is exactly the kernel's seven, the preparer's five refusal reproductions and its idempotence hold, and the installed toolchain is never modified; **D2 is verified**. Four documentation-precision F3: the stale `PATCHING.md` (now fixed by the **series** table in D3's commit), the commit's hash prefixes are not reproducible as documented, the "any failure removes the whole generated tree" claim is scoped to the patch stage, and the cited evidence logs live under gitignored `target/`; one recommendation — the errno→`ErrorKind`/message table has **no committed machine-checkable test** yet (it should be committed in a later slice). **D3 landed** (`998249c`, author Kimi K3.1 Pro): the upstream `sys/thread_local/key/reemplazo` backend — 256 bounded, never-reclaimed slots, an atomic claim counter, the slot-and-generation pair re-checked on every access, the 257th claim aborting loudly, and the sentinel values `1`/`2` stored and returned verbatim so upstream's sentinel protocol survives; no allocator, no syscall. Its gate is **1 → 2** — the cascade lifting: exactly the two `fill_bytes` E0425s, the exit code stays **101**, and a green build with only D3 would mean the measurement is wrong. **The operator reproduced it from the repository's own script and patch**: preparer **0**, build **101**, exactly **2** primary diagnostics, **0** warnings, the TLS `E0432` gone; the host gates are green; **its cross-review landed (GLM-5.3-Flash): PASS** — no F1, no F2; **D3 is verified** (both ends of the ladder reproduced, so the cascade interpretation is *proven*; the dispatch arm's reachability, the four-name API surface, the sentinel protocol as a static property, the loud 257th-key abort and the lint envelope all verified; three F3). **D3b landed** (`7a5628d`, author Kimi K3.1 Pro; six files): the upstream `sys/random/reemplazo` backend — `fill_bytes` **panics** (no entropy source yet; `panic-strategy = "abort"`) and `hashmap_random_keys` derives from a stack address plus an `AtomicU64` counter, with no allocation and no syscall. The gate is **2 → 0** with the build **exiting 0**, and the strongest gate is linking a real `std`-linked binary with **no** SSE4+/AVX (the operator reproduced the whole gate: preparer **0**, patched-`std` build **0** with **0** diagnostics and **0** warnings, example link **0**, 46,232 bytes, three `PT_LOAD`s = **8** pages, and the ISA scan **0**). The artifact is **not** bit-reproducible across build roots (three roots → three hashes; the code section is byte-identical and only a 26-character crate-disambiguator string differs), so **D1 must size from the page-rounded extents, never from a hash**. **Its cross-review landed (GLM-5.3-Flash): PASS-WITH-FIXES** — no F1; the 2 → 0 gate, the dispatch reachability, the load-bearing exclusion hunk and the real link were all reproduced. **One F2 — the proof instrument:** `user/stdpal/scan_isa.py` lacks the repository's `FORBIDDEN_OTHER` set and **passes an empty disassembly**. The reviewer also reported 9 `tzcnt` and predicted silent wrong results on the Merom; **the operator's byte-level measurement refutes the harm claim** — the bytes are `F3 0F BC` = LLVM's deliberate **`rep bsf`** (the pinned `llc` emits `movl $32, %eax; rep bsfl` without BMI and `tzcntl` with BMI), which is **v1-legal** and executes as BSF on the Merom, and **every one of the 9 sites is guarded by a zero-check branch** that jumps over the instruction. The instrument gap is real; the fix (the forbidden set, the empty guard, the alias policy under a mandatory target-feature gate, a stdlib-`unittest` fixture suite) **landed** (`f117668`) and its **cross-review landed (GLM-5.3-Flash): PASS — no F1, no F2; "the F2 is genuinely closed"**. The reviewer re-verified the `FORBIDDEN_OTHER` copy **programmatically** (Rust 49 = Python 49, empty diff both ways, the parity test mutation-verified), reproduced the old instrument's false PASS rather than inferring it (the accounting is exact: 4928 − 22 = 4906, the 22 being the standalone-`lock` lines), re-derived the target cfg with the pinned nightly (**exactly** `fxsr`/`sse`/`sse2`/`x87`; the `haswell` cfg prints 15 features → 11 forbidden), and ran **nine** crafted-cfg attacks that all fail closed (CRLF correctly accepted). The operator independently verified the same two-argument scan on the real artifact (`ISA_SCAN_OK instructions=4906 unique_mnemonics=86 … rep_bsf_bsr_aliases=9 forbidden_target_features=0 cfg_target_features=4`) and all **five** negative controls (a `bmi1` cfg, an empty disassembly, a real `vpxord`, the one-argument CLI, a non-x86-64 cfg). **D3b is verified**; four **F3** follow-ups remain. Then **D1** (the page-cap raise, sized from the measured 8-page `std`-linked ELF) and **D4** (the mapping-backed allocator) — the effective order is **D2 → D3 → D3b → D1 → D4**, because D1's numbers must be measured from the real ELF, and the real ELF only exists once the library compiles **and links**. **D4's packet is written** (`docs/agent-briefs/28-std-d4-mapping-allocator.md`, author MiniMax-M3.1-Flash) and **cross-reviewed** (GLM-5.3-Flash, **PASS-WITH-FIXES — no F1, two F2, six F3**): the design holds (the fail-closed chain kernel errno → PAL null → `AllocError` → abort is real, the `align > 4096` refusal is explicitly legal per `GlobalAlloc`'s contract, and every accounting number recomputes correctly — 64/64/16/1 MiB caps, 12 loader+stack pages, 12 of the 16 VMA slots, 256 alloc/free cycles before the window bites), and all **three** of the packet's load-bearing corrections were **verified against the tree and upstream** (`mem_map_aligned` is **49**, not 46; "over-allocate and trim" is **not implementable** because a partial `munmap` is `EINVAL` and an over-allocated mapping's base is not uniquely recoverable from `(ptr, layout)`; and the **cumulative** 1 MiB `MAX_WINDOW_SPAN` high-water mark is real and the earlier plan omitted it). **F2-1**: the §5.4 harness was **unimplementable as written** — it must execute the exact generated `reemplazo.rs` against a fake kernel, but the syscall guidance modelled the trap on `userlib`'s hard-coded `asm!("int 0x80")`, which on the macOS host is a crash, not the fake kernel; the fix is a **named, cfg-gated syscall seam** inside the PAL (the `std` build compiles the raw-asm arm only, the harness binds the fake through the seam, `--check-cfg` so `-D warnings` survives). **F2-2**: an internal **contradiction on the length convention** — the acceptance criterion demanded an exact-size mapping while §4.3/§6.1 assumed the page-rounded shape, and under exact-size the packet's own R2 in-place `realloc` fast path is **unsound** (a legal `Vec::shrink_to_fit` then `dealloc`s with a `requested_len` the kernel never recorded → `EINVAL` → fatal abort); the fix pins the **rounded** convention and states that R2 is sound only under it. Six **F3** (the premature "36-marker" `smoke-user` count — the lane is **35** today; a handful of ±4-line anchor drifts whose *claims* are all correct; the missing correction for the earlier plan's superseded "use a free list" advice; the packet's own author unrecorded; the abort mechanism unspecified as **non-unwinding** (upstream's `__rust_alloc_error_handler`), which matters because the host harness runs with unwinding; and one missing harness mutation, `realloc` with `new_size == 0`). The fixes are in flight. **The syscall block is settled by D-15** (`docs/agent-briefs/91-decisions-ledger.md`): one reserved block, **40–60**, with a single canonical table — UAL-6 takes **40**/`41`, and the `std` plan's proposed block shifts **+2** (40–58 → 42–60), which leaves `random_bytes` at **45** and `mem_map_aligned` at **51**; the **live** numbers `0..=39` do not move, and the renumbering is deferred to one operator pass because the files carrying the stale references were being edited concurrently | `std::sys::pal::reemplazo` modules land one by one, each with a ring-3 acceptance test; S1 must first raise the page caps, replace the compile-only allocator with a mapping-backed one, land `sys/io/error/reemplazo`, and resolve the TLS-key diagnostic that survives `singlethread`; the A2 fixes need a **re-review** by a model that did not author them (Kimi authored N1/N2; GLM-5.3-Flash is reviewing) |
| UAL-4 | **VMA list + shared surface**: replace the two-envelope `userptr` model with a real VMA list; `gfx_surface_create/map/read/unmap` so ring-3 can write pixels the kernel compositor samples | UAL-4a shipped (`64b15f3`) and is cross-reviewed (GLM-5.3-Flash, PASS, no F1/F2). UAL-4b shipped (`bf6e7a3`): the four-number ABI (33–36), the kernel-owned frames with a ring-3 write-through view, sampling by physical address through the 4 GiB identity map, independent surface budgets (2 surfaces / 1024 pages per process, 4 / 4096 globally), a no-reuse surface VA band, and teardown/prune ownership are in place. **Operator-verified on that tree**: `cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask` and `cargo fmt --all -- --check` all exit 0; `smoke-user` exit 0 with the 35-marker chain and `USER_SURFACE_OK` between `USER_EDITOR_OK` and `USER_NET_OK`; and the whole operator-owned regression matrix green — `desktoptest`, `smoke`, `smoke-git`, `stdhello-test`, `wmtest`, `smoke-production`, `smoke-ssh`, `smoke-install`, all exit 0, no leftover container. Authored by Kimi K3.1 Pro. **Cross-model review landed (GLM-5.3-Flash): PASS-WITH-FIXES — no F1 blocker, no F2 major defect, two F3 findings** (the `Exited`-publication invariant was false as written, and the surface handle's sign/generation wrap), both under remediation in `docs/agent-briefs/10-ual4b-f3-remediation.md`. **The remediation landed** (`c5aa00b` + `4f0ac0e`): the single `publish_exited` helper, the handle ABI in `mmpolicy`, the host-side `xtask/src/exit_guard.rs`, the handle-ABI tests and the §4 prose note; the follow-up commit rewrote the guard to key on the **value** (`State::Exited`) instead of the assignment spelling — it classifies every mention as a variant declaration / qualified / aliased / bare, exempts the read-only shapes, requires exactly one publication inside `publish_exited` as a plain `.state` assignment with the drain before it, and widens the walk to **`kernel/src`** with a fail-closed `enum State` lookup. The operator's gates are **green on the committed state**: `cargo xtask check` exit 0 in an isolated copy, `cargo test -p mmpolicy` 63+1, `cargo test -p xtask` 46+8, both clippy runs and `fmt --check` exit 0, and **`smoke-user` exit 0 with 35/35 markers** and no leftover container. The **MiniMax-M3.1-Flash re-review landed (PASS-WITH-FIXES, no F1)**: the two targeted F2 are closed and independently reproduced, but **two new F2 are open** — one of them a **regression** (a publication in a match arm's **expression body** is invisible to the value-keyed detector, while the old spelling-keyed one caught it; and the value routed through a helper in a match-arm body is invisible too) — plus five F3. **Round 3 landed** (`9bcf88e`, author **MiniMax-M3.1-Flash**, one file: `xtask/src/exit_guard.rs`): the match-arm **pattern regions** replace the forward `=>` hunt (so a publication in an arm's expression body, or routed through a helper call in an arm body, is a candidate again — the regression is closed), the `=` rule excludes a comparison-after (the assigned-comparison false positive the author caught in its own battery), the compound-assignment exemption is deleted, the `matches!` exemption is bounded (a malformed macro grants no read region and cannot swallow the file), and the stale test name is fixed; **F3-4 stays an accepted limitation**. The author's empirical proof: mutations 1 and 2 are **red for the guard (101) while the kernel still compiles (0)**. The **operator's gates are green** (`cargo test -p xtask --bin xtask` 0 with 55, `cargo test -p xtask` 0 with 55 + 8, both clippy runs, `fmt --check`, `git diff --check`). **The re-review by GLM-5.3-Flash landed: PASS** — no F1, no F2. An **80-probe battery** run identically against the parent and the child proves the child's detection set is a strict **superset** (12 extra shapes caught — among them a **bonus finding in the parent**: a publication inside a `matches!` scrutinee, which is *valid* Rust and which the parent's own `matches!` exemption was hiding). Every refusal path is an `Err` or a `panic!` — **none is a silent skip**; the file is safe Rust, and all 17 panic sites sit on refusal paths. Five non-blocking **F3** (a block-expression scrutinee, a `match!`-named macro, a turbofish comma, two refusals without a line number, and F3-4's substring assertion, left open as declared). **A1 is verified** | `USER_SURFACE_OK` in `smoke-user` is green and the desktop/installer regressions are green; the two F3 remediations have **landed**, are green, and have been **cross-reviewed (GLM-5.3-Flash, PASS)** — the slice may be called verified; UAL-5 remains |
| UAL-5 | **Ring-3 window over the native compositor**: a `Client::User(surface)` variant alongside the existing kernel clients; the compositor copies from the shared surface | in progress — **B1, B2, B2b, B2c and B3 landed** (B4 pending) — the merged blueprint landed (`docs/agent-briefs/12-ual5-window.md`, with the operator's six decisions) and **all four execution packets are written**: **B1** (`15-ual5-b1-window-machinery.md` — pure kernel work, no ABI change: `Client::User`, the `UserBlit` pixel-source seam, the compositor singleton, the arithmetic in `mmpolicy`; the proof is a **kernel-owned static pattern** installed through a test resolver and **removed before** the two seeded clients, so the `wmtest` scene stays **byte-identical**), **B2** (`17-ual5-b2-window-syscalls.md` — the **only** ABI change: syscalls **37–39**, the window service, the registry resolver, the `userlib` mirror, `docs/syscall-abi.md` and the `std` plan's renumber in one commit), **B3** (`18-ual5-b3-ring3-proof.md` — the ring-3 proof; `smoke-user` → 36 markers) and **B4** (`19-ual5-b4-pixel-assertions.md` — the `desktoptest` PPM assertions). **B1 landed** (`b94ed09`, author Kimi K3.1 Pro; six files: `kernel/src/gfx/{compositor,mod,surface,wm}.rs`, `mmpolicy/src/lib.rs`, `mmpolicy/tests/policy.rs`) — `Client::User(UserSurface)`, the `UserBlit` seam, the compositor singleton, `add_user_window` / `remove_user_window` / `present`, and the `mmpolicy` arithmetic; `xtask/src/wmtest.rs` is **unchanged** and **all nine PPM frames are byte-identical** to the committed baseline (SHA-256 unchanged), so the scene did not move by a pixel; the operator's gates are green (`wmtest` exit 0, `mmpolicy` 68 + 1, `xtask` 55 + 8, both clippy runs, `fmt --check`). **B1's cross-review landed (MiniMax-M3.1-Flash): PASS-WITH-FIXES — no F1, one F2, ten F3.** The F2 was a **soundness** hole: `compositor_mut()` was a **safe** `pub fn` returning `Option<&'static mut Compositor>`, so **two safe calls** created two aliasing `&mut` with **zero** diagnostics (Miri: *"attempting a read access … that tag does not exist in the borrow stack"*). The defect was in the **blueprint**, which said *"state this in the code comments at the accessor"* — a comment is not a contract the compiler checks. **The fix landed** (`612a9d0`, author Kimi K3.1 Pro): the accessor is now the **scoped closure** `with_compositor<R>(f: impl FnOnce(&mut Compositor) -> R) -> Option<R>` — the aliasing is *unrepresentable*, not merely forbidden — plus a dynamic `CompositorBorrow` guard that rejects re-entrant acquisition, and the three cheap F3s close with it (`clear_user_blit`, the `is_none()` assert before the `ptr::write`, and `UserProofWindow`'s exception-safe removal). The repository's **first Miri lane** landed with it (`tools/compositor-miri/` + `tools/run-compositor-miri.sh`). The operator's gates are green (the runner **0**, `xtask check` **0**, `mmpolicy` 68 + 1, `xtask` 59 + 8, both clippy runs, `fmt --check`) and the three exclusive lanes are green (**`wmtest` 0**, **`smoke-user` 0** with 35 markers, **`desktoptest` 0**, **0** leftover containers) with all **nine** PPM frames byte-identical. **The cross-review of the fix is in flight. B2 landed** (`c0d99c0`, author Kimi K3.1 Pro) — syscalls **37–39**, the window service, the registry resolver, the `userlib` mirror, `docs/syscall-abi.md` (all three representations, §10's live `Numbers` row included) and the `std` plan's renumber in **one** commit; the live ABI is **40 numbers, `0..=39`**; the operator's gates are green (`xtask check` **0**, `mmpolicy` 68 + 1, `xtask` 59 + 8, `abi::` 17/17, three clippy runs, `fmt --check`) and the lanes are green (**`wmtest` 0**, **`smoke-user` 0** with 35 markers, **`desktoptest` 0**) with all **nine** PPM frames byte-identical; **its cross-review landed (MiniMax-M3.1-Flash): PASS-WITH-FIXES — no F1, two F2.** The reviewer confirmed the ABI truth (the numbers agree across kernel, `userlib` and the docs table; the guard is green at 17/17), the `+3` renumber's exactness, the hostile-input refusal matrix, the `IF=0` concurrency argument on the real mechanism (the `int 0x80` gate is an *interrupt* gate, so the CPU clears IF on entry), the fail-closed hardware discipline (the back buffer is scratch; a refusal leaves the framebuffer untouched) and the absence of any panic path. **F2-1**: `docs/userland.md` still stated the pre-B2 ABI (*37 numbers, `0..=36`*) — a **fourth** representation the guard does not read; the operator fixed it to *40 numbers, `0..=39`*. **F2-2**: the slice's three new kernel unit tests **can never execute** — the kernel crate is `no_std` and only ever cross-**built**, never cross-**tested**, so the canonicalisation and layout rules were unproven by the repo's own machinery; the fix moves the two pure validators into `mmpolicy`, where `cargo test -p mmpolicy` **is** in the gate, and is **in flight**. Six **F3** (the window id taken as a `u64` although the ABI types it `i64`; the window path collapsing `EPERM` to `EINVAL`; a short framebuffer write making `destroy` report `EINVAL` *after* the window was destroyed; a `try_from` that can never fail; the slice's zero runtime reachability; and the `compositor_mut()` dependency closed upstream by `612a9d0`). **The declared gap is closed — B2b landed** (`2ad9807`, author Kimi K3.1 Pro; two files: `kernel/src/userland/load.rs` +48, `xtask/src/main.rs` +1): **one** install in `load::boot_proof()` **after** the module check and **before** the ELF load, reached by all three ring-3 entry points (desktop, demo, plain-with-module) — so the plain 27-marker `smoke` lane never attempts it and the `wm` lane (which returns to `shell::run_bare` with `launch_user = false`) is untouched. It is **idempotent** (`with_compositor(|_| ()).is_some()` is the test; the "already installed" path is silent and never re-attempts the one-shot back buffer), **loud** (one serial line on a successful install and one on an ordinary refusal, reported after `ELF_OK` and before the spawn, and also on the ELF-error path, so a refusal can never become silent), **non-fatal** for an ordinary refusal (no framebuffer / unsupported geometry / unsupported format / surface mismatch leaves the machine booting and the window syscalls keep answering `ENOSYS`) and **fatal** for an inconsistent one (`BackBufferUnavailable` while no compositor is installed → `FATAL:` + halt). The `smoke-user` lane's expectation list gains **one non-marker string**, between `ELF_OK` and `USER_RUN_OK`; the **35-marker chain does not grow**. The operator's four lanes are green (**`smoke-user` 0** with the 35 markers unchanged and the new line in the asserted position, **`wmtest` 0** with all **nine** PPM frames byte-identical, **`desktoptest` 0**, **`smoke` 0** with **no** install line), **0** leftover containers; **its cross-review landed (MiniMax-M3.1-Flash): PASS-WITH-FIXES — no F1, one F2.** The install itself holds (one seam, the ordering after the module check and before the ELF load, the idempotence, the loud reporting and the non-fatal/fatal split), but on the ring-3 path the **text mirror stays enabled**, so the console and the compositor are two **unarbitrated writers** of the same panel: `gfx_window_present` → `flush_full` replaces the whole panel (discarding the mirrored console) and `NR_VGA_FLUSH` → `fb::cell` stamps a glyph **over** the presented window. Latent at `2ad9807` and **live in B3**, whose first present would land it silently (B3 asserts return codes, not pixels). The operator's decision: the **spatial partition** — the console owns the top **text band** (`rows * 8 * scale` pixel rows; 400 of 800 at 1280×800, 200 of 768 at 1024×768) and the compositor owns the rows below; the rule lives in `mmpolicy` (host-testable), `fb` exposes the band and a band-limited clear, `vga::clear_screen` stops wiping the compositor's area, `flush_full` writes only the compositor's rows (the `wm` lane keeps the whole screen, so its nine PPM frames stay byte-identical), and `gfx_window_create` **refuses** a window that intersects the band with `EINVAL`. The fix is in flight. **B2b's F2 closed** (`80c5fde`, author Kimi K3.1 Pro; six files: `mmpolicy/src/lib.rs`, `mmpolicy/tests/policy.rs`, `kernel/src/fb.rs`, `kernel/src/vga.rs`, `kernel/src/gfx/compositor.rs`, `kernel/src/userland/gfx_window.rs`) — the **spatial partition** landed: the mirrored console owns the half-open band `0..console_rows*8*scale` (400 of 800 rows at 1280×800, 200 at 1024×768), the compositor owns every row below it, `vga::clear_screen` clears only the band, `flush_full` writes only the compositor's rows, and `gfx_window_create` **refuses** an intersecting frame with `EINVAL` and the non-marker line `gfx: window intersects the console band`. The band math and the fail-closed predicate live in `mmpolicy` (`text_scale`, `console_band_rows`, `client_frame_avoids_console_band`), so they are host-testable; a frame whose top is exactly `band_rows` is adjacent and safe, one at `band_rows-1` still intersects, and an **uncomputable** band fails closed. The `wm` lane disables the mirror, so its band is `None` and `flush_full` still starts at row 0 — `wm.rs` and `gfx/mod.rs` have **empty diffs** and the nine PPM frames stay byte-identical. The author's 13-mutation sweep had no survivors (both overflow clauses in their wrapping **and** saturating forms, the half-open boundaries, the negative-origin guard, the `None` fail-open arm, the scale floor/cap/min and the screen-height clamp); the operator's gates are green (`mmpolicy` **78 + 1**, `xtask check` **0**, the kernel release clippy **0**, `fmt --check` **0**, `diff --check` **0**) and the lanes are green (**`smoke-user` 0** with **36** markers, **`wmtest` 0** with all **nine** PPM frames byte-identical, **`desktoptest` 0**, **`smoke` 0** with **no** install line), **0** leftover containers. **B2c's cross-review landed (GLM-5.3-Flash): PASS — no F1, no F2; three F3.** The reviewer verified all ten attack points independently: the half-open rule is exactly "the frame's top edge is `>= band_rows`" with the negative-origin guard **before** the cast; `None => false` is genuinely fail-closed, and the `wm` lane's direct `add_user_window` bypass is safe because `disable_mirror()` is the first statement of `boot_proof`; the two overflow multiplications are independent `checked_mul`s, and the reviewer's **own** 17-mutation battery in a scratch worktree killed **17/17** (four of which the author had not listed) with a pristine baseline at 0, each mutation failing its own dedicated assertion; the **mirror-off** case has **zero** observable difference (the plain lane's TUI/editor/AI proofs all run before `enable_mirror`, the panel is black from `fb::init`, and the console's pixel footprint is exactly the band — so the commit message's "narrowing the clear loses no console-owned pixels" claim is **true**); `wm.rs` and `gfx/mod.rs` have **empty** diffs; `fb::clear`'s sole caller is `fb::init` and `clear_band`'s sole caller is `vga::clear_screen`; **every** hardware-pixel writer in the kernel was enumerated (7 sites, 4 functions plus init) and **no third writer exists**; the band refusal happens **before** any compositor mutation and leaves no state; `vga::dims()` is a pure static read with no lock and no call cycle; and the client origin `(x+2, y+24)` is strictly inside the frame. **B2c is verified.** Three **F3** follow-ups: **(F3-1)** in the `wm` mode the WM's final frame persists in the lower 400 rows after the proof exits (the old incidental whole-panel clear used to paper over the missing handoff clear — cosmetic, reachable on real hardware, asserted by no lane; fix: one `fb::clear(0x000000)` at the WM exit, on both the `Ok` and `Err` paths); **(F3-2)** the glyph-scale rule is duplicated between `fb.rs:268` and `mmpolicy::text_scale`, so a future drift would silently break the partition with **no failing test** (the kernel is never host-tested) — fix: a fail-closed kernel-side equivalence check inside `fb::console_band_rows`; **(F3-3)** the band refusal prints one unbounded serial line per attempt from CPL3 — a log-spam vector inconsistent with the other silent `EINVAL` paths; fix: print once per boot via an `AtomicBool` compare-exchange. **B2's residual F2 also closed** (`9fff4e2`, author Kimi K3.1 Pro, **tests only**): three fail-closed clauses of `mmpolicy::checked_surface_info` were unpinned (a neighbouring clause caught each hostile input first, so three one-line mutations left the suite green) — three isolating assertions now turn the suite **red** once per mutation. **B3 landed** (`8cf4ae5`, author Kimi K3.1 Pro; the operator moved the window below the band and added the band-refusal step) — the ten-step ring-3 window proof in `user/net/src/window.rs`: create + map + pattern + physical read-back, create at **(660, 420)** — below the 400-row band — a bounded present (the **lane's** timeout is the hang guard — B3's original `time()`-based `< 100 ms` check was removed because it was structurally incapable of failing), destroy, then the stale id, the zero handle, the **band** refusal at `(8, 8)`, a never-mapped surface, a sub-minimum surface and an unknown id all refused, the original surface's bytes unchanged after every negative path, and `USER_WINDOW_OK` printed. The live-surface budget of **2** is respected at every step (the never-mapped surface is mapped only so its unmap can release the slot, and the small surface is created only after that release). The `smoke-user` chain goes **35 → 36** with `USER_WINDOW_OK` between `USER_SURFACE_OK` and `USER_NET_OK` — insert-only, nothing reordered. The operator's lanes: **`smoke-user` PASS** with **36** markers and `gfx: window intersects the console band` immediately before `USER_WINDOW_OK`; **`wmtest` PASS** with all **nine** PPM frames **byte-identical**; **`desktoptest` PASS**; the plain **`smoke` PASS** with 27 markers and **no** ring-3 compositor line; **0** leftover containers; the host gates green (`mmpolicy` **78 + 1**, `xtask` **0**, `xtask check` **0**, `fmt --check` **0**, `diff --check` **0**). The **foreign-handle `EPERM`** path needs a second process and stays a recorded single-process coverage gap. **The cross-review by MiniMax-M3.1-Flash is in flight.** | `USER_WINDOW_OK` + PPM pixel assertions in `desktoptest` |
| UAL-6 | **Unified ring-3 input**: a kernel-owned event service (the polled keyboard/mouse decoders keep exactly one consumer); `gfx_event_read`/`gfx_wait_event` | not started — the two syscall numbers are **settled** (**40** and **41**) by the reserved block in decision **D-15** (`docs/agent-briefs/91-decisions-ledger.md`), which also ends the collision with the `std` plan's proposed block | `desktoptest` drives a click+key assertion through the queue |
| UAL-7 | **Timers + frame pacing**: `clock_sleep`; the ring-3 loop paces instead of busy-polling | not started — the kernel-side busy-wait is fixed (86.13 % → 19.88 % measured under QEMU), so what remains is the ring-3 pacing half plus a native measurement. The syscall numbers are **settled** by **D-15**: `clock_monotonic` **42**, `clock_realtime` **43**, `clock_sleep` **44** — the **same** numbers the `std` plan proposed, not a second copy | `desktoptest` + a **native** idle-CPU duty cycle measured on the real target (the QEMU residual is emulation overhead, not the native number) |
| UAL-8 | **Threads + TLS**: `thread_create`/`thread_join`/`tls_set`; stop clearing FS/GS for threads that own an FS base — the GPUI prerequisite | not started. The syscall numbers are **settled** by **D-15**: `thread_create` **52**, `thread_join` **53**, `thread_exit` **54**, `tls_set` **55**, `futex_wait` **56**, `futex_wake` **57**. **Gated obligation:** the `std` port's temporary target-spec flag `"singlethread": true` (`user/stdpal/targets/x86_64-reemplazo-user.json:19`) must be **removed in S2**, when the real thread and TLS support lands; it is a diagnostic workaround that cleared four `no_threads` errors, not thread support (`docs/std-port-plan.md` §5.4, R5) | `smoke-git` multi-process regression + a two-thread ring-3 test; the target JSON must no longer set `singlethread` |
| UAL-9 | **Multi-ELF init, argv/envp, fs seek/truncate, clipboard** — the "real application" tier | not started | existing lanes green; new markers in `smoke-user`/`desktoptest` |
| UAL-10 | **GPUI-shaped ring-3 API**: a `no_std` widget toolkit (`user/gpui/`) shaped after upstream GPUI's `Application` / `Window` / `Element` / `Context` / `Entity` surface — **GPUI-shaped, not upstream-compatible** (`docs/wm.md:42-45`, decision **D-1**) — painted into the existing shared surface (33–36) and presented through the existing compositor windows (37–39), over this project's own native compositor | not started — the execution packet is written (`docs/agent-briefs/31-ual10-gpui-shaped-api.md`) and **not one line of code has landed**. The packet settles the seven open questions: **(a)** the API shape — concrete types and signatures (§2); **(b)** the font — a **1024-byte static** transcribed verbatim from `font8x8` and host-guarded against the real crate (§3); **(c)** **retained state with an immediate paint pass** — the whole client surface is repainted on every present, because the compositor has no dirty-rectangle protocol (§4); **(d)** the desktop migration is **staged**, not wholesale (G3 additive → G4 editor → G5 chat and terminal), §8; **(e)** the event source is a **polled `key_read()`** until UAL-6 lands — numbers **40**/**41** by **D-15** — and UAL-6 replaces the **body** of `poll_event`, not its signature (§5); **(f)** **no `std`** — the crate is `no_std` with exactly one dependency (`userlib`) and does **not** wait for D1/D4 (§6); **(g)** a new standalone-workspace crate `user/gpui/` plus the **host-side compile gate the repository does not run today** — that hole is owned by **stage H2** (`docs/agent-briefs/33-ual5-host-gate-ring3-builds.md`), and UAL-10's contribution is the one-line addition of `user/gpui` to H2's pinned ring-3 list (§7.2). **No new syscall**: the live ABI stays **40 numbers `0..=39`** and G1–G5 need none. The packet also records the **audit correction**: the plain `cargo build --manifest-path user/net/Cargo.toml --release --target x86_64-unknown-none` **fails to link** at HEAD (`R_X86_64_32S out of range`) — the gate must carry `RUSTFLAGS="-C target-cpu=x86-64 -C relocation-model=static -C code-model=large"`. **Five PR-sized sub-slices**, each independently reviewable and revertible, each with its own gate; **G1 — the library, its host unit tests and the font guard — is unblocked today and needs no operator lane** | host gates, all exit 0: `cargo xtask check`, `cargo test -p mmpolicy`, `cargo test -p xtask` (which carries the G1 font guard), `cargo fmt --all -- --check`, `cargo fmt --manifest-path user/gpui/Cargo.toml --all -- --check`, `cargo test --manifest-path user/gpui/Cargo.toml`, `cargo clippy --manifest-path user/gpui/Cargo.toml --release --target x86_64-unknown-none -- -D warnings`, and the `RUSTFLAGS`-bearing cross-build of `user/gpui`, `user/net` and `user/desktop` with `CARGO_TARGET_DIR` **outside** the repository. Operator lanes: `cargo xtask smoke-user` grows **36 → 37 markers, insert-only** (`USER_GPUI_OK` between `USER_WINDOW_OK` and `USER_NET_OK`); `cargo xtask desktoptest` gains **four PPM pixel assertions on the screen** — the client origin, the panel fill, and the `G` glyph's background and foreground pixels — with the existing text-cell assertions **unchanged** in G3; `cargo xtask wmtest`'s **nine PPM frames stay byte-identical**; `cargo xtask smoke` stays at **27 markers**. Every slice additionally needs a **cross-model review by a model that did not author it** (AGENTS.md) before it may be called verified |

Ordering rule: UAL-4 must precede UAL-5 (a mapped surface that is not a live VMA of the
process is `EFAULT`), and UAL-2 must precede any workload that maps more than a few pages
(256 KiB live cap, monotone leak). UAL-5's **B4** (the `desktoptest` screendump harness)
must precede UAL-10's **G3**, because a present-based proof is not a pixel proof: B3
asserted return codes and its pixels were never checked. The idle-CPU duty cycle of every
interactive milestone is measured on the real MacBook with `target/measure-idle-cpu.sh`;
the recorded baseline was 86.13 %, caused by the UHCI busy-wait. The USB idle fix has since
landed, and the same measurement on the same profile now reads 19.88 % — see "Idle CPU on
the real target — after the USB idle fix" below for the measured result and its
attribution.

### UAL-2 — allocator teardown: implementation state and cross-model review

**Implementation state (2026-12-02): implemented and machine-verified; cross-model review
verdict PASS-WITH-FIXES — no F1 blocker, no F2 major defect, and three F3 findings: two
remain OPEN and deliberate (pre-existing debt outside the slice) and one is CLOSED by
UAL-4a.** The review ran against the reviewed tree `45ef780`; the anchors below
name both that tree and the current one (`64b15f3`) where a line has moved.

- **Authors and reviewer.** The slice was written by two models: **GLM-5.3-Flash** (the
  allocator, the host-tested `mmpolicy` crate, the PCB-derived allocation window and the
  page-table inventory) and **Kimi K3.1 Pro** (the teardown lifecycle and its drain). The
  review was performed by **MiniMax-M3.1-Flash**, which authored neither part, so the
  cross-model rule in `AGENTS.md` is satisfied. The attribution matches the `223c468` commit
  message, which is the record of truth for it.
- **Verdict.** PASS-WITH-FIXES. No F1 blocker and no F2 major defect was found in the teardown
  drain, the PCB-derived window, or the page-table inventory.
- **The Kill-path question is CONFIRMED.** The review walked "does tearing down a killed
  process corrupt the running one?" and confirmed the answer: `teardown_pid` walks the dying
  process's own `mm.root_phys` and never loads that CR3 into the CPU
  (`kernel/src/userland/mm.rs:692-739` in the current tree); `invlpg`/`invalidate` is issued
  only when the dying CR3 is the one currently loaded
  (`kernel/src/userland/mm.rs:715-728`, `:806`); CR4 carries PAE only — the boot path sets
  `CR4 |= PAE (bit 5)` and nothing else (`kernel/src/entry.S:100-103`) — so there is no PGE
  and no PCIDE, and every context switch writes CR3 unconditionally
  (`kernel/src/userland/sched.rs:293-295`). A stale translation therefore cannot survive into
  the next process.
- **F3 #1 — OPEN, deliberate.** `kernel/src/userland/sched.rs` (`sched::exit` at line 427 in
  the current tree and at line 430 in the reviewed tree `45ef780`, with the
  `mm::teardown_pid` call at line 438 and line 441 respectively): the exit path drains the
  mmap data frames but does **not** release the
  PCB's loader address space (`memory::free_user_page_table` / the PCB frame inventory). This
  is pre-existing documented hito-3 work, outside this slice; the slice does not make it
  worse, and closing it is scheduled separately.
- **F3 #2 — OPEN, deliberate.** `kernel/src/userland/mm.rs:707-723` in the reviewed tree
  `45ef780` (the same block is at `:774-790` in the current tree): a mid-mapping page-table
  walk failure breaks the capture and leaks that mapping's suffix. The leak is bounded by
  `MAX_PAGES_PER_MAPPING` (64 pages) and the code says so; crucially, no freed frame is ever
  re-referenced, because only the captured prefix is freed and a frame that could not be
  walked is left allocated rather than guessed at.
- **F3 #3 — CLOSED in UAL-4a.** In the reviewed tree `45ef780` the file
  `mmpolicy/tests/policy.rs` ended at line 620 and carried the coverage gap — no hostile test
  drove `drain_next` into `Err(Errno::Fault)` through a non-page-multiple `mapped_len`, and
  none drove a `live_pages` underflow. Both hostile cases have since landed in the current
  tree (`mmpolicy/tests/policy.rs:747` and `:759`), so this item closes with the UAL-4a slice
  (`64b15f3`).
- **Reviewer commands and exit codes.** `cargo test -p mmpolicy` → exit 0 (37 tests + 1
  doc-test as the review recorded it on the reviewed tree; the current tree reads
  43 tests + 1 doc-test because the parallel UAL-4a agent added the two hostile cases);
  `cargo clippy -p mmpolicy --all-targets -- -D warnings` → exit 0;
  `cargo build -p kernel --release --target x86_64-unknown-none` → exit 0;
  `cargo clippy -p kernel --release --target x86_64-unknown-none -- -D warnings` → exit 0.

### UAL-4a — real VMA list: implementation state and cross-model review

**Implementation state (2026-12-02): implemented, machine-verified, cross-model review
verdict PASS — no F1 blocker, no F2 major defect, four F3 findings.** The slice shipped in
commit `64b15f3`.

- **Author and reviewer.** The slice was written by **Kimi K3.1 Pro**. The review was
  performed by **GLM-5.3-Flash**, which did not author it, so the cross-model rule in
  `AGENTS.md` is satisfied.
- **Verdict.** PASS. No F1 blocker and no F2 major defect was found in the VMA-list model, the
  republishing path, the teardown interaction, or the test suite.
- **What the reviewer traced with no defect.** The eight attack lines were: dereference
  before proof, the TOCTOU window between the VMA check and the page walk, the loader's
  page-rounded `PT_LOAD` extents, the teardown double-free risk, the `VmaSet` arithmetic,
  the `PublishedVmas` `UnsafeCell` soundness, the `set_vm` clearing, and the quality of the
  tests. All eight were traced and none produced a defect.
- **The reviewer ran no lane.** The review was a static-analysis pass: the reviewer did not
  execute the four cargo commands. The machine-verification leg therefore rests on the
  operator's own runs (`cargo test -p mmpolicy` → 43 integration tests + 1 doctest, exit 0;
  `cargo xtask check` → exit 0) and on the author's lane report, not on the reviewer.
- **F3 #1 — coverage gap, OPEN.** `mmpolicy/src/lib.rs:614-617`: `insert_fixed`'s
  `new_live_pages > MAX_LIVE_PAGES` refusal is not pinned by any test. The kernel-side
  effect is fail-closed (`ENOMEM` → `EFAULT` → the validator is cleared), so this is a
  coverage gap, not a defect.
- **F3 #2 — stale comment, OPEN.** `kernel/src/userland/console.rs:111-115`: the
  `ensure_user_vm` comment still describes the pre-UAL-4a coarse envelope. Since `set_vm`
  now clears instead of accepting, the bridge can never grant anything; the behavior is
  fail-closed but the comment is misleading.
- **F3 #3 — behavior tightening, accepted.** A buffer that straddles two adjacent
  page-rounded `PT_LOAD` extents now returns `EFAULT` where the old coarse envelope accepted
  it. The 27-marker `smoke` chain is green and no live path regressed; the tightening is the
  intended model.
- **F3 #4 — reliance note, OPEN, wording corrected by the `1aadb97` review.** In
  `validate_access`
  (`kernel/src/userland/userptr.rs:226` → `:233`) the window between the VMA check and the
  page walk is preemptible in principle, but it is unreachable today: vector 128 is an
  **interrupt gate**, so IF=0 spans the containment check, the walk and the dereference, and
  userland launches with IF=0. Revisit if the m-privilege ever switches to a trap gate.
  **Correction (2026-12-02, MiniMax review of `1aadb97`): the note's stated reason was
  wrong.** The load-bearing element is **not** the gate type: `kernel/src/userland/sched.rs:324`
  writes `rflags = 0x2` into the first user frame, so IF is clear for the entire CPL3
  lifetime and ring 3 cannot clear it (IOPL=0). A trap gate (`0xFF`) would therefore **not**
  "allow an interrupt before use" under the current design; it would only become dangerous
  if userland were ever launched with IF=1, because then the *interrupt gate* is what masks
  IF on entry. The invariant itself is TRUE and the reviewer traced all 19
  `validate_access`/`validated_slice`/`published_contains` call sites to the single
  `int 0x80` chain (`idt.rs:407-419` → `userland/mod.rs:42-61` → `syscall.rs:95` →
  the per-subsystem dispatchers), with no validator reachable from a CPL0 or IF=1 context,
  and with no `sti`/`cli` anywhere in `kernel/src/interrupts.S`. The wording fix is folded
  into the UAL-4b slice, which edits the same file.

### UAL-4a F3 closure — `1aadb97`: implementation state and cross-model review

**Implementation state (2026-12-02): implemented, machine-verified, cross-model review
verdict PASS-WITH-FIXES — no F1 blocker, no F2 major defect, one F3 (comment accuracy).**
The slice shipped in commit `1aadb97`.

- **Author and reviewer.** The slice was written by **Kimi K3.1 Pro**. The review was
  performed by **MiniMax-M3.1-Flash**, which did not author it, so the cross-model rule in
  `AGENTS.md` is satisfied.
- **Verdict.** PASS-WITH-FIXES. No F1 blocker and no F2 major defect was found in the new
  test, in the two refreshed comments, or in the `ensure_user_vm` reachability analysis.
- **What the reviewer closed.** UAL-4a's F3 #1 (the `insert_fixed` live-page refusal at
  `mmpolicy/src/lib.rs:614-617` was not pinned by any test) and F3 #2 (the stale
  `console.rs:111-115` comment) are **CLOSED** by this slice.
- **The test is load-bearing on three independent axes.** The reviewer proved it with three
  mutations in a scratch copy outside the repo: disabling the `> MAX_LIVE_PAGES` branch
  fails the errno assertion; making the refusal branch bump `live_pages` fails the
  *state-unchanged* assertion one line further on, independently of the errno; and
  changing `>` to `>=` fails the boundary case at the cap. The reviewer also re-ran the
  whole verification set inside a `git archive` checkout of exactly `1aadb97`, so the
  verdict is pinned to the reviewed tree and not to a moving HEAD.
- **The `ensure_user_vm` bridge is a genuine fail-closed no-op.** The reviewer proved the
  equivalence `vm() == Vm::NONE` ⟺ the published list holds no live region (the `vm()`
  match is exhaustive over all three `RegionKind` variants, and every live region sets at
  least one non-zero field), so `set_vm` → `clear()` can neither grant access to anything
  nor revoke a legitimately published list. The refreshed comment's claim is accurate.
- **F3 — comment accuracy, OPEN, folded into UAL-4b.** The reliance note in
  `kernel/src/userland/userptr.rs:226-230` attributes the IF=0 span to the **gate type**,
  which is the wrong causal element; see the correction under UAL-4a's F3 #4 above. The
  invariant it describes is true and its "revisit if…" advice is conservative, but the
  note teaches the wrong mechanism. Comment-only; no behavior changes.

### Idle CPU on the real target — after the USB idle fix

**Measured 2026-12-02 on the real 2007 MacBook2,1.** Setup: Debian host `luis@192.168.1.67`
running QEMU with our OS parked at the `reemplazo>` prompt; guest = the ISO built from commit
`45ef780` (the USB idle fix); boot profile = `wm`, the same profile as the baseline ISO, so
the comparison is like-for-like. The window is 60 s of host CPU sampled from QEMU's own
`/proc/<pid>/stat` `utime`+`stime` deltas.

| Configuration | Host CPU duty cycle |
| --- | --- |
| Before the fix (baseline, same profile and same method) | 86.13 % |
| After the fix | 19.88 % (a 30 s A/B/C run: 19.90 % with the guest running, 19.87 % after resuming it) |

The baseline's root cause was the UHCI busy-wait, which spun the whole 40 ms NAK window on
every shell pump. The fix cuts the guest's idle cost by ~4.3×.

**Only the two figures above are claimed.** A third number (89.17 %) circulated in an earlier
revision of this document with no measurement record behind it: a search of the repository
history and of the local session store found the string only inside compiled artifacts and
inside the transcript that had asserted it, never in a measurement output. It was removed on
2026-12-02 rather than kept as an unsourced figure. Any future number added to this table
must come with the command output that produced it.

**Attribution — why the residual is emulation overhead and not a busy-wait in our kernel.**
Each of the following is a measurement.

- **QEMU's own floor is zero.** With the guest paused (monitor `stop`) the measured host duty
  cycle is 0.00 %, so 100 % of the residual is the guest's wake path as seen through the
  emulator.
- **There is no interrupt storm.** The guest's interrupt rate measures ~100 IRQ0/s (QEMU
  `-d int`: 7189 IRQ0 deliveries in the session, ~22 log lines per delivery, every vector
  `v=20`/IRQ0). That is exactly the PIT's programmed 100 Hz. The first reading of the raw log
  looked like a 2200/s storm; it is not — the log prints ~22 lines per delivery.
- **The guest does essentially nothing.** QEMU `-d exec` measures 1155 translated blocks/s
  (3465 TBs in 3 s), i.e. roughly 11 TBs per wake. Sampled guest RIP puts 158 of 160 samples
  inside the `hlt` in the shell loop (98.8 %) and 2 of 160 in `interrupt_dispatch`.
- **Most of the residual is the emulated UHCI frame schedule.** The same ISO booted *without*
  the USB keyboard — so no UHCI controller and therefore no 1 ms frame timer — measures
  6.20 %. About 69 % of the residual is QEMU emulating the UHCI 1 ms frame schedule, work
  real hardware does inside the controller. The remaining ~6 % is the rest of the emulated
  machine (PIT at 100 Hz, e1000/slirp, VGA refresh).
- **Conclusion.** Our kernel's idle duty is now bounded by the 100 Hz PIT wake, and the USB
  poll costs a few register reads. The residual measured under QEMU on a 2.16 GHz Core2 is
  emulation overhead, not a busy-wait.
- **The native measurement is still open.** No native number is claimed here: on that machine
  a native boot is a one-way trip (no keyboard — the MacBook's keyboard is USB/UHCI, no serial
  port, no network), so it needs a person next to the machine and the physical power button.
  The native duty cycle is **pending**, not estimated.

**Two operational rules that must not be rediscovered the hard way.**

| Rule | Why |
| --- | --- |
| Measure with the `wm` (or `production`) boot profile. | The ordinary ISO dies before the prompt on real hardware: its AI phase requires the local mock on `10.0.2.2:8099`, which does not exist outside QEMU's slirp. |
| The measurement helper must always leave the VM stopped. | A first attempt aborted before its cleanup step and left the VM running on the MacBook at 86 % CPU for hours. The fix is to kill the QEMU process on every exit path, including failures. |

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
| Userland and GUI track (UAL) | UAL-0's ABI truth landed (`userlib` mirror, `docs/syscall-abi.md` rewritten against the live dispatch code, and the three-way representation is now machine-guarded by `73c0c19`, hardened by `ad137e3`); UAL-1, UAL-2 and UAL-4a implemented, machine-verified and cross-reviewed; UAL-3 toolchain groundwork done, its **S0 substrate shipped** (`c794430`, 11 → 4 diagnostics) and **cross-reviewed** (MiniMax-M3.1-Flash, PASS-WITH-FIXES — one F2 open); **UAL-4b shipped** (`bf6e7a3`) and operator-verified — `smoke-user` 35/35 with `USER_SURFACE_OK`, and the full regression matrix (`desktoptest`, `smoke`, `smoke-git`, `stdhello-test`, `wmtest`, `smoke-production`, `smoke-ssh`, `smoke-install`) green — and **cross-reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES — two F3 open). The remaining work is staged in `docs/agent-briefs/`. **A5** restored the SSH regression net — **landed** (`39d06f6`): the listener is armed **before** the long boot chain (so an early client SYN is never RST'd), `serve_once` *ensures* rather than re-arms the listener, an expired accept window re-listens, the client's pre-banner probe is **three-way** (answered / closed-with-zero-bytes / silent) so only the two pre-banner shapes retry and everything post-banner stays fatal, and the interop marker is keyed by the **authenticated user** (`reemplazo`) rather than by window index. The measured diagnosis that motivated it is in brief 14 §8. **The lane is green three times in a row** (99 s / ~100 s / ~100 s) and the other eight lanes are green on the committed tree; the **cross-review (GLM-5.3-Flash) landed: PASS** — no F1, no F2, so **A5 is verified** (two F3 closed by the operator: the probe budget's *enforced* bound is 50 s, not 30 s, because the deadline is checked only *between* attempts; and `AGENTS.md`'s stale "two sequential connections" sentence). The 2026-12-02 7/8 matrix on `c119e85` (with `smoke-ssh` red) is **superseded**: `smoke-ssh` was red for a reason that was **not in the OS** — the server's accept window opened at the *start* of its boot chain while the client dialled at the *end* of its own real-GitHub chain, and the client's retry only covered a failed `connect`, not a connection that closed before the banner. **A7** then found a **second, independent** reason why the same lane was red on the committed tree — and fixed it: **landed** (`7d314d0`, author MiniMax-M3.1-Flash): **both** of the lane's VMs ran the *installer's* disk proofs (the FAT16 checkout, the object store and a **1.83 MB git push**) against a **serial** push mock (`nc -l` serves one connection at a time), so the loser was reset (`tcp send rejected (connection lost)`) and its `FATAL` halted the boot chain **before** `sshd::serve_once` — the lane was a coin flip, not a test. The fix: the sshd/probe **key read** no longer depends on the installer's source magic (the magic-filtered volume first — silent, it holds no key files — then the IDE units without the filter via `ata::list()`, all inside `if !production`), and the SSH lane's two volumes are now **ordinary** (unmarked) FAT16 volumes, with the BPB and `55 AA` still spec-shaped and a new host-side test pinning the mountability and the magic's absence. **The operator's matrix: 11/11 green** (`smoke-ssh` ×3 at 126 s / 65 s / 40 s, plus the other eight lanes), **0 leftover containers**. **The cross-review by Kimi K3.1 Pro landed: PASS-WITH-FIXES — no F1, one F2, two F3.** The race is gone **by construction** and no other lane lost a marker (the reviewer checked every lane's assertion list), the key read is **silent** when the files are absent, the **production path skips it entirely**, the install lane's marked volume and its ten disk/install markers are untouched, and **A5 remains necessary** (the early listener is armed before the 1.4 MB fetch, so an early SYN is still never RST'd). **F2-1**: the lane does **not deterministically** enforce "neither VM pushes" — nothing pins the two SSH call sites and the push mock still runs in that lane, so a regression to `true` at `xtask/src/main.rs:1181`/`:1192` leaves the **whole host suite green** (the reviewer reproduced it: 47 + 8 tests, exit 0) and the lane could still pass whenever the two pushes happened to serialise. **F3-1**: two stale comments still say both VMs push. **F3-2**: the successful **server** serial is written under `target/iso-root` (later ISO builds wipe it) and printed only on failure, so a successful run's server stream is not available for independent review. **The fix landed** (`dbc6ffc`, author **Kimi K3.1 Pro**): the push responders are **gone from the SSH lane** (`:8090`/`:8091` stay **closed** there, so any future push **fails loudly**; the install lane is untouched and still asserts its four git/install markers), both SSH volumes are built by one helper that the lane and a new host test **share**, a shared pure predicate rejects the ten installer/push strings in **both** captured streams, the positive assertions are unchanged, the stale comments are fixed, and the successful **server** serial is retained under `target/smoke-ssh-logs/` with `create_new` — a run cannot pass unless the retention succeeded. The author's mutations: flipping the two `source_mark` literals → **101**; restoring `push_mock_loop` → **101**; `:8090` in the SSH script → **101**; 10/10 forbidden rejected; 29/29 allowed accepted. **The operator's gates are green** (`cargo test -p xtask --bin xtask` 0 with 59, `cargo test -p xtask` 0 with 59 + 8, both clippy runs, `rustfmt --check`, `git diff --check`) and **`smoke-ssh` 5/6 green** with 0 leftover containers — the one red was an **external** flake (the server VM's real GitHub fetch aborted `git: pack refused: TrailerMismatch`, the fail-closed verdict on a corrupted transfer; ~999 KB against a 2 MiB cap, so not a size limit). **The re-review by GLM-5.3-Flash landed: PASS** (no F1, no F2; four F3 observations only) — **A7 is verified**. | Stage **A1**: the UAL-4b F3 remediation — **landed** (`c5aa00b`): the single `publish_exited` helper, the handle ABI in `mmpolicy`, the host-side `xtask/src/exit_guard.rs` (**textual** guard — see brief 10 §9.1/§9.4), the handle-ABI tests, the §4 prose note; the operator's four found defects (a type error, three clippy `needless_borrow`s, a vacuous assertion, a missing negative test) are **closed**; the operator's `smoke-user` lane passes (exit 0, 35/35 markers) and the **cross-review has landed: MiniMax-M3.1-Flash, PASS-WITH-FIXES, no F1** — the behaviour is correct today and every gate is green, but two **F2** must be closed: the guard detects a *spelling* rather than the invariant (six silent bypasses: a local binding, a `const` binding, `mem::replace`, `ptr::write`, a renamed field, an aliased variant path), and its scope rests on an unasserted privacy fact (it walks only `kernel/src/userland/`, so a clean-compiling `&mut State` accessor plus a publication in `kernel/src/main.rs` compiles *and* passes the guard — one-line fix: walk `kernel/src`). The fix **landed** (`4f0ac0e`): the guard is now **value-keyed** (it detects the `Exited` *mention*, classifies variant-declaration / qualified / aliased / bare, exempts the read-only shapes, and requires exactly one publication inside `publish_exited` with the drain before it) and the walk covers **`kernel/src`** with a fail-closed `enum State` lookup. The operator's gates are **green on the committed state** (`cargo xtask check` exit 0 in an isolated copy, `cargo test -p mmpolicy` 63+1, `cargo test -p xtask` 46+8, both clippy runs, `fmt --check`, and `smoke-user` exit 0 with 35/35 markers and no leftover container). **MiniMax-M3.1-Flash re-reviewed it (PASS-WITH-FIXES, no F1): the two targeted F2 are closed, but two new F2 are open — one a REGRESSION** (a publication in a match arm's expression body, and the value routed through a helper in a match-arm body, are invisible to the value-keyed detector while the old spelling-keyed one caught the first). Round 3 (the arm-region fix) **landed** (`9bcf88e`, author **MiniMax-M3.1-Flash**) and the **GLM-5.3-Flash re-review landed: PASS** — no F1, no F2; an 80-probe battery proves the child's detection set is a strict **superset** of the parent's (12 extra shapes caught) and every refusal path is an `Err` or a `panic!` — **none is a silent skip**; **A1 is verified**. Until the compiler-enforced follow-up (make `Process::state` private to `process.rs`) lands, the guard's claim must stay **textual** — it proves "the variant is mentioned exactly once outside read-only contexts, and that mention is the drained publication", not "the invariant is compiler-enforced". **A5**: restore the SSH regression net — **landed** (`39d06f6`) and **verified** (cross-review **GLM-5.3-Flash: PASS**, no F1, no F2): the listener is armed **before** the long boot chain (so an early client SYN is never RST'd), `serve_once` *ensures* rather than re-arms the listener, an expired accept window re-listens, the client's pre-banner probe is **three-way** (answered / closed-with-zero-bytes / silent) so only the two pre-banner shapes retry and everything post-banner stays fatal, and the interop marker is keyed by the **authenticated user** (`reemplazo`) rather than by window index. The measured diagnosis that motivated it is in brief 14 §8. **The lane is green three times in a row** (99 s / ~100 s / ~100 s) and the other eight lanes are green on the committed tree; the reviewer attacked the smoltcp state machine, the probe classification, the no-double-RST property, the interop unforgeability, the fail-closed discipline and the time-budget arithmetic, and closed with margin in every reachable schedule. Two **F3**, both closed by the operator: the probe budget's *enforced* bound is **50 s** (`PROBE_RETRY_MS` + one in-flight `connect()` deadline + one in-flight liveness wait) — the constant's doc comment now says so — and `AGENTS.md`'s stale "two sequential connections per `serve_once`" sentence (it is **three**). **A2**: the `std` S0 review fixes — **landed** (`3724277` + `48182da`) and **cross-reviewed** (GLM-5.3-Flash, PASS-WITH-FIXES, no F1, no F2); the two documentation findings are **closed by the operator** and the two script findings (**N1** — the *probe* deleted external content through an intermediate symlink; **N2** — the preparer's `mkdir -p` ran *before* the physical check) **landed** in `18bbaf9` (author Kimi K3.1 Pro) — the operator reproduced both (the reviewer's deep canary survives; the external directory stays **completely empty**; three legitimate invocations still pass) — and the **GLM-5.3-Flash re-review landed: PASS** (no F1, no F2; four F3 observations only). **A3**: the ABI-guard cross-review — **landed twice**. Round 1 (**MiniMax-M3.1-Flash**, PASS-WITH-FIXES): one F2 (a declaration that does not start its line is invisible, proved by a new syscall number 37 in the kernel that the guard passes) and two F3. The F2 fix landed (`7031802`) and the operator's replay **accepted the closure**; the operator's subsequent `&raw const NR_READ` finding was **fixed** with the `NR_` + `:` discriminator — though the operator's own reproduction of it later proved to have run against a **stale prebuilt binary**, so it measured the *pre-fix* behaviour rather than the committed one. Round 2 (**GLM-5.3-Flash**, PASS-WITH-FIXES, no F1): 66 independent attack cases; the position hole is closed and there are **zero false positives** on the real tree, but **two latent fail-open F2s** and one F3 remain — a declaration whose **name and colon are split across lines** is invisible, a **homoglyph** `NR_` name (Cyrillic `О`) is invisible, and the title's range check **silently disappears** on a spelling variant (`numbers: 0–36`). **All three are independently reproduced by the operator** and are mandatory before the `std` port adds nineteen numbers. **Stage A6** (the packet: `docs/agent-briefs/16-abi-guard-latent-shapes.md`; `xtask/src/abi.rs` only) **landed** (`4cad03a`, author Kimi K3.1 Pro) — the three shapes are closed and fail closed; the author's 29/29 empirical cases matched and the host gates are green; the **cross-review by GLM-5.3-Flash landed: PASS** — no F1, no F2; the reviewer re-established the parent's baseline (each shape is green on the parent — the latency was real), proved each closure **red (101) for the intended reason**, ran a ~60-shape false-positive battery with **zero false positives**, confirmed the guard **fails closed** when an input is missing, and confirmed that the **legitimate growth to 37** passes — **A6 is verified**. Three residual observations, none blocking (R1: §10's live `Numbers` row was still unguarded — **B2 updated it**; R2: `repo_root()` is compile-time anchored; R3: `static NR_*` is invisible by contract). **Stage A7** (the packet: `docs/agent-briefs/21-smoke-ssh-lane-decoupling.md`; `kernel/src/main.rs` + `xtask/src/disk.rs` + `xtask/src/main.rs`) **landed** (`7d314d0`, author MiniMax-M3.1-Flash) and **verified** (the Kimi cross-review's one F2 was closed by `dbc6ffc`; the GLM re-review landed **PASS**). Then stage **B** (UAL-5): **B1, B2, B2b, B2c and B3 have landed** — B1's F2 fix (`612a9d0`, the scoped-closure accessor) was re-reviewed **PASS** by MiniMax-M3.1-Flash; B2's F2 chain closed (`fc45164` + `9fff4e2`); **B2c is verified** (GLM-5.3-Flash **PASS**, no F1, no F2, three F3); **B3's cross-review landed (MiniMax-M3.1-Flash): NOT VERIFIED — one F1, no F2, six F3** (step 3's `< 100 ms` hang guard is **structurally incapable of failing**: `time()` is PIT-tick-derived, the user process runs with IF=0 and `int 0x80` is an interrupt gate, so no IRQ0 can be delivered inside a present and the delta is always 0 — the operator re-derived the whole chain and confirms it; the fix is a separate slice that deletes the inert check and lets the **lane timeout** be the hang guard); **B4** (the pixel proof) is next. And stage **D** (the `std::sys::pal::reemplazo` modules): **D2, D3 and D3b landed**, D3b's ISA-scanner fix landed (`f117668`) and was **cross-reviewed PASS** (GLM-5.3-Flash) — **D3b is verified**; **B2's residual-F2 pin (`9fff4e2`) is under re-review** (MiniMax-M3.1-Flash); and **D1** (the page/VMA/window cap raise) is in flight. The kernel idle busy-wait is fixed (86.13 % → 19.88 % measured under QEMU) and the native duty cycle is still pending |
| Portability design | PORT-0 implemented and runtime-verified; PORT-1's first slice (neutral `BootInfo` + boot-owned range reservation) implemented and cross-built | Run the unchanged smoke lanes (`cargo xtask check`, `smoke`, `smoke-install`, `smoke-user`) for the PORT-1 boundary, then isolate the x86-64 entry/paging/exception/context/syscall layer |
| Second PC platform | Not started | q35 reaches a local shell through PORT-5 |
| UEFI x86-64 | Not started | OVMF shell, then installed ESP-only disk reboot |
| AArch64 | Not started | QEMU `virt` boot-to-user proof through PORT-7 |
| SMP | Deferred | Scheduled only after single-BSP portability stabilizes |
