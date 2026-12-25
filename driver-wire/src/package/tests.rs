extern crate std;

use super::*;
use crate::request::AUDIO;
use crate::{ARCH, DRIVER_ABI};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use ed25519_dalek::{Signer, SigningKey};
use std::hash::{BuildHasher, Hasher, RandomState};

const KEY_ID: u32 = 3;
pub(crate) const MODULE: &[u8] = b"\x7fELF not really";

/// A key nobody has seen before and nobody keeps.
fn new_key() -> SigningKey {
    let mut seed = [0; 32];
    for part in seed.chunks_mut(8) {
        part.copy_from_slice(&RandomState::new().build_hasher().finish().to_le_bytes());
    }
    SigningKey::from_bytes(&seed)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn manifest() -> String {
    format!(
        r#"{{"name":"hda","build":7,"driver_abi":1,"arch":"x86_64","module_sha256":"{}","module_size":{},"match":[{{"bus":"pci","class":"04","subclass":"03"}}],"uses":["mmio","dma","irq"],"channel":"stable","commit":"{}"}}"#,
        hex(&Sha256::digest(MODULE)),
        MODULE.len(),
        "a1".repeat(20),
    )
}

/// The same manifest with `from`, which has to be there, changed to `to`.
fn with(from: &str, to: &str) -> String {
    let manifest = manifest();
    assert!(manifest.contains(from), "{from}");
    manifest.replacen(from, to, 1)
}

fn pack_as(key: &SigningKey, id: u32, context: &[u8], manifest: &str, module: &[u8]) -> Vec<u8> {
    let mut header = id.to_le_bytes().to_vec();
    header.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
    header.extend_from_slice(&(module.len() as u32).to_le_bytes());
    let signature = key.sign(&[context, &header, manifest.as_bytes()].concat());
    [
        MAGIC,
        &header[..],
        &signature.to_bytes(),
        manifest.as_bytes(),
        module,
    ]
    .concat()
}

const BARE: Context<'static> = Context {
    keys: &[],
    revoked_keys: &[],
    revoked_builds: &[],
    set_aside: &[],
    installed: &[],
    arch: ARCH,
    driver_abi: DRIVER_ABI,
    device: AUDIO,
    purpose: Purpose::Install,
};

pub(crate) struct Bench {
    key: SigningKey,
    keys: [Key; 1],
}

impl Bench {
    pub(crate) fn new() -> Self {
        let key = new_key();
        let public = key.verifying_key().to_bytes();
        let keys = [Key { id: KEY_ID, public }];
        Bench { key, keys }
    }

    pub(crate) fn context(&self) -> Context<'_> {
        Context {
            keys: &self.keys,
            ..BARE
        }
    }

    fn pack(&self, manifest: &str) -> Vec<u8> {
        pack_as(&self.key, KEY_ID, CONTEXT, manifest, MODULE)
    }

    /// A good package with another module.
    pub(crate) fn pack_module(&self, module: &[u8]) -> Vec<u8> {
        let signed = hex(&Sha256::digest(module));
        let size = format!("\"module_size\":{}", module.len());
        let manifest = manifest()
            .replacen(&hex(&Sha256::digest(MODULE)), &signed, 1)
            .replacen(&format!("\"module_size\":{}", MODULE.len()), &size, 1);
        pack_as(&self.key, KEY_ID, CONTEXT, &manifest, module)
    }

    /// Why a well signed package with this manifest is refused.
    fn refused(&self, manifest: &str) -> Refusal {
        verify(&self.pack(manifest), &self.context()).unwrap_err()
    }
}

#[test]
fn a_good_package_is_accepted_whole() {
    let bench = Bench::new();
    let file = bench.pack(&manifest());
    let package = verify(&file, &bench.context()).unwrap();
    assert_eq!((package.name, package.build), ("hda", 7));
    assert_eq!(package.channel, Channel::Stable);
    assert_eq!(package.uses, ["mmio", "dma", "irq"]);
    assert_eq!(package.module, MODULE);
    assert!(!package.exact);
    let file = bench.pack(&with("stable", "experimental"));
    let package = verify(&file, &bench.context()).unwrap();
    assert_eq!(package.channel, Channel::Experimental);
}

