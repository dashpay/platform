//! The key set the two protocol version 16 cross-language golden fixtures are made from, shared
//! byte for byte with the Kotlin SDK's tests, and the check that keeps each fixture equal to
//! what Rust encodes:
//!
//! - `registration_pubkeys_v16.bin`: the rows a host sends to register a new identity
//!   (`pubkey_rows`), next to `registration_pubkeys_v2.bin`, the set below protocol version 16;
//! - `new_identity_keys_v16.bin`: the `newIdentityKeys` blob Rust hands the host (`identity`).
//!
//! Both come from the wallet's own key set at protocol version 16 for a fixed test seed: the six
//! keys with their types, roles and bounds, and their private keys in the blob. Kotlin decodes
//! the same files, so a change of either format fails on both sides. Run the tests with
//! `UPDATE_GOLDEN_FIXTURES=1` to write the files again after a deliberate format change.

use key_wallet::Network;
use platform_wallet::{new_identity_keys, NewIdentityKeys};
use std::path::PathBuf;

/// The seed the fixtures' keys are derived from: a test value, not a wallet's.
const SEED: [u8; 64] = [0x5A; 64];

/// The protocol version the fixtures pin: the first with the key exchange contract.
pub(crate) const PROTOCOL_VERSION: u32 = 16;

/// The keys a new identity at index 0 registers at [`PROTOCOL_VERSION`] on testnet.
pub(crate) fn keys() -> NewIdentityKeys {
    new_identity_keys(&SEED, Network::Testnet, 0, PROTOCOL_VERSION)
        .expect("the protocol version 16 key set")
}

/// Compares `bytes` with the golden fixture `name` in the Kotlin SDK's test resources, the one
/// canonical copy, or writes them there when `UPDATE_GOLDEN_FIXTURES=1`.
pub(crate) fn check_or_write(name: &str, bytes: &[u8]) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kotlin-sdk/sdk/src/test/resources/golden")
        .join(name);
    if std::env::var("UPDATE_GOLDEN_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(&path, bytes).expect("writes the golden fixture");
        return;
    }
    let golden = std::fs::read(&path).expect("reads the golden fixture");
    assert!(
        golden == bytes,
        "{name} no longer matches what Rust encodes ({} bytes against {}): a format change \
         must reach Kotlin's decoder too; write the fixture again with UPDATE_GOLDEN_FIXTURES=1",
        bytes.len(),
        golden.len()
    );
}
