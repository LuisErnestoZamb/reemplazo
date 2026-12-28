//! Whether a driver package can be trusted: its format, then the checks before
//! it is stored.
//!
//! The keys and what is installed or revoked come from the caller. Step 7, the
//! checks on the ELF, belongs to whoever loads it (#46): a [`Package`] is
//! approved and intact, and nothing more.

use alloc::vec::Vec;

use ed25519_dalek::{Signature, VerifyingKey};
use mmpolicy::drivers::Reason;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::request::PciId;
use crate::{PACKAGE_CAP, is_hex, is_name};

pub const MAGIC: &[u8; 8] = b"RZDRV001";
pub const MANIFEST_CAP: usize = 16 * 1024;
/// Magic, key id, both lengths and the signature.
pub const HEADER: usize = 8 + 4 + 4 + 4 + 64;
/// What the signature covers starts with this, so that it is good for nothing
/// else signed with the same key.
const CONTEXT: &[u8] = b"reemplazo-driver-v1\n";

/// A release key. The recovery key does not belong here: it signs no package.
#[derive(Clone, Copy)]
pub struct Key {
    pub id: u32,
    pub public: [u8; 32],
}

/// One build of a driver, by name.
pub type Build<'a> = (&'a str, u64);

impl From<Refusal> for Reason {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Magic | Refusal::Length | Refusal::Manifest => Reason::Format,
            Refusal::UnknownKey | Refusal::RevokedKey => Reason::Key,
            Refusal::Signature => Reason::Signature,
            Refusal::Arch | Refusal::DriverAbi => Reason::System,
            Refusal::OtherDevice => Reason::Device,
            Refusal::RevokedBuild => Reason::Revoked,
            Refusal::SetAside => Reason::SetAside,
            Refusal::Build => Reason::Old,
            Refusal::ModuleSize | Refusal::ModuleHash => Reason::Damaged,
        }
    }
}

/// What is this package for?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// To install it, over an older build or for the first time.
    Install,
    /// To start the one already installed.
    Start,
}

/// Everything a package is checked against.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub keys: &'a [Key],
    pub revoked_keys: &'a [u32],
    pub revoked_builds: &'a [Build<'a>],
    /// Builds that failed twice on this machine.
    pub set_aside: &'a [Build<'a>],
    pub installed: &'a [Build<'a>],
    pub arch: &'a str,
    pub driver_abi: u32,
    /// The device it was asked for.
    pub device: PciId,
    pub purpose: Purpose,
}

/// Why a package is refused, in the order of the checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Magic,
    /// A length over its limit, or not the file's.
    Length,
    UnknownKey,
    RevokedKey,
    Signature,
    /// Signed, but not a manifest of this version of the protocol.
    Manifest,
    Arch,
    DriverAbi,
    OtherDevice,
    RevokedBuild,
    SetAside,
    /// Not newer than the installed build; to start it, not that very build.
    Build,
    ModuleSize,
    ModuleHash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    /// Nobody has seen it work on the real device: ask before installing it.
    Experimental,
}

/// A package's signature. No two packages share one: it covers the manifest,
/// and with it the module's hash.
pub type PackageId = [u8; 64];

/// An approved and intact package for the device.
#[derive(Debug, PartialEq, Eq)]
pub struct Package<'a> {
    pub name: &'a str,
    pub build: u64,
    pub channel: Channel,
    pub commit: &'a str,
    /// What it says it needs, to show it. Nothing holds it to that.
    pub uses: Vec<&'a str>,
    /// It matched these very ids, not only the device's class.
    pub exact: bool,
    /// The ELF, still to be checked by the loader.
    pub module: &'a [u8],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest<'a> {
    name: &'a str,
    build: u64,
    driver_abi: u32,
    arch: &'a str,
    module_sha256: &'a str,
    module_size: u64,
    #[serde(borrow, rename = "match")]
    matches: Vec<Match<'a>>,
    #[serde(borrow)]
    uses: Vec<&'a str>,
    channel: Channel,
    commit: &'a str,
}

/// Every field present has to hold. An unknown one could narrow the match in a
/// way this system would not see, so it makes the manifest invalid.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Match<'a> {
    bus: &'a str,
    vendor_id: Option<&'a str>,
    device_id: Option<&'a str>,
    subsystem_vendor_id: Option<&'a str>,
    subsystem_id: Option<&'a str>,
    class: Option<&'a str>,
    subclass: Option<&'a str>,
    prog_if: Option<&'a str>,
    protocol: Option<&'a str>,
    revision: Option<&'a str>,
}

