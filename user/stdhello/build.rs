//! Link the ALLOC_P0 ring-3 ELF with the established fixed-address contract.

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set by cargo");
    println!("cargo:rustc-link-arg=-T{manifest}/user.ld");
    println!("cargo:rustc-link-arg=-z");
    println!("cargo:rustc-link-arg=max-page-size=0x1000");
    println!("cargo:rerun-if-changed=user.ld");
    println!("cargo:rerun-if-changed=start.S");
    println!("cargo:rerun-if-changed=targets/x86_64-reemplazo-user.json");
}
