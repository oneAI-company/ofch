//! Release builds for Linux set `OFCH_BWRAP` to a static Bubblewrap, which then becomes part of the program.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(bundled_bwrap)");
    println!("cargo:rerun-if-env-changed=OFCH_BWRAP");
    if let Some(path) = std::env::var_os("OFCH_BWRAP").filter(|p| !p.is_empty()) {
        assert!(std::path::Path::new(&path).is_absolute(), "OFCH_BWRAP has to be an absolute path");
        println!("cargo:rerun-if-changed={}", path.to_string_lossy());
        println!("cargo:rustc-cfg=bundled_bwrap");
    }
}
