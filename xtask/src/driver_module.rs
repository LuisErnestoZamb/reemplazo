//! Builds the example driver (`driver-example`) as a module that the kernel
//! loads while it runs: the loader's rules in `driver-wire/src/lib.rs`.

use driver_load::module::{Module, Refusal};

use super::*;

/// Position-independent and whole, for the first x86-64. One symbol is
/// exported, with the table of symbols that `driver_load` reads.
const FLAGS: &str = "-C target-cpu=x86-64 -C relocation-model=pic -C strip=symbols \
    -C link-arg=-pie -C link-arg=--no-dynamic-linker -C link-arg=-e0 \
    -C link-arg=--export-dynamic-symbol=reemplazo_driver_v1 \
    -C link-arg=--hash-style=sysv -C link-arg=-zmax-page-size=4096";

/// The device of QEMU that it drives.
pub(crate) const DEVICE: (u16, u16) = (0x1234, 0x11E8);

/// The example, or the one whose `start` fails.
pub(crate) fn build(root: &Path, fails: bool) -> Result<Vec<u8>, String> {
    build_with(root, fails.then_some("fails-to-start"))
}

/// The example with one of its features, each of which breaks it.
pub(crate) fn build_with(root: &Path, feature: Option<&str>) -> Result<Vec<u8>, String> {
    let target = root.join("target/driver-example");
    let mut cargo = Command::new("cargo");
    cargo
        .args(["build", "--release", "--locked"])
        .args(["--target", "x86_64-unknown-none", "--manifest-path"])
        .arg(root.join("driver-example/Cargo.toml"));
    if let Some(feature) = feature {
        cargo.args(["--features", feature]);
    }
    let status = cargo
        .env("RUSTFLAGS", FLAGS)
        .env("CARGO_TARGET_DIR", &target)
        .current_dir(root)
        .status();
    if !status.is_ok_and(|status| status.success()) {
        return Err("cannot build the example driver".into());
    }
    let elf = target.join("x86_64-unknown-none/release/driver-example");
    println!("{}", stdhello_test::scan_isa(root, &elf)?);
    let module = std::fs::read(&elf).map_err(|e| format!("cannot read it: {e}"))?;
    match Module::parse(&module) {
        Ok(_) => Ok(module),
        Err(why) => Err(format!("the example driver would be refused: {why:?}")),
    }
}

/// The same module, whose table somebody else would have to bring.
pub(crate) fn with_an_import(module: &[u8]) -> Result<Vec<u8>, String> {
    let table = Module::parse(module)
        .map_err(|why| format!("{why:?}"))?
        .table_at() as u64;
    let wanted = [table.to_le_bytes(), 32u64.to_le_bytes()].concat();
    let found = module.windows(16).position(|bytes| bytes == wanted);
    let at = found.ok_or("its symbol is not where ELF has it")?;
    let mut import = module.to_vec();
    // The section of a symbol is right before its address. None is an import.
    import[at - 2..at].fill(0);
    match Module::parse(&import) {
        Err(Refusal::Import) => Ok(import),
        other => Err(format!("it is no import: {:?}", other.err())),
    }
}

/// Part of `check`: both variants are modules that the kernel takes.
pub(crate) fn check(root: &Path) -> bool {
    let lint = Command::new("cargo")
        .args(["clippy", "--release", "--locked"])
        .args(["--target", "x86_64-unknown-none", "--manifest-path"])
        .arg(root.join("driver-example/Cargo.toml"))
        .args(["--", "-D", "warnings"])
        .env("CARGO_TARGET_DIR", root.join("target/driver-example"))
        .current_dir(root)
        .status();
    let manifest = root.join("driver-example/Cargo.toml");
    let manifest = manifest.display().to_string();
    let built = || {
        build(root, true)?;
        with_an_import(&build(root, false)?)
    };
    lint.is_ok_and(|status| status.success())
        && sh(
            root,
            "cargo",
            &["fmt", "--manifest-path", &manifest, "--check"],
        )
        && built()
            .map_err(|e| eprintln!("xtask: driver-example: {e}"))
            .is_ok()
}
