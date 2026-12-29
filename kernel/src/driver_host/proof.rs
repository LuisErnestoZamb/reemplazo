//! What a lane sees of [`super`] beside the desktop (`xtask smoke-driver-load`):
//! three drivers are refused before any of their code runs, one fails to start
//! and leaves nothing behind, and one works, a hundred times. The last one stays
//! while the desktop is used. Then its process goes on with the locks'
//! (`userland/turn/proof.rs`). Only the lanes' kernel has this.
//!
//! The packages are the boot modules `driver-proof`, in the order of [`Case`].

use alloc::vec::Vec;
use core::cell::UnsafeCell;

use driver_load::module;
use driver_wire::package::{self, Context, Package, Purpose};
use mmpolicy::priority::{Level, Wake};

use super::{Refusal, load, unload};
use crate::bootinfo::{BootInfo, ModuleKind};
use crate::pci::{self, Device};
use crate::userland::turn::{self, Operation};
use crate::userland::{sched, spawn};
use crate::{drivers, heap, memory, pit};

const CYCLES: u32 = 100;
const PACKAGE_CAP: usize = 5 << 20;
/// Long enough for the example's interrupt and both of its DMA transfers.
const WORKS_TICKS: u64 = 200;

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Works,
    FailsToStart,
    Imports,
    /// Signed, for another version of the interface.
    OtherAbi,
    WrongSignature,
}

const CASES: [Case; 5] = [
    Case::Works,
    Case::FailsToStart,
    Case::Imports,
    Case::OtherAbi,
    Case::WrongSignature,
];

