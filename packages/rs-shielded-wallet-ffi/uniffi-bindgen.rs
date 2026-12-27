//! Writes the Kotlin and Swift bindings of `src/dash.udl`:
//!
//! ```text
//! cargo run -p shielded-wallet-ffi --features bindgen --bin uniffi-bindgen -- \
//!     generate packages/rs-shielded-wallet-ffi/src/dash.udl --language kotlin --out-dir <dir>
//! ```

fn main() {
    uniffi::uniffi_bindgen_main()
}
