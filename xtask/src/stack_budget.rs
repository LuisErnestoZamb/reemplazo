//! Release-derived stack budget gate (D1b's F2-2).
//!
//! `mmpolicy/tests/std_caps.rs` pins the per-PID stack rows with
//! **hand-transcribed** frame constants. The D1b review's F2-2 proved that
//! guard fail-open: a live 512 B local in `dispatch_inner` grew its release
//! frame 440 → 952 B and pushed the mmap row past STOP 6 while the whole
//! suite stayed green. Constants describe code; they do not follow it.
//!
//! This gate derives the numbers from the artifact instead: it disassembles
//! the **release kernel `build_kernel` just produced**, measures each
//! function's stack reservation from its prologue, resolves the modeled call
//! chains in the same disassembly, and re-applies the repository's STOP-6
//! rule (30 % of the 16 KiB per-PID stack). A frame regression that keeps the
//! model's constants untouched now turns `cargo xtask check` red.
//!
//! # What is derived, and what is declared
//!
//! - Derived: every function frame (every push + every immediate
//!   `sub …, %rsp` in the function body — a conservative upper bound, since
//!   transient alignment reservations are summed rather than netted), every
//!   call edge between modeled functions, and the asm entry term
//!   (`isr_128`'s vector/error pushes + `isr_common`'s GPR pushes).
//! - Declared: the CPU's ring-3→ring-0 frame (40 B: SS, RSP, RFLAGS, CS, RIP)
//!   and the vector→hook hop (`interrupt_dispatch` calls the installed hook
//!   through the IDT by address, so no `call` edge exists to verify), plus
//!   the ≤ 15 B `andq $-16` alignment slack.
//!
//! The TLS handshake is deliberately *not* summed here: it runs on the 64 KiB
//! bigstack after the switch, guarded at runtime by its canary and depth
//! probe (`kernel/src/bigstack.rs`). This gate instead walks the release call
//! graph from the per-PID entry points and proves `open_soft` is not
//! reachable without passing through `on_big_stack` (the switch), so no
//! per-PID chain can enter the handshake unswitched.
//!
//! TEMPORARY (issue #96): the kernel of the temporary install is measured too,
//! with the same rows, and its install screen, which runs on the boot stack.
//! See [`install_screen`].

use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// The per-PID kernel stack. `mmpolicy` owns the number; the host test below
/// ties this copy to it (xtask only depends on mmpolicy in tests).
pub(crate) const KERNEL_STACK_BYTES: usize = 16 * 1024;
/// STOP 6: a measured worst per-PID chain above 30 % of the stack stops.
pub(crate) const STOP_PERCENT: usize = 30;
/// `30 * KERNEL_STACK_BYTES / 100`, the repository's STOP-6 threshold.
pub(crate) const STOP_THRESHOLD_BYTES: usize = STOP_PERCENT * KERNEL_STACK_BYTES / 100;
/// The CPU's ring-3 → ring-0 frame: SS, RSP, RFLAGS, CS, RIP.
const CPU_ENTRY_BYTES: usize = 5 * 8;
/// One return address per call level.
const RETURN_ADDRESS_BYTES: usize = 8;
/// What a stack probe reserves at a time.
const PROBE_BYTES: usize = 4096;
/// Worst case for `isr_common`'s `andq $-16, %rsp` after its pushes.
const ENTRY_ALIGN_SLACK: usize = 15;

const ISR_COMMON: &str = "isr_common";
const ISR_SYSCALL_STUB: &str = "isr_128";
const INTERRUPT_DISPATCH: &str = "interrupt_dispatch";
const SYSCALL_HOOK: &str = "kernel::userland::syscall_hook";
const DISPATCH_INNER: &str = "kernel::userland::syscall::dispatch_inner";
const ELF_PARSE: &str = "kernel::userland::elf::parse";
const INITIALIZE: &str = "<kernel::userland::syscall::mm::ProcessMm>::initialize";
const ADD_FIXED: &str = "<mmpolicy::VmaSet<kernel::userland::syscall::mm::Frames>>::add_fixed";
const PUBLISH: &str = "kernel::userland::syscall::mm::publish_process";
const SYS_MMAP: &str = "kernel::userland::syscall::mm::sys_mmap";
const SYS_MUNMAP: &str = "kernel::userland::syscall::mm::sys_munmap";
const TABLE_REMOVE: &str =
    "<mmpolicy::mappings::Table>::remove::<kernel::userland::syscall::mm::Frames>";
const TABLE_INSERT: &str =
    "<mmpolicy::mappings::Table>::insert_run::<kernel::userland::syscall::mm::Frames>";
const TEARDOWN: &str = "kernel::userland::syscall::mm::teardown_pid";
const DRAIN: &str = "kernel::userland::syscall::mm::drain";
const SPAWN: &str = "kernel::userland::spawn::dispatch_spawn";
/// Reading a program from the disk (issue #42), down to the disk driver.
const APP_OPEN: &str = "kernel::userland::apps::open";
const FAT_READ_FILE: &str = "<fat::Fat16<kernel::install::disk::Part>>::read_file";
const FAT_LOCATE: &str = "<fat::Fat16<kernel::install::disk::Part>>::locate";
const FAT_SCAN_DIR: &str = "<fat::Fat16<kernel::install::disk::Part>>::scan_dir";
const FAT_READ_BYTES: &str = "fat::read_bytes::<kernel::install::disk::Part>";
const DISK_READ: &str = "<kernel::ata::Disk>::read_sectors";
/// The MacBook's disk.
const PCI_IDE_READ: &str = "<kernel::ata_pci::PciIde>::read_sectors";
const PCI_IDE_WRITE: &str = "<kernel::ata_pci::PciIde>::write_sectors";
const IDE_TRANSFER: &str = "<ide_wire::Disk<kernel::ata_pci::Ports>>::transfer";
const IDE_DMA: &str = "<ide_wire::Disk<kernel::ata_pci::Ports>>::dma";
const IDE_PORT: &str = "<ide_wire::Disk<kernel::ata_pci::Ports>>::port";
const IDE_RECOVER: &str = "<ide_wire::Disk<kernel::ata_pci::Ports>>::recover";
const AHCI_COMMAND: &str = "<kernel::ahci::AhciDisk>::one_command";
const AHCI_PROGRAM: &str = "<kernel::ahci::AhciDisk>::program";
const TERMINATE: &str = "kernel::userland::spawn::terminate";
/// The one place a spawn loads its image, reached directly for a boot module
/// or a program of the store, and through the file scratch for a user's file.
const START: &str = "kernel::userland::spawn::start";
const WITH_ELF_BUF: &str = "kernel::userland::spawn::with_elf_buf::<core::result::Result<u32, i64>, kernel::userland::spawn::spawn_path::{closure#1}>";
const REAP_ORPHANS: &str = "kernel::userland::spawn::reap_orphans";
const REAP: &str = "kernel::userland::spawn::reap";
const RELEASE: &str = "mmpolicy::teardown::release::<kernel::memory::user_space::free_user_space::{closure#0}, kernel::memory::user_space::free_user_space::{closure#1}>";
const LOAD: &str = "kernel::userland::load::load";
const EXIT_CURRENT: &str = "kernel::userland::sched::exit_current";
const SCHED_EXIT: &str = "kernel::userland::sched::exit";
const SCHEDULE: &str = "kernel::userland::sched::schedule";
const RESUME_CONTEXT: &str = "kernel::userland::sched::resume_context";
const RESET: &str = "kernel::userland::sched::reset";
const FIRST_FRAME: &str = "kernel::userland::sched::first_frame";
const FAULT_RESUME: &str = "kernel::userland::sched::fault_proof_resume";
const FAULT_HOOK: &str = "kernel::userland::fault_hook";
/// A program of the store loads itself, on its own stack (issue #65).
const LOAD_MYSELF: &str = "kernel::userland::launch::load_myself";
const SAVE_AND_END: &str = "kernel::userland::launch::save_and_end";
const LOADER: &str = "kernel::userland::launch::program";
const LOAD_INTO: &str = "kernel::userland::spawn::load_into";
const BECOME_PROGRAM: &str = "kernel::userland::sched::become_program";
const INSTALL_CONTEXT: &str = "kernel::userland::sched::install_context";
/// Saving a file, down to the disk driver.
const DISPATCH_FS: &str = "kernel::userland::fs::dispatch_fs";
const SYS_CLOSE: &str = "kernel::userland::fs::sys_close";
const SYS_RENAME: &str = "kernel::userland::fs::sys_rename";
const DISPATCH_PIPE: &str = "kernel::userland::pipe::dispatch_pipe";
const STANDARD_CALL: &str = "kernel::userland::pipe::standard_call";
const REQUESTED_STDIO: &str = "kernel::userland::pipe::requested_stdio";
const LET_GO: &str = "kernel::userland::pipe::let_go";
const COMMIT: &str = "kernel::userland::storage::commit";
const SAVE: &str = "<kernel::userland::storage::State>::save";
/// The volume's write step (RZFILE3, issue #97 I3a0): what `save` calls to put a
/// file on the disk.
const FILESTORE_WRITE: &str = "<filestore::volume::Volume<kernel::userland::storage::Part>>::put";
const AHCI_WRITE: &str = "<kernel::ahci::AhciDisk>::write_sectors";
/// Where a system call lets the others run: from here an interrupt enters the
/// kernel again on the same stack, and the rest is on the timer's. A tick let
/// in by `power::window` goes the same way.
const PAUSE_FOR_OTHERS: &str = "kernel::userland::turn::pause_for_others";
const REST: &str = "kernel::userland::turn::rest";
const PAUSE: &str = "kernel::userland::turn::pause";
const SETTLE: &str = "kernel::userland::storage::settle";
const SEND_THE_REST: &str = "kernel::userland::net::send_the_rest";
const WAIT_FOR_NETWORK: &str = "kernel::netstack::wait_for_network";
const SHARE: &str = "kernel::userland::turn::share";
const WINDOW: &str = "kernel::power::window";
const TICK_STACK: &str = "kernel::tick_stack::run";
const GFX_SURFACE: &str = "kernel::userland::gfx_surface::dispatch_gfx_surface";
const MAP_SURFACE: &str = "kernel::userland::syscall::mm::map_surface";
const UNMAP_SURFACE: &str = "kernel::userland::syscall::mm::unmap_surface";
const SURFACE_DROP: &str = "core::ptr::drop_glue::<kernel::userland::gfx_surface::Owned>";
const DISPATCH_NET: &str = "kernel::userland::net::dispatch_net";
const DISPATCH_SSHD: &str = "kernel::sshd::ring3::dispatch_sshd3";
const SSHD_EXEC: &str = "kernel::sshd::ring3::sys_sshd_exec";
/// The desktop turns the machine off, or starts and stops the SSH service.
const DISPATCH_MACHINE: &str = "kernel::userland::syscall::dispatch_machine";
/// Before it goes off, the driver that was on trial is proven.
const CLEAN_END: &str = "kernel::userland::driver_work::trial::clean_end";
const TABLE_MOUNT: &str =
    "<driver_wire::store::Table>::mount::<kernel::userland::driver_work::Part>";