struct Proof {
    device: Device,
    /// Those that `driver_wire` accepts.
    packages: Vec<(Case, Package<'static>)>,
}

struct ProofCell(UnsafeCell<Option<Proof>>);

// SAFETY: `prepare` writes it on the boot path, before the only process that
// takes it can run.
unsafe impl Sync for ProofCell {}

static PROOF: ProofCell = ProofCell(UnsafeCell::new(None));
static FILES: FilesCell = FilesCell(UnsafeCell::new([&[]; CASES.len()]));

struct FilesCell(UnsafeCell<[&'static [u8]; CASES.len()]>);

// SAFETY: `capture` writes it on the boot path, and `prepare` reads it later on
// the same path.
unsafe impl Sync for FilesCell {}

fn fail(why: core::fmt::Arguments<'_>) -> ! {
    serial_println!("FATAL: driver proof: {why}");
    crate::halt()
}

/// Remember where the packages are, after `memory::init` reserved them.
pub(crate) fn capture(info: &BootInfo) {
    let all = info.modules.iter();
    let ours = all.filter(|module| module.kind == ModuleKind::DriverProof);
    // SAFETY: see `FilesCell`.
    let files = unsafe { &mut *FILES.0.get() };
    for (file, module) in files.iter_mut().zip(ours) {
        let bounds = module.loader_bounds();
        let checked = bounds.and_then(|(start, end)| {
            let len = mbi::check_module(start, end, PACKAGE_CAP).ok()?;
            Some((start, len))
        });
        let Some((start, len)) = checked else {
            fail(format_args!("a package's range"));
        };
        // SAFETY: a non-null range below 4 GiB, where memory is mapped where it
        // is. `memory::init` keeps every module's frames for the whole boot,
        // and nothing writes them.
        *file = unsafe { core::slice::from_raw_parts(start as usize as *const u8, len) };
    }
}

/// Check the packages, and start the process that does the rest. On the boot
/// stack, which has room for the signatures.
pub(crate) fn spawn() {
    // SAFETY: see `FilesCell`.
    let files = unsafe { *FILES.0.get() };
    if files[0].is_empty() {
        return;
    }
    let mut devices = pci::boot_scan().devices.iter().flatten();
    let Some(device) = devices.find(|dev| (dev.vendor_id, dev.device_id) == (0x1234, 0x11E8))
    else {
        fail(format_args!("the machine has no device for it"));
    };
    let Some(id) = drivers::service_id(device) else {
        fail(format_args!("its device has no ids"));
    };
    let context = Context {
        keys: crate::account::DRIVER_KEYS,
        revoked_keys: &[],
        revoked_builds: &[],
        set_aside: &[],
        installed: &[],
        arch: "x86_64",
        driver_abi: driver_load::abi::VERSION,
        device: id,
        purpose: Purpose::Install,
    };
    let mut packages = Vec::new();
    for (case, file) in CASES.into_iter().zip(files) {
        let expected = match case {
            Case::OtherAbi => Some(package::Refusal::DriverAbi),
            Case::WrongSignature => Some(package::Refusal::Signature),
            _ => None,
        };
        match (package::verify(file, &context), expected) {
            (Ok(package), None) => packages.push((case, package)),
            (Err(why), Some(wanted)) if why == wanted => {
                serial_println!("driver proof: refused: {why:?}");
            }
            (result, _) => fail(format_args!(
                "a package was not expected to be {:?}",
                result.map(|package| package.name)
            )),
        }
    }
    let device = *device;
    // SAFETY: see `ProofCell`.
    unsafe { *PROOF.0.get() = Some(Proof { device, packages }) };
    let Some(pid) = sched::spawn_in_kernel(run) else {
        fail(format_args!("no place for its process"));
    };
    sched::set_level(pid, Level::Background);
    if !spawn::adopt(pid) {
        fail(format_args!("no child record"));
    }
}

extern "C" fn run() -> ! {
    crate::latency::no_call();
    // SAFETY: see `ProofCell`.
    if let Some(proof) = unsafe { (*PROOF.0.get()).take() } {
        proof.go();
        turn::proof::run();
    }
    let _ = spawn::terminate(sched::current_pid(), 0);
    turn::leave()
}

fn wait(ticks: u64) {
    turn::pause(pit::ticks() + ticks, Wake::Clock);
}

/// What the kernel has free, to compare.
fn free_memory() -> (u64, usize) {
    (memory::free_count(), heap::used())
}

impl Proof {
    fn load(&self, case: Case) -> Result<(), Refusal> {
        let mut packages = self.packages.iter();
        let Some((_, package)) = packages.find(|(its, _)| *its == case) else {
            fail(format_args!("a package is missing"));
        };
        let _operation = Operation::begin();
        load(package, &self.device)
    }

    fn unload(&self) {
        let _operation = Operation::begin();
        if !unload(self.device.location) || !drivers::is_missing(&self.device) {
            fail(format_args!("the device still has a driver"));
        }
    }

    /// Two readings must agree, because the desktop is running too.
    fn same_memory(&self, before: (u64, usize), what: &str) {
        for _ in 0..100 {
            if free_memory() == before {
                serial_println!("driver proof: {what}: all its memory came back");
                return;
            }
            wait(5);
        }
        let after = free_memory();
        fail(format_args!(
            "{what}: {before:?} before and {after:?} after"
        ));
    }

    fn go(&self) {
        // The desktop draws its first picture.
        wait(300);
        let before = free_memory();
        let imports = Err(Refusal::Module(module::Refusal::Import));
        if self.load(Case::Imports) != imports {
            fail(format_args!("a driver with an import was not refused"));
        }
        serial_println!("driver proof: refused: {:?}", module::Refusal::Import);
        self.same_memory(before, "refused");

        if self.load(Case::FailsToStart) != Err(Refusal::Start(-5)) {
            fail(format_args!("the start did not fail"));
        }
        // What the device was doing would arrive by now.
        wait(30);
        self.same_memory(before, "failed start");

        for cycle in 0..CYCLES {
            if let Err(why) = self.load(Case::Works) {
                fail(format_args!("cycle {cycle}: {why:?}"));
            }
            if self.load(Case::Works) != Err(Refusal::InUse) {
                fail(format_args!("the device got a second driver"));
            }
            // They end at different moments of its work.
            wait(u64::from(cycle % 25));
            self.unload();
        }
        self.same_memory(before, "100 times loaded and unloaded");

        if let Err(why) = self.load(Case::Works) {
            fail(format_args!("the last time: {why:?}"));
        }
        wait(WORKS_TICKS);
        serial_println!("driver proof: loaded, and stays");
    }
}