impl Match<'_> {
    /// Names a device or a class, in fixed-width hex, with its bus's fields.
    fn is_valid(&self) -> bool {
        let hex = |field: Option<&str>, digits| field.is_none_or(|text| is_hex(text, digits));
        let of_the_bus = match self.bus {
            "pci" => self.protocol.is_none() && hex(self.revision, 2),
            "usb" => {
                self.prog_if.is_none()
                    && self.subsystem_vendor_id.is_none()
                    && self.subsystem_id.is_none()
                    && hex(self.revision, 4)
            }
            _ => false,
        };
        let words = [
            self.vendor_id,
            self.device_id,
            self.subsystem_vendor_id,
            self.subsystem_id,
        ];
        let bytes = [self.class, self.subclass, self.prog_if, self.protocol];
        of_the_bus
            && words.into_iter().all(|field| hex(field, 4))
            && bytes.into_iter().all(|field| hex(field, 2))
            && (self.names_ids() || (self.class.is_some() && self.subclass.is_some()))
    }

    fn names_ids(&self) -> bool {
        self.vendor_id.is_some() && self.device_id.is_some()
    }

    fn covers(&self, device: &PciId) -> bool {
        let is = |field: Option<&str>, value: u16| {
            field.is_none_or(|text| u16::from_str_radix(text, 16) == Ok(value))
        };
        self.bus == "pci"
            && is(self.vendor_id, device.vendor)
            && is(self.device_id, device.device)
            && is(self.subsystem_vendor_id, device.subsystem_vendor)
            && is(self.subsystem_id, device.subsystem)
            && is(self.class, device.class.into())
            && is(self.subclass, device.subclass.into())
            && is(self.prog_if, device.prog_if.into())
            && is(self.revision, device.revision.into())
    }
}

impl Manifest<'_> {
    fn is_valid(&self) -> bool {
        is_name(self.name)
            && is_hex(self.module_sha256, 64)
            && is_hex(self.commit, 40)
            && self.uses.len() <= 16
            && self.uses.iter().all(|used| is_name(used))
            && !self.matches.is_empty()
            && self.matches.iter().all(Match::is_valid)
    }
}

/// The most that has to be read of a file before its module.
pub const HEAD_CAP: usize = HEADER + MANIFEST_CAP;

/// The parts of a file whose lengths add up (step 1).
struct Parts<'a> {
    key: u32,
    /// Key id and both lengths, as the signature covers them.
    signed_header: &'a [u8],
    signature: &'a [u8; 64],
    manifest: &'a [u8],
    module_len: usize,
}

/// `head` is how a file of `file_len` bytes starts: [`HEAD_CAP`] bytes of it,
/// or all.
fn split(head: &[u8], file_len: usize) -> Result<Parts<'_>, Refusal> {
    let rest = head.strip_prefix(MAGIC).ok_or(Refusal::Magic)?;
    if file_len > PACKAGE_CAP {
        return Err(Refusal::Length);
    }
    let (signed_header, rest) = rest.split_first_chunk::<12>().ok_or(Refusal::Length)?;
    let (signature, rest) = rest.split_first_chunk::<64>().ok_or(Refusal::Length)?;
    let [k0, k1, k2, k3, m0, m1, m2, m3, e0, e1, e2, e3] = *signed_header;
    let length = |bytes| usize::try_from(u32::from_le_bytes(bytes)).map_err(|_| Refusal::Length);
    let manifest_len = length([m0, m1, m2, m3])?;
    let module_len = length([e0, e1, e2, e3])?;
    let whole = HEADER
        .checked_add(manifest_len)
        .and_then(|sum| sum.checked_add(module_len));
    if !(1..=MANIFEST_CAP).contains(&manifest_len) || module_len == 0 || whole != Some(file_len) {
        return Err(Refusal::Length);
    }
    let manifest = rest.get(..manifest_len).ok_or(Refusal::Length)?;
    Ok(Parts {
        key: u32::from_le_bytes([k0, k1, k2, k3]),
        signed_header,
        signature,
        manifest,
        module_len,
    })
}

/// Step 2. Nothing of the manifest is looked at before.
fn check_signature(parts: &Parts<'_>, context: &Context<'_>) -> Result<(), Refusal> {
    let key = context.keys.iter().find(|key| key.id == parts.key);
    let key = key.ok_or(Refusal::UnknownKey)?;
    if context.revoked_keys.contains(&key.id) {
        return Err(Refusal::RevokedKey);
    }
    let signed = [CONTEXT, parts.signed_header, parts.manifest].concat();
    VerifyingKey::from_bytes(&key.public)
        .and_then(|key| key.verify_strict(&signed, &Signature::from_bytes(parts.signature)))
        .map_err(|_| Refusal::Signature)
}