const TABLE_DECODE: &str = "driver_wire::store::decode";
const SHA256: &str = "sha2::sha256::compress256";
const SSHD_STATE: &str = "kernel::sshd::ring3::sys_sshd_state";
const SSHD_START: &str = "kernel::sshd::ring3::start";
const SSHD_SPAWN: &str = "kernel::sshd::ring3::spawn";
const ON_BIG_STACK: &str = "kernel::bigstack::on_big_stack";
const HASH_RANGE: &str = "kernel::bigstack::hash_range";
/// The process that looks for drivers (issue #44).
const DRIVER_RUN: &str = "kernel::userland::driver_work::run";
const DRIVER_LOOP: &str = "<kernel::userland::driver_work::Work>::go_on";
const DRIVER_DEEP: &str = "<kernel::userland::driver_work::Work>::deep";
const TLS_OPEN: &str = "kernel::tls::open_soft";
const TLS_WORKER: &str = "kernel::userland::net::tls_worker";
/// It gives back the memory and the threads of a process that ends.
const PUBLISH_EXITED: &str = "kernel::userland::sched::publish_exited";
const THREAD_DISPATCH: &str = "kernel::userland::thread::dispatch_thread";
const THREAD_CREATE: &str = "kernel::userland::sched::with_current_process::<i64, kernel::userland::thread::sys_create::{closure#0}>";
const THREAD_NEW_STACK: &str = "kernel::userland::thread::new_stack";
const THREAD_JOIN: &str = "kernel::userland::thread::sys_join";
const THREAD_WAIT: &str = "kernel::userland::thread::futex_sleep";
const ALLOC_CONTIGUOUS: &str = "kernel::memory::alloc_contiguous";
const STACK_END: &str = "<kernel::userland::thread::Stack>::end";
const REAP_PCB: &str = "kernel::userland::sched::reap_pcb";
/// A new process is in frames. Its place in the tables is in the heap, and
/// seldom takes more of it (`proctable::room_for_one`). That way has no row,
/// because the release has several functions named `finish_grow`: it is some 300
/// bytes deeper than `process-alloc`.
const SPAWN_WITH_STACK: &str = "kernel::userland::sched::spawn_with_stack";
const PROCESS_NEW: &str = "<kernel::userland::slots::Owned>::new";
/// Its child record is what a new process gets from the kernel's heap.
const ADD_RECORDS: &str = "kernel::userland::spawn::add_records";
const PROCESS_EXIT: &str = "kernel::userland::process_exit";
/// The kernel's `#[global_allocator]` entry (`__rust_alloc`, defined in this
/// crate). The release inliner has folded this shim into its callers twice:
/// at first, so `thread-alloc` went straight from `sys_create`'s wrapper to
/// [`HEAP_ALLOCATE`]; then the bounded pstate seam (issue #26) flipped the
/// same-crate inlining and the shim survived as a real call edge (verified by
/// disassembly on both builds: HEAD `270d9f` direct call vs seam `2a1d35`
/// under the shim); the GMA950 display bring-up (2026-12-17, pipe-B modeset
/// landed in the binary) flipped it back — the wrapper called
/// `__rust_no_alloc_shim_is_unstable_v2` and then `Heap::allocate_first_fit`
/// directly, with no `__rust_alloc` call edge left (verified by disassembly
/// on both builds). The third flip came with the gma950 readback rev
/// (`6757869`, cross-review fixes): the same-crate inlining folded again and
/// the shim is a real edge once more — the wrapper calls
/// `__rust_no_alloc_shim_is_unstable_v2` and then `__rust_alloc`, which calls
/// [`HEAP_ALLOCATE`] (verified by disassembly before and after the bump).
/// The chain models the artifact, so the model carries the hop the binary
/// actually has: the alloc path is still walked end-to-end with measured
/// frames, and every remaining edge must still be a real call in the binary.
/// The fourth flip (the display bring-up's entry-evidence print, 2026-12-19)
/// is no longer a hand edit of this table: a missing `__rust_alloc` edge
/// whose caller calls [`HEAP_ALLOCATE`] directly is the positive evidence of
/// the inlined shim, and the model folds the hop itself — the shim's
/// reservation moves into the caller's measured frame, the row walks the
/// binary's real path, and without that evidence the missing edge still
/// refuses (see [`alloc_shim_folded`]).
const RUST_ALLOC: &str = "__rustc::__rust_alloc";
const HEAP_ALLOCATE: &str = "<linked_list_allocator::Heap>::allocate_first_fit";
const HOLE_ALLOCATE: &str = "<linked_list_allocator::hole::HoleList>::allocate_first_fit";

/// The fixed prefix a chain enters through. The frames are release-measured;
/// the hop from `interrupt_dispatch` to the hook is the one declared edge.
#[derive(Clone, Copy)]
enum Entry {
    Syscall,
    Irq,
    Exit,
    /// A process that starts in the kernel: no interrupt brought it there.
    Loader,
    /// A process that somebody ended, with files to save: it starts again in
    /// the kernel like a loader, with nothing left on its stack.
    Saver,
    /// The process that looks for drivers: like a loader, but it stays.
    Drivers,
}

/// What `sched::start_in_kernel` leaves above such a process: the slot of its
/// first frame and 8 bytes of alignment.
const LOADER_BYTES: usize = 192 + 8;

impl Entry {
    fn prefix(self) -> &'static [&'static str] {
        match self {
            Entry::Syscall => &[INTERRUPT_DISPATCH, SYSCALL_HOOK, DISPATCH_INNER],
            Entry::Irq => &[INTERRUPT_DISPATCH],
            Entry::Exit => &[INTERRUPT_DISPATCH, SYSCALL_HOOK],
            Entry::Loader => &[LOAD_MYSELF],
            Entry::Saver => &[SAVE_AND_END],
            Entry::Drivers => &[DRIVER_RUN],
        }
    }
}

/// One reachable per-PID chain: the entry prefix plus the tail down to the
/// leaf. Consecutive names must be a real `call` in the release binary,
/// except the declared vector→hook hop.
struct ChainSpec {
    name: &'static str,
    entry: Entry,
    tail: &'static [&'static str],
}

