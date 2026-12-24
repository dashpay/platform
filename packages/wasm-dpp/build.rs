//! Raises the stack of the wasm32 module wasm-dpp builds.
//!
//! Signing a state transition with an ML_DSA_65 key runs dpp's `sign_by_private_key`, whose
//! frame holds the signing state of every key type it signs for, and ML-DSA signing needs large
//! stack buffers. An unoptimized build, which `yarn build` makes by default, outgrows Rust's
//! default 1 MiB wasm32 stack there and traps with "memory access out of bounds". 4 MiB leaves
//! room for it. Native builds keep their own stack.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg-cdylib=-zstack-size=4194304");
    }
}
