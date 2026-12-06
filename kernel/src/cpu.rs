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
}

/// Execute one `cpuid` leaf/subleaf.
///
/// `cpuid` always exists in 64-bit mode and is unprivileged. EBX is
/// reserved by LLVM, so it is saved on the stack around the instruction
/// and the SMC-free value moved into a compiler-chosen output register.
fn cpuid(leaf: u32, subleaf: u32) -> (u32, u32, u32, u32) {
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

/// Read the CPU's vendor.
pub(crate) fn id() -> Cpu {
    let (_max_leaf, vendor_b, vendor_d, vendor_c) = cpuid(0, 0);
    // "GenuineIntel" is EBX="Genu", EDX="ineI", ECX="ntel" (SDM Vol.2A).
    Cpu {
        intel: (vendor_b, vendor_d, vendor_c) == (0x756E_6547, 0x4965_6E69, 0x6C65_746E),
    }
}