/// The rows, mirroring `mmpolicy/tests/std_caps.rs` with the call graph the
/// release binary actually has (`publish_process` is the scheduler's way into
/// `initialize`; the fault path reaps through `spawn::terminate`).
const CHAINS: &[ChainSpec] = &[
    ChainSpec {
        name: "spawn",
        entry: Entry::Syscall,
        tail: &[SPAWN, START, LOAD, ELF_PARSE],
    },
    ChainSpec {
        name: "spawn-file",
        entry: Entry::Syscall,
        tail: &[SPAWN, WITH_ELF_BUF, START, LOAD, ELF_PARSE],
    },
    ChainSpec {
        name: "reap",
        entry: Entry::Syscall,
        tail: &[SPAWN, REAP, RELEASE],
    },
    ChainSpec {
        name: "app-open",
        entry: Entry::Loader,
        tail: &[
            LOADER,
            APP_OPEN,
            FAT_READ_FILE,
            FAT_LOCATE,
            FAT_SCAN_DIR,
            FAT_READ_BYTES,
            DISK_READ,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "app-open-ide",
        entry: Entry::Loader,
        tail: &[
            LOADER,
            APP_OPEN,
            FAT_READ_FILE,
            FAT_LOCATE,
            FAT_SCAN_DIR,
            FAT_READ_BYTES,
            DISK_READ,
            PCI_IDE_READ,
            IDE_TRANSFER,
            IDE_RECOVER,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "app-load",
        entry: Entry::Loader,
        tail: &[
            LOADER,
            LOAD_INTO,
            LOAD,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "app-parse",
        entry: Entry::Loader,
        tail: &[LOADER, LOAD_INTO, LOAD, ELF_PARSE],
    },
    ChainSpec {
        name: "app-enter",
        entry: Entry::Loader,
        tail: &[
            BECOME_PROGRAM,
            INSTALL_CONTEXT,
            PUBLISH,
            INITIALIZE,
            ADD_FIXED,
        ],
    },
    ChainSpec {
        name: "app-fail",
        entry: Entry::Loader,
        tail: &[TERMINATE, SCHED_EXIT, PUBLISH_EXITED, TEARDOWN],
    },
    ChainSpec {
        name: "save-close",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_FS,
            SYS_CLOSE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    // A file as 0, 1 or 2 (issue #78): closed under that name, and given back by
    // a spawn that failed, or whose map was refused halfway.
    ChainSpec {
        name: "save-standard",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_PIPE,
            STANDARD_CALL,
            SYS_CLOSE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "save-spawn",
        entry: Entry::Syscall,
        tail: &[
            SPAWN,
            LET_GO,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "save-map",
        entry: Entry::Syscall,
        tail: &[
            SPAWN,
            REQUESTED_STDIO,
            LET_GO,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "save-rename",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_FS,
            SYS_RENAME,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "save-exit",
        entry: Entry::Exit,
        tail: &[
            PROCESS_EXIT,
            TERMINATE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "save-fault",
        entry: Entry::Irq,
        tail: &[
            FAULT_HOOK,
            TERMINATE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "settle-exit",
        entry: Entry::Exit,
        tail: &[
            PROCESS_EXIT,
            SETTLE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "settle-fault",
        entry: Entry::Irq,
        tail: &[
            FAULT_HOOK,
            SETTLE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "save-kill",
        entry: Entry::Syscall,
        tail: &[
            SPAWN,
            TERMINATE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "save-ended",
        entry: Entry::Saver,
        tail: &[
            TERMINATE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "orphans-exit",
        entry: Entry::Exit,
        tail: &[PROCESS_EXIT, TERMINATE, REAP_ORPHANS, REAP, RELEASE],
    },
    ChainSpec {
        name: "orphans-fault",
        entry: Entry::Irq,
        tail: &[FAULT_HOOK, TERMINATE, REAP_ORPHANS, REAP, RELEASE],
    },
    ChainSpec {
        name: "orphans-kill",
        entry: Entry::Syscall,
        tail: &[SPAWN, TERMINATE, REAP_ORPHANS, REAP, RELEASE],
    },
    ChainSpec {
        name: "mmap",
        entry: Entry::Syscall,
        tail: &[SYS_MMAP, INITIALIZE, ADD_FIXED],
    },
    ChainSpec {
        name: "mmap-window",
        entry: Entry::Syscall,
        tail: &[SYS_MMAP, WINDOW, INTERRUPT_DISPATCH, TICK_STACK],
    },
    ChainSpec {
        name: "mmap-share",
        entry: Entry::Syscall,
        tail: &[SYS_MMAP, SHARE, INTERRUPT_DISPATCH, TICK_STACK],
    },
    ChainSpec {
        name: "munmap-window",
        entry: Entry::Syscall,
        tail: &[SYS_MUNMAP, WINDOW, INTERRUPT_DISPATCH, TICK_STACK],
    },
    ChainSpec {
        name: "drain-exit",
        entry: Entry::Exit,
        tail: &[
            PROCESS_EXIT,
            TERMINATE,
            DRAIN,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "drain-fault",
        entry: Entry::Irq,
        tail: &[
            FAULT_HOOK,
            TERMINATE,
            DRAIN,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "drain-kill",
        entry: Entry::Syscall,
        tail: &[
            SPAWN,
            TERMINATE,
            DRAIN,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "surface",
        entry: Entry::Syscall,
        tail: &[GFX_SURFACE, MAP_SURFACE, INITIALIZE, ADD_FIXED],
    },
    ChainSpec {
        name: "surface-window",
        entry: Entry::Syscall,
        tail: &[
            GFX_SURFACE,
            MAP_SURFACE,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    // Its frames go back, at the end of the call or of its owner.
    ChainSpec {
        name: "surface-free",
        entry: Entry::Syscall,
        tail: &[
            GFX_SURFACE,
            SURFACE_DROP,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "surface-reap",
        entry: Entry::Syscall,
        tail: &[
            SPAWN,
            TERMINATE,
            REAP_ORPHANS,
            REAP,
            SURFACE_DROP,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "surface-unmap",
        entry: Entry::Syscall,
        tail: &[GFX_SURFACE, UNMAP_SURFACE, TABLE_REMOVE, TABLE_INSERT],
    },
    ChainSpec {
        name: "surface-unmap-window",
        entry: Entry::Syscall,
        tail: &[
            GFX_SURFACE,
            UNMAP_SURFACE,
            WINDOW,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "munmap",
        entry: Entry::Syscall,
        tail: &[SYS_MUNMAP, TABLE_REMOVE, TABLE_INSERT],
    },
    ChainSpec {
        name: "teardown-exit",
        entry: Entry::Exit,
        tail: &[PROCESS_EXIT, EXIT_CURRENT, PUBLISH_EXITED, TEARDOWN],
    },
    ChainSpec {
        name: "teardown-fault",
        entry: Entry::Irq,
        tail: &[FAULT_HOOK, TERMINATE, SCHED_EXIT, PUBLISH_EXITED, TEARDOWN],
    },
    ChainSpec {
        name: "teardown-kill",
        entry: Entry::Syscall,
        tail: &[SPAWN, TERMINATE, SCHED_EXIT, PUBLISH_EXITED, TEARDOWN],
    },
    ChainSpec {
        name: "schedule",
        entry: Entry::Syscall,
        tail: &[
            SCHEDULE,
            RESUME_CONTEXT,
            INSTALL_CONTEXT,
            PUBLISH,
            INITIALIZE,
            ADD_FIXED,
        ],
    },
    ChainSpec {
        name: "exit-init",
        entry: Entry::Exit,
        tail: &[
            PROCESS_EXIT,
            EXIT_CURRENT,
            INSTALL_CONTEXT,
            PUBLISH,
            INITIALIZE,
            ADD_FIXED,
        ],
    },
    ChainSpec {
        name: "fault-resume",
        entry: Entry::Irq,
        tail: &[
            FAULT_RESUME,
            INSTALL_CONTEXT,
            PUBLISH,
            INITIALIZE,
            ADD_FIXED,
        ],
    },
    ChainSpec {
        name: "first-frame",
        entry: Entry::Irq,
        tail: &[FIRST_FRAME, PUBLISH, INITIALIZE, ADD_FIXED],
    },
    ChainSpec {
        name: "reset",
        entry: Entry::Irq,
        tail: &[RESET, INSTALL_CONTEXT, PUBLISH, INITIALIZE, ADD_FIXED],
    },
    ChainSpec {
        name: "thread-create",
        entry: Entry::Syscall,
        tail: &[THREAD_DISPATCH, THREAD_CREATE, THREAD_NEW_STACK],
    },
    ChainSpec {
        name: "thread-alloc",
        entry: Entry::Syscall,
        tail: &[
            THREAD_DISPATCH,
            THREAD_CREATE,
            THREAD_NEW_STACK,
            ALLOC_CONTIGUOUS,
        ],
    },
    // The stack of a thread that ended on its own goes with the next one made,
    // or with the next process reaped.
    ChainSpec {
        name: "thread-retired",
        entry: Entry::Syscall,
        tail: &[THREAD_DISPATCH, THREAD_CREATE, THREAD_NEW_STACK, STACK_END],
    },
    ChainSpec {
        name: "reap-retired",
        entry: Entry::Syscall,
        tail: &[SPAWN, REAP, REAP_PCB, STACK_END],
    },
    ChainSpec {
        name: "process-alloc",
        entry: Entry::Syscall,
        tail: &[
            SPAWN,
            START,
            SPAWN_WITH_STACK,
            PROCESS_NEW,
            ALLOC_CONTIGUOUS,
        ],
    },
    ChainSpec {
        name: "record-alloc",
        entry: Entry::Syscall,
        tail: &[SPAWN, ADD_RECORDS, RUST_ALLOC, HEAP_ALLOCATE, HOLE_ALLOCATE],
    },
    ChainSpec {
        name: "sleep",
        entry: Entry::Syscall,
        tail: &[PAUSE, INTERRUPT_DISPATCH, TICK_STACK],
    },
    ChainSpec {
        name: "surface-new",
        entry: Entry::Syscall,
        tail: &[GFX_SURFACE, REST, PAUSE, INTERRUPT_DISPATCH, TICK_STACK],
    },
    ChainSpec {
        name: "thread-join",
        entry: Entry::Syscall,
        tail: &[
            THREAD_DISPATCH,
            THREAD_JOIN,
            PAUSE,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "thread-wait",
        entry: Entry::Syscall,
        tail: &[
            THREAD_DISPATCH,
            THREAD_WAIT,
            PAUSE,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "thread-exit",
        entry: Entry::Syscall,
        tail: &[
            THREAD_DISPATCH,
            SCHEDULE,
            RESUME_CONTEXT,
            INSTALL_CONTEXT,
            PUBLISH,
            INITIALIZE,
            ADD_FIXED,
        ],
    },
    ChainSpec {
        name: "thread-last-exit",
        entry: Entry::Syscall,
        tail: &[
            THREAD_DISPATCH,
            PROCESS_EXIT,
            EXIT_CURRENT,
            PUBLISH_EXITED,
            TEARDOWN,
        ],
    },
    ChainSpec {
        name: "thread-tls",
        entry: Entry::Syscall,
        tail: &[THREAD_DISPATCH],
    },
    ChainSpec {
        name: "thread-teardown",
        entry: Entry::Syscall,
        tail: &[
            THREAD_DISPATCH,
            PROCESS_EXIT,
            EXIT_CURRENT,
            PUBLISH_EXITED,
            STACK_END,
        ],
    },
    ChainSpec {
        name: "tls-close",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_NET,
            SEND_THE_REST,
            WAIT_FOR_NETWORK,
            PAUSE,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "exec-check",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_SSHD,
            SSHD_EXEC,
            ON_BIG_STACK,
            HASH_RANGE,
            SHARE,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "tls-check",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_NET,
            ON_BIG_STACK,
            HASH_RANGE,
            SHARE,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "tls-to-switch",
        entry: Entry::Syscall,
        tail: &[DISPATCH_NET, ON_BIG_STACK],
    },
    ChainSpec {
        name: "drivers-switch",
        entry: Entry::Drivers,
        tail: &[DRIVER_LOOP, DRIVER_DEEP, ON_BIG_STACK],
    },
    ChainSpec {
        name: "drivers-wait",
        entry: Entry::Drivers,
        tail: &[
            DRIVER_LOOP,
            DRIVER_DEEP,
            PAUSE,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "drivers-check",
        entry: Entry::Drivers,
        tail: &[
            DRIVER_LOOP,
            DRIVER_DEEP,
            ON_BIG_STACK,
            HASH_RANGE,
            SHARE,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "drivers-end",
        entry: Entry::Drivers,
        tail: &[TERMINATE, SCHED_EXIT, PUBLISH_EXITED, TEARDOWN],
    },
    ChainSpec {
        name: "exec-to-switch",
        entry: Entry::Syscall,
        tail: &[DISPATCH_SSHD, SSHD_EXEC, ON_BIG_STACK],
    },
    ChainSpec {
        name: "sshd-start",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_MACHINE,
            SSHD_STATE,
            SSHD_START,
            SSHD_SPAWN,
            LOAD,
            ELF_PARSE,
        ],
    },
    ChainSpec {
        name: "sshd-stop",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_MACHINE,
            SSHD_STATE,
            TERMINATE,
            REAP_ORPHANS,
            REAP,
            RELEASE,
        ],
    },
    ChainSpec {
        name: "save-power-off",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_MACHINE,
            SETTLE,
            COMMIT,
            SAVE,
            FILESTORE_WRITE,
            AHCI_WRITE,
            AHCI_COMMAND,
            AHCI_PROGRAM,
            PAUSE_FOR_OTHERS,
            INTERRUPT_DISPATCH,
            TICK_STACK,
        ],
    },
    ChainSpec {
        name: "trial-power-off",
        entry: Entry::Syscall,
        tail: &[
            DISPATCH_MACHINE,
            CLEAN_END,
            TABLE_MOUNT,
            TABLE_DECODE,
            SHA256,
        ],
    },
];

/// One measured function: its stack reservation and the functions it calls
/// directly (canonical names).
#[derive(Debug)]
struct Function {
    frame: usize,
    callees: BTreeSet<String>,
    /// The ones it ends in with a jump. The rows only take calls.
    tails: BTreeSet<String>,
}

/// Every function in the release disassembly, keyed by canonical name.
#[derive(Debug, Default)]
struct Tables {
    functions: BTreeMap<String, Function>,
    /// Names with more than one codegen instance: refused, never guessed.
    ambiguous: BTreeSet<String>,
}

/// One measured row of the report.
#[derive(Debug)]
pub(crate) struct Row {
    pub(crate) name: &'static str,
    pub(crate) bytes: usize,
    frames: Vec<(&'static str, usize)>,
}

impl Row {
    pub(crate) fn percent(&self) -> f64 {
        100.0 * self.bytes as f64 / KERNEL_STACK_BYTES as f64
    }

    fn breakdown(&self) -> String {
        let frames: Vec<String> = self.frames.iter().map(|(_, b)| b.to_string()).collect();
        let extra = RETURN_ADDRESS_BYTES * self.frames.len().saturating_sub(1) + ENTRY_ALIGN_SLACK;
        format!("{} + {extra}", frames.join(" + "))
    }
}

/// The whole measurement: the rows, the entry term and the threshold used.
#[derive(Debug)]
pub(crate) struct BudgetReport {
    pub(crate) rows: Vec<Row>,
    pub(crate) entry: usize,
    pub(crate) stub: usize,
    pub(crate) isr: usize,
    pub(crate) threshold: usize,
}

impl BudgetReport {
    pub(crate) fn worst(&self) -> &Row {
        self.rows
            .iter()
            .max_by_key(|row| row.bytes)
            .expect("the chain table is never empty")
    }

    pub(crate) fn over_budget(&self) -> bool {
        self.worst().bytes > self.threshold
    }
}

/// Strip the per-link `.llvm.<n>` disambiguator so names are stable across
/// rebuilds (the suffix changes every link).
fn canonical_name(raw: &str) -> &str {
    if let Some(index) = raw.rfind(" (.llvm.") {
        let suffix = &raw[index + " (.llvm.".len()..];
        if let Some(digits) = suffix.strip_suffix(')')
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            return &raw[..index];
        }
    }
    raw
}

/// The first immediate in an operand string (AT&T `$0x10` / Intel `0x10`).
fn immediate(operands: &str) -> Option<usize> {
    for token in operands.split(|c: char| c == ',' || c.is_whitespace()) {
        let token = token.strip_prefix('$').unwrap_or(token);
        if let Some(hex) = token.strip_prefix("0x")
            && let Ok(value) = usize::from_str_radix(hex, 16)
        {
            return Some(value);
        }
        if let Ok(value) = token.parse::<usize>() {
            return Some(value);
        }
    }
    None
}

/// The absolute target of a direct `call`, or `None` for an indirect one.
fn call_target(operands: &str) -> Option<u64> {
    let first = operands.split_whitespace().next()?;
    if first.starts_with('*') {
        return None;
    }
    let hex = first.strip_prefix("0x").unwrap_or(first);
    u64::from_str_radix(hex, 16).ok()
}

/// The mnemonic and operand text of one instruction line, in either the
/// `--no-show-raw-insn` or the raw-bytes layout (the byte-column skip is the
/// same heuristic as the ISA scanner's `instruction_mnemonic`).
fn instruction(line: &str) -> Option<(&str, &str)> {
    let (_, after) = line.split_once(':')?;
    let mut rest = after.trim_start();
    loop {
        let token = rest.split_whitespace().next()?;
        if token.len() <= 2 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            rest = rest[token.len()..].trim_start();
            continue;
        }
        break;
    }
    let mnemonic = rest.split_whitespace().next()?;
    let operands = rest[mnemonic.len()..].trim();
    Some((mnemonic, operands))
}

/// Parse one `objdump -d` disassembly into frame measurements and call edges.
fn parse_disassembly(text: &str) -> Result<Tables, String> {
    // First pass: every function header, in address order, so a forward call
    // target resolves to the function that contains it.
    let mut headers: Vec<(u64, String)> = Vec::new();
    for line in text.lines() {
        let Some((address, rest)) = line.split_once(" <") else {
            continue;
        };
        let Some(name) = rest.strip_suffix(">:") else {
            continue;
        };
        let Ok(address) = u64::from_str_radix(address.trim(), 16) else {
            continue;
        };
        headers.push((address, canonical_name(name).to_string()));
    }
    if headers.is_empty() {
        return Err("no function headers in the disassembly".into());
    }
    headers.sort_by_key(|(address, _)| *address);
    let starts: Vec<u64> = headers.iter().map(|(address, _)| *address).collect();

    let owner = |address: u64| -> Option<&str> {
        let index = starts.partition_point(|start| *start <= address);
        (index != 0).then(|| headers[index - 1].1.as_str())
    };

    let mut tables = Tables::default();
    let mut current: Option<String> = None;
    // Per-function state.
    let mut pushes = 0usize;
    let mut subs = 0usize;
    let mut callees: BTreeSet<String> = BTreeSet::new();
    let mut tails: BTreeSet<String> = BTreeSet::new();
    // `%r11` is a copy of `%rsp`: a frame that takes a loop to reserve begins.
    let mut probe = false;

    let flush = |tables: &mut Tables,
                 current: &Option<String>,
                 pushes: usize,
                 subs: usize,
                 callees: BTreeSet<String>,
                 tails: BTreeSet<String>| {
        if let Some(name) = current {
            let frame = pushes + subs;
            match tables.functions.get_mut(name) {
                None => {
                    let function = Function {
                        frame,
                        callees,
                        tails,
                    };
                    tables.functions.insert(name.clone(), function);
                }
                Some(existing) => {
                    // Several codegen instances of one canonical name: the
                    // gate refuses the name, but keeps merging the call edges.
                    tables.ambiguous.insert(name.clone());
                    existing.frame = existing.frame.max(frame);
                    existing.callees.extend(callees);
                    existing.tails.extend(tails);
                }
            }
        }
    };

    for line in text.lines() {
        if let Some((address, rest)) = line.split_once(" <")
            && let Some(name) = rest.strip_suffix(">:")
            && u64::from_str_radix(address.trim(), 16).is_ok()
        {
            flush(
                &mut tables,
                &current,
                pushes,
                subs,
                std::mem::take(&mut callees),
                std::mem::take(&mut tails),
            );
            current = Some(canonical_name(name).to_string());
            pushes = 0;
            subs = 0;
            probe = false;
            continue;
        }
        let Some((mnemonic, operands)) = instruction(line) else {
            continue;
        };
        if current.is_none() {
            continue;
        }
        let mnemonic = mnemonic.to_ascii_lowercase();
        // Every push counts, wherever it is: `isr_common` starts with `cld`,
        // and a function with an early way out saves its registers after it.
        if mnemonic.starts_with("push") {
            pushes += 8;
        }
        if mnemonic.starts_with("sub") {
            // Every reservation is summed: a second `sub` after a stack probe
            // (`subq $4096; …; subq $88`) is real sustained frame, and a
            // transient alignment `sub $8` only over-approximates.
            let registers = operands.replace([' ', '%'], "");
            if registers.contains("rsp")
                && let Some(bytes) = immediate(operands)
            {
                subs += bytes;
            }
            // A frame of many pages: `%r11` gets where it ends, and one
            // `subq $4096, %rsp` runs until there. That one is counted above.
            if probe
                && registers.contains("r11")
                && let Some(bytes) = immediate(operands)
            {
                subs += bytes.saturating_sub(PROBE_BYTES);
            }
        }
        if mnemonic.starts_with("call")
            && let Some(target) = call_target(operands)
            && let Some(callee) = owner(target)
        {
            callees.insert(callee.to_string());
        }
        if mnemonic.starts_with('j')
            && let Some(next) = call_target(operands).and_then(owner)
            && current.as_deref() != Some(next)
        {
            tails.insert(next.to_string());
        }
        probe = mnemonic.starts_with("mov")
            && matches!(
                operands.replace([' ', '%'], "").as_str(),
                "rsp,r11" | "r11,rsp"
            );
    }
    flush(&mut tables, &current, pushes, subs, callees, tails);
    Ok(tables)
}

/// Is the `caller → RUST_ALLOC` hop folded into `caller` by inlining?
///
/// The one codegen-dependent hop the model tolerates. The stack-budget
/// gate's property is the worst-case per-PID stack depth (STOP 6), measured
/// over chains whose every hop must be a real `call` in the release binary —
/// a frame the disassembly cannot see cannot be measured. That requirement
/// is wrong for exactly one hop: the global-allocator shim. Its call sites
/// are compiler-generated (every `alloc`-lowering in the kernel), so no
/// kernel-source attribute can pin them, and rustc is free to inline the
/// shim into its caller — it has flipped between "real edge" and "inlined"
/// four times now (see the [`RUST_ALLOC`] comment), each flip failing the
/// gate on a binary whose true worst-case stack path had not moved.
///
/// When the edge `caller → __rust_alloc` is absent BUT `caller` calls the
/// shim's own callee ([`HEAP_ALLOCATE`]) directly, the only way that call
/// can exist is the inlined shim: no kernel source names
/// `allocate_first_fit` — the sole path to it is the `#[global_allocator]`
/// entry rustc lowers to `__rust_alloc`. The caller's measured frame already
/// carries the inlined body's reservation (the parser sums every `sub` in
/// the function body, transient ones included), so the honest model of the
/// binary is the chain WITHOUT the shim hop: one frame less and one return
/// address less, both really gone from the stack. The property is
/// unchanged — the row still walks the allocation path end-to-end with
/// measured frames, every other hop must still be a real call, and without
/// the positive heap-call evidence a missing shim edge still fails the gate.
fn alloc_shim_folded(tables: &Tables, caller: &str, next: &str) -> bool {
    if next != RUST_ALLOC {
        return false;
    }
    let caller = tables.functions.get(caller);
    let calls_shim = caller.is_some_and(|f| f.callees.contains(RUST_ALLOC));
    let calls_heap = caller.is_some_and(|f| f.callees.contains(HEAP_ALLOCATE));
    !calls_shim && calls_heap
}

/// Resolve one canonical name, refusing a name the release built twice.
fn resolve<'a>(tables: &'a Tables, name: &str) -> Result<&'a Function, String> {
    let function = tables
        .functions
        .get(name)
        .ok_or_else(|| format!("the release kernel has no function named `{name}`"))?;
    if tables.ambiguous.contains(name) {
        return Err(format!(
            "`{name}` has several codegen instances in the release kernel; \
             the model cannot pick one"
        ));
    }
    Ok(function)
}

/// Callers of a canonical name across the whole disassembly.
fn callers_of<'a>(tables: &'a Tables, name: &str) -> BTreeSet<&'a str> {
    tables
        .functions
        .iter()
        .filter(|(_, function)| function.callees.contains(name))
        .map(|(caller, _)| caller.as_str())
        .collect()
}

/// Can `target` be reached from `root` through direct calls **without**
/// passing through `on_big_stack`? The switch's worker runs on the 64 KiB
/// stack, so the search never expands `on_big_stack`'s callees.
fn reachable_without_switch(tables: &Tables, root: &str, target: &str) -> bool {
    let mut pending = vec![root];
    let mut visited = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if name == target {
            return true;
        }
        if name == ON_BIG_STACK || !visited.insert(name) {
            continue;
        }
        if let Some(function) = tables.functions.get(name) {
            pending.extend(function.callees.iter().map(String::as_str));
        }
    }
    false
}

/// The interrupt inside a system call: `int 129` or a tick, not a `call`.
fn enters_again(from: &str, to: &str) -> bool {
    matches!(from, PAUSE | PAUSE_FOR_OTHERS | SHARE | WINDOW) && to == INTERRUPT_DISPATCH
}

/// The hops the disassembly cannot show. The first: `interrupt_dispatch`
/// reaches the vector hook through the IDT (a stored address, not a `call`).
fn declared_entry_hop(from: &str, to: &str) -> bool {
    (from == INTERRUPT_DISPATCH
        && matches!(
            to,
            SYSCALL_HOOK | FAULT_HOOK | FAULT_RESUME | FIRST_FRAME | RESET
        ))
        // LLVM emits the ordinary NR_EXIT arm as a tail `jmp` to the shared
        // adapter. Keeping the hook's terms is conservative; refusing to see
        // the edge would make the teardown measurement fail closed for the
        // wrong reason. Last-thread dispatch uses an ordinary call instead.
        || (from == SYSCALL_HOOK && to == PROCESS_EXIT)
        // The disk's dispatch is a tail `jmp` too: summing both frames is more
        // than the stack it uses.
        || (from == DISK_READ && to == PCI_IDE_READ)
        || enters_again(from, to)
}

/// A row that saves a file goes down to the AHCI driver. The same on the
/// MacBook's disk, by each way that ends in a wait.
fn on_the_other_disk(tail: &[&'static str]) -> Vec<Vec<&'static str>> {
    const AHCI: [&str; 3] = [AHCI_WRITE, AHCI_COMMAND, AHCI_PROGRAM];
    let Some(at) = tail.windows(AHCI.len()).position(|part| part == AHCI) else {
        return Vec::new();
    };
    [IDE_DMA, IDE_PORT, IDE_RECOVER]
        .into_iter()
        .map(|last| {
            let mut other = tail.to_vec();
            other.splice(at..at + AHCI.len(), [PCI_IDE_WRITE, IDE_TRANSFER, last]);
            other
        })
        .collect()
}

/// The bytes of one chain, whose every hop must be in the binary.
fn measure(
    tables: &Tables,
    entry: usize,
    spec: &ChainSpec,
    tail: &[&'static str],
) -> Result<Row, String> {
    let mut path: Vec<&'static str> = spec.entry.prefix().to_vec();
    path.extend_from_slice(tail);
    // Which path entries did rustc fold into their caller? Only the
    // allocator shim folds, and only on the positive evidence of
    // [`alloc_shim_folded`] — see its docs for the property.
    let folded: Vec<bool> = path
        .iter()
        .enumerate()
        .map(|(index, name)| index > 0 && alloc_shim_folded(tables, path[index - 1], name))
        .collect();
    let mut frames = Vec::new();
    let mut bytes = match spec.entry {
        Entry::Loader | Entry::Saver | Entry::Drivers => LOADER_BYTES,
        _ => entry + ENTRY_ALIGN_SLACK,
    };
    for (index, name) in path.iter().enumerate() {
        if folded[index] {
            // The shim's reservation lives inside the caller's measured
            // frame; the row walks the binary's real path without it.
            continue;
        }
        let function = resolve(tables, name)?;
        frames.push((*name, function.frame));
        let Some(next) = path.get(index + 1).copied() else {
            continue;
        };
        if enters_again(name, next) {
            bytes += entry + ENTRY_ALIGN_SLACK;
        }
        if folded[index + 1] || declared_entry_hop(name, next) || function.callees.contains(next) {
            continue;
        }
        if next == RUST_ALLOC {
            return Err(format!(
                "chain `{}`: `{name}` does not call `{next}` in the release kernel, \
                 and no inlined-shim evidence (a direct `{HEAP_ALLOCATE}` call from \
                 `{name}`) replaces it",
                spec.name
            ));
        }
        return Err(format!(
            "chain `{}`: `{name}` does not call `{next}` in the release kernel",
            spec.name
        ));
    }
    bytes += frames.iter().map(|(_, frame)| *frame).sum::<usize>();
    // One return address per edge beyond the ISR's own call; a folded
    // hop is one call the binary no longer makes.
    bytes +=
        RETURN_ADDRESS_BYTES * (path.len() - 1 - folded.iter().filter(|folded| **folded).count());
    Ok(Row {
        name: spec.name,
        bytes,
        frames,
    })
}

/// Measure every row against a threshold. `cargo xtask check` passes the
/// STOP-6 threshold; the host tests pass their own to prove a mutation flips
/// the verdict.
fn evaluate_with_threshold(text: &str, threshold: usize) -> Result<BudgetReport, String> {
    let tables = parse_disassembly(text)?;
    let isr = resolve(&tables, ISR_COMMON)?.frame;
    let stub = resolve(&tables, ISR_SYSCALL_STUB)?.frame;
    // CPU frame + the stub's vector/error pushes + the saved GPRs + the ISR's
    // return address into `interrupt_dispatch`.
    let entry = CPU_ENTRY_BYTES + stub + isr + RETURN_ADDRESS_BYTES;

    let mut rows = Vec::new();
    for spec in CHAINS {
        let mut row = measure(&tables, entry, spec, spec.tail)?;
        // The worst of the disks is the one that counts.
        for tail in on_the_other_disk(spec.tail) {
            let other = measure(&tables, entry, spec, &tail)?;
            if other.bytes > row.bytes {
                row = other;
            }
        }
        rows.push(row);
    }

    // The TLS handshake must be unreachable from every per-PID entry without
    // the bigstack switch: the rows above stop at `on_big_stack`, so a direct
    // call path into `open_soft` would leave a whole chain unaccounted.
    for root in [DISPATCH_INNER, SYSCALL_HOOK, INTERRUPT_DISPATCH, DRIVER_RUN] {
        if reachable_without_switch(&tables, root, TLS_OPEN) {
            return Err(format!(
                "`{TLS_OPEN}` is reachable from `{root}` without passing through `{ON_BIG_STACK}`"
            ));
        }
    }
    // The switch row models the worker handoff: `tls_worker` is the function
    // on_big_stack invokes through its pointer, and nothing calls it directly.
    let tls_callers = callers_of(&tables, TLS_OPEN);
    if !tls_callers.contains(TLS_WORKER) {
        return Err(format!(
            "the model expects `{TLS_WORKER}` to call `{TLS_OPEN}`, found {tls_callers:?}"
        ));
    }
    let worker_callers = callers_of(&tables, TLS_WORKER);
    if !worker_callers.is_empty() {
        return Err(format!(
            "`{TLS_WORKER}` must run only through the worker pointer, \
             but it is called directly by {worker_callers:?}"
        ));
    }

    Ok(BudgetReport {
        rows,
        entry,
        stub,
        isr,
        threshold,
    })
}

/// TEMPORARY (issue #96): the screen of the temporary install, which runs on
/// the boot stack below `kernel_main`.
const INSTALL_SCREEN: &str = "kernel::install::beside::run";
const KERNEL_MAIN: &str = "kernel_main";
/// `stack_bottom` in `kernel/src/entry.S`.
const BOOT_STACK_BYTES: usize = 128 * 1024;
/// Half of it: the measure already counts circles whole, but not what is behind
/// a pointer.
const BOOT_THRESHOLD_BYTES: usize = BOOT_STACK_BYTES / 2;

/// The install screen, with all it calls.
#[derive(Debug)]
struct ScreenReport {
    /// The largest frame.
    largest: (String, usize),
    /// From the top of the boot stack, with a tick at the deepest place.
    bytes: usize,
}

impl ScreenReport {
    fn refusal(&self) -> Option<String> {
        let (name, frame) = &self.largest;
        if *frame > STOP_THRESHOLD_BYTES {
            return Some(format!(
                "the frame of `{name}` is {frame} B, above {STOP_THRESHOLD_BYTES} B"
            ));
        }
        (self.bytes > BOOT_THRESHOLD_BYTES).then(|| {
            format!(
                "it goes {} B down the boot stack, above {BOOT_THRESHOLD_BYTES} B",
                self.bytes
            )
        })
    }
}

/// Follow every call and tail jump from [`INSTALL_SCREEN`]. A call through a
/// pointer has no target in the disassembly, so what is behind one is missing.
fn install_screen(tables: &Tables) -> Result<ScreenReport, String> {
    let above = resolve(tables, KERNEL_MAIN)?;
    resolve(tables, INSTALL_SCREEN)?;
    if !above.callees.contains(INSTALL_SCREEN) {
        return Err(format!(
            "`{KERNEL_MAIN}` does not call `{INSTALL_SCREEN}` in this kernel"
        ));
    }
    let interrupt = [ISR_SYSCALL_STUB, ISR_COMMON, INTERRUPT_DISPATCH, TICK_STACK]
        .iter()
        .try_fold(CPU_ENTRY_BYTES + ENTRY_ALIGN_SLACK, |sum, name| {
            Ok::<_, String>(sum + resolve(tables, name)?.frame + RETURN_ADDRESS_BYTES)
        })?;
    let reached = reached_from(tables, INSTALL_SCREEN);
    let largest = reached
        .iter()
        .map(|name| (name.to_string(), tables.functions[*name].frame))
        .max_by_key(|(_, frame)| *frame)
        .expect("the screen reaches itself");
    let all: BTreeMap<_, _> = reached
        .iter()
        .map(|name| (*name, reached_from(tables, name)))
        .collect();
    let below = deepest(tables, &all, &mut BTreeMap::new(), INSTALL_SCREEN);
    Ok(ScreenReport {
        largest,
        bytes: above.frame + RETURN_ADDRESS_BYTES + below + interrupt,
    })
}

fn next_of<'a>(tables: &'a Tables, name: &str) -> impl Iterator<Item = &'a str> {
    let function = tables.functions.get(name);
    function
        .into_iter()
        .flat_map(|function| function.callees.iter().chain(&function.tails))
        .map(String::as_str)
}

/// `root`, and what it ends up calling.
fn reached_from<'a>(tables: &'a Tables, root: &'a str) -> BTreeSet<&'a str> {
    let mut pending = vec![root];
    let mut reached = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if reached.insert(name) {
            pending.extend(next_of(tables, name));
        }
    }
    reached
}

/// The bytes that `name` and what it calls can have on the stack. Functions
/// that call each other in a circle count once each, all of them together.
fn deepest<'a>(
    tables: &'a Tables,
    all: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    known: &mut BTreeMap<&'a str, usize>,
    name: &'a str,
) -> usize {
    if let Some(bytes) = known.get(name) {
        return *bytes;
    }
    let circle: Vec<&str> = all[name]
        .iter()
        .copied()
        .filter(|other| all[other].contains(name))
        .collect();
    let own: usize = circle
        .iter()
        .map(|member| tables.functions[*member].frame + RETURN_ADDRESS_BYTES)
        .sum();
    let below = circle
        .iter()
        .flat_map(|member| next_of(tables, member))
        .filter(|next| !circle.contains(next))
        .map(|next| deepest(tables, all, known, next))
        .max()
        .unwrap_or(0);
    for member in circle {
        known.insert(member, own + below);
    }
    own + below
}

/// Production evaluation: the repository's STOP-6 threshold.
fn evaluate(text: &str) -> Result<BudgetReport, String> {
    evaluate_with_threshold(text, STOP_THRESHOLD_BYTES)
}

/// Run `objdump -d` over the ELF (the same host tool the ISA scanner uses).
fn disassemble(elf: &Path) -> Result<String, String> {
    let path = elf.display().to_string();
    for extra in [
        &["--no-show-raw-insn", "--demangle"][..],
        &["--demangle"][..],
    ] {
        let output = Command::new("objdump")
            .arg("-d")
            .args(extra)
            .arg(&path)
            .output()
            .map_err(|e| format!("cannot run objdump: {e}"))?;
        if output.status.success() {
            return String::from_utf8(output.stdout)
                .map_err(|e| format!("objdump produced non-UTF-8 output: {e}"));
        }
        if extra.len() == 1 {
            return Err(format!(
                "objdump failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
    }
    Err("objdump produced no output".into())
}

/// The `check` gate: measure the release kernel just built and enforce
/// STOP 6. Wired right after the kernel ISA scan, so it always reads the
/// artifact `build_kernel` produced.
pub(crate) fn release_stack_budget(root: &Path) -> bool {
    built_kernel(root).is_some_and(|text| within_budget(&text))
}

/// TEMPORARY (issue #96): the same for the kernel with `temporary-install`,
/// which has to be the one just built, and then its install screen.
pub(crate) fn temporary_stack_budget(root: &Path) -> bool {
    println!("xtask check: stack budget of the kernel with `temporary-install`:");
    let Some(text) = built_kernel(root) else {
        return false;
    };
    if !within_budget(&text) {
        return false;
    }
    let screen = parse_disassembly(&text).and_then(|tables| install_screen(&tables));
    let refusal = match &screen {
        Ok(report) => report.refusal(),
        Err(e) => Some(e.clone()),
    };
    if let Some(e) = refusal {
        eprintln!("xtask check: stack budget gate FAILED — the install screen: {e}");
        return false;
    }
    if let Ok(report) = screen {
        println!(
            "xtask check: stack budget of the install screen PASSED — largest frame {} B \
             of {STOP_THRESHOLD_BYTES} B (`{}`), {} B of {BOOT_THRESHOLD_BYTES} B down the \
             boot stack",
            report.largest.1, report.largest.0, report.bytes
        );
    }
    true
}

/// The disassembly of the kernel that was built last.
fn built_kernel(root: &Path) -> Option<String> {
    let elf = root.join("target/x86_64-unknown-none/release/kernel");
    if !elf.is_file() {
        eprintln!(
            "xtask check: stack budget gate FAILED — no kernel ELF at {} \
             (build_kernel must run first)",
            elf.display()
        );
        return None;
    }
    disassemble(&elf)
        .inspect_err(|e| {
            eprintln!(
                "xtask check: stack budget gate FAILED for {}: {e}",
                elf.display()
            );
        })
        .ok()
}

/// Measure the rows and say them.
fn within_budget(text: &str) -> bool {
    let report = match evaluate(text) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("xtask check: stack budget gate FAILED: {e}");
            return false;
        }
    };
    println!(
        "xtask check: stack budget (release-derived) — entry term {} B \
         (CPU {} + isr_128 {} + isr_common {} + RA {}), STOP 6 = {} B",
        report.entry,
        CPU_ENTRY_BYTES,
        report.stub,
        report.isr,
        RETURN_ADDRESS_BYTES,
        report.threshold
    );
    for row in &report.rows {
        println!(
            "  {:<14} {:>6} B {:>6.2}%  [{}]",
            row.name,
            row.bytes,
            row.percent(),
            row.breakdown()
        );
    }
    let worst = report.worst();
    if report.over_budget() {
        eprintln!(
            "xtask check: stack budget gate FAILED — worst chain `{}` is {} B = {:.2}% \
             of the {} B per-PID stack, above STOP 6 ({}% = {} B)",
            worst.name,
            worst.bytes,
            worst.percent(),
            KERNEL_STACK_BYTES,
            STOP_PERCENT,
            report.threshold
        );
        false
    } else {
        println!(
            "xtask check: stack budget gate PASSED — worst chain `{}` is {} B = {:.2}% \
             (STOP 6 = {} B)",
            worst.name,
            worst.bytes,
            worst.percent(),
            report.threshold
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One synthetic function for the host fixtures.
    struct Fake<'a> {
        name: &'a str,
        pushes: usize,
        sub: usize,
        calls: &'a [&'a str],
    }

    /// Emit an objdump-shaped disassembly: one header per function, then its
    /// prologue and its direct calls at sequential fake addresses.
    fn synthetic(functions: &[Fake<'_>]) -> String {
        let base = 0x1000u64;
        let stride = 0x100u64;
        let address = |index: usize| base + stride * index as u64;
        let mut out = String::new();
        for (index, function) in functions.iter().enumerate() {
            let start = address(index);
            out.push_str(&format!("{start:016x} <{}>:\n", function.name));
            let mut offset = 0u64;
            for _ in 0..function.pushes {
                out.push_str(&format!("  {:x}:\tpushq\t%rbp\n", start + offset));
                offset += 1;
            }
            if function.sub != 0 {
                out.push_str(&format!(
                    "  {:x}:\tsubq\t${}, %rsp\n",
                    start + offset,
                    function.sub
                ));
                offset += 4;
            }
            for callee in function.calls {
                let target = functions
                    .iter()
                    .position(|candidate| candidate.name == *callee)
                    .unwrap_or_else(|| panic!("fixture call to unknown `{callee}`"));
                out.push_str(&format!(
                    "  {:x}:\tcallq\t0x{:x} <{callee}>\n",
                    start + offset,
                    address(target)
                ));
                offset += 5;
            }
            out.push_str(&format!("  {:x}:\tretq\n", start + offset));
        }
        out
    }

    /// A complete, internally consistent model fixture: every chain name and
    /// edge from [`CHAINS`] plus the TLS caller pair, `frame` bytes each.
    /// `dropped` removes one edge, `extra` adds edges/functions on top.
    struct Fixture<'a> {
        dispatch_inner_frame: usize,
        /// `ADD_RECORDS`'s frame — the caller the alloc-shim fold grows.
        alloc_caller_frame: usize,
        dropped: Option<(&'a str, &'a str)>,
        extra_edges: &'a [(&'a str, &'a str)],
        extra_functions: &'a [&'a str],
    }

    impl<'a> Fixture<'a> {
        fn baseline() -> Fixture<'static> {
            Fixture {
                dispatch_inner_frame: 440,
                alloc_caller_frame: 100,
                dropped: None,
                extra_edges: &[],
                extra_functions: &[],
            }
        }

        fn text(&self) -> String {
            let mut functions: Vec<Fake<'_>> = vec![
                Fake {
                    name: ISR_COMMON,
                    pushes: 15,
                    sub: 0,
                    calls: &[],
                },
                Fake {
                    name: ISR_SYSCALL_STUB,
                    pushes: 2,
                    sub: 0,
                    calls: &[],
                },
                Fake {
                    name: TLS_WORKER,
                    pushes: 0,
                    sub: 80,
                    calls: &[TLS_OPEN],
                },
                Fake {
                    name: TLS_OPEN,
                    pushes: 0,
                    sub: 80,
                    calls: &[],
                },
            ];
            let mut edges: Vec<(&str, &str)> = vec![(TLS_WORKER, TLS_OPEN)];
            let mut paths = Vec::new();
            for spec in CHAINS {
                for tail in [vec![spec.tail.to_vec()], on_the_other_disk(spec.tail)].concat() {
                    paths.push([spec.entry.prefix(), &tail].concat());
                }
            }
            for path in &paths {
                for pair in path.windows(2) {
                    edges.push((pair[0], pair[1]));
                }
            }
            edges.extend_from_slice(self.extra_edges);
            let names = paths.into_iter().flatten();
            let mut seen: BTreeSet<&str> = [ISR_COMMON, ISR_SYSCALL_STUB, TLS_WORKER, TLS_OPEN]
                .into_iter()
                .collect();
            for name in names.chain(self.extra_functions.iter().copied()) {
                if !seen.insert(name) {
                    continue;
                }
                let calls: Vec<&str> = edges
                    .iter()
                    .filter(|(from, to)| *from == name && Some((*from, *to)) != self.dropped)
                    .map(|(_, to)| *to)
                    .collect();
                let sub = if name == DISPATCH_INNER {
                    self.dispatch_inner_frame
                } else if name == ADD_RECORDS {
                    self.alloc_caller_frame
                } else {
                    100
                };
                functions.push(Fake {
                    name,
                    pushes: 0,
                    sub,
                    calls: Box::leak(calls.into_boxed_slice()),
                });
            }
            synthetic(&functions)
        }
    }

    #[test]
    fn the_stack_size_and_threshold_are_mmpolicy_s() {
        assert_eq!(KERNEL_STACK_BYTES, mmpolicy::KERNEL_STACK_BYTES);
        assert_eq!(STOP_THRESHOLD_BYTES, 4_915);
    }

    #[test]
    fn a_prologue_is_pushes_plus_every_sub() {
        let text = synthetic(&[
            Fake {
                name: "demo::f",
                pushes: 2,
                sub: 16,
                calls: &["demo::g"],
            },
            Fake {
                name: "demo::g",
                pushes: 1,
                sub: 0,
                calls: &[],
            },
        ]);
        let tables = parse_disassembly(&text).expect("parses");
        assert_eq!(tables.functions["demo::f"].frame, 32);
        assert_eq!(tables.functions["demo::g"].frame, 8);
        assert!(tables.functions["demo::f"].callees.contains("demo::g"));
    }

    #[test]
    fn a_push_after_another_instruction_is_counted() {
        let text = "\
0000000000001000 <demo::f>:
  1000:\tcld
  1001:\tcmpq\t$2, (%rdi)
  1005:\tje\t0x1010 <demo::f+0x10>
  1007:\tpushq\t%rbp
  1008:\tpushq\t%rbx
  1009:\tsubq\t$56, %rsp
  1010:\tretq
";
        let tables = parse_disassembly(text).expect("parses");
        assert_eq!(tables.functions["demo::f"].frame, 16 + 56);
    }

    #[test]
    fn a_second_reservation_after_a_stack_probe_is_counted() {
        let text = "\
0000000000001000 <demo::f>:
  1000:\tpushq\t%rbp
  1001:\tsubq\t$4096, %rsp
  1009:\tmovq\t$0, (%rsp)
  100e:\tsubq\t$88, %rsp
  1012:\tretq
";
        let tables = parse_disassembly(text).expect("parses");
        assert_eq!(tables.functions["demo::f"].frame, 8 + 4096 + 88);
    }

    /// Above 4 pages LLVM reserves in a loop. Counting its body once hid a
    /// frame of 49 KiB in the temporary install (issue #96).
    #[test]
    fn a_frame_reserved_in_a_loop_is_counted_whole() {
        let text = "\
0000000000001000 <demo::f>:
  1000:\tpushq\t%rbp
  1001:\tmovq\t%rsp, %r11
  1004:\tsubq\t$49152, %r11            # imm = 0xC000
  100b:\tsubq\t$4096, %rsp             # imm = 0x1000
  1012:\tmovq\t$0, (%rsp)
  101a:\tcmpq\t%r11, %rsp
  101d:\tjne\t0x100b <demo::f+0xb>
  101f:\tsubq\t$40, %rsp
  1023:\tsubq\t$64, %r11
  1027:\tretq
";
        let tables = parse_disassembly(text).expect("parses");
        assert_eq!(tables.functions["demo::f"].frame, 8 + 49_152 + 40);
        assert!(tables.functions["demo::f"].tails.is_empty());
    }

    /// The screen, one deep branch with a circle in it, and a shallow one.
    fn screen(leaf: usize) -> Result<ScreenReport, String> {
        let fake = |name, sub, calls| Fake {
            name,
            pushes: 0,
            sub,
            calls,
        };
        let text = synthetic(&[
            fake(ISR_COMMON, 120, &[]),
            fake(ISR_SYSCALL_STUB, 16, &[]),
            fake(INTERRUPT_DISPATCH, 100, &[]),
            fake(TICK_STACK, 100, &[]),
            fake(KERNEL_MAIN, 1000, &[INSTALL_SCREEN]),
            fake(INSTALL_SCREEN, 200, &["demo::a", "demo::leaf"]),
            fake("demo::a", 300, &["demo::b"]),
            fake("demo::b", 400, &["demo::a", "demo::c"]),
            fake("demo::c", 500, &[]),
            fake("demo::leaf", leaf, &[]),
        ]);
        install_screen(&parse_disassembly(&text)?)
    }

    #[test]
    fn the_install_screen_is_measured_down_to_its_deepest_call() {
        let interrupt = 40 + 15 + 120 + 16 + 100 + 100 + 4 * 8;
        let report = screen(50).unwrap();
        assert_eq!(report.largest, ("demo::c".into(), 500));
        assert_eq!(
            report.bytes,
            1000 + 200 + 300 + 400 + 500 + 5 * 8 + interrupt
        );
        assert_eq!(report.refusal(), None);
        // One frame is enough to refuse it, and so are many small ones.
        assert_eq!(screen(STOP_THRESHOLD_BYTES).unwrap().refusal(), None);
        let refusal = screen(STOP_THRESHOLD_BYTES + 1).unwrap().refusal();
        assert!(refusal.unwrap().contains("demo::leaf"));
        let deep = |bytes| ScreenReport {
            largest: (String::new(), 0),
            bytes,
        };
        assert_eq!(deep(BOOT_THRESHOLD_BYTES).refusal(), None);
        assert!(deep(BOOT_THRESHOLD_BYTES + 1).refusal().is_some());
        // A kernel without the screen is not one that passes.
        let normal = parse_disassembly(&Fixture::baseline().text()).unwrap();
        assert!(install_screen(&normal).is_err());
    }

    #[test]
    fn a_jump_to_another_function_is_followed() {
        let text = "\
0000000000001000 <demo::f>:
  1000:\tjne\t0x1010 <demo::f+0x10>
  1010:\tjmp\t0x2000 <demo::g>
0000000000002000 <demo::g>:
  2000:\tretq
";
        let tables = parse_disassembly(text).expect("parses");
        assert!(tables.functions["demo::f"].callees.is_empty());
        assert_eq!(
            reached_from(&tables, "demo::f"),
            BTreeSet::from(["demo::f", "demo::g"])
        );
    }

    #[test]
    fn the_boot_stack_is_the_one_of_entry_s() {
        let entry = include_str!("../../kernel/src/entry.S");
        assert!(entry.contains(&format!("stack_bottom: .skip {BOOT_STACK_BYTES}\n")));
    }

    /// The other kernel is built last, because what follows takes that one.
    #[test]
    fn check_measures_both_kernels() {
        let build = include_str!("build.rs");
        let at = |text: &str| build.find(text).unwrap_or_else(|| panic!("no {text}"));
        let temporary = at("&& stack_budget::temporary_stack_budget(root)");
        assert!(at("&& build_temporary_kernel(root)") < temporary);
        assert!(temporary < at("&& build_kernel(root)\n"));
        assert!(at("&& build_kernel(root)\n") < at("&& stack_budget::release_stack_budget(root)"));
    }

    #[test]
    fn intel_syntax_reservations_parse_too() {
        let text = "\
0000000000001000 <demo::f>:
  1000:\tpush\trbp
  1001:\tsub\trsp,0x18
  1005:\tcall\t2000 <demo::g>
0000000000002000 <demo::g>:
  2000:\tret
";
        let tables = parse_disassembly(text).expect("parses");
        assert_eq!(tables.functions["demo::f"].frame, 8 + 24);
        assert!(tables.functions["demo::f"].callees.contains("demo::g"));
    }

    #[test]
    fn llvm_disambiguators_are_stripped() {
        assert_eq!(canonical_name("a::b (.llvm.123)"), "a::b");
        assert_eq!(canonical_name("a::b"), "a::b");
        assert_eq!(canonical_name("a::b (.llvm.x)"), "a::b (.llvm.x)");
    }

    #[test]
    fn a_missing_symbol_is_an_error() {
        let text = synthetic(&[Fake {
            name: ISR_COMMON,
            pushes: 15,
            sub: 0,
            calls: &[],
        }]);
        let error = evaluate(&text).expect_err("the stub is missing");
        assert!(error.contains(ISR_SYSCALL_STUB), "{error}");
    }

    #[test]
    fn an_ambiguous_symbol_is_an_error() {
        let text = "\
0000000000001000 <demo::f (.llvm.1)>:
  1000:\tretq
0000000000002000 <demo::f (.llvm.2)>:
  2000:\tretq
";
        let tables = parse_disassembly(text).expect("parses");
        let error = resolve(&tables, "demo::f").expect_err("two instances");
        assert!(error.contains("several codegen instances"), "{error}");
    }

    #[test]
    fn a_missing_call_edge_is_an_error() {
        let fixture = Fixture {
            dropped: Some((SYS_MMAP, INITIALIZE)),
            ..Fixture::baseline()
        };
        let error = evaluate(&fixture.text()).expect_err("the mmap edge is gone");
        assert!(error.contains("chain `mmap`"), "{error}");
        assert!(
            error.contains(SYS_MMAP) && error.contains(INITIALIZE),
            "{error}"
        );
    }

    /// The alloc-shim fold ([`alloc_shim_folded`]): when rustc inlines
    /// `__rust_alloc` into its caller (the four-times-observed flip the
    /// [`RUST_ALLOC`] comment documents), the caller's direct heap call is
    /// the positive evidence, and the gate must measure the binary's real
    /// path instead of refusing a legitimate build: the caller's frame —
    /// which now carries the inlined shim's reservation — plus the
    /// untouched heap chain, minus the shim frame and the return address
    /// the binary no longer spends.
    #[test]
    fn an_inlined_alloc_shim_is_folded_into_its_caller() {
        // The caller's frame grew by the inlined shim's reservation
        // (100 → 180 B here, an 80 B body), and the shim edge is gone
        // while the direct heap call appeared — the fold's evidence.
        let fixture = Fixture {
            alloc_caller_frame: 180,
            dropped: Some((ADD_RECORDS, RUST_ALLOC)),
            extra_edges: &[(ADD_RECORDS, HEAP_ALLOCATE)],
            ..Fixture::baseline()
        };
        let report = evaluate(&fixture.text())
            .expect("a direct heap call is positive evidence of the inlined shim");
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "record-alloc")
            .expect("record-alloc row");
        // The binary's real path: prefix (3 frames) + SPAWN + ADD_RECORDS
        // (shim inside) + HEAP_ALLOCATE + HOLE_ALLOCATE — 7 measured frames,
        // 6 real calls.
        let frames: usize = [440, 100, 100, 100, 180, 100, 100].iter().sum();
        assert_eq!(
            row.bytes,
            report.entry + ENTRY_ALIGN_SLACK + frames + RETURN_ADDRESS_BYTES * 6,
            "the folded row must be the binary's real path, not a guess"
        );
        // The reservation moved, the walk did not get shorter: the path
        // still reaches `HOLE_ALLOCATE` through measured frames.
        assert_eq!(
            row.frames.last().map(|(name, _)| *name),
            Some(HOLE_ALLOCATE),
            "the alloc path must still be walked end-to-end"
        );
    }

    /// A missing shim edge WITHOUT the heap-call evidence is still an
    /// error — the fold fires on positive evidence only, never on absence.
    #[test]
    fn a_missing_alloc_shim_edge_without_evidence_is_refused() {
        let fixture = Fixture {
            dropped: Some((ADD_RECORDS, RUST_ALLOC)),
            ..Fixture::baseline()
        };
        let error = evaluate(&fixture.text()).expect_err("no shim edge and no evidence");
        assert!(error.contains("chain `record-alloc`"), "{error}");
        assert!(error.contains(RUST_ALLOC), "{error}");
        assert!(
            error.contains(HEAP_ALLOCATE) && error.contains("inlined-shim evidence"),
            "the error must name the evidence that would legitimise the fold: {error}"
        );
    }

    /// The accumulation adds the entry term and every frame. Assigning the
    /// frame sum to `bytes` instead of adding it (`bytes = frames…sum()`)
    /// leaves the growth test green because that test only compares a delta;
    /// this one pins the absolute totals.
    #[test]
    fn a_chain_total_keeps_the_entry_term_and_every_frame() {
        let report = evaluate(&Fixture::baseline().text()).expect("baseline model");
        assert_eq!(
            report.entry,
            40 + 2 * 8 + 15 * 8 + 8,
            "CPU + stub + GPRs + RA"
        );
        for (row, spec) in report.rows.iter().zip(CHAINS) {
            let frames: usize = row.frames.iter().map(|(_, frame)| *frame).sum();
            let interrupt = report.entry + ENTRY_ALIGN_SLACK;
            let entered = match spec.entry {
                Entry::Loader | Entry::Saver | Entry::Drivers => LOADER_BYTES,
                _ => interrupt,
            };
            // A chain that lets the others run is interrupted once more.
            let again = spec
                .tail
                .iter()
                .filter(|name| **name == INTERRUPT_DISPATCH)
                .count();
            assert_eq!(
                row.bytes,
                entered
                    + again * interrupt
                    + frames
                    + RETURN_ADDRESS_BYTES * (row.frames.len() - 1),
                "row `{}` must include the entry term and every frame",
                row.name
            );
        }
        let spawn = report
            .rows
            .iter()
            .find(|row| row.name == "spawn")
            .expect("spawn row");
        // 7 names: six 100 B frames around dispatch_inner's 440 B + 6 returns.
        assert_eq!(spawn.bytes, 184 + 15 + 1040 + 6 * 8);
    }

    /// F2-2's own mutation: a real 512 B growth in `dispatch_inner` must flip
    /// the verdict, exactly as it crossed STOP 6 in the review while the
    /// hand-constant suite stayed green.
    #[test]
    fn a_real_dispatch_inner_growth_flips_the_verdict() {
        let baseline = evaluate(&Fixture::baseline().text()).expect("baseline model");
        assert!(!baseline.over_budget(), "the fixture baseline fits");
        let threshold = baseline.worst().bytes;
        let grown_fixture = Fixture {
            dispatch_inner_frame: 952,
            ..Fixture::baseline()
        };
        let grown = evaluate_with_threshold(&grown_fixture.text(), threshold).expect("grown");
        assert_eq!(
            grown.worst().bytes,
            baseline.worst().bytes + 512,
            "the 512 B frame growth lands in the worst row"
        );
        assert!(grown.over_budget(), "and crosses the threshold");
    }

    /// A call path from a per-PID entry into the handshake that does not pass
    /// through the switch leaves the rows blind: refused, not summed.
    #[test]
    fn a_direct_caller_of_the_tls_handshake_is_refused() {
        let fixture = Fixture {
            extra_edges: &[(DISPATCH_NET, "demo::sneaky"), ("demo::sneaky", TLS_OPEN)],
            extra_functions: &["demo::sneaky"],
            ..Fixture::baseline()
        };
        let error = evaluate(&fixture.text()).expect_err("an unswitched TLS path");
        assert!(error.contains(TLS_OPEN), "{error}");
        assert!(error.contains("without passing through"), "{error}");
    }

    #[test]
    fn the_shared_process_exit_tail_jump_is_a_declared_edge() {
        assert!(declared_entry_hop(SYSCALL_HOOK, PROCESS_EXIT));
        assert!(!declared_entry_hop(PROCESS_EXIT, SYSCALL_HOOK));
        assert!(declared_entry_hop(DISK_READ, PCI_IDE_READ));
        assert!(!declared_entry_hop(DISK_READ, AHCI_COMMAND));
        assert!(!declared_entry_hop(THREAD_DISPATCH, PROCESS_EXIT));
    }
}