/// A package that passed every check but the last one, the module's hash: the
/// module does not have to be in memory for that.
#[derive(Debug, PartialEq, Eq)]
pub struct Head<'a> {
    pub name: &'a str,
    pub build: u64,
    pub channel: Channel,
    pub commit: &'a str,
    pub uses: Vec<&'a str>,
    pub exact: bool,
    pub id: PackageId,
    /// Where the module starts in the file. It ends with it.
    pub module_at: usize,
    module_sha256: &'a str,
}

impl Head<'_> {
    /// The end of step 6. `module` was fed the whole module, in order.
    pub fn check(&self, module: ModuleHash) -> Result<(), Refusal> {
        is_hex_of(self.module_sha256, &module.0.finalize())
            .then_some(())
            .ok_or(Refusal::ModuleHash)
    }
}

/// The hash of a module, piece by piece.
#[derive(Default)]
pub struct ModuleHash(Sha256);

impl ModuleHash {
    pub fn update(&mut self, piece: &[u8]) {
        self.0.update(piece);
    }
}

/// Check `file` (header and lengths, signature, target, match, revocation and
/// build, module hash, ELF) in that order, stopping at the first failure.
pub fn verify<'a>(file: &'a [u8], context: &Context<'_>) -> Result<Package<'a>, Refusal> {
    let head = verify_head(file, file.len(), context)?;
    let module = file.get(head.module_at..).ok_or(Refusal::Length)?;
    let mut hash = ModuleHash::default();
    hash.update(module);
    head.check(hash)?;
    Ok(Package {
        name: head.name,
        build: head.build,
        channel: head.channel,
        commit: head.commit,
        uses: head.uses,
        exact: head.exact,
        module,
    })
}

/// [`verify`] up to the module's hash, for a file of `file_len` bytes that
/// starts with `head`: the first [`HEAD_CAP`] bytes, or all of a shorter one.
pub fn verify_head<'a>(
    head: &'a [u8],
    file_len: usize,
    context: &Context<'_>,
) -> Result<Head<'a>, Refusal> {
    let parts = split(head, file_len)?;
    check_signature(&parts, context)?;

    let manifest: Manifest =
        serde_json::from_slice(parts.manifest).map_err(|_| Refusal::Manifest)?;
    if !manifest.is_valid() {
        return Err(Refusal::Manifest);
    }
    // Step 3.
    if manifest.arch != context.arch {
        return Err(Refusal::Arch);
    }
    if manifest.driver_abi != context.driver_abi {
        return Err(Refusal::DriverAbi);
    }
    // Step 4.
    let mut covering = manifest
        .matches
        .iter()
        .filter(|entry| entry.covers(&context.device))
        .peekable();
    if covering.peek().is_none() {
        return Err(Refusal::OtherDevice);
    }
    let exact = covering.any(|entry| entry.names_ids());
    // Step 5.
    let this = (manifest.name, manifest.build);
    if context.revoked_builds.contains(&this) {
        return Err(Refusal::RevokedBuild);
    }
    if context.set_aside.contains(&this) {
        return Err(Refusal::SetAside);
    }
    let mut installed = context
        .installed
        .iter()
        .filter(|(name, _)| *name == manifest.name)
        .map(|&(_, build)| build);
    let in_order = match context.purpose {
        Purpose::Install => installed.all(|build| manifest.build > build),
        Purpose::Start => installed.any(|build| manifest.build == build),
    };
    if !in_order {
        return Err(Refusal::Build);
    }
    // Step 6.
    if usize::try_from(manifest.module_size) != Ok(parts.module_len) {
        return Err(Refusal::ModuleSize);
    }
    Ok(Head {
        name: manifest.name,
        build: manifest.build,
        channel: manifest.channel,
        commit: manifest.commit,
        uses: manifest.uses,
        exact,
        id: *parts.signature,
        module_at: file_len - parts.module_len,
        module_sha256: manifest.module_sha256,
    })
}

/// `hex` has the 64 digits of a SHA-256.
fn is_hex_of(hex: &str, digest: &[u8]) -> bool {
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    let digit = |b: u8| char::from(b).to_digit(16);
    rest.is_empty()
        && pairs.len() == digest.len()
        && pairs.iter().zip(digest).all(|(&[high, low], &byte)| {
            digit(high)
                .zip(digit(low))
                .map(|(high, low)| high * 16 + low)
                == Some(byte.into())
        })
}

#[cfg(test)]
pub(crate) mod tests;
