//! Writes the C header of `src/c_api.rs` to `target/<profile>/include/shielded-wallet-ffi/`, where
//! `build_native.sh` takes it from.

use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=cbindgen.toml");
    println!("cargo:rerun-if-changed=src/c_api.rs");

    let crate_dir = env::var("CARGO_MANIFEST_DIR").expect("set by Cargo");
    let out_dir = env::var("OUT_DIR").expect("set by Cargo");
    // `OUT_DIR` is `target/<profile>/build/<package>-<hash>/out` up to Cargo 1.99 and
    // `target/<profile>/build/<package>/<hash>/out` from Cargo 1.100.
    let include_dir = Path::new(&out_dir)
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(Path::parent)
        .expect("OUT_DIR lies under target/<profile>/build")
        .join("include/shielded-wallet-ffi");
    fs::create_dir_all(&include_dir).expect("create the header's folder");

    let crate_dir = Path::new(&crate_dir);
    let config =
        cbindgen::Config::from_file(crate_dir.join("cbindgen.toml")).expect("read cbindgen.toml");
    cbindgen::Builder::new()
        .with_src(crate_dir.join("src/c_api.rs"))
        .with_config(config)
        .generate()
        .expect("generate the C header")
        .write_to_file(include_dir.join("dash_shielded.h"));
}
