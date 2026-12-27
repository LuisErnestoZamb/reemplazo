//! CPU identity from CPUID: the vendor and family/model the power and
//! thermal paths branch on.
//!
//! The target MacBook2,1 is a Merom (family 6, model 15) whose Thermal
//! Control Circuit activation target and SpeedStep behavior are documented
//! for that model; QEMU's default CPU is neither Intel nor Merom, so both
//! consumers must fail soft there instead of assuming the target.

/// The identity fields the power and thermal paths need.
#[derive(Clone, Copy)]
pub(crate) struct Cpu {
    /// CPUID reports a GenuineIntel vendor string.
    pub(crate) intel: bool,
    /// The display family (CPUID.1.EAX[11:8], plus the extended family).
    pub(crate) family: u8,
    /// The display model (CPUID.1.EAX[7:4], plus the extended model).
    pub(crate) model: u8,
}

impl Cpu {
    /// Intel's Merom: family 6 model 15 (the MacBook2,1's Core2 T7400).
    pub(crate) fn merom(self) -> bool {
        self.intel && self.family == 6 && self.model == 15
    }
}

/// Can page attributes be redefined through IA32_PAT?
pub fn has_pat() -> bool {
    cpuid(1, 0).3 & (1 << 16) != 0
}

/// Does a hypervisor say that it runs this processor?
pub fn virtual_machine() -> bool {
    cpuid(1, 0).2 & (1 << 31) != 0
}

/// Execute one `cpuid` leaf/subleaf.
///
/// `cpuid` always exists in 64-bit mode and is unprivileged. EBX is
/// reserved by LLVM, so it is saved on the stack around the instruction
/// and the SMC-free value moved into a compiler-chosen output register.
pub(crate) fn cpuid(leaf: u32, subleaf: u32) -> (u32, u32, u32, u32) {
    let (eax, ebx, ecx, edx): (u32, u32, u32, u32);
    // SAFETY: `cpuid` is unprivileged on x86-64 and touches no memory;
    // the push/pop of RBX is balanced (no `nostack` option is claimed).
    unsafe {
        core::arch::asm!(
            "push rbx",
            "cpuid",
            "mov {ebx_out:e}, ebx",
            "pop rbx",
            ebx_out = out(reg) ebx,
            inout("eax") leaf => eax,
            inout("ecx") subleaf => ecx,
            out("edx") edx,
            options(preserves_flags),
        );
    }
    (eax, ebx, ecx, edx)
}

/// Read the CPU's vendor, family and model.
pub(crate) fn id() -> Cpu {
    // `cpuid` returns (eax, ebx, ecx, edx); the vendor halves are EBX, EDX,
    // ECX in that architectural order. Getting this wrong declared every real
    // Intel CPU "not Intel" (issue #26), so the comparison itself lives in
    // the host-tested `mmpolicy::genuine_intel`, not inline here.
    let (_max_leaf, vendor_ebx, vendor_ecx, vendor_edx) = cpuid(0, 0);
    let intel = mmpolicy::genuine_intel(vendor_ebx, vendor_edx, vendor_ecx);
    let (leaf1, _, _, _) = cpuid(1, 0);
    let base_family = ((leaf1 >> 8) & 0xF) as u8;
    let base_model = ((leaf1 >> 4) & 0xF) as u8;
    let family = if base_family == 0xF {
        base_family.wrapping_add(((leaf1 >> 20) & 0xFF) as u8)
    } else {
        base_family
    };
    let model = if base_family == 0x6 || base_family == 0xF {
        base_model | ((((leaf1 >> 16) & 0xF) as u8) << 4)
    } else {
        base_model
    };
    Cpu {
        intel,
        family,
        model,
    }
}

/// The `mwait` hint of the deepest sleep state this CPU reports, or `None`
/// without MONITOR/MWAIT. On the T7400 that is 0x31, the state Debian's idle
/// driver uses on the same machine 97 % of the time.
pub(crate) fn deepest_mwait_hint() -> Option<u32> {
    const MONITOR: u32 = 1 << 3;
    if cpuid(0, 0).0 < 5 || cpuid(1, 0).2 & MONITOR == 0 {
        return None;
    }
    Some(mmpolicy::deepest_mwait_hint(cpuid(5, 0).3))
}
