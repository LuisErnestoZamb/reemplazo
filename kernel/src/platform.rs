//! Concrete boot-platform profiles for the existing BIOS/Multiboot2 kernel.
//!
//! PORT-0 makes the current machine and proof requirements explicit; it does
//! not introduce a second firmware, architecture, or a dynamic driver model.
//! The existing mode flags still own their control flow. `LocalProduction` is
//! the one new profile and its flag selects the local-only path in `main`.

/// Boot lanes whose machine and external-proof requirements are known today.
/// Legacy variants document the current smoke matrix and are exercised by the
/// pure profile tests; PORT-0 deliberately selects only `LocalProduction` here.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootProfile {
    ReemplazoSmoke,
    InstallerSmoke,
    SshSmoke,
    UserSmoke,
    DesktopSmoke,
    ShellSmoke,
    WmSmoke,
    LocalProduction,
}

impl BootProfile {
    /// Existing QEMU regression lanes. Production is deliberately separate.
    #[cfg(test)]
    const SMOKE: [Self; 7] = [
        Self::ReemplazoSmoke,
        Self::InstallerSmoke,
        Self::SshSmoke,
        Self::UserSmoke,
        Self::DesktopSmoke,
        Self::ShellSmoke,
        Self::WmSmoke,
    ];

    /// Static platform/capability description for this boot lane.
    pub const fn definition(self) -> PlatformProfile {
        let (name, machine, console, expected_devices, external_proofs) = match self {
            Self::ReemplazoSmoke => (
                "reemplazo-smoke",
                Machine::QemuI440Fx,
                Console::Com1AndVgaCells,
                QEMU_SMOKE_DEVICES,
                GITHUB_AND_CHAT_PROOFS,
            ),
            Self::InstallerSmoke => (
                "installer-smoke",
                Machine::QemuI440Fx,
                Console::Com1AndVgaCells,
                QEMU_INSTALLER_DEVICES,
                INSTALLER_PROOFS,
            ),
            Self::SshSmoke => (
                "ssh-smoke",
                Machine::QemuI440Fx,
                Console::Com1AndVgaCells,
                QEMU_SSH_DEVICES,
                SSH_PROOFS,
            ),
            Self::UserSmoke => (
                "user-smoke",
                Machine::QemuI440Fx,
                Console::Com1AndVgaCells,
                QEMU_SMOKE_DEVICES,
                GITHUB_AND_CHAT_PROOFS,
            ),
            Self::DesktopSmoke => (
                "desktop-smoke",
                Machine::QemuI440Fx,
                Console::Com1AndVgaCells,
                QEMU_SMOKE_DEVICES,
                DESKTOP_PROOFS,
            ),
            Self::ShellSmoke => (
                "shell-smoke",
                Machine::QemuI440Fx,
                Console::Com1AndVgaCells,
                QEMU_SMOKE_DEVICES,
                NO_EXTERNAL_PROOFS,
            ),
            Self::WmSmoke => (
                "wm-smoke",
                Machine::QemuI440Fx,
                Console::Com1AndDirectRgb,
                QEMU_WM_DEVICES,
                NO_EXTERNAL_PROOFS,
            ),
            Self::LocalProduction => (
                "local-production",
                Machine::LegacyPcBios,
                Console::VgaCellsWithOptionalCom1,
                LOCAL_PRODUCTION_DEVICES,
                NO_EXTERNAL_PROOFS,
            ),
        };
        PlatformProfile {
            name,
            firmware: Firmware::BiosGrubI386PcMultiboot2,
            architecture: Architecture::X86_64V1,
            machine,
            console,
            expected_devices,
            external_proofs,
        }
    }
}

/// Instruction-set baseline; no host-feature detection is permitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Architecture {
    X86_64V1,
}

impl Architecture {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64V1 => "x86-64-v1",
        }
    }
}

/// The one boot chain implemented by the reference target and current ISOs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firmware {
    BiosGrubI386PcMultiboot2,
}

impl Firmware {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BiosGrubI386PcMultiboot2 => "BIOS + GRUB i386-pc + Multiboot2",
        }
    }
}

/// Machine fixture, not a claim of dynamic machine discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine {
    QemuI440Fx,
    /// The production flag supports the reference MacBook and the same legacy
    /// PC boot contract under QEMU; required devices below name the supported
    /// alternatives explicitly.
    LegacyPcBios,
}

impl Machine {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QemuI440Fx => "QEMU pc/i440fx",
            Self::LegacyPcBios => "legacy PC BIOS (MacBook2,1 or QEMU production fixture)",
        }
    }
}

/// Console capabilities expected from the existing early boot path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Console {
    Com1AndVgaCells,
    Com1AndDirectRgb,
    VgaCellsWithOptionalCom1,
}

