//! Link the monitor image with link.x (only the bin; the library is linked into
//! host tests too, where no linker script applies).
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    if std::env::var("TARGET").map(|t| t.ends_with("-none")).unwrap_or(false) {
        println!("cargo:rustc-link-arg-bins=-T{dir}/link.x");
    }
    println!("cargo:rerun-if-changed=link.x");
}