#[test]
fn step_1_magic_and_lengths() {
    let bench = Bench::new();
    let good = bench.pack(&manifest());
    let refused = |file: &[u8]| verify(file, &bench.context()).unwrap_err();
    assert_eq!(refused(b""), Refusal::Magic);
    assert_eq!(refused(&good[..7]), Refusal::Magic);
    let mut other = good.clone();
    other[7] = b'2';
    assert_eq!(refused(&other), Refusal::Magic);
    // Cut short anywhere, as a broken download is, or with something after it.
    for cut in 8..good.len() {
        assert_eq!(refused(&good[..cut]), Refusal::Length, "cut at {cut}");
    }
    assert_eq!(refused(&[&good[..], b"x"].concat()), Refusal::Length);
    // Lengths that would overflow, or that move the border between the parts.
    for (manifest_len, module_len) in [
        (u32::MAX, u32::MAX),
        (u32::MAX, 1),
        (1, u32::MAX),
        (0, (good.len() - HEADER) as u32),
        ((good.len() - HEADER) as u32, 0),
    ] {
        let mut file = good.clone();
        file[12..16].copy_from_slice(&manifest_len.to_le_bytes());
        file[16..20].copy_from_slice(&module_len.to_le_bytes());
        assert_eq!(refused(&file), Refusal::Length);
    }
    let long = format!("{}{}", manifest(), " ".repeat(MANIFEST_CAP));
    assert_eq!(bench.refused(&long), Refusal::Length);
    let huge = vec![0; PACKAGE_CAP];
    let file = pack_as(&bench.key, KEY_ID, CONTEXT, &manifest(), &huge);
    assert_eq!(refused(&file), Refusal::Length);
}

#[test]
fn step_2_the_key() {
    let bench = Bench::new();
    let file = pack_as(&bench.key, KEY_ID + 1, CONTEXT, &manifest(), MODULE);
    assert_eq!(
        verify(&file, &bench.context()),
        Err(Refusal::UnknownKey),
        "an id nobody trusts"
    );
    let file = bench.pack(&manifest());
    let mut context = bench.context();
    context.revoked_keys = &[KEY_ID];
    assert_eq!(verify(&file, &context), Err(Refusal::RevokedKey));
    context.keys = &[];
    assert_eq!(verify(&file, &context), Err(Refusal::UnknownKey));
}

#[test]
fn step_2_the_signature_covers_the_id_the_lengths_and_the_manifest() {
    let bench = Bench::new();
    let refused = |file: &[u8]| verify(file, &bench.context()).unwrap_err();
    let forged = pack_as(&new_key(), KEY_ID, CONTEXT, &manifest(), MODULE);
    assert_eq!(refused(&forged), Refusal::Signature);
    // Signed by the right key, but as something else.
    let other = pack_as(
        &bench.key,
        KEY_ID,
        b"reemplazo-driver-v2\n",
        &manifest(),
        MODULE,
    );
    assert_eq!(refused(&other), Refusal::Signature);

    let good = bench.pack(&manifest());
    let manifest_end = good.len() - MODULE.len();
    for at in HEADER - 64..manifest_end {
        let mut file = good.clone();
        file[at] ^= 1;
        assert_eq!(refused(&file), Refusal::Signature, "byte {at}");
    }
    // The border between the parts moved by one byte.
    let mut file = good.clone();
    file[12..16].copy_from_slice(&(manifest().len() as u32 + 1).to_le_bytes());
    file[16..20].copy_from_slice(&(MODULE.len() as u32 - 1).to_le_bytes());
    assert_eq!(refused(&file), Refusal::Signature);
    // The same key under two ids: the id is signed too.
    let mut context = bench.context();
    let twice = [1, KEY_ID].map(|id| Key {
        id,
        ..bench.keys[0]
    });
    context.keys = &twice;
    let mut file = good.clone();
    file[8..12].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(verify(&file, &context), Err(Refusal::Signature));
}