/// Devices a lane expects. An expected device missing from its QEMU fixture
/// fails that lane's assertions; devices outside a lane are not probed for a
/// fabricated success marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Pci,
    CmosRtc,
    I8042Keyboard,
    UhciHidKeyboard,
    I8042Mouse,
    DirectRgbFramebuffer,
    E1000,
    IdeInstallerSourceAndTarget,
    AhciInstallerSource,
    IdeSshKeyDisks,
    /// e1000 under QEMU or sky2 on the MacBook; either satisfies the existing
    /// shell's stack requirement, but absence of both remains fatal.
    SupportedNic,
    /// i8042 or UHCI HID, depending on the machine.
    LocalKeyboard,
}

/// Non-kernel services or fixtures required by a profile's automated proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalService {
    Slirp,
    GitHub,
    ChatMocks,
    PushMock,
    PayloadMock,
    InstallerDiskFixtures,
    SshDiskFixtures,
    SshPeerAndOpenSSH,
    DesktopHttpFixture,
}

/// Small, static capability model. There are no optional/placeholder firmware
/// or architecture variants until their actual PORT milestones implement them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformProfile {
    pub name: &'static str,
    pub firmware: Firmware,
    pub architecture: Architecture,
    pub machine: Machine,
    pub console: Console,
    pub expected_devices: &'static [Device],
    pub external_proofs: &'static [ExternalService],
}

const QEMU_SMOKE_DEVICES: &[Device] = &[
    Device::Pci,
    Device::CmosRtc,
    Device::I8042Keyboard,
    Device::UhciHidKeyboard,
    Device::E1000,
];
const QEMU_INSTALLER_DEVICES: &[Device] = &[
    Device::Pci,
    Device::CmosRtc,
    Device::I8042Keyboard,
    Device::UhciHidKeyboard,
    Device::E1000,
    Device::IdeInstallerSourceAndTarget,
    Device::AhciInstallerSource,
];
const QEMU_SSH_DEVICES: &[Device] = &[
    Device::Pci,
    Device::CmosRtc,
    Device::I8042Keyboard,
    Device::UhciHidKeyboard,
    Device::E1000,
    Device::IdeSshKeyDisks,
];
const QEMU_WM_DEVICES: &[Device] = &[
    Device::Pci,
    Device::CmosRtc,
    Device::I8042Keyboard,
    Device::I8042Mouse,
    Device::DirectRgbFramebuffer,
    Device::E1000,
];
const LOCAL_PRODUCTION_DEVICES: &[Device] = &[
    Device::Pci,
    Device::CmosRtc,
    Device::LocalKeyboard,
    Device::SupportedNic,
];

const NO_EXTERNAL_PROOFS: &[ExternalService] = &[];
const GITHUB_AND_CHAT_PROOFS: &[ExternalService] = &[
    ExternalService::Slirp,
    ExternalService::GitHub,
    ExternalService::ChatMocks,
];
const INSTALLER_PROOFS: &[ExternalService] = &[
    ExternalService::Slirp,
    ExternalService::GitHub,
    ExternalService::ChatMocks,
    ExternalService::PushMock,
    ExternalService::PayloadMock,
    ExternalService::InstallerDiskFixtures,
];
const SSH_PROOFS: &[ExternalService] = &[
    ExternalService::Slirp,
    ExternalService::GitHub,
    ExternalService::ChatMocks,
    ExternalService::PushMock,
    ExternalService::PayloadMock,
    ExternalService::SshDiskFixtures,
    ExternalService::SshPeerAndOpenSSH,
];
const DESKTOP_PROOFS: &[ExternalService] =
    &[ExternalService::Slirp, ExternalService::DesktopHttpFixture];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_smokes_keep_the_reference_bios_i440fx_baseline() {
        for profile in BootProfile::SMOKE {
            let definition = profile.definition();
            assert_eq!(definition.architecture, Architecture::X86_64V1);
            assert_eq!(definition.firmware, Firmware::BiosGrubI386PcMultiboot2);
            assert_eq!(definition.machine, Machine::QemuI440Fx);
        }
    }

    #[test]
    fn production_is_local_and_still_requires_the_shell_stack_device() {
        let production = BootProfile::LocalProduction.definition();
        assert!(production.external_proofs.is_empty());
        assert!(production.expected_devices.contains(&Device::SupportedNic));
        assert!(production.expected_devices.contains(&Device::LocalKeyboard));
        assert!(
            !production
                .expected_devices
                .contains(&Device::IdeInstallerSourceAndTarget)
        );
    }

    #[test]
    fn external_fixtures_belong_only_to_the_lanes_that_use_them() {
        assert!(
            BootProfile::ReemplazoSmoke
                .definition()
                .external_proofs
                .contains(&ExternalService::GitHub)
        );
        assert!(
            BootProfile::InstallerSmoke
                .definition()
                .external_proofs
                .contains(&ExternalService::InstallerDiskFixtures)
        );
        assert!(
            BootProfile::DesktopSmoke
                .definition()
                .external_proofs
                .contains(&ExternalService::DesktopHttpFixture)
        );
        assert!(
            BootProfile::ShellSmoke
                .definition()
                .external_proofs
                .is_empty()
        );
        assert!(BootProfile::WmSmoke.definition().external_proofs.is_empty());
    }
}