#[test]
fn a_signed_manifest_still_has_to_be_one() {
    let bench = Bench::new();
    for text in [
        "x",
        "{}",
        &with(r#""name":"hda""#, r#""name":"../hda""#),
        &with(r#""name":"hda""#, r#""name":"""#),
        &with(r#""build":7"#, r#""build":-7"#),
        &with(r#""build":7,"#, ""),
        &with(r#""build":7"#, r#""build":7,"build":8"#),
        &with(r#""build":7"#, r#""build":7,"more":1"#),
        &with("stable", "nightly"),
        &with("a1a1", "A1a1"),
        &with(&hex(&Sha256::digest(MODULE)), "00"),
        &with("\"irq\"", "\"i rq\""),
        &with("\"mmio\"", &["\"x\""; 20].join(",")),
        &format!("{} x", manifest()),
    ] {
        assert_eq!(bench.refused(text), Refusal::Manifest, "{text}");
    }
}

#[test]
fn a_match_wider_than_a_device_or_a_class_is_invalid() {
    let bench = Bench::new();
    let entry = r#"{"bus":"pci","class":"04","subclass":"03"}"#;
    for wide in [
        "",
        "{}",
        r#"{"bus":"pci"}"#,
        r#"{"bus":"pci","class":"04"}"#,
        r#"{"bus":"pci","subclass":"03"}"#,
        r#"{"bus":"pci","vendor_id":"8086"}"#,
        r#"{"bus":"pci","vendor_id":"8086","class":"04"}"#,
        r#"{"bus":"isa","class":"04","subclass":"03"}"#,
        r#"{"class":"04","subclass":"03"}"#,
        // Fields of the other bus, or that this system does not know.
        r#"{"bus":"pci","class":"04","subclass":"03","protocol":"00"}"#,
        r#"{"bus":"usb","class":"04","subclass":"03","prog_if":"00"}"#,
        r#"{"bus":"usb","class":"04","subclass":"03","subsystem_id":"0000"}"#,
        r#"{"bus":"pci","class":"04","subclass":"03","except":"8086"}"#,
        // Not fixed-width hex.
        r#"{"bus":"pci","class":"4","subclass":"03"}"#,
        r#"{"bus":"pci","class":"+4","subclass":"03"}"#,
        r#"{"bus":"pci","vendor_id":"8086","device_id":"27D8"}"#,
        r#"{"bus":"pci","vendor_id":"8086","device_id":"027d8"}"#,
        r#"{"bus":"pci","class":"04","subclass":"03","revision":"0002"}"#,
    ] {
        assert_eq!(
            bench.refused(&with(entry, wide)),
            Refusal::Manifest,
            "{wide}"
        );
    }
    // One bad entry spoils the others.
    let both = format!(r#"{entry},{{"bus":"pci"}}"#);
    assert_eq!(bench.refused(&with(entry, &both)), Refusal::Manifest);
}

#[test]
fn step_3_architecture_and_driver_interface() {
    let bench = Bench::new();
    let other = with("x86_64", "aarch64");
    assert_eq!(bench.refused(&other), Refusal::Arch);
    for abi in ["0", "2"] {
        let other = with(r#""driver_abi":1"#, &format!(r#""driver_abi":{abi}"#));
        assert_eq!(bench.refused(&other), Refusal::DriverAbi);
    }
}

#[test]
fn step_4_the_device_it_was_asked_for() {
    let bench = Bench::new();
    let entry = r#"{"bus":"pci","class":"04","subclass":"03"}"#;
    let ids = r#"{"bus":"pci","vendor_id":"8086","device_id":"27d8""#;
    for other in [
        r#"{"bus":"pci","class":"04","subclass":"01"}"#,
        r#"{"bus":"usb","class":"04","subclass":"03"}"#,
        r#"{"bus":"pci","vendor_id":"8086","device_id":"27d9"}"#,
        r#"{"bus":"pci","vendor_id":"10de","device_id":"27d8"}"#,
        r#"{"bus":"pci","class":"04","subclass":"03","prog_if":"80"}"#,
        &format!(r#"{ids},"revision":"03"}}"#),
        &format!(r#"{ids},"subsystem_vendor_id":"1028"}}"#),
        &format!(r#"{ids},"subsystem_id":"2201"}}"#),
        &format!(r#"{ids},"class":"02"}}"#),
    ] {
        assert_eq!(
            bench.refused(&with(entry, other)),
            Refusal::OtherDevice,
            "{other}"
        );
    }
    let exact = |text: &str| {
        let file = bench.pack(&with(entry, text));
        verify(&file, &bench.context()).unwrap().exact
    };
    assert!(exact(&format!(
        r#"{ids},"subsystem_id":"2200","revision":"02"}}"#
    )));
    assert!(exact(&format!("{entry},{ids}}}")), "whichever comes first");
    // An exact entry for another device says nothing about this one.
    assert!(!exact(&format!(
        r#"{{"bus":"pci","vendor_id":"8086","device_id":"0001"}},{entry}"#
    )));
}

#[test]
fn step_5_revoked_set_aside_and_older_builds() {
    let bench = Bench::new();
    let file = bench.pack(&manifest());
    let check = |change: &dyn Fn(&mut Context<'static>)| {
        let mut context = BARE;
        change(&mut context);
        let context = Context {
            keys: &bench.keys,
            ..context
        };
        verify(&file, &context).map(|package| package.build)
    };
    assert_eq!(
        check(&|c| c.revoked_builds = &[("hda", 7)]),
        Err(Refusal::RevokedBuild)
    );
    assert_eq!(
        check(&|c| c.set_aside = &[("hda", 7)]),
        Err(Refusal::SetAside)
    );
    let others: &[Build<'static>] = &[("hda", 6), ("hdb", 7)];
    assert_eq!(check(&|c| c.revoked_builds = others), Ok(7));
    assert_eq!(check(&|c| c.set_aside = others), Ok(7));

    // Only a newer build is installed, whatever other drivers there are.
    assert_eq!(check(&|c| c.installed = &[("hda", 6), ("ath", 99)]), Ok(7));
    for installed in [&[("hda", 7)], &[("hda", 8)]] {
        assert_eq!(check(&|c| c.installed = installed), Err(Refusal::Build));
    }
    // And only the installed one is started, with every other check.
    let start = |installed: &'static [Build<'static>]| {
        check(&|c| {
            c.purpose = Purpose::Start;
            c.installed = installed;
        })
    };
    assert_eq!(start(&[("ath", 1), ("hda", 7)]), Ok(7));
    for installed in [&[][..], &[("hda", 6)], &[("hda", 8)], &[("ath", 7)]] {
        assert_eq!(start(installed), Err(Refusal::Build));
    }
    assert_eq!(
        check(&|c| {
            c.purpose = Purpose::Start;
            c.installed = &[("hda", 7)];
            c.revoked_builds = &[("hda", 7)];
        }),
        Err(Refusal::RevokedBuild)
    );
}

#[test]
fn step_6_the_module_is_the_signed_one() {
    let bench = Bench::new();
    let size = format!(r#""module_size":{}"#, MODULE.len());
    for wrong in [MODULE.len() as u64 - 1, u64::MAX] {
        let other = with(&size, &format!(r#""module_size":{wrong}"#));
        assert_eq!(bench.refused(&other), Refusal::ModuleSize);
    }
    let good = bench.pack(&manifest());
    for at in good.len() - MODULE.len()..good.len() {
        let mut file = good.clone();
        file[at] ^= 0x80;
        assert_eq!(
            verify(&file, &bench.context()),
            Err(Refusal::ModuleHash),
            "byte {at}"
        );
    }
}

/// A file that is wrong in several ways is refused for the first of them.
#[test]
fn the_order_of_the_checks() {
    let bench = Bench::new();
    let mut text = manifest();
    for (from, to, first) in [
        (
            r#""module_size":"#,
            r#""module_size":9"#,
            Refusal::ModuleSize,
        ),
        (r#""build":7"#, r#""build":6"#, Refusal::Build),
        (r#""class":"04""#, r#""class":"05""#, Refusal::OtherDevice),
        (r#""driver_abi":1"#, r#""driver_abi":9"#, Refusal::DriverAbi),
        (r#""arch":"x86_64""#, r#""arch":"arm""#, Refusal::Arch),
        (r#""name":"hda""#, r#""name":"HDA""#, Refusal::Manifest),
    ] {
        text = text.replacen(from, to, 1);
        let mut context = bench.context();
        context.installed = &[("hda", 6)];
        assert_eq!(verify(&bench.pack(&text), &context), Err(first));
    }
    let forged = pack_as(&new_key(), KEY_ID, CONTEXT, &text, MODULE);
    assert_eq!(verify(&forged, &bench.context()), Err(Refusal::Signature));
}

/// A module that is never whole in memory: the head alone decides everything
/// but the hash, and says the same as the whole file.
#[test]
fn the_head_is_enough_for_all_but_the_hash() {
    let bench = Bench::new();
    let module = vec![7; 3 * HEAD_CAP];
    let file = bench.pack_module(&module);
    let head = verify_head(&file[..HEAD_CAP], file.len(), &bench.context()).unwrap();
    assert_eq!((head.name, head.build), ("hda", 7));
    assert_eq!(file[head.module_at..], module);
    let mut hash = ModuleHash::default();
    for piece in module.chunks(1000) {
        hash.update(piece);
    }
    assert_eq!(head.check(hash), Ok(()));
    let mut hash = ModuleHash::default();
    hash.update(&module[1..]);
    assert_eq!(head.check(hash), Err(Refusal::ModuleHash));
    // Too little of the head, or a file of another length.
    let short = &file[..HEADER + 10];
    let refused = |head, len| verify_head(head, len, &bench.context()).unwrap_err();
    assert_eq!(refused(short, file.len()), Refusal::Length);
    assert_eq!(refused(&file[..HEAD_CAP], file.len() - 1), Refusal::Length);
}
